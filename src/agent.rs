//! Pure CLI-agent core: command validation/invocation and prompt construction.
//!
//! This module is deliberately UI-free; it only uses `std` and the model projection.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;

use crate::model::Model;

/// The configured CLI agent command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentConfig {
    pub command: Vec<String>,
}

/// One concrete process invocation: the argv to run and optional stdin text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentInvocation {
    pub argv: Vec<String>,
    pub stdin: Option<String>,
}

impl AgentConfig {
    /// Validate the configured command shape without shell-splitting any element.
    pub fn validate(&self) -> Result<(), String> {
        let Some(executable) = self.command.first() else {
            return Err("agent command must not be empty".into());
        };
        if executable.trim().is_empty() {
            return Err("agent command executable must not be empty or whitespace".into());
        }
        let placeholders = self
            .command
            .iter()
            .filter(|argument| argument.as_str() == "{prompt}")
            .count();
        if placeholders > 1 {
            return Err(format!(
                "agent command must contain at most one {{prompt}} argument, found {placeholders}"
            ));
        }
        Ok(())
    }

    /// Build the argv/stdin for one prompt. Only a whole `{prompt}` argv element is replaced;
    /// otherwise the prompt is delivered unchanged on stdin.
    pub fn invocation(&self, prompt: &str) -> Result<AgentInvocation, String> {
        self.validate()?;
        if let Some(index) = self
            .command
            .iter()
            .position(|argument| argument.as_str() == "{prompt}")
        {
            let mut argv = self.command.clone();
            argv[index] = prompt.to_string();
            Ok(AgentInvocation { argv, stdin: None })
        } else {
            Ok(AgentInvocation {
                argv: self.command.clone(),
                stdin: Some(prompt.to_string()),
            })
        }
    }
}

fn kind_label(kind: deccy::record::Kind) -> &'static str {
    match kind {
        deccy::record::Kind::Decision => "decision",
        deccy::record::Kind::Connector => "connector",
    }
}

/// Build a deterministic prompt for the selected node ids, in model order.
///
/// Claims contribute only their paths and recorded state; claimed file contents are never
/// read. Rationale prose is read from `<root>/.deccy/<pointer>` when available, and a missing
/// or unreadable rationale is reported in place instead of failing the prompt.
pub fn build_prompt(model: &Model, ids: &[String], note: &str) -> Result<String, String> {
    if note.trim().is_empty() {
        return Err("agent note must not be empty".into());
    }
    if ids.is_empty() {
        return Err("agent prompt must select at least one node".into());
    }

    let mut selected: BTreeSet<&str> = BTreeSet::new();
    for id in ids {
        if !model.nodes.contains_key(id) {
            return Err(format!("unknown node id {id}"));
        }
        selected.insert(id.as_str());
    }

    // Selected nodes follow `model.order`, de-duplicated. Any selected id missing from the
    // order is appended in sorted order so it is never silently dropped.
    let mut ordered: Vec<&str> = Vec::new();
    let mut remaining = selected;
    for id in &model.order {
        if remaining.remove(id.as_str()) {
            ordered.push(id.as_str());
        }
    }
    ordered.extend(remaining.into_iter());

    let mut out = String::new();
    let _ = writeln!(
        out,
        "You are helping with a deccy decision store. Use the deccy CLI to inspect and update the store's structural facts; do not invent node facts."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "Note:");
    out.push_str(note);
    out.push('\n');
    let _ = writeln!(out);
    let _ = writeln!(out, "Selected nodes (in store order):");

    for id in ordered {
        let Some(node) = model.nodes.get(id) else {
            continue;
        };
        let _ = writeln!(out);
        let _ = writeln!(out, "## Node {}", node.id);
        let _ = writeln!(out, "- kind: {}", kind_label(node.kind));
        let _ = writeln!(out, "- type: {}", node.kind_type);
        let _ = writeln!(out, "- title: {}", node.title);
        let _ = writeln!(out, "- digest: {}", node.digest);
        let _ = writeln!(
            out,
            "- flags: stale={} unpinned={} dangling={} drift={} missing_claim={} missing_rationale={} orphan={} no_rationale={} in_cycle={} broken={}",
            node.bad.stale,
            node.bad.unpinned,
            node.bad.dangling,
            node.bad.drift,
            node.bad.missing_claim,
            node.bad.missing_rationale,
            node.bad.orphan,
            node.bad.no_rationale,
            node.bad.in_cycle,
            node.bad.broken,
        );

        let _ = writeln!(out, "- claims:");
        if node.claims.is_empty() {
            let _ = writeln!(out, "  - none");
        } else {
            for claim in &node.claims {
                let _ = write!(out, "  - path: {} at: {}", claim.path, claim.at);
                if let Some(drift) = &claim.drift {
                    let _ = write!(out, " drift: {drift}");
                }
                if let Some(missing) = &claim.missing {
                    let _ = write!(out, " missing: {missing}");
                }
                out.push('\n');
            }
        }

        let _ = writeln!(out, "- head pins:");
        if node.head.is_empty() {
            let _ = writeln!(out, "  - none");
        } else {
            for pin in &node.head {
                let _ = write!(out, "  - target: {} at: {}", pin.target, pin.at);
                if pin.stale.is_some() {
                    let _ = write!(out, " stale");
                }
                if pin.unpinned {
                    let _ = write!(out, " unpinned");
                }
                if pin.dangling {
                    let _ = write!(out, " dangling");
                }
                out.push('\n');
            }
        }

        let _ = writeln!(out, "- tail pins:");
        if node.tail.is_empty() {
            let _ = writeln!(out, "  - none");
        } else {
            for pin in &node.tail {
                let _ = write!(out, "  - target: {} at: {}", pin.target, pin.at);
                if pin.stale.is_some() {
                    let _ = write!(out, " stale");
                }
                if pin.unpinned {
                    let _ = write!(out, " unpinned");
                }
                if pin.dangling {
                    let _ = write!(out, " dangling");
                }
                out.push('\n');
            }
        }

        let _ = writeln!(out, "- findings:");
        let mut wrote_finding = false;
        for index in &node.findings {
            if let Some(finding) = model.findings.get(*index) {
                let level = match finding.level {
                    crate::model::Level::Problem => "problem",
                    crate::model::Level::WorkItem => "work-item",
                };
                let _ = writeln!(out, "  - [{}] ({}) {}", finding.code, level, finding.line);
                wrote_finding = true;
            }
        }
        if !wrote_finding {
            let _ = writeln!(out, "  - none");
        }

        match &node.rationale {
            None => {
                let _ = writeln!(out, "- rationale: no rationale (no pointer)");
            }
            Some(pointer) => {
                let _ = writeln!(out, "- rationale: {pointer}");
                let path = model.root.join(".deccy").join(pointer);
                match fs::read_to_string(&path) {
                    Ok(prose) => {
                        let _ = writeln!(out, "- rationale prose:");
                        out.push_str(&prose);
                        if !prose.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    Err(error) => {
                        let _ = writeln!(
                            out,
                            "- rationale error: could not read rationale {}: {error}",
                            pointer
                        );
                    }
                }
            }
        }
    }

    Ok(out)
}

// Stage A gate tests for the pure CLI-agent core. Production items are intentionally absent
// until the green step; these tests pin the API and behavior of the module.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::agent::{build_prompt, AgentConfig, AgentInvocation};
    use crate::model::{Badness, ClaimRow, Counts, Finding, Level, Model, PinRow, VisNode};

    fn id(ch: char) -> String {
        ch.to_string().repeat(32)
    }

    fn decision(id: &str) -> VisNode {
        VisNode {
            id: id.to_string(),
            short: id.chars().take(8).collect(),
            kind: deccy::record::Kind::Decision,
            kind_type: "text".to_string(),
            title: "A decision".to_string(),
            digest: "decision-digest".to_string(),
            rationale: None,
            claims: Vec::new(),
            head: Vec::new(),
            tail: Vec::new(),
            bad: Badness::default(),
            findings: Vec::new(),
        }
    }

    fn connector(id: &str) -> VisNode {
        VisNode {
            kind: deccy::record::Kind::Connector,
            ..decision(id)
        }
    }

    fn model(
        root: PathBuf,
        order: Vec<String>,
        nodes: Vec<VisNode>,
        findings: Vec<Finding>,
    ) -> Model {
        Model {
            root,
            vcs: deccy::vcs::Backend::None,
            nodes: nodes
                .into_iter()
                .map(|node| (node.id.clone(), node))
                .collect(),
            order,
            edges: Vec::new(),
            ghosts: BTreeMap::new(),
            findings,
            counts: Counts::default(),
            conflicts: crate::conflicts::ConflictState::NoVcs,
        }
    }

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    struct TempDir {
        root: PathBuf,
    }

    impl TempDir {
        fn new(test: &str) -> TempDir {
            let unique = format!(
                "deccy-gui-agent-{test}-{}-{}",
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

        fn write(&self, relative: &str, text: &str) {
            let path = self.root.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent directory");
            }
            fs::write(path, text).expect("write fixture file");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn claim(path: &str, at: &str) -> ClaimRow {
        ClaimRow {
            path: path.to_string(),
            at: at.to_string(),
            drift: None,
            missing: None,
        }
    }

    fn pin(target: &str, at: &str) -> PinRow {
        PinRow {
            target: target.to_string(),
            at: at.to_string(),
            stale: None,
            unpinned: at == "current",
            dangling: false,
        }
    }

    // ---------------------------------------------------------------------------------
    // AgentConfig: shape, validation, and argvs.

    #[test]
    fn agent_config_derives_clone_debug_and_equality() {
        let config = AgentConfig {
            command: vec!["agent".into(), "{prompt}".into()],
        };
        let cloned = config.clone();
        assert_eq!(cloned, config);
        assert_ne!(
            cloned,
            AgentConfig {
                command: vec!["agent".into()],
            }
        );
        assert!(format!("{config:?}").contains("AgentConfig"));

        let invocation: AgentInvocation = config
            .invocation("hello")
            .expect("valid config must produce an invocation");
        let cloned: AgentInvocation = invocation.clone();
        assert_eq!(cloned, invocation);
        assert!(format!("{invocation:?}").contains("AgentInvocation"));
    }

    #[test]
    fn agent_config_rejects_empty_command_empty_executable_and_multiple_prompt_tokens() {
        let invalid = [
            vec![],
            vec![String::new()],
            vec!["   ".to_string()],
            vec!["agent".into(), "{prompt}".into(), "{prompt}".into()],
            vec![
                "agent".into(),
                "--prompt".into(),
                "{prompt}".into(),
                "--again".into(),
                "{prompt}".into(),
            ],
        ];
        for command in invalid {
            let config = AgentConfig {
                command: command.clone(),
            };
            let error = match config.validate() {
                Ok(()) => panic!("validate must reject invalid command {command:?}"),
                Err(error) => error,
            };
            assert!(
                !error.is_empty(),
                "validate must explain why {command:?} is invalid"
            );
            let invocation_error = match config.invocation("do the thing") {
                Ok(invocation) => {
                    panic!("invocation must reject invalid command {command:?}, got {invocation:?}")
                }
                Err(error) => error,
            };
            assert!(
                !invocation_error.is_empty(),
                "invocation error for {command:?} must be non-empty"
            );
        }
    }

    #[test]
    fn agent_config_accepts_ordinary_arguments_without_over_validation() {
        let commands = [
            vec!["agent".to_string()],
            vec![
                "/usr/local/bin/my agent".to_string(),
                "--model".to_string(),
                "fast mode".to_string(),
                "--flag".to_string(),
                "value with spaces and \"quotes\"".to_string(),
                "--literal".to_string(),
                "say {prompt} literally".to_string(),
                "--empty".to_string(),
                String::new(),
            ],
            vec!["agent".into(), "{prompt}".into()],
            vec!["agent".into(), "--quiet".into(), "{prompt}".into()],
        ];
        for command in commands {
            let config = AgentConfig {
                command: command.clone(),
            };
            config
                .validate()
                .unwrap_or_else(|error| panic!("command {command:?} must be valid: {error}"));
        }
    }

    #[test]
    fn agent_invocation_without_placeholder_sends_prompt_on_stdin_unchanged() {
        let prompt = "note with spaces \"double\" 'single' $HOME `cmd` ; rm -rf /\nsecond line\n\n  indented";
        let command = vec![
            "deccy-agent".to_string(),
            "--model".to_string(),
            "fast mode".to_string(),
            "--flag".to_string(),
        ];
        let config = AgentConfig {
            command: command.clone(),
        };
        let invocation = config
            .invocation(prompt)
            .expect("stdin-mode config must produce an invocation");
        assert_eq!(
            invocation.argv, command,
            "argv must be the configured command verbatim"
        );
        assert_eq!(
            invocation.stdin.as_deref(),
            Some(prompt),
            "the prompt must be delivered verbatim on stdin"
        );

        // Only an entire `{prompt}` argv element is the placeholder: embedded text stays literal.
        let embedded_command = vec!["agent".to_string(), "say {prompt} literally".to_string()];
        let embedded = AgentConfig {
            command: embedded_command.clone(),
        };
        embedded
            .validate()
            .expect("embedded placeholder text is an ordinary argument");
        let invocation = embedded.invocation(prompt).expect("stdin-mode invocation");
        assert_eq!(invocation.argv, embedded_command);
        assert_eq!(invocation.stdin.as_deref(), Some(prompt));
    }

    #[test]
    fn agent_invocation_with_placeholder_substitutes_one_argv_element_and_no_stdin() {
        let prompt =
            "first line\nsecond \"quoted\" line; $TOKEN `echo` $(nope) & | > < *\n trailing  ";
        let config = AgentConfig {
            command: vec![
                "agent".to_string(),
                "--quiet".to_string(),
                "{prompt}".to_string(),
                "--json".to_string(),
            ],
        };
        config
            .validate()
            .expect("single placeholder config is valid");
        let invocation = config
            .invocation(prompt)
            .expect("placeholder config must produce an invocation");
        assert_eq!(
            invocation.argv,
            vec![
                "agent".to_string(),
                "--quiet".to_string(),
                prompt.to_string(),
                "--json".to_string(),
            ],
            "only the `{{prompt}}` token is replaced, as one argv element"
        );
        assert_eq!(
            invocation.stdin, None,
            "the prompt is passed as an argument, not duplicated on stdin"
        );
    }

    // ---------------------------------------------------------------------------------
    // Prompt building.

    #[test]
    fn prompt_rejects_empty_note_empty_ids_and_unknown_ids() {
        let temp = TempDir::new("rejections");
        let a = id('a');
        let z = id('z');
        let model = model(
            temp.root.clone(),
            vec![a.clone()],
            vec![decision(&a)],
            Vec::new(),
        );

        for note in ["", "   ", " \n\t "] {
            let result = build_prompt(&model, &[a.clone()], note);
            assert!(
                result.is_err(),
                "note {note:?} must be rejected, got {result:?}"
            );
            assert!(!result.unwrap_err().is_empty());
        }

        let result = build_prompt(&model, &[], "Do something useful");
        assert!(
            result.is_err(),
            "an empty id list must be rejected, got {result:?}"
        );
        assert!(!result.unwrap_err().is_empty());

        let result = build_prompt(&model, &[a.clone(), z.clone()], "Do something useful");
        let error = match result {
            Ok(prompt) => panic!("unknown id must be rejected, got prompt {prompt:?}"),
            Err(error) => error,
        };
        assert!(
            error.contains(&z),
            "the unknown-id error must name the missing id {z:?}, got {error:?}"
        );
    }

    #[test]
    fn prompt_contains_preamble_note_node_facts_rationale_findings_and_not_claim_file_contents() {
        let temp = TempDir::new("facts");
        temp.write(
            ".deccy/rationale/a.md",
            "Rationale prose sentinel:\nBecause Alpha must precede Beta.",
        );
        // Claimed files exist, but their contents are deliberately not returned by the model.
        temp.write("src/claimed_file.rs", "CLAIMED FILE CONTENT SECRET alpha");
        temp.write("docs/claimed_doc.md", "CLAIMED FILE CONTENT SECRET beta");

        let a = id('a');
        let b = id('b');
        let unselected = id('c');
        let head_target = id('d');
        let tail_target = id('e');

        let mut alpha = decision(&a);
        alpha.kind_type = "architecture-note".to_string();
        alpha.title = "Title Alpha Sentinel".to_string();
        alpha.digest = "digest-alpha-sentinel".to_string();
        alpha.rationale = Some("rationale/a.md".to_string());
        alpha.claims = vec![claim("src/claimed_file.rs", "at-alpha")];
        alpha.findings = vec![0];

        let mut beta = connector(&b);
        beta.kind_type = "dependency-link".to_string();
        beta.title = "Title Beta Connector".to_string();
        beta.digest = "digest-beta-sentinel".to_string();
        beta.rationale = None;
        beta.claims = vec![claim("docs/claimed_doc.md", "at-beta")];
        beta.head = vec![pin(&head_target, "current")];
        beta.tail = vec![pin(&tail_target, "at-tail")];
        beta.bad = Badness {
            drift: 3,
            orphan: true,
            ..Badness::default()
        };

        let mut gamma = decision(&unselected);
        gamma.title = "Unselected Gamma Sentinel".to_string();
        gamma.digest = "digest-gamma-sentinel".to_string();

        let findings = vec![
            Finding {
                code: "stale".to_string(),
                line: "problem-alpha: stale pin on Alpha".to_string(),
                level: Level::Problem,
                node: Some(a.clone()),
            },
            Finding {
                code: "orphan".to_string(),
                line: "unselected-gamma-finding-line".to_string(),
                level: Level::WorkItem,
                node: Some(unselected.clone()),
            },
        ];

        let model = model(
            temp.root.clone(),
            vec![a.clone(), b.clone(), unselected.clone()],
            vec![alpha, beta, gamma],
            findings,
        );

        let note = "Please link Alpha to Beta.\nKeep \"quotes\", $VARS and `backticks` unchanged.";
        let prompt = build_prompt(&model, &[a.clone(), b.clone()], note)
            .expect("selected nodes and note must build a prompt");

        let lower = prompt.to_lowercase();
        for needle in ["deccy", "store", "cli", "structural"] {
            assert!(
                lower.contains(needle),
                "preamble must mention {needle:?}: {prompt:?}"
            );
        }
        assert!(
            prompt.contains(note),
            "the user's note must appear verbatim in the prompt: {prompt:?}"
        );

        for needle in [
            a.as_str(),
            b.as_str(),
            "architecture-note",
            "dependency-link",
            "Title Alpha Sentinel",
            "Title Beta Connector",
            "digest-alpha-sentinel",
            "digest-beta-sentinel",
            "src/claimed_file.rs",
            "docs/claimed_doc.md",
            head_target.as_str(),
            tail_target.as_str(),
            "problem-alpha: stale pin on Alpha",
            "rationale/a.md",
            "Rationale prose sentinel:\nBecause Alpha must precede Beta.",
        ] {
            assert!(
                prompt.contains(needle),
                "prompt must contain {needle:?}: {prompt:?}"
            );
        }
        for word in ["decision", "connector", "head", "tail", "drift", "orphan"] {
            assert!(
                lower.contains(word),
                "prompt must surface {word:?} for the selected nodes: {prompt:?}"
            );
        }
        assert!(
            !prompt.contains("CLAIMED FILE CONTENT SECRET"),
            "claims must list paths, never file contents: {prompt:?}"
        );
        assert!(
            !prompt.contains(&unselected)
                && !prompt.contains("Unselected Gamma Sentinel")
                && !prompt.contains("unselected-gamma-finding-line"),
            "unselected nodes and their findings must not appear: {prompt:?}"
        );
    }

    #[test]
    fn prompt_is_deterministic_deduplicates_and_uses_model_order() {
        let temp = TempDir::new("order");
        let a = id('a');
        let b = id('b');
        let c = id('c');

        let mut node_a = decision(&a);
        node_a.title = "Node A".to_string();
        node_a.digest = "digest-a".to_string();
        let mut node_b = decision(&b);
        node_b.title = "Node B".to_string();
        node_b.digest = "digest-b".to_string();
        let mut node_c = decision(&c);
        node_c.title = "Node C".to_string();
        node_c.digest = "digest-c".to_string();

        let model = model(
            temp.root.clone(),
            vec![c.clone(), a.clone(), b.clone()],
            vec![node_a, node_b, node_c],
            Vec::new(),
        );

        let note = "Order and de-duplicate these nodes.";
        let first = build_prompt(&model, &[b.clone(), c.clone(), b.clone(), a.clone()], note)
            .expect("prompt");
        let second = build_prompt(&model, &[b.clone(), c.clone(), b.clone(), a.clone()], note)
            .expect("prompt");
        let reordered =
            build_prompt(&model, &[a.clone(), c.clone(), b.clone()], note).expect("prompt");

        assert_eq!(
            first, second,
            "same inputs must produce the exact same prompt"
        );
        assert_eq!(
            first, reordered,
            "input id order and duplicates must not change the prompt"
        );
        assert_eq!(
            first.matches(&b).count(),
            1,
            "a repeated id must appear once as a selected node: {first:?}"
        );

        let c_at = first.find(&c).expect("node c in prompt");
        let a_at = first.find(&a).expect("node a in prompt");
        let b_at = first.find(&b).expect("node b in prompt");
        assert!(
            c_at < a_at && a_at < b_at,
            "selected nodes must follow model.order (c, a, b): c={c_at} a={a_at} b={b_at}"
        );
    }

    #[test]
    fn agent_invocation_keeps_every_argv_element_verbatim_including_empty_and_metacharacters() {
        let command = vec![
            "/path with spaces/agent\"quoted\"".to_string(),
            "--empty".to_string(),
            String::new(),
            "say {prompt} literally".to_string(),
            "$HOME; $(nope) | > < *".to_string(),
        ];
        let config = AgentConfig {
            command: command.clone(),
        };
        config
            .validate()
            .expect("ordinary arguments must be accepted without shell parsing");
        let prompt = "line one\nline two";
        let invocation = config.invocation(prompt).expect("stdin-mode invocation");
        assert_eq!(
            invocation.argv, command,
            "argv must be handed over element-for-element with no shell re-splitting"
        );
        assert_eq!(invocation.stdin.as_deref(), Some(prompt));

        let placeholder_command = vec![
            "agent".to_string(),
            String::new(),
            "{prompt}".to_string(),
            "$UNEXPANDED".to_string(),
        ];
        let config = AgentConfig {
            command: placeholder_command,
        };
        let invocation = config.invocation(prompt).expect("placeholder invocation");
        assert_eq!(
            invocation.argv,
            vec![
                "agent".to_string(),
                String::new(),
                prompt.to_string(),
                "$UNEXPANDED".to_string(),
            ],
            "only the exact placeholder is replaced; neighbouring elements stay verbatim"
        );
        assert_eq!(invocation.stdin, None);
    }

    #[test]
    fn prompt_includes_selected_nodes_missing_from_model_order_deterministically() {
        let temp = TempDir::new("missing-order");
        let a = id('a');
        let b = id('b');
        let c = id('c');

        let mut node_a = decision(&a);
        node_a.title = "Order A".to_string();
        node_a.digest = "digest-order-a".to_string();
        let mut node_b = decision(&b);
        node_b.title = "Order B".to_string();
        node_b.digest = "digest-order-b".to_string();
        let mut node_c = decision(&c);
        node_c.title = "Order C".to_string();
        node_c.digest = "digest-order-c".to_string();

        // `a` and `b` are selected but deliberately absent from `model.order`; `c` is in
        // the order but not selected.
        let model = model(
            temp.root.clone(),
            vec![c.clone()],
            vec![node_a, node_b, node_c],
            Vec::new(),
        );

        let note = "Nodes without an order entry must still be sent.";
        let first = build_prompt(&model, &[b.clone(), a.clone(), b.clone()], note).expect("prompt");
        let second = build_prompt(&model, &[a.clone(), b.clone()], note).expect("prompt");
        assert_eq!(
            first, second,
            "missing-from-order ids must be deterministic and independent of input order/duplicates"
        );
        assert_eq!(
            first.matches(&format!("## Node {a}")).count(),
            1,
            "a selected id missing from model.order must appear exactly once: {first:?}"
        );
        assert_eq!(
            first.matches(&format!("## Node {b}")).count(),
            1,
            "a selected id missing from model.order must appear exactly once: {first:?}"
        );
        assert!(
            !first.contains(&format!("## Node {c}")),
            "an unselected node must not appear even if it is the only ordered node: {first:?}"
        );
    }

    #[test]
    fn prompt_reports_non_utf8_rationale_as_unreadable_and_keeps_node_facts() {
        let temp = TempDir::new("rationale-invalid-utf8");
        let a = id('a');

        let mut node = decision(&a);
        node.title = "Binary Rationale Node".to_string();
        node.digest = "digest-binary-rationale".to_string();
        node.rationale = Some("rationale/binary.md".to_string());

        fs::create_dir_all(temp.root.join(".deccy/rationale")).expect("create rationale dir");
        fs::write(
            temp.root.join(".deccy/rationale/binary.md"),
            [0xff, 0xfe, 0x00, 0x80],
        )
        .expect("write non-UTF-8 rationale bytes");

        let model = model(temp.root.clone(), vec![a.clone()], vec![node], Vec::new());
        let prompt = build_prompt(&model, &[a.clone()], "Inspect the binary rationale")
            .expect("an unreadable rationale must not fail the whole prompt");
        let lower = prompt.to_lowercase();

        assert!(
            prompt.contains("rationale/binary.md"),
            "the pointer must still be shown: {prompt:?}"
        );
        assert!(
            prompt.contains("Binary Rationale Node") && prompt.contains("digest-binary-rationale"),
            "the node facts must still be present: {prompt:?}"
        );
        assert!(
            [
                "could not",
                "unreadable",
                "failed",
                "error",
                "ambiguous",
                "not found"
            ]
            .iter()
            .any(|phrase| lower.contains(phrase)),
            "a non-UTF-8 rationale must be reported explicitly as unreadable: {prompt:?}"
        );
    }

    #[test]
    fn prompt_surfaces_finding_codes_levels_and_pin_states_for_selected_nodes() {
        let temp = TempDir::new("finding-pins");
        let a = id('a');
        let b = id('b');
        let target = id('d');

        let mut alpha = decision(&a);
        alpha.title = "Finding Alpha".to_string();
        alpha.digest = "digest-finding-alpha".to_string();
        alpha.findings = vec![0, 1];

        let mut beta = connector(&b);
        beta.title = "Pinned Beta".to_string();
        beta.digest = "digest-pinned-beta".to_string();
        beta.head = vec![PinRow {
            target: target.clone(),
            at: "current".to_string(),
            stale: Some(("expected-digest".to_string(), "actual-digest".to_string())),
            unpinned: true,
            dangling: true,
        }];

        let findings = vec![
            Finding {
                code: "missing-claim".to_string(),
                line: "claimed file vanished from disk".to_string(),
                level: Level::Problem,
                node: Some(a.clone()),
            },
            Finding {
                code: "stale".to_string(),
                line: "digest differs from the recorded blob".to_string(),
                level: Level::WorkItem,
                node: Some(a.clone()),
            },
        ];

        let model = model(
            temp.root.clone(),
            vec![a.clone(), b.clone()],
            vec![alpha, beta],
            findings,
        );
        let prompt = build_prompt(&model, &[a.clone(), b.clone()], "Inspect findings and pins")
            .expect("prompt");
        let lower = prompt.to_lowercase();

        for needle in [
            "missing-claim",
            "claimed file vanished from disk",
            "stale",
            "digest differs from the recorded blob",
            target.as_str(),
            "unpinned",
            "dangling",
        ] {
            assert!(
                prompt.contains(needle),
                "prompt must surface {needle:?}: {prompt:?}"
            );
        }
        assert!(
            lower.contains("problem") && lower.contains("work-item"),
            "both finding levels must be distinguished: {prompt:?}"
        );
    }

    #[test]
    fn prompt_marks_missing_rationale_and_reports_unreadable_rationale() {
        let temp = TempDir::new("rationale-issues");
        let a = id('a');
        let b = id('b');

        let mut no_pointer = decision(&a);
        no_pointer.title = "No Pointer Node".to_string();
        no_pointer.digest = "digest-no-pointer".to_string();
        no_pointer.rationale = None;

        let mut gone_pointer = decision(&b);
        gone_pointer.title = "Gone Pointer Node".to_string();
        gone_pointer.digest = "digest-gone-pointer".to_string();
        gone_pointer.rationale = Some("rationale/gone-away.md".to_string());

        let model = model(
            temp.root.clone(),
            vec![a.clone(), b.clone()],
            vec![no_pointer, gone_pointer],
            Vec::new(),
        );

        let prompt = build_prompt(
            &model,
            &[a.clone(), b.clone()],
            "Inspect the rationale state",
        )
        .expect("prompt builder must not fail for unreadable rationale");
        let lower = prompt.to_lowercase();

        assert!(prompt.contains(&a) && prompt.contains(&b));
        assert!(
            prompt.contains("No Pointer Node") && prompt.contains("digest-no-pointer"),
            "a node without a rationale pointer must still list its facts: {prompt:?}"
        );
        assert!(
            lower.contains("no rationale"),
            "a missing rationale pointer must be stated explicitly: {prompt:?}"
        );
        assert!(
            prompt.contains("rationale/gone-away.md"),
            "an unreadable rationale must still show its pointer: {prompt:?}"
        );
        assert!(
            prompt.contains("Gone Pointer Node") && prompt.contains("digest-gone-pointer"),
            "a node with an unreadable rationale must not be silently omitted: {prompt:?}"
        );
        assert!(
            [
                "could not",
                "cannot",
                "unable",
                "unreadable",
                "failed",
                "error",
                "not found",
                "no such file",
            ]
            .iter()
            .any(|phrase| lower.contains(phrase)),
            "an unreadable rationale must report the read error: {prompt:?}"
        );
    }
}
