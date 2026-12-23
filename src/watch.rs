//! Store watcher and pure reload-coalescing contracts. The notify handle is held by the
//! view; this module itself has no UI types.

use std::path::{Component, Path};
use std::sync::mpsc::Sender;
use std::time::Duration;

use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

/// True only for paths under `.deccy/nodes` or `.deccy/rationale` (any depth).
pub fn is_relevant_path(path: &Path) -> bool {
    let names = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>();
    names
        .windows(2)
        .any(|pair| pair[0] == ".deccy" && (pair[1] == "nodes" || pair[1] == "rationale"))
}

/// The debounce interval PLAN §8 specifies.
pub fn debounce_interval() -> Duration {
    Duration::from_millis(150)
}

/// A live notify watcher. Dropping it stops events, so `AppView` owns it.
pub struct Watcher {
    // Kept alive so notify does not stop delivering events.
    #[allow(dead_code)]
    inner: RecommendedWatcher,
}

/// Watch the store's nodes (required) and rationale (best effort). Relevant events are forwarded
/// as unit notifications on `tx`; the view coalesces them with `debounce_interval`.
#[allow(dead_code)] // convenience wrapper kept for tests; the app uses `spawn_with`.
pub fn spawn(root: &Path, tx: Sender<()>) -> Result<Watcher, notify::Error> {
    spawn_with(root, move || {
        let _ = tx.send(());
    })
}

/// Like [`spawn`], but runs `on_event` for every relevant store change. The
/// callback owns delivery (for example sending on a channel *and* waking the
/// UI); the watcher itself stays unaware of the app's plumbing.
pub fn spawn_with<F>(root: &Path, on_event: F) -> Result<Watcher, notify::Error>
where
    F: Fn() + Send + 'static,
{
    let mut inner = RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else {
                return;
            };
            let relevant_kind = matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
            );
            if relevant_kind && event.paths.iter().any(|path| is_relevant_path(path)) {
                on_event();
            }
        },
        Config::default(),
    )?;
    inner.watch(&root.join(".deccy").join("nodes"), RecursiveMode::Recursive)?;
    let _ = inner.watch(
        &root.join(".deccy").join("rationale"),
        RecursiveMode::Recursive,
    );
    Ok(Watcher { inner })
}

/// Coalescing state for reloads: one load in flight, at most one queued follow-up.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReloadState {
    pub reloading: bool,
    pub again: bool,
}

impl ReloadState {
    /// A load was requested. If one is in flight, remember `again` and return false (coalesce);
    /// otherwise mark reloading and return true (start one now).
    pub fn request(&mut self) -> bool {
        if self.reloading {
            self.again = true;
            false
        } else {
            self.reloading = true;
            true
        }
    }

    /// The in-flight load finished. Clear `reloading`; return true when `again` was set (start
    /// another) and clear `again`.
    pub fn finished(&mut self) -> bool {
        self.reloading = false;
        let again = self.again;
        self.again = false;
        again
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::{debounce_interval, is_relevant_path, spawn, ReloadState};

    #[test]
    fn relevant_paths_include_nodes_and_rationale_at_any_depth() {
        let relevant = [
            ".deccy/nodes/abc.json",
            ".deccy/nodes/a/b/c.json",
            ".deccy/rationale/a/b.md",
            ".deccy/nodes",
            "/store/.deccy/nodes/abc.json",
        ];
        for path in relevant {
            assert!(
                is_relevant_path(Path::new(path)),
                "expected watcher event for {path} to be relevant"
            );
        }
    }

    #[test]
    fn irrelevant_paths_exclude_format_target_and_bare_nodes() {
        let irrelevant = [
            ".deccy/format/format.json",
            "nodes/x.json",
            "target/debug/deccy-gui",
            "/store/target/debug/deccy-gui",
            ".deccy/nodes-old/x.json",
        ];
        for path in irrelevant {
            assert!(
                !is_relevant_path(Path::new(path)),
                "expected watcher event for {path} to be ignored"
            );
        }
    }

    #[test]
    fn debounce_interval_is_one_hundred_fifty_milliseconds() {
        assert_eq!(debounce_interval(), Duration::from_millis(150));
    }

    #[test]
    fn initial_request_starts_and_finished_clears() {
        let mut state = ReloadState::default();
        assert!(!state.reloading && !state.again, "default state is idle");
        assert!(state.request(), "first request starts a load");
        assert!(state.reloading, "load is in flight");
        assert!(!state.again, "no queued follow-up yet");
        assert!(!state.finished(), "no follow-up after one request");
        assert!(
            !state.reloading && !state.again,
            "finished clears the state"
        );
        assert!(state.request(), "a later request starts another load");
    }

    #[test]
    fn request_while_reloading_sets_again_and_finished_restarts_once() {
        let mut state = ReloadState::default();
        assert!(state.request());
        assert!(!state.request(), "a request during a load coalesces");
        assert!(
            state.reloading && state.again,
            "the follow-up is remembered"
        );
        assert!(state.finished(), "finishing reports the queued follow-up");
        assert!(!state.reloading, "finished clears the in-flight flag");
        assert!(!state.again, "finished clears the queued flag");
        assert!(state.request(), "the caller's follow-up load starts");
        assert!(!state.finished(), "no third load was requested");
    }

    #[test]
    fn burst_coalesces_to_one_follow_up() {
        let mut state = ReloadState::default();
        assert!(state.request(), "first request starts a load");
        assert!(!state.request(), "second request coalesces");
        assert!(!state.request(), "third request coalesces too");
        assert!(state.finished(), "exactly one follow-up after the burst");
        assert!(state.request(), "the single follow-up load starts");
        assert!(!state.finished(), "no extra follow-up after that");
    }

    #[test]
    fn finished_on_idle_is_false() {
        let mut state = ReloadState::default();
        assert!(!state.finished(), "idle finish does not request a load");
        assert!(!state.finished(), "repeated idle finish is still false");
        assert!(!state.reloading && !state.again, "idle state stays idle");
    }

    static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

    /// Drain until the channel stays quiet for `quiet`, or give up after `limit`.
    fn drain_until_quiet(
        rx: &std::sync::mpsc::Receiver<()>,
        quiet: Duration,
        limit: Duration,
    ) -> bool {
        let started = Instant::now();
        while started.elapsed() < limit {
            match rx.recv_timeout(quiet) {
                Ok(()) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return true,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
            }
        }
        false
    }

    /// A real notify watcher must deliver node writes and ignore format writes.
    #[test]
    fn notify_watcher_delivers_node_writes_and_ignores_format_writes() {
        let root = std::env::temp_dir().join(format!(
            "deccy-gui-watch-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let nodes = root.join(".deccy/nodes");
        let format = root.join(".deccy/format");
        std::fs::create_dir_all(&nodes).expect("create nodes dir");
        std::fs::create_dir_all(&format).expect("create format dir");

        let (tx, rx) = std::sync::mpsc::channel();
        let Ok(_watcher) = spawn(&root, tx) else {
            eprintln!(
                "SKIP: platform watcher could not be started for {}",
                root.display()
            );
            let _ = std::fs::remove_dir_all(&root);
            return;
        };
        // FSEvents can replay stale create events for the watched directory on startup; wait
        // for a quiet channel before generating the event under test.
        assert!(
            drain_until_quiet(&rx, Duration::from_millis(300), Duration::from_secs(3)),
            "watcher should settle before the node write"
        );
        std::fs::write(nodes.join("abc.json"), b"{}").expect("write node record");
        rx.recv_timeout(Duration::from_secs(3))
            .expect("watcher should deliver a create event for .deccy/nodes/*.json");

        // Coalescing happens in the view, so one write can produce several notifications.
        assert!(
            drain_until_quiet(&rx, Duration::from_millis(300), Duration::from_secs(3)),
            "node write notifications should settle before the format write"
        );
        std::fs::write(format.join("format.json"), b"{}").expect("write format record");
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(300) {
            assert!(
                rx.recv_timeout(Duration::from_millis(30)).is_err(),
                "watcher must not report .deccy/format writes"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
