//! Stage C1 red tests: the UI-free agent process runner and rolling output log.
//!
//! This module is intentionally test-only until the green step. It pins the expected API:
//!
//! * `AgentStream::{Stdout, Stderr}` with `Clone + Copy + Debug + PartialEq + Eq`.
//! * `AgentEvent::{Output { stream, text }, Exited { code, cancelled }}` with
//!   `Clone + Debug + PartialEq + Eq`.
//! * `AgentSession::spawn(root: &Path, argv: &[String], stdin: Option<String>) -> Result<AgentSession, String>`,
//!   `AgentSession::try_recv(&self) -> Result<AgentEvent, std::sync::mpsc::TryRecvError>`,
//!   and `AgentSession::cancel(&self)`. `AgentSession` is `Send + Sync`.
//! * `AgentLog::new()`, `push(stream, chunk)`, `finish()`, `text()`, `is_truncated()`, with
//!   `AGENT_LOG_MAX_LINES == 5_000`.
//!
//! `AgentLog` behavior pinned by these tests: stdout lines are unprefixed, stderr lines are
//! prefixed with `"[stderr] "`; ANSI CSI/OSC escape sequences and other C0/DEL controls are
//! stripped (tabs and newlines kept); CRLF and lone CR become newlines; partial lines and split
//! escape sequences are retained across `push` calls; `finish` flushes partial lines; `text()`
//! joins retained lines with `\n` and has no trailing newline.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Maximum number of normalized lines retained by [`AgentLog`].
///
/// Once the buffer is full, pushing another line drops the oldest line and marks the
/// log as truncated.
pub const AGENT_LOG_MAX_LINES: usize = 5_000;

/// Which output pipe an [`AgentEvent::Output`] chunk came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStream {
    Stdout,
    Stderr,
}

/// Events emitted by a running [`AgentSession`].
///
/// Every `Output` event for the process is delivered before the final `Exited` event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEvent {
    Output { stream: AgentStream, text: String },
    Exited { code: Option<i32>, cancelled: bool },
}

/// A handle to a spawned agent process.
///
/// `AgentSession` is `Send + Sync`: events are received through a shared channel,
/// cancellation can be requested from any thread, and the monitor thread owns the
/// waiting/joining lifecycle while only briefly locking the child handle.
pub struct AgentSession {
    rx: Mutex<Receiver<AgentEvent>>,
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
    monitor: Mutex<Option<JoinHandle<()>>>,
}

impl AgentSession {
    /// Spawn `argv` directly (no shell) with working directory `root` and inherited
    /// environment, piping stdin/stdout/stderr.
    ///
    /// When `stdin` is `Some`, the bytes are written on a background thread and the
    /// pipe is then closed. When it is `None`, the child's stdin is closed immediately.
    pub fn spawn(
        root: &Path,
        argv: &[String],
        stdin: Option<String>,
    ) -> Result<AgentSession, String> {
        let program = argv
            .first()
            .ok_or_else(|| "cannot spawn agent with empty argv".to_string())?;

        let mut command = Command::new(program);
        command
            .args(&argv[1..])
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Put the child in its own process group (pgid == child pid) so that
            // cancellation can terminate descendants that inherit its pipes too.
            command.process_group(0);
        }

        let mut child = command.spawn().map_err(|error| error.to_string())?;
        let child_pid = child.id();

        let child_stdin = child.stdin.take();
        let stdout_pipe = match child.stdout.take() {
            Some(pipe) => pipe,
            None => {
                kill_and_reap(&mut child);
                return Err("spawned child is missing its stdout pipe".to_string());
            }
        };
        let stderr_pipe = match child.stderr.take() {
            Some(pipe) => pipe,
            None => {
                drop(stdout_pipe);
                kill_and_reap(&mut child);
                return Err("spawned child is missing its stderr pipe".to_string());
            }
        };

        match (stdin, child_stdin) {
            (Some(prompt), Some(mut pipe)) => {
                thread::spawn(move || {
                    use std::io::Write;
                    let _ = pipe.write_all(prompt.as_bytes());
                    let _ = pipe.flush();
                    // Dropping `pipe` here closes the child's stdin so readers see EOF.
                });
            }
            (Some(_), None) => {
                // Should be impossible with `Stdio::piped()`, but keep the child alive
                // and let it observe EOF rather than panicking.
            }
            (None, pipe) => drop(pipe),
        }

        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let child_slot = Arc::new(Mutex::new(Some(child)));

        let tx_out = tx.clone();
        let stdout_thread =
            thread::spawn(move || drain_stream(stdout_pipe, AgentStream::Stdout, tx_out));
        let tx_err = tx.clone();
        let stderr_thread =
            thread::spawn(move || drain_stream(stderr_pipe, AgentStream::Stderr, tx_err));

        let monitor_child = Arc::clone(&child_slot);
        let monitor_cancelled = Arc::clone(&cancelled);
        let monitor_tx = tx.clone();
        let monitor_handle = thread::spawn(move || {
            let status = loop {
                {
                    let mut guard = lock_unpoisoned(&monitor_child);
                    match guard.as_mut() {
                        Some(child) => match child.try_wait() {
                            Ok(Some(status)) => {
                                // Drop the child handle so late cancellation is a no-op.
                                *guard = None;
                                break Some(status);
                            }
                            Ok(None) => {}
                            Err(_) => {
                                *guard = None;
                                break None;
                            }
                        },
                        None => break None,
                    }
                }
                thread::sleep(Duration::from_millis(5));
            };

            // The direct child is gone. Terminate any descendants left in its process
            // group so they cannot hold the inherited stdout/stderr pipes open and
            // block the reader joins. Data already written to the pipes remains
            // readable and is drained before `Exited` is sent.
            #[cfg(unix)]
            kill_process_group(child_pid);

            // All output must be queued before the terminal exit event. Joining the
            // readers guarantees their senders are finished and their data has been read
            // to EOF before `Exited` is sent.
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();

            let code = status.and_then(|status| status.code());
            let was_cancelled = monitor_cancelled.load(Ordering::SeqCst);
            let _ = monitor_tx.send(AgentEvent::Exited {
                code,
                cancelled: was_cancelled,
            });
        });

        // The monitor owns the final sender and drops it after sending `Exited`.
        drop(tx);

        Ok(AgentSession {
            rx: Mutex::new(rx),
            child: child_slot,
            cancelled,
            monitor: Mutex::new(Some(monitor_handle)),
        })
    }

    /// Try to receive the next event without blocking.
    pub fn try_recv(&self) -> Result<AgentEvent, TryRecvError> {
        let rx = lock_unpoisoned(&self.rx);
        rx.try_recv()
    }

    /// Request cancellation: mark the session cancelled and kill the child's process
    /// group.
    ///
    /// Safe to call from another thread and safe to call after the child has exited.
    pub fn cancel(&self) {
        let mut guard = lock_unpoisoned(&self.child);
        if let Some(child) = guard.as_mut() {
            if kill_child_tree(child) {
                self.cancelled.store(true, Ordering::SeqCst);
            }
        }
    }
}

impl Drop for AgentSession {
    fn drop(&mut self) {
        // If the session is dropped while the child is still running, make sure it is
        // terminated and its monitor/reader threads finish instead of leaking.
        {
            let mut guard = lock_unpoisoned(&self.child);
            if let Some(child) = guard.as_mut() {
                if kill_child_tree(child) {
                    self.cancelled.store(true, Ordering::SeqCst);
                }
            }
        }
        let handle = {
            let mut guard = lock_unpoisoned(&self.monitor);
            guard.take()
        };
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

fn kill_child_tree(child: &mut Child) -> bool {
    let mut killed = false;
    #[cfg(unix)]
    {
        killed |= kill_process_group(child.id());
    }
    if child.kill().is_ok() {
        killed = true;
    }
    killed
}

fn kill_and_reap(child: &mut Child) {
    let _ = kill_child_tree(child);
    let _ = child.wait();
}

#[cfg(unix)]
fn kill_process_group(pid: u32) -> bool {
    match libc::pid_t::try_from(pid) {
        // Never signal pid 0 or -1; only the process group we created for the child.
        Ok(pgid) if pgid > 1 => unsafe { libc::kill(-pgid, libc::SIGKILL) == 0 },
        _ => false,
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn drain_stream(mut pipe: impl Read, stream: AgentStream, tx: Sender<AgentEvent>) {
    let mut decoder = LossyUtf8Decoder::new();
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let text = decoder.decode(&buf[..n], false);
                if !text.is_empty() && tx.send(AgentEvent::Output { stream, text }).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let tail = decoder.decode(&[], true);
    if !tail.is_empty() {
        let _ = tx.send(AgentEvent::Output { stream, text: tail });
    }
}

/// Incremental lossy UTF-8 decoder.
///
/// Keeps an incomplete trailing multi-byte sequence between reads so a character split
/// across pipe reads is not replaced, and emits U+FFFD for invalid bytes or for an
/// incomplete sequence at EOF.
struct LossyUtf8Decoder {
    pending: Vec<u8>,
}

impl LossyUtf8Decoder {
    fn new() -> Self {
        LossyUtf8Decoder {
            pending: Vec::new(),
        }
    }

    fn decode(&mut self, bytes: &[u8], eof: bool) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();

        loop {
            if self.pending.is_empty() {
                break;
            }
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    out.push_str(valid);
                    self.pending.clear();
                    break;
                }
                Err(error) => {
                    let valid_up_to = error.valid_up_to();
                    if valid_up_to > 0 {
                        if let Ok(valid) = std::str::from_utf8(&self.pending[..valid_up_to]) {
                            out.push_str(valid);
                        }
                        self.pending.drain(..valid_up_to);
                    }
                    match error.error_len() {
                        Some(invalid_len) => {
                            out.push('\u{FFFD}');
                            self.pending.drain(..invalid_len.min(self.pending.len()));
                        }
                        None => {
                            // Incomplete sequence at the tail.
                            if eof {
                                out.push('\u{FFFD}');
                                self.pending.clear();
                            }
                            break;
                        }
                    }
                }
            }
        }

        out
    }
}

/// Rolling, sanitized view of an agent process's stdout/stderr for display.
///
/// Lines are normalized individually per stream: stdout is unprefixed, stderr lines get
/// a `"[stderr] "` prefix, ANSI CSI/OSC sequences and C0/DEL controls are stripped
/// (tabs/newlines kept), and CRLF/lone CR are normalized to `\n`. Incomplete escape
/// sequences and partial lines survive across `push` calls; `finish` flushes a partial
/// line and drops any incomplete escape sequence.
pub struct AgentLog {
    lines: VecDeque<String>,
    stdout: StreamNormalizer,
    stderr: StreamNormalizer,
    truncated: bool,
}

impl AgentLog {
    pub fn new() -> Self {
        AgentLog {
            lines: VecDeque::new(),
            stdout: StreamNormalizer::new(),
            stderr: StreamNormalizer::new(),
            truncated: false,
        }
    }

    /// Feed a decoded output chunk from `stream`.
    pub fn push(&mut self, stream: AgentStream, chunk: &str) {
        let mut completed = Vec::new();
        let normalizer = match stream {
            AgentStream::Stdout => &mut self.stdout,
            AgentStream::Stderr => &mut self.stderr,
        };
        normalizer.feed(chunk, &mut |line| completed.push(line));
        for line in completed {
            self.record_line(stream, line);
        }
    }

    /// Flush any partial line and discard an incomplete escape sequence. Idempotent.
    pub fn finish(&mut self) {
        let mut completed = Vec::new();
        self.stdout
            .finish(&mut |line| completed.push((AgentStream::Stdout, line)));
        self.stderr
            .finish(&mut |line| completed.push((AgentStream::Stderr, line)));
        for (stream, line) in completed {
            self.record_line(stream, line);
        }
    }

    /// The retained log text, with lines joined by `\n` and no trailing newline.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                out.push('\n');
            }
            out.push_str(line);
        }
        out
    }

    /// Whether at least one oldest line has been dropped because of the rolling cap.
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    fn record_line(&mut self, stream: AgentStream, line: String) {
        let entry = match stream {
            AgentStream::Stdout => line,
            AgentStream::Stderr => {
                let mut prefixed = String::with_capacity("[stderr] ".len() + line.len());
                prefixed.push_str("[stderr] ");
                prefixed.push_str(&line);
                prefixed
            }
        };
        self.lines.push_back(entry);
        while self.lines.len() > AGENT_LOG_MAX_LINES {
            self.lines.pop_front();
            self.truncated = true;
        }
    }
}

impl Default for AgentLog {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParseState {
    Normal,
    Escape,
    Csi,
    Osc,
    OscEscape,
}

struct StreamNormalizer {
    state: ParseState,
    line: String,
    suppress_lf: bool,
}

impl StreamNormalizer {
    fn new() -> Self {
        StreamNormalizer {
            state: ParseState::Normal,
            line: String::new(),
            suppress_lf: false,
        }
    }

    fn feed(&mut self, chunk: &str, emit: &mut dyn FnMut(String)) {
        for ch in chunk.chars() {
            match self.state {
                ParseState::Normal => match ch {
                    '\x1b' => {
                        self.suppress_lf = false;
                        self.state = ParseState::Escape;
                    }
                    '\n' => {
                        if self.suppress_lf {
                            self.suppress_lf = false;
                        } else {
                            self.flush_line(emit);
                        }
                    }
                    '\r' => {
                        self.flush_line(emit);
                        self.suppress_lf = true;
                    }
                    '\t' => {
                        self.suppress_lf = false;
                        self.line.push('\t');
                    }
                    ch => {
                        self.suppress_lf = false;
                        let code = ch as u32;
                        if code < 0x20 || code == 0x7f {
                            // Other C0 controls and DEL are dropped.
                        } else {
                            self.line.push(ch);
                        }
                    }
                },
                ParseState::Escape => match ch {
                    '[' => self.state = ParseState::Csi,
                    ']' => self.state = ParseState::Osc,
                    '\x1b' => self.state = ParseState::Escape,
                    _ => self.state = ParseState::Normal,
                },
                ParseState::Csi => match ch {
                    '\x1b' => self.state = ParseState::Escape,
                    ch if ('\u{40}'..='\u{7e}').contains(&ch) => self.state = ParseState::Normal,
                    _ => {}
                },
                ParseState::Osc => match ch {
                    '\x07' => self.state = ParseState::Normal,
                    '\x1b' => self.state = ParseState::OscEscape,
                    _ => {}
                },
                ParseState::OscEscape => match ch {
                    '\\' => self.state = ParseState::Normal,
                    '\x1b' => self.state = ParseState::OscEscape,
                    _ => self.state = ParseState::Osc,
                },
            }
        }
    }

    fn finish(&mut self, emit: &mut dyn FnMut(String)) {
        // Drop any unterminated escape sequence.
        self.state = ParseState::Normal;
        self.suppress_lf = false;
        if !self.line.is_empty() {
            self.flush_line(emit);
        }
    }

    fn flush_line(&mut self, emit: &mut dyn FnMut(String)) {
        let line = std::mem::take(&mut self.line);
        emit(line);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::TryRecvError;
    use std::time::{Duration, Instant};

    use crate::agent_run::{AgentEvent, AgentLog, AgentSession, AgentStream, AGENT_LOG_MAX_LINES};

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    struct TempDir {
        root: PathBuf,
    }

    impl TempDir {
        fn new(test: &str) -> TempDir {
            let unique = format!(
                "deccy-gui-agent-run-{test}-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            );
            let root = std::env::temp_dir().join(unique);
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove stale temp dir");
            }
            fs::create_dir_all(&root).expect("create temp dir");
            TempDir { root }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn spawn_ok(root: &Path, argv: &[String], stdin: Option<String>) -> AgentSession {
        match AgentSession::spawn(root, argv, stdin) {
            Ok(session) => session,
            Err(error) => panic!("spawn should succeed for {argv:?}, got: {error}"),
        }
    }

    fn collect_until_exit(session: &AgentSession, timeout: Duration) -> Vec<AgentEvent> {
        let deadline = Instant::now() + timeout;
        let mut events = Vec::new();
        loop {
            match session.try_recv() {
                Ok(event) => {
                    let is_exit = matches!(event, AgentEvent::Exited { .. });
                    events.push(event);
                    if is_exit {
                        // Exited is final: no output may be queued behind it.
                        match session.try_recv() {
                            Err(TryRecvError::Empty | TryRecvError::Disconnected) => {}
                            Ok(late) => panic!("event after Exited: {late:?}"),
                        }
                        return events;
                    }
                }
                Err(TryRecvError::Empty) => {
                    if Instant::now() >= deadline {
                        panic!("timed out waiting for Exited; events so far: {events:?}");
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryRecvError::Disconnected) => {
                    panic!("event channel disconnected before Exited; events so far: {events:?}");
                }
            }
        }
    }

    fn exit_of(events: &[AgentEvent]) -> (Option<i32>, bool) {
        match events.last() {
            Some(AgentEvent::Exited { code, cancelled }) => (*code, *cancelled),
            other => panic!("events must end with Exited, got: {other:?}"),
        }
    }

    fn stream_text(events: &[AgentEvent], stream: AgentStream) -> String {
        let mut text = String::new();
        for event in events {
            if let AgentEvent::Output {
                stream: event_stream,
                text: chunk,
            } = event
            {
                if *event_stream == stream {
                    text.push_str(chunk);
                }
            }
        }
        text
    }

    fn assert_send_sync<T: Send + Sync>() {}

    // ---------------------------------------------------------------------------------
    // Value types and handle thread-safety.

    #[test]
    fn agent_event_types_have_value_semantics() {
        let output = AgentEvent::Output {
            stream: AgentStream::Stdout,
            text: "hello".to_string(),
        };
        let cloned = output.clone();
        assert_eq!(cloned, output);
        assert!(format!("{cloned:?}").contains("Output"));
        assert!(format!("{cloned:?}").contains("Stdout"));

        let exited = AgentEvent::Exited {
            code: Some(3),
            cancelled: false,
        };
        assert_eq!(exited.clone(), exited);
        assert_ne!(
            exited,
            AgentEvent::Exited {
                code: Some(3),
                cancelled: true,
            }
        );
        assert_eq!(AgentStream::Stdout, AgentStream::Stdout);
        assert_ne!(AgentStream::Stdout, AgentStream::Stderr);
        let copied = AgentStream::Stderr;
        let copied_again = copied;
        assert_eq!(copied, copied_again);
        assert!(format!("{copied:?}").contains("Stderr"));
    }

    #[test]
    fn agent_session_handle_is_send_and_sync() {
        assert_send_sync::<AgentSession>();
    }

    // ---------------------------------------------------------------------------------
    // Process integration tests.

    #[test]
    fn spawn_uses_literal_argv_root_cwd_and_stdin_prompt() {
        let temp = TempDir::new("argv-cwd-stdin");
        let script = r#"printf '%s\n' "$@" > argv.txt
pwd -P > pwd.txt
printf '%s' "$PATH" > path.txt
/bin/cat > stdin.txt
"#;
        let arguments = vec![
            "with space".to_string(),
            "quote'\"backslash\\".to_string(),
            "semi;colon && $(echo injected) `id` * ?".to_string(),
            "$HOME".to_string(),
            String::new(),
            "-leading-dash".to_string(),
            "--".to_string(),
        ];
        let mut argv = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            script.to_string(),
            "argv-zero".to_string(),
        ];
        argv.extend(arguments.clone());

        let prompt =
            "Prompt line 1 — héllo 世界\nline 2: $HOME `id` ; rm -rf / && \"quoted\"\n".to_string();
        let session = spawn_ok(&temp.root, &argv, Some(prompt.clone()));
        let events = collect_until_exit(&session, Duration::from_secs(10));

        assert_eq!(exit_of(&events), (Some(0), false));
        assert_eq!(stream_text(&events, AgentStream::Stdout), "");
        assert_eq!(stream_text(&events, AgentStream::Stderr), "");

        let root = fs::canonicalize(&temp.root).expect("canonical temp root");
        let pwd = fs::read_to_string(temp.root.join("pwd.txt")).expect("read pwd.txt");
        assert_eq!(Path::new(pwd.trim()), root.as_path());

        let stdin_dump = fs::read_to_string(temp.root.join("stdin.txt")).expect("read stdin.txt");
        assert_eq!(stdin_dump, prompt);

        let argv_dump = fs::read_to_string(temp.root.join("argv.txt")).expect("read argv.txt");
        let mut received: Vec<String> = argv_dump.split('\n').map(str::to_string).collect();
        assert_eq!(
            received.pop().as_deref(),
            Some(""),
            "argv dump has trailing newline"
        );
        assert_eq!(
            received, arguments,
            "argv elements must arrive literally, without a shell"
        );

        let path_dump = fs::read_to_string(temp.root.join("path.txt")).expect("read path.txt");
        assert_eq!(path_dump, std::env::var("PATH").unwrap_or_default());
    }

    #[test]
    fn spawn_without_stdin_closes_child_stdin() {
        let temp = TempDir::new("stdin-none");
        let argv = strings(&["/bin/sh", "-c", "cat >/dev/null; printf 'eof-ok\\n'"]);
        let session = spawn_ok(&temp.root, &argv, None);
        let events = collect_until_exit(&session, Duration::from_secs(5));

        assert_eq!(exit_of(&events), (Some(0), false));
        assert_eq!(stream_text(&events, AgentStream::Stdout), "eof-ok\n");
    }

    #[test]
    fn stdout_and_stderr_are_drained_concurrently_before_exit() {
        let temp = TempDir::new("interleaved-large");
        let lines = 3_000usize;
        let script = r#"i=0
while [ "$i" -lt 3000 ]; do
  printf 'out-%04d-abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz\n' "$i"
  printf 'err-%04d-abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz\n' "$i" >&2
  i=$((i + 1))
done
"#;
        let argv = strings(&["/bin/sh", "-c", script]);
        let session = spawn_ok(&temp.root, &argv, None);
        let events = collect_until_exit(&session, Duration::from_secs(15));

        let mut expected_out = String::new();
        let mut expected_err = String::new();
        for i in 0..lines {
            expected_out.push_str(&format!(
                "out-{i:04}-abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz\n"
            ));
            expected_err.push_str(&format!(
                "err-{i:04}-abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz\n"
            ));
        }

        assert_eq!(exit_of(&events), (Some(0), false));
        assert_eq!(
            stream_text(&events, AgentStream::Stdout),
            expected_out,
            "all stdout chunks must arrive in order before Exited"
        );
        assert_eq!(
            stream_text(&events, AgentStream::Stderr),
            expected_err,
            "all stderr chunks must arrive in order before Exited"
        );
    }

    #[test]
    fn exit_code_is_some_zero_and_nonzero() {
        let temp = TempDir::new("exit-codes");

        let zero = spawn_ok(&temp.root, &strings(&["/bin/sh", "-c", "exit 0"]), None);
        let zero_events = collect_until_exit(&zero, Duration::from_secs(5));
        assert_eq!(exit_of(&zero_events), (Some(0), false));

        let nonzero = spawn_ok(
            &temp.root,
            &strings(&[
                "/bin/sh",
                "-c",
                "printf 'out\\n'; printf 'err\\n' >&2; exit 7",
            ]),
            None,
        );
        let nonzero_events = collect_until_exit(&nonzero, Duration::from_secs(5));
        assert_eq!(exit_of(&nonzero_events), (Some(7), false));
        assert_eq!(stream_text(&nonzero_events, AgentStream::Stdout), "out\n");
        assert_eq!(stream_text(&nonzero_events, AgentStream::Stderr), "err\n");
    }

    #[test]
    fn signal_termination_reports_none_exit_code() {
        let temp = TempDir::new("signal-exit");
        let argv = strings(&["/bin/sh", "-c", "kill -KILL $$"]);
        let session = spawn_ok(&temp.root, &argv, None);
        let events = collect_until_exit(&session, Duration::from_secs(5));
        assert_eq!(exit_of(&events), (None, false));
    }

    #[test]
    fn spawn_failure_returns_os_error() {
        let temp = TempDir::new("spawn-failure");
        let program = "deccy-gui-test-no-such-executable";
        let expected_error = match Command::new(program).current_dir(&temp.root).spawn() {
            Ok(_) => panic!("probe executable unexpectedly started"),
            Err(error) => error.to_string(),
        };

        let error = match AgentSession::spawn(&temp.root, &[program.to_string()], None) {
            Ok(_) => panic!("spawning a nonexistent executable must return Err"),
            Err(error) => error,
        };
        assert!(!error.is_empty());
        assert!(
            error.contains(&expected_error),
            "spawn error {error:?} should contain the OS error {expected_error:?}"
        );
    }

    #[test]
    fn non_utf8_output_is_decoded_lossily() {
        let temp = TempDir::new("non-utf8");
        let argv = strings(&["/bin/sh", "-c", "printf 'a\\377b\\n'"]);
        let session = spawn_ok(&temp.root, &argv, None);
        let events = collect_until_exit(&session, Duration::from_secs(5));

        assert_eq!(exit_of(&events), (Some(0), false));
        assert_eq!(
            stream_text(&events, AgentStream::Stdout),
            "a\u{FFFD}b\n",
            "invalid UTF-8 must be replaced, not fail the stream"
        );
    }

    #[test]
    fn cancel_kills_hanging_child_keeps_partial_output_and_marks_cancelled() {
        let temp = TempDir::new("cancel-hang");
        let script = "printf 'partial-before-hang\\n'\nexec sleep 30\n";
        let argv = strings(&["/bin/sh", "-c", script]);
        let session = spawn_ok(&temp.root, &argv, None);

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut events = Vec::new();
        let mut cancelled = false;
        let mut cancel_at: Option<Instant> = None;
        loop {
            match session.try_recv() {
                Ok(event) => {
                    let is_exit = matches!(event, AgentEvent::Exited { .. });
                    events.push(event);
                    if !cancelled
                        && stream_text(&events, AgentStream::Stdout).contains("partial-before-hang")
                    {
                        session.cancel();
                        cancelled = true;
                        cancel_at = Some(Instant::now());
                    }
                    if is_exit {
                        break;
                    }
                }
                Err(TryRecvError::Empty) => {
                    if Instant::now() >= deadline {
                        panic!("timed out waiting for cancel exit; events so far: {events:?}");
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryRecvError::Disconnected) => {
                    panic!("event channel disconnected before Exited; events so far: {events:?}");
                }
            }
        }

        assert!(
            cancelled,
            "premise: partial output should be observed before cancel"
        );
        let cancel_at = cancel_at.expect("cancel timestamp");
        assert!(
            cancel_at.elapsed() < Duration::from_secs(5),
            "cancel must cause exit promptly, took {:?}",
            cancel_at.elapsed()
        );
        let (code, was_cancelled) = exit_of(&events);
        assert!(was_cancelled, "exit event must report cancelled: true");
        assert_ne!(
            code,
            Some(0),
            "cancelled child must not report natural success"
        );
        assert_eq!(
            stream_text(&events, AgentStream::Stdout),
            "partial-before-hang\n",
            "output emitted before cancel must be retained"
        );
    }

    #[test]
    fn cancel_from_another_thread_is_safe() {
        let temp = TempDir::new("cancel-thread");
        let script = "printf 'thread-partial\\n'\nexec sleep 30\n";
        let argv = strings(&["/bin/sh", "-c", script]);
        let session = spawn_ok(&temp.root, &argv, None);

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut events = Vec::new();
        loop {
            match session.try_recv() {
                Ok(event) => {
                    assert!(
                        !matches!(event, AgentEvent::Exited { .. }),
                        "child exited before cancel could be tested: {event:?}"
                    );
                    events.push(event);
                    if stream_text(&events, AgentStream::Stdout).contains("thread-partial") {
                        break;
                    }
                }
                Err(TryRecvError::Empty) => {
                    if Instant::now() >= deadline {
                        panic!("timed out waiting for partial output; events: {events:?}");
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryRecvError::Disconnected) => {
                    panic!("event channel disconnected before Exited; events so far: {events:?}");
                }
            }
        }

        std::thread::scope(|scope| {
            let session_ref = &session;
            scope.spawn(move || session_ref.cancel());
        });

        let mut tail = collect_until_exit(&session, Duration::from_secs(5));
        events.append(&mut tail);
        let (_, was_cancelled) = exit_of(&events);
        assert!(
            was_cancelled,
            "cross-thread cancel must mark the exit cancelled"
        );
        assert!(stream_text(&events, AgentStream::Stdout).contains("thread-partial"));
    }

    #[test]
    fn cancel_after_exit_is_harmless() {
        let temp = TempDir::new("cancel-after-exit");
        let argv = strings(&["/bin/sh", "-c", "printf 'done\\n'"]);
        let session = spawn_ok(&temp.root, &argv, None);
        let events = collect_until_exit(&session, Duration::from_secs(5));
        assert_eq!(exit_of(&events), (Some(0), false));

        session.cancel();
        std::thread::sleep(Duration::from_millis(30));
        match session.try_recv() {
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => {}
            Ok(event) => panic!("cancel after exit must not emit an event, got {event:?}"),
        }
    }

    #[test]
    fn spawn_rejects_empty_argv() {
        let temp = TempDir::new("empty-argv");
        match AgentSession::spawn(&temp.root, &[], None) {
            Ok(_) => panic!("empty argv must return Err rather than spawning"),
            Err(error) => assert!(!error.is_empty(), "error message must not be empty"),
        }
    }

    #[test]
    fn drop_terminates_running_child_and_joins_promptly() {
        let temp = TempDir::new("drop-running");
        let argv = strings(&["/bin/sh", "-c", "printf 'ready\\n'; exec sleep 30"]);
        let session = spawn_ok(&temp.root, &argv, None);

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen_ready = false;
        while !seen_ready {
            match session.try_recv() {
                Ok(AgentEvent::Output { stream, text }) => {
                    if stream == AgentStream::Stdout && text.contains("ready") {
                        seen_ready = true;
                    }
                }
                Ok(AgentEvent::Exited { .. }) => {
                    panic!("child exited before Drop could be tested");
                }
                Err(TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for the child to print ready"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryRecvError::Disconnected) => {
                    panic!("event channel disconnected before Drop could be tested")
                }
            }
        }

        let started = Instant::now();
        drop(session);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "dropping a session with a running child must not block; took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn cancel_promptly_exits_when_descendant_holds_stdout_pipe() {
        let temp = TempDir::new("cancel-descendant-pipe");
        let script = "sleep 2 & echo $! > bg.pid\nprintf 'parent-ready\\n'\nwait\n";
        let argv = strings(&["/bin/sh", "-c", script]);
        let session = spawn_ok(&temp.root, &argv, None);

        let ready_deadline = Instant::now() + Duration::from_secs(5);
        let mut seen_ready = false;
        while !seen_ready {
            match session.try_recv() {
                Ok(AgentEvent::Output { stream, text }) => {
                    if stream == AgentStream::Stdout && text.contains("parent-ready") {
                        seen_ready = true;
                    }
                }
                Ok(AgentEvent::Exited { .. }) => {
                    panic!("parent exited before cancel could be tested");
                }
                Err(TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < ready_deadline,
                        "timed out waiting for parent-ready"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryRecvError::Disconnected) => {
                    panic!("event channel disconnected before cancel could be tested")
                }
            }
        }

        session.cancel();
        let cancel_at = Instant::now();
        let exit_deadline = cancel_at + Duration::from_secs(1);
        let mut exited = false;
        while Instant::now() < exit_deadline {
            match session.try_recv() {
                Ok(AgentEvent::Exited { .. }) => {
                    exited = true;
                    break;
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
                Err(TryRecvError::Disconnected) => break,
            }
        }

        if !exited {
            let waited = cancel_at.elapsed();
            // Reap the background descendant so dropping the session does not block
            // for the rest of its sleep before we can report the failure.
            if let Ok(pid) = fs::read_to_string(temp.root.join("bg.pid")) {
                let _ = Command::new("/bin/sh")
                    .args(["-c", "kill -9 \"$1\"", "sh", pid.trim()])
                    .status();
            }
            let cleanup_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < cleanup_deadline {
                match session.try_recv() {
                    Ok(AgentEvent::Exited { .. }) => break,
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
                    Err(TryRecvError::Disconnected) => break,
                }
            }
            panic!(
                "Exited did not arrive within 1s of cancel (waited {waited:?}); a descendant \
                 still holding the stdout/stderr pipes blocks the monitor from finishing"
            );
        }
        assert!(
            cancel_at.elapsed() < Duration::from_secs(1),
            "cancel must terminate descendants holding the pipes promptly, took {:?}",
            cancel_at.elapsed()
        );
    }

    #[test]
    fn natural_exit_cleans_up_descendant_holding_pipes_without_hanging() {
        let temp = TempDir::new("natural-exit-descendant-pipe");
        let script = "sleep 30 & echo $! > bg.pid\nprintf 'parent-done\\n'\nexit 0\n";
        let argv = strings(&["/bin/sh", "-c", script]);
        let session = spawn_ok(&temp.root, &argv, None);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut events = Vec::new();
        let mut exited = false;
        while Instant::now() < deadline {
            match session.try_recv() {
                Ok(event) => {
                    let is_exit = matches!(event, AgentEvent::Exited { .. });
                    events.push(event);
                    if is_exit {
                        exited = true;
                        break;
                    }
                }
                Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
                Err(TryRecvError::Disconnected) => break,
            }
        }

        if !exited {
            // Reap the background descendant so dropping the session cannot block
            // before we report the failure.
            if let Ok(pid) = fs::read_to_string(temp.root.join("bg.pid")) {
                let _ = Command::new("/bin/sh")
                    .args(["-c", "kill -9 \"$1\"", "sh", pid.trim()])
                    .status();
            }
            let cleanup_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < cleanup_deadline {
                match session.try_recv() {
                    Ok(AgentEvent::Exited { .. }) => break,
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
                    Err(TryRecvError::Disconnected) => break,
                }
            }
            panic!(
                "Exited did not arrive promptly after the direct child exited; a descendant \
                 holding the stdout/stderr pipes blocks monitor completion"
            );
        }

        assert_eq!(exit_of(&events), (Some(0), false));
        assert_eq!(
            stream_text(&events, AgentStream::Stdout),
            "parent-done\n",
            "buffered output must survive natural-exit descendant cleanup"
        );
    }

    #[test]
    fn drop_with_descendant_holding_pipes_is_prompt() {
        let temp = TempDir::new("drop-descendant-pipe");
        let script = "sleep 30 & echo $! > bg.pid\nprintf 'parent-ready\\n'\nwait\n";
        let argv = strings(&["/bin/sh", "-c", script]);
        let session = spawn_ok(&temp.root, &argv, None);

        let ready_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match session.try_recv() {
                Ok(AgentEvent::Output { stream, text })
                    if stream == AgentStream::Stdout && text.contains("parent-ready") =>
                {
                    break;
                }
                Ok(AgentEvent::Exited { .. }) => {
                    panic!("parent exited before Drop could be tested");
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < ready_deadline,
                        "timed out waiting for parent-ready"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryRecvError::Disconnected) => {
                    panic!("event channel disconnected before Drop could be tested")
                }
            }
        }

        let bg_path = temp.root.join("bg.pid");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let watchdog = std::thread::spawn(move || {
            if done_rx.recv_timeout(Duration::from_secs(2)).is_err() {
                if let Ok(pid) = fs::read_to_string(&bg_path) {
                    let _ = Command::new("/bin/sh")
                        .args(["-c", "kill -9 \"$1\"", "sh", pid.trim()])
                        .status();
                }
            }
        });

        let started = Instant::now();
        drop(session);
        let elapsed = started.elapsed();
        let _ = done_tx.send(());
        let _ = watchdog.join();

        assert!(
            elapsed < Duration::from_secs(2),
            "dropping a session with a descendant holding the pipes must be prompt, took {elapsed:?}"
        );
    }

    #[test]
    fn split_incomplete_utf8_sequence_across_pipe_reads_is_decoded() {
        let temp = TempDir::new("split-utf8-pipe");
        let script = "printf '%8191s' '' | tr ' ' x\nprintf '\\360'\nsleep 0.05\nprintf '\\237\\232\\200\\n'\n";
        let argv = strings(&["/bin/sh", "-c", script]);
        let session = spawn_ok(&temp.root, &argv, None);
        let events = collect_until_exit(&session, Duration::from_secs(10));

        assert_eq!(exit_of(&events), (Some(0), false));
        let mut expected = "x".repeat(8191);
        expected.push_str("🚀\n");
        assert_eq!(
            stream_text(&events, AgentStream::Stdout),
            expected,
            "a multi-byte sequence split across pipe reads must not be replaced"
        );
    }

    #[test]
    fn incomplete_utf8_tail_at_eof_is_replaced() {
        let temp = TempDir::new("utf8-eof-tail");
        let argv = strings(&["/bin/sh", "-c", "printf 'tail\\360'"]);
        let session = spawn_ok(&temp.root, &argv, None);
        let events = collect_until_exit(&session, Duration::from_secs(5));

        assert_eq!(exit_of(&events), (Some(0), false));
        assert_eq!(stream_text(&events, AgentStream::Stdout), "tail\u{FFFD}");
    }

    // ---------------------------------------------------------------------------------
    // AgentLog: pure/headless normalization and rolling buffer tests.

    #[test]
    fn agent_log_joins_partial_lines_and_finishes_idempotently() {
        let mut log = AgentLog::new();
        assert_eq!(log.text(), "");
        assert!(!log.is_truncated());

        log.push(AgentStream::Stdout, "hello ");
        log.push(AgentStream::Stdout, "world\nsecond");
        log.push(AgentStream::Stdout, " line");
        log.finish();
        assert_eq!(log.text(), "hello world\nsecond line");
        log.finish();
        assert_eq!(
            log.text(),
            "hello world\nsecond line",
            "finish must be idempotent"
        );
    }

    #[test]
    fn agent_log_marks_stderr_lines() {
        let mut log = AgentLog::new();
        log.push(AgentStream::Stdout, "out one\n");
        log.push(AgentStream::Stderr, "warn one\n");
        log.push(AgentStream::Stderr, "warn ");
        log.push(AgentStream::Stderr, "two\n");
        log.finish();
        assert_eq!(log.text(), "out one\n[stderr] warn one\n[stderr] warn two");

        let mut multiline = AgentLog::new();
        multiline.push(AgentStream::Stderr, "first\nsecond\n");
        multiline.finish();
        assert_eq!(multiline.text(), "[stderr] first\n[stderr] second");
    }

    #[test]
    fn agent_log_strips_ansi_csi_and_osc_sequences() {
        let mut log = AgentLog::new();
        log.push(
            AgentStream::Stdout,
            "plain \x1b[31mred\x1b[0m done\x1b[?25l\x1b[2K\n",
        );
        log.push(
            AgentStream::Stdout,
            "osc \x1b]0;window title\x07kept\x1b]2;other\x1b\\end\n",
        );
        log.finish();

        let text = log.text();
        assert_eq!(text, "plain red done\nosc keptend");
        assert!(
            !text.contains('\x1b'),
            "no raw escape bytes may reach the UI"
        );
        assert!(!text.contains('\x07'), "no BEL bytes may reach the UI");
    }

    #[test]
    fn agent_log_handles_escape_sequences_split_across_chunks() {
        let mut log = AgentLog::new();
        log.push(AgentStream::Stdout, "a \x1b[3");
        log.push(AgentStream::Stdout, "1mred\x1b[0");
        log.push(AgentStream::Stdout, "m!\n");
        log.push(AgentStream::Stdout, "osc\x1b]0;ti");
        log.push(AgentStream::Stdout, "tle\x1b");
        log.push(AgentStream::Stdout, "\\after\n");
        log.finish();

        let text = log.text();
        assert_eq!(text, "a red!\noscafter");
        assert!(!text.contains('\x1b'));
        assert!(!text.contains('\x07'));
    }

    #[test]
    fn agent_log_drops_incomplete_escape_sequence_on_finish() {
        for (chunks, expected) in [
            (vec!["keep\x1b[31"], "keep"),
            (vec!["keep\x1b"], "keep"),
            (vec!["keep\x1b]0;unterminated"], "keep"),
            (vec!["keep\x1b]0;unterminated\x1b"], "keep"),
        ] {
            let mut log = AgentLog::new();
            for chunk in chunks {
                log.push(AgentStream::Stdout, chunk);
            }
            log.finish();
            let text = log.text();
            assert_eq!(text, expected, "incomplete escapes must be dropped cleanly");
            assert!(!text.contains('\x1b'));
        }
    }

    #[test]
    fn agent_log_normalizes_crlf_and_lone_carriage_returns() {
        let mut log = AgentLog::new();
        log.push(AgentStream::Stdout, "one\r\ntwo\rthree\r\n");
        log.finish();
        assert_eq!(log.text(), "one\ntwo\nthree");

        let mut split = AgentLog::new();
        split.push(AgentStream::Stdout, "alpha\r");
        split.push(AgentStream::Stdout, "\nbeta\r");
        split.push(AgentStream::Stdout, "gamma\n");
        split.finish();
        assert_eq!(split.text(), "alpha\nbeta\ngamma");
    }

    #[test]
    fn agent_log_preserves_tabs_and_unicode_and_strips_other_controls() {
        let mut log = AgentLog::new();
        log.push(AgentStream::Stdout, "héllo\t世界 🚀\x00\x07\x08\x7f!\n");
        log.finish();
        let text = log.text();
        assert_eq!(text, "héllo\t世界 🚀!");
        assert!(
            !text
                .chars()
                .any(|ch| (ch as u32) < 0x20 && ch != '\n' && ch != '\t' || ch == '\x7f'),
            "no raw control bytes other than newline/tab may remain: {text:?}"
        );
    }

    #[test]
    fn agent_log_caps_retained_lines_at_documented_constant() {
        assert_eq!(AGENT_LOG_MAX_LINES, 5_000);
        let mut log = AgentLog::new();
        for index in 0..AGENT_LOG_MAX_LINES {
            log.push(AgentStream::Stdout, &format!("line {index}\n"));
        }
        log.finish();

        assert!(!log.is_truncated());
        let text = log.text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), AGENT_LOG_MAX_LINES);
        assert_eq!(lines.first().copied(), Some("line 0"));
        assert_eq!(lines.last().copied(), Some("line 4999"));
    }

    #[test]
    fn agent_log_drops_oldest_lines_over_cap_and_marks_truncated() {
        let mut log = AgentLog::new();
        let total = AGENT_LOG_MAX_LINES + 1;
        for index in 0..total {
            log.push(AgentStream::Stdout, &format!("line {index}\n"));
        }
        log.finish();

        assert!(log.is_truncated());
        let text = log.text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), AGENT_LOG_MAX_LINES);
        assert_eq!(lines.first().copied(), Some("line 1"));
        assert_eq!(lines.last().copied(), Some("line 5000"));
        assert!(
            !lines.contains(&"line 0"),
            "oldest line must be dropped when the rolling cap overflows"
        );
    }
}
