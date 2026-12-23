#![allow(dead_code)]
//! Shared std-only integration-test fixtures and tree/layout helpers.
//!
//! The fixture builders write `.deccy` record JSON directly (computing BLAKE3
//! claim/node digests in-process) so the integration tests need no extra
//! crates and no external `deccy` binary to construct fixture stores. Both
//! fixture families clean up their temp directory on drop.
//!
//! Integration tests include this file with `mod common;` and use the public
//! `SyntheticStore`, `GitFixture`, `TempDir`, tree/layout helpers and
//! `run_gui`/`gui_tree` drivers.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

// ---------------------------------------------------------------------------
// Temp dir + process helpers
// ---------------------------------------------------------------------------

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A unique scratch directory removed when it is dropped (also on panic).
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let safe: String = label
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
            .collect();
        let path = std::env::temp_dir().join(format!(
            "deccy-gui-test-{}-{}-{}",
            std::process::id(),
            safe,
            n
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch directory");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Run the compiled `deccy-gui` binary with `args`.
pub fn run_gui(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_deccy-gui"))
        .args(args)
        .output()
        .expect("run deccy-gui binary")
}

/// Run `deccy-gui --tree <scratch/name> [extra...] --size <size> <store>` and
/// return the element-tree JSON text.
pub fn gui_tree(
    scratch: &TempDir,
    name: &str,
    store: &Path,
    size: &str,
    extra: &[&str],
) -> String {
    let tree = scratch.file(name);
    let tree_str = tree.to_str().expect("utf-8 tree path");
    let store_str = store.to_str().expect("utf-8 store path");
    let mut argv: Vec<&str> = vec!["--tree", tree_str];
    argv.extend_from_slice(extra);
    argv.extend_from_slice(&["--size", size, store_str]);
    let out = run_gui(&argv);
    assert!(
        out.status.success(),
        "deccy-gui --tree exited with {:?}\nargs: {argv:?}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(&tree).expect("read the written element tree");
    assert!(
        text.contains("\"elements\""),
        "element tree has no elements array: {}",
        &text[..text.len().min(500)]
    );
    text
}

/// Write a `--script` JSON file in `scratch` and return its path.
pub fn write_script(scratch: &TempDir, name: &str, script: &str) -> PathBuf {
    let path = scratch.file(name);
    fs::write(&path, script).expect("write input script");
    path
}

// ---------------------------------------------------------------------------
// BLAKE3 (std-only) + deccy canonical hashing
// ---------------------------------------------------------------------------

const BLAKE3_IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB,
    0x5BE0CD19,
];
const BLAKE3_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
const CHUNK_START: u32 = 1;
const CHUNK_END: u32 = 2;
const PARENT: u32 = 4;
const ROOT: u32 = 8;
const BLAKE3_CHUNK_LEN: usize = 1024;

const DOMAIN_BLOB: &[u8] = b"deccy-blob\n";
const DOMAIN_NODE: &[u8] = b"deccy-node\n";

fn blake3_g(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(mx);
    state[d] = (state[d] ^ state[a]).rotate_right(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(12);
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(my);
    state[d] = (state[d] ^ state[a]).rotate_right(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(7);
}

fn blake3_round(state: &mut [u32; 16], m: &[u32; 16]) {
    blake3_g(state, 0, 4, 8, 12, m[0], m[1]);
    blake3_g(state, 1, 5, 9, 13, m[2], m[3]);
    blake3_g(state, 2, 6, 10, 14, m[4], m[5]);
    blake3_g(state, 3, 7, 11, 15, m[6], m[7]);
    blake3_g(state, 0, 5, 10, 15, m[8], m[9]);
    blake3_g(state, 1, 6, 11, 12, m[10], m[11]);
    blake3_g(state, 2, 7, 8, 13, m[12], m[13]);
    blake3_g(state, 3, 4, 9, 14, m[14], m[15]);
}

fn blake3_permute(m: &[u32; 16]) -> [u32; 16] {
    let mut out = [0u32; 16];
    for i in 0..16 {
        out[i] = m[BLAKE3_PERMUTATION[i]];
    }
    out
}

fn blake3_compress(
    cv: &[u32; 8],
    block: &[u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let mut state = [
        cv[0], cv[1], cv[2], cv[3], cv[4], cv[5], cv[6], cv[7], BLAKE3_IV[0], BLAKE3_IV[1],
        BLAKE3_IV[2], BLAKE3_IV[3], counter as u32, (counter >> 32) as u32, block_len, flags,
    ];
    let mut m = *block;
    for round in 0..7 {
        blake3_round(&mut state, &m);
        if round < 6 {
            m = blake3_permute(&m);
        }
    }
    for i in 0..8 {
        state[i] ^= state[i + 8];
        state[i + 8] ^= cv[i];
    }
    state
}

fn blake3_words(block: &[u8]) -> [u32; 16] {
    let mut padded = [0u8; 64];
    padded[..block.len()].copy_from_slice(block);
    let mut words = [0u32; 16];
    for i in 0..16 {
        words[i] = u32::from_le_bytes([
            padded[i * 4],
            padded[i * 4 + 1],
            padded[i * 4 + 2],
            padded[i * 4 + 3],
        ]);
    }
    words
}

struct Blake3Output {
    input_cv: [u32; 8],
    block_words: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl Blake3Output {
    fn chaining_value(&self) -> [u32; 8] {
        let out = blake3_compress(
            &self.input_cv,
            &self.block_words,
            self.counter,
            self.block_len,
            self.flags,
        );
        [out[0], out[1], out[2], out[3], out[4], out[5], out[6], out[7]]
    }

    fn root_bytes(&self) -> [u8; 32] {
        let out = blake3_compress(
            &self.input_cv,
            &self.block_words,
            self.counter,
            self.block_len,
            self.flags | ROOT,
        );
        let mut bytes = [0u8; 32];
        for i in 0..8 {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&out[i].to_le_bytes());
        }
        bytes
    }
}

fn blake3_chunk_output(chunk: &[u8], counter: u64) -> Blake3Output {
    let blocks: Vec<&[u8]> = if chunk.is_empty() {
        vec![&chunk[..]]
    } else {
        chunk.chunks(64).collect()
    };
    let count = blocks.len();
    let mut cv = BLAKE3_IV;
    for (i, block_bytes) in blocks.iter().enumerate() {
        let mut flags = 0;
        if i == 0 {
            flags |= CHUNK_START;
        }
        if i + 1 == count {
            flags |= CHUNK_END;
        }
        let block = blake3_words(block_bytes);
        if i + 1 == count {
            return Blake3Output {
                input_cv: cv,
                block_words: block,
                counter,
                block_len: block_bytes.len() as u32,
                flags,
            };
        }
        let out = blake3_compress(&cv, &block, counter, block_bytes.len() as u32, flags);
        cv = [out[0], out[1], out[2], out[3], out[4], out[5], out[6], out[7]];
    }
    unreachable!("chunk has at least one block")
}

fn blake3_parent_output(left: &[u32; 8], right: &[u32; 8]) -> Blake3Output {
    let mut block_words = [0u32; 16];
    block_words[..8].copy_from_slice(left);
    block_words[8..].copy_from_slice(right);
    Blake3Output {
        input_cv: BLAKE3_IV,
        block_words,
        counter: 0,
        block_len: 64,
        flags: PARENT,
    }
}

struct Blake3 {
    stack: Vec<[u32; 8]>,
    counter: u64,
    buf: Vec<u8>,
}

impl Blake3 {
    fn new() -> Self {
        Self {
            stack: Vec::new(),
            counter: 0,
            buf: Vec::new(),
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.buf.len() == BLAKE3_CHUNK_LEN {
                let cv = blake3_chunk_output(&self.buf, self.counter).chaining_value();
                let total = self.counter + 1;
                self.push_cv(cv, total);
                self.counter = total;
                self.buf.clear();
            }
            let want = BLAKE3_CHUNK_LEN - self.buf.len();
            let take = want.min(input.len());
            self.buf.extend_from_slice(&input[..take]);
            input = &input[take..];
        }
    }

    fn push_cv(&mut self, mut cv: [u32; 8], mut total: u64) {
        while total & 1 == 0 {
            let left = self.stack.pop().expect("blake3 cv stack has a sibling");
            cv = blake3_parent_output(&left, &cv).chaining_value();
            total >>= 1;
        }
        self.stack.push(cv);
    }

    fn finalize(&self) -> [u8; 32] {
        let mut output = blake3_chunk_output(&self.buf, self.counter);
        let mut stack = self.stack.clone();
        while let Some(left) = stack.pop() {
            output = blake3_parent_output(&left, &output.chaining_value());
        }
        output.root_bytes()
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Raw BLAKE3-256 over `bytes`, lowercase hex.
pub fn blake3_hex(bytes: &[u8]) -> String {
    let mut hasher = Blake3::new();
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

/// `BLAKE3("deccy-blob\n" || bytes)`, the digest of claimed file bytes.
pub fn blob_digest_hex(bytes: &[u8]) -> String {
    let mut hasher = Blake3::new();
    hasher.update(DOMAIN_BLOB);
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

/// `BLAKE3("deccy-node\n" || u64_le(len) || canonical || rationale)`.
pub fn node_digest_hex(canonical_record: &str, rationale: &[u8]) -> String {
    let mut hasher = Blake3::new();
    hasher.update(DOMAIN_NODE);
    hasher.update(&(canonical_record.len() as u64).to_le_bytes());
    hasher.update(canonical_record.as_bytes());
    hasher.update(rationale);
    hex_lower(&hasher.finalize())
}

// ---------------------------------------------------------------------------
// Direct `.deccy` record writer
// ---------------------------------------------------------------------------

fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            other => out.push(other),
        }
    }
    out.push('"');
}

fn canonical_claims(claims: &BTreeMap<String, String>, out: &mut String) {
    out.push('{');
    for (index, (path, hash)) in claims.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_json_string(path, out);
        out.push(':');
        write_json_string(hash, out);
    }
    out.push('}');
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinSpec {
    pub id: String,
    pub at: String,
}

fn canonical_pins(pins: &[PinSpec], out: &mut String) {
    out.push('[');
    for (index, pin) in pins.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("{\"at\":");
        write_json_string(&pin.at, out);
        out.push_str(",\"id\":");
        write_json_string(&pin.id, out);
        out.push('}');
    }
    out.push(']');
}

fn pretty_claims(claims: &BTreeMap<String, String>, out: &mut String) {
    // Compact but valid JSON; record loading parses JSON and re-canonicalises.
    canonical_claims(claims, out);
}

fn pretty_pins(pins: &[PinSpec], out: &mut String) {
    canonical_pins(pins, out);
}

fn decision_canonical(
    claims: &BTreeMap<String, String>,
    id: &str,
    rationale: Option<&str>,
    title: &str,
    kind_type: &str,
) -> String {
    let mut out = String::new();
    out.push_str("{\"claims\":");
    canonical_claims(claims, &mut out);
    out.push_str(",\"id\":");
    write_json_string(id, &mut out);
    out.push_str(",\"kind\":\"decision\",\"rationale\":");
    match rationale {
        Some(path) => write_json_string(path, &mut out),
        None => out.push_str("null"),
    }
    out.push_str(",\"title\":");
    write_json_string(title, &mut out);
    out.push_str(",\"type\":");
    write_json_string(kind_type, &mut out);
    out.push('}');
    out
}

fn connector_canonical(
    claims: &BTreeMap<String, String>,
    head: &[PinSpec],
    id: &str,
    rationale: Option<&str>,
    tail: &[PinSpec],
    title: &str,
    kind_type: &str,
) -> String {
    let mut out = String::new();
    out.push_str("{\"claims\":");
    canonical_claims(claims, &mut out);
    out.push_str(",\"head\":");
    canonical_pins(head, &mut out);
    out.push_str(",\"id\":");
    write_json_string(id, &mut out);
    out.push_str(",\"kind\":\"connector\",\"rationale\":");
    match rationale {
        Some(path) => write_json_string(path, &mut out),
        None => out.push_str("null"),
    }
    out.push_str(",\"tail\":");
    canonical_pins(tail, &mut out);
    out.push_str(",\"title\":");
    write_json_string(title, &mut out);
    out.push_str(",\"type\":");
    write_json_string(kind_type, &mut out);
    out.push('}');
    out
}

fn pretty_decision(
    claims: &BTreeMap<String, String>,
    id: &str,
    rationale: Option<&str>,
    title: &str,
    kind_type: &str,
) -> String {
    let mut out = String::from("{\n  \"claims\": ");
    pretty_claims(claims, &mut out);
    out.push_str(",\n  \"id\": ");
    write_json_string(id, &mut out);
    out.push_str(",\n  \"kind\": \"decision\",\n  \"rationale\": ");
    match rationale {
        Some(path) => write_json_string(path, &mut out),
        None => out.push_str("null"),
    }
    out.push_str(",\n  \"title\": ");
    write_json_string(title, &mut out);
    out.push_str(",\n  \"type\": ");
    write_json_string(kind_type, &mut out);
    out.push_str("\n}\n");
    out
}

fn pretty_connector(
    claims: &BTreeMap<String, String>,
    head: &[PinSpec],
    id: &str,
    rationale: Option<&str>,
    tail: &[PinSpec],
    title: &str,
    kind_type: &str,
) -> String {
    let mut out = String::from("{\n  \"claims\": ");
    pretty_claims(claims, &mut out);
    out.push_str(",\n  \"head\": ");
    pretty_pins(head, &mut out);
    out.push_str(",\n  \"id\": ");
    write_json_string(id, &mut out);
    out.push_str(",\n  \"kind\": \"connector\",\n  \"rationale\": ");
    match rationale {
        Some(path) => write_json_string(path, &mut out),
        None => out.push_str("null"),
    }
    out.push_str(",\n  \"tail\": ");
    pretty_pins(tail, &mut out);
    out.push_str(",\n  \"title\": ");
    write_json_string(title, &mut out);
    out.push_str(",\n  \"type\": ");
    write_json_string(kind_type, &mut out);
    out.push_str("\n}\n");
    out
}

/// One decision record to write into a fixture store.
#[derive(Clone, Debug)]
pub struct DecisionSpec {
    pub id: String,
    pub kind_type: String,
    pub title: String,
    pub rationale: String,
    pub claim_path: String,
    pub claim_content: String,
}

/// One connector record to write into a fixture store.
#[derive(Clone, Debug)]
pub struct ConnectorSpec {
    pub id: String,
    pub kind_type: String,
    pub title: String,
    pub rationale: String,
    pub claim_path: String,
    pub claim_content: String,
    pub tail: Vec<String>,
    pub head: Vec<String>,
}

/// Write `.deccy` (format + nodes + rationale) and the claimed files at `root`.
/// Returns the node digests by id so callers can inspect pin targets.
///
/// Existing files at the same paths are overwritten; unrelated files are left
/// alone (callers that need an exact state clear the directories first).
pub fn write_deccy_store(
    root: &Path,
    decisions: &[DecisionSpec],
    connectors: &[ConnectorSpec],
) -> BTreeMap<String, String> {
    let deccy = root.join(".deccy");
    let nodes_dir = deccy.join("nodes");
    let rationale_dir = deccy.join("rationale");
    fs::create_dir_all(&nodes_dir).expect("create .deccy/nodes");
    fs::create_dir_all(&rationale_dir).expect("create .deccy/rationale");
    fs::write(deccy.join("format"), "deccy-cli-exp 1\n").expect("write .deccy/format");

    let mut digests: BTreeMap<String, String> = BTreeMap::new();

    for spec in decisions {
        let claim_bytes = spec.claim_content.as_bytes();
        let claim_file = root.join(&spec.claim_path);
        if let Some(parent) = claim_file.parent() {
            fs::create_dir_all(parent).expect("create claim parent directory");
        }
        fs::write(&claim_file, claim_bytes).expect("write claimed file");
        let mut claims = BTreeMap::new();
        claims.insert(spec.claim_path.clone(), blob_digest_hex(claim_bytes));
        let rationale_path = format!("rationale/{}.md", spec.id);
        let rationale_file = deccy.join(&rationale_path);
        fs::write(&rationale_file, spec.rationale.as_bytes()).expect("write rationale");
        let canonical = decision_canonical(
            &claims,
            &spec.id,
            Some(&rationale_path),
            &spec.title,
            &spec.kind_type,
        );
        let digest = node_digest_hex(&canonical, spec.rationale.as_bytes());
        let pretty = pretty_decision(
            &claims,
            &spec.id,
            Some(&rationale_path),
            &spec.title,
            &spec.kind_type,
        );
        fs::write(nodes_dir.join(format!("{}.json", spec.id)), pretty).expect("write decision");
        digests.insert(spec.id.clone(), digest);
    }

    for spec in connectors {
        let claim_bytes = spec.claim_content.as_bytes();
        let claim_file = root.join(&spec.claim_path);
        if let Some(parent) = claim_file.parent() {
            fs::create_dir_all(parent).expect("create claim parent directory");
        }
        fs::write(&claim_file, claim_bytes).expect("write claimed file");
        let mut claims = BTreeMap::new();
        claims.insert(spec.claim_path.clone(), blob_digest_hex(claim_bytes));
        let rationale_path = format!("rationale/{}.md", spec.id);
        let rationale_file = deccy.join(&rationale_path);
        fs::write(&rationale_file, spec.rationale.as_bytes()).expect("write rationale");

        let pins = |ids: &[String]| -> Vec<PinSpec> {
            let mut unique: Vec<String> = ids.to_vec();
            unique.sort();
            unique.dedup();
            unique
                .into_iter()
                .map(|id| {
                    let at = digests
                        .get(&id)
                        .unwrap_or_else(|| panic!("connector {} pins unknown id {id}", spec.id))
                        .clone();
                    PinSpec { id, at }
                })
                .collect()
        };
        let tail = pins(&spec.tail);
        let head = pins(&spec.head);
        let canonical = connector_canonical(
            &claims,
            &head,
            &spec.id,
            Some(&rationale_path),
            &tail,
            &spec.title,
            &spec.kind_type,
        );
        let digest = node_digest_hex(&canonical, spec.rationale.as_bytes());
        let pretty = pretty_connector(
            &claims,
            &head,
            &spec.id,
            Some(&rationale_path),
            &tail,
            &spec.title,
            &spec.kind_type,
        );
        fs::write(nodes_dir.join(format!("{}.json", spec.id)), pretty).expect("write connector");
        digests.insert(spec.id.clone(), digest);
    }

    digests
}

fn clear_store_state(root: &Path) {
    let deccy = root.join(".deccy");
    let _ = fs::remove_dir_all(deccy.join("nodes"));
    let _ = fs::remove_dir_all(deccy.join("rationale"));
    let _ = fs::remove_dir_all(root.join("artifacts"));
}

// ---------------------------------------------------------------------------
// Deterministic fixture node ids
// ---------------------------------------------------------------------------

const ID_ALPHABET: &[u8; 16] = b"zyxwvutsrqponmlk";

fn encode_id_bytes(bytes: [u8; 16]) -> String {
    let mut out = String::with_capacity(32);
    for byte in bytes {
        out.push(ID_ALPHABET[(byte >> 4) as usize] as char);
        out.push(ID_ALPHABET[(byte & 0x0f) as usize] as char);
    }
    out
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn make_ids(seed: u64, count: usize) -> Vec<String> {
    let mut state = seed;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let hi = splitmix64(&mut state);
        let lo = splitmix64(&mut state);
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&hi.to_be_bytes());
        bytes[8..].copy_from_slice(&lo.to_be_bytes());
        out.push(encode_id_bytes(bytes));
    }
    out
}

fn short_id(id: &str) -> &str {
    &id[..id.len().min(8)]
}

// ---------------------------------------------------------------------------
// Synthetic store fixture
// ---------------------------------------------------------------------------

const AREAS: &[&str] = &[
    "storage",
    "model",
    "schema",
    "architecture",
    "framework",
    "intent",
    "runtime",
    "docs",
];

const TOPICS: &[&str] = &[
    "graph snapshots",
    "node materialisation",
    "claim ownership",
    "connector evaluation",
    "rationale prose",
    "layout lanes",
    "revision oracle",
    "history lens",
    "diff overlay",
    "search ranking",
    "card selection",
    "expansion reveal",
    "conflict merge",
    "agent composer",
    "terminal pane",
    "settings merge",
    "watch reload",
    "id resolution",
    "canonical json",
    "digest framing",
];

const CONNECTOR_TYPES: &[&str] = &[
    "non-contradiction",
    "check",
    "review-criteria",
    "schema:json",
    "test",
];

/// A generated deccy store with `N` nodes: 60% decisions, 40% connectors,
/// every node carrying a formed claim and rationale prose, connected in a
/// layered DAG. Owns and removes its temp directory on drop.
pub struct SyntheticStore {
    dir: TempDir,
    pub nodes: Vec<String>,
    pub decisions: Vec<String>,
    pub connectors: Vec<String>,
    pub claim_paths: BTreeMap<String, String>,
}

impl SyntheticStore {
    pub fn new(node_count: usize) -> Self {
        assert!(node_count >= 1, "synthetic store needs at least one node");
        let dir = TempDir::new(&format!("synthetic-{node_count}"));
        let connector_count = if node_count >= 8 { node_count * 2 / 5 } else { 0 };
        let decision_count = node_count - connector_count;
        let ids = make_ids(0x5359_4e54_4845_5449, node_count);
        let decision_ids: Vec<String> = ids[..decision_count].to_vec();
        let connector_ids: Vec<String> = ids[decision_count..].to_vec();

        let mut decision_specs = Vec::with_capacity(decision_count);
        let mut claim_paths = BTreeMap::new();
        for (index, id) in decision_ids.iter().enumerate() {
            let area = AREAS[index % AREAS.len()];
            let topic = TOPICS[index % TOPICS.len()];
            let title = format!("{area}: {topic} {}", index + 1);
            let claim_path = format!("artifacts/src/{area}/{}.rs", short_id(id));
            let claim_content = format!(
                "// Owned by decision {id}\n// {title}\n\npub fn node_{}() -> &'static str {{\n    \"{topic}\"\n}}\n",
                short_id(id)
            );
            let rationale = format!(
                "# {title}\n\nDecision `{id}` records the {area} intent for {topic}. It is \
                 evaluated by the connector checks that name it and claims the matching \
                 implementation file so drift is visible when the code moves.\n\n\
                 ## Context\n\n- area: {area}\n- topic: {topic}\n- claim: {claim_path}\n"
            );
            claim_paths.insert(id.clone(), claim_path.clone());
            decision_specs.push(DecisionSpec {
                id: id.clone(),
                kind_type: area.to_string(),
                title,
                rationale,
                claim_path,
                claim_content,
            });
        }

        let mut connector_specs = Vec::with_capacity(connector_count);
        if decision_count >= 4 && connector_count > 0 {
            let first_half = decision_count / 2;
            let second_half = decision_count - first_half;
            for (index, id) in connector_ids.iter().enumerate() {
                let tail_a = decision_ids[index % first_half].clone();
                let tail_b = decision_ids[(index + 1) % first_half].clone();
                let head_a = decision_ids[first_half + (index % second_half)].clone();
                let head_b = decision_ids[first_half + ((index + 1) % second_half)].clone();
                let kind_type = CONNECTOR_TYPES[index % CONNECTOR_TYPES.len()];
                let topic = TOPICS[(index * 3 + 1) % TOPICS.len()];
                let title = format!(
                    "{} -> {}: {topic} evaluation {}",
                    short_id(&tail_a),
                    short_id(&head_a),
                    index + 1
                );
                let claim_path = format!("artifacts/tests/{}.rs", short_id(id));
                let claim_content = format!(
                    "// Evaluation check for connector {id}\n// {title}\n\n#[test]\nfn check_{}() {{\n    // verifies the connector over its tail and head sets\n}}\n",
                    short_id(id)
                );
                let rationale = format!(
                    "# {title}\n\nConnector `{id}` ({kind_type}) evaluates that the decisions \
                     on its tail side support the decisions on its head side for {topic}. The \
                     check file is claimed by this connector so edits to it re-pin the evaluation.\n"
                );
                claim_paths.insert(id.clone(), claim_path.clone());
                connector_specs.push(ConnectorSpec {
                    id: id.clone(),
                    kind_type: kind_type.to_string(),
                    title,
                    rationale,
                    claim_path,
                    claim_content,
                    tail: vec![tail_a, tail_b],
                    head: vec![head_a, head_b],
                });
            }
        }

        write_deccy_store(dir.path(), &decision_specs, &connector_specs);

        Self {
            dir,
            nodes: ids,
            decisions: decision_ids,
            connectors: connector_ids,
            claim_paths,
        }
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn deccy_dir(&self) -> PathBuf {
        self.root().join(".deccy")
    }

    pub fn temp(&self) -> &TempDir {
        &self.dir
    }
}

// ---------------------------------------------------------------------------
// Git repository fixture with history branches and working-tree changes
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct FixtureState {
    decisions: BTreeMap<String, DecisionSpec>,
    connectors: BTreeMap<String, ConnectorSpec>,
}

impl FixtureState {
    fn decision(
        &mut self,
        id: &str,
        kind_type: &str,
        title: &str,
        claim_content: &str,
    ) -> &mut Self {
        let claim_path = format!("artifacts/claims/{id}.md");
        let rationale = format!(
            "# {title}\n\nDecision `{id}` ({kind_type}) explains the {title} choice for the \
             history fixture. The prose is written to exercise rationale diffs and the claimed \
             file tracks the change.\n"
        );
        self.decisions.insert(
            id.to_string(),
            DecisionSpec {
                id: id.to_string(),
                kind_type: kind_type.to_string(),
                title: title.to_string(),
                rationale,
                claim_path,
                claim_content: claim_content.to_string(),
            },
        );
        self
    }

    fn connector(
        &mut self,
        id: &str,
        kind_type: &str,
        title: &str,
        tail: &[&str],
        head: &[&str],
        claim_content: &str,
    ) -> &mut Self {
        let claim_path = format!("artifacts/checks/{id}.md");
        let rationale = format!(
            "# {title}\n\nConnector `{id}` ({kind_type}) evaluates {title} across its tail and \
             head decisions in the history fixture.\n"
        );
        self.connectors.insert(
            id.to_string(),
            ConnectorSpec {
                id: id.to_string(),
                kind_type: kind_type.to_string(),
                title: title.to_string(),
                rationale,
                claim_path,
                claim_content: claim_content.to_string(),
                tail: tail.iter().map(|id| id.to_string()).collect(),
                head: head.iter().map(|id| id.to_string()).collect(),
            },
        );
        self
    }
}

fn git_in(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .expect("run git for fixture");
    assert!(
        out.status.success(),
        "git {args:?} failed in {}:\nstdout: {}\nstderr: {}",
        root.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn apply_fixture_state(root: &Path, state: &FixtureState) {
    clear_store_state(root);
    let decisions: Vec<DecisionSpec> = state.decisions.values().cloned().collect();
    let connectors: Vec<ConnectorSpec> = state.connectors.values().cloned().collect();
    write_deccy_store(root, &decisions, &connectors);
}

fn commit_state(root: &Path, state: &FixtureState, message: &str) -> String {
    apply_fixture_state(root, state);
    git_in(root, &["add", "-A"]);
    git_in(root, &["commit", "-q", "-m", message]);
    git_in(root, &["rev-parse", "HEAD"])
}

/// A temporary git repository holding a `.deccy` store with history on three
/// branches (`main`, `feature`, `other`), six commits that add, change and
/// delete nodes, and uncommitted working-tree changes on `main`.
///
/// Branch layout:
/// - `main`: base commit with A, B, C, D + E1, E2; then a commit changing A,
///   deleting B + E1, and adding F, G + E3.
/// - `feature` (from base): changes C and A, adds H, I + E4, E5.
/// - `other` (from base): deletes D + E2, changes B, adds J + E6.
/// - working tree (on `main`): changes A, adds K + E7, and edits F's claimed
///   file without updating the record (claim drift).
pub struct GitFixture {
    dir: TempDir,
    pub base_commit: String,
    pub main_commit: String,
    pub feature_commit: String,
    pub other_commit: String,
    pub branches: Vec<String>,
    pub ids: BTreeMap<&'static str, String>,
    pub base_nodes: Vec<String>,
    pub main_added: Vec<String>,
    pub main_changed: Vec<String>,
    pub main_deleted: Vec<String>,
    pub feature_added: Vec<String>,
    pub feature_changed: Vec<String>,
    pub feature_deleted: Vec<String>,
    pub other_added: Vec<String>,
    pub other_changed: Vec<String>,
    pub other_deleted: Vec<String>,
    pub working_tree_added: Vec<String>,
    pub working_tree_changed: Vec<String>,
    pub working_tree_deleted: Vec<String>,
    pub working_tree_drifted: Vec<String>,
    pub claim_paths: BTreeMap<String, String>,
}

impl GitFixture {
    pub fn new() -> Self {
        let dir = TempDir::new("git-fixture");
        let root = dir.path();
        git_in(root, &["init", "-q", "-b", "main"]);
        git_in(root, &["config", "user.name", "deccy-gui fixture"]);
        git_in(root, &["config", "user.email", "fixture@example.com"]);
        git_in(root, &["config", "commit.gpgsign", "false"]);

        let all_ids = make_ids(0x4749_5446_4958_5455, 17);
        let mut ids = BTreeMap::new();
        for (name, index) in [
            ("A", 0usize),
            ("B", 1),
            ("C", 2),
            ("D", 3),
            ("E1", 4),
            ("E2", 5),
            ("F", 6),
            ("G", 7),
            ("E3", 8),
            ("H", 9),
            ("I", 10),
            ("E4", 11),
            ("E5", 12),
            ("J", 13),
            ("E6", 14),
            ("K", 15),
            ("E7", 16),
        ] {
            ids.insert(name, all_ids[index].clone());
        }
        let id = |name: &str| ids[name].as_str().to_string();
        let (a, b, c, d) = (id("A"), id("B"), id("C"), id("D"));
        let (e1, e2) = (id("E1"), id("E2"));

        // Base commit.
        let mut base = FixtureState::default();
        base.decision(&a, "storage", "storage: graph snapshots", "// A base\n")
            .decision(&b, "model", "model: node snapshot", "// B base\n")
            .decision(&c, "schema", "schema: canonical json", "// C base\n")
            .decision(&d, "architecture", "architecture: revision oracle", "// D base\n")
            .connector(
                &e1,
                "non-contradiction",
                "snapshots constrain canonical json",
                &[&a, &b],
                &[&c],
                "// E1 base\n",
            )
            .connector(
                &e2,
                "check",
                "canonical json feeds revision oracle",
                &[&c],
                &[&d],
                "// E2 base\n",
            );
        let base_commit = commit_state(root, &base, "base: add seed decisions");

        // Feature branch from base: commit 1 changes C and adds H + E4.
        git_in(root, &["checkout", "-q", "-b", "feature", &base_commit]);
        let (h, i, e4, e5) = (id("H"), id("I"), id("E4"), id("E5"));
        let mut feature1 = base.clone();
        feature1
            .decision(
                &c,
                "schema",
                "schema: canonical json v2",
                "// C feature 1\n",
            )
            .decision(
                &h,
                "model",
                "model: branch tracks",
                "// H feature 1\n",
            )
            .connector(
                &e4,
                "review-criteria",
                "canonical json and snapshots track branches",
                &[&a, &c],
                &[&h],
                "// E4 feature 1\n",
            );
        commit_state(root, &feature1, "feature: change C, add H and E4");

        // Feature commit 2 changes A and adds I + E5.
        let mut feature2 = feature1.clone();
        feature2
            .decision(
                &a,
                "storage",
                "storage: graph snapshots (feature)",
                "// A feature 2\n",
            )
            .decision(
                &i,
                "architecture",
                "architecture: accumulated diff",
                "// I feature 2\n",
            )
            .connector(
                &e5,
                "test",
                "branch tracks feed accumulated diff",
                &[&h],
                &[&i],
                "// E5 feature 2\n",
            );
        let feature_commit = commit_state(root, &feature2, "feature: change A, add I and E5");

        // Other branch from base: delete D + E2, change B.
        git_in(root, &["checkout", "-q", "-b", "other", &base_commit]);
        let mut other1 = base.clone();
        other1.decisions.remove(&d);
        other1.connectors.remove(&e2);
        other1.decision(
            &b,
            "model",
            "model: node snapshot (other)",
            "// B other 1\n",
        );
        commit_state(root, &other1, "other: delete D and E2, change B");

        // Other commit 2: add J + E6 and change B's claim again.
        let (j, e6) = (id("J"), id("E6"));
        let mut other2 = other1.clone();
        other2
            .decision(
                &b,
                "model",
                "model: node snapshot (other)",
                "// B other 2\n",
            )
            .decision(
                &j,
                "framework",
                "framework: conflict merge",
                "// J other 2\n",
            )
            .connector(
                &e6,
                "check",
                "conflict merge feeds canonical json",
                &[&b, &j],
                &[&c],
                "// E6 other 2\n",
            );
        let other_commit = commit_state(root, &other2, "other: add J and E6, change B claim");

        // Main commit 2 from base: delete B + E1, change A, add F, G + E3.
        git_in(root, &["checkout", "-q", "main"]);
        let (f, g, e3) = (id("F"), id("G"), id("E3"));
        let mut main2 = base.clone();
        main2.decisions.remove(&b);
        main2.connectors.remove(&e1);
        main2
            .decision(
                &a,
                "storage",
                "storage: graph snapshots v2",
                "// A main 2\n",
            )
            .decision(
                &f,
                "framework",
                "framework: layout lanes",
                "// F main 2\n",
            )
            .decision(&g, "intent", "intent: replay focus", "// G main 2\n")
            .connector(
                &e3,
                "check",
                "lanes and snapshots feed replay focus",
                &[&a, &f],
                &[&g],
                "// E3 main 2\n",
            );
        let main_commit = commit_state(root, &main2, "main: delete B and E1, change A, add F, G and E3");

        // Working tree on main: change A, add K + E7, then drift F's claim file.
        let (k, e7) = (id("K"), id("E7"));
        let mut working = main2.clone();
        working
            .decision(
                &a,
                "storage",
                "storage: graph snapshots (working)",
                "// A working\n",
            )
            .decision(
                &k,
                "model",
                "model: working focus",
                "// K working\n",
            )
            .connector(
                &e7,
                "check",
                "working focus rechecks snapshots",
                &[&f, &k],
                &[&a],
                "// E7 working\n",
            );
        apply_fixture_state(root, &working);
        // Claim drift: edit the claimed file after writing the record.
        let f_claim = root.join(format!("artifacts/claims/{f}.md"));
        fs::write(&f_claim, "// F uncommitted local edit (drift)\n").expect("write drift claim");

        let mut claim_paths = BTreeMap::new();
        for spec in working.decisions.values() {
            claim_paths.insert(spec.id.clone(), spec.claim_path.clone());
        }
        for spec in working.connectors.values() {
            claim_paths.insert(spec.id.clone(), spec.claim_path.clone());
        }

        Self {
            dir,
            base_commit,
            main_commit,
            feature_commit,
            other_commit,
            branches: vec!["main".into(), "feature".into(), "other".into()],
            base_nodes: vec![a.clone(), b.clone(), c.clone(), d.clone(), e1.clone(), e2.clone()],
            main_added: vec![f.clone(), g.clone(), e3.clone()],
            main_changed: vec![a.clone()],
            main_deleted: vec![b.clone(), e1.clone()],
            feature_added: vec![h.clone(), i.clone(), e4.clone(), e5.clone()],
            feature_changed: vec![a.clone(), c.clone(), e1.clone(), e2.clone()],
            feature_deleted: Vec::new(),
            other_added: vec![j.clone(), e6.clone()],
            other_changed: vec![b.clone(), e1.clone()],
            other_deleted: vec![d.clone(), e2.clone()],
            working_tree_added: vec![k.clone(), e7.clone()],
            working_tree_changed: vec![a.clone()],
            working_tree_deleted: Vec::new(),
            working_tree_drifted: vec![f.clone()],
            ids,
            claim_paths,
        }
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn deccy_dir(&self) -> PathBuf {
        self.root().join(".deccy")
    }

    pub fn id(&self, name: &str) -> &str {
        self.ids
            .get(name)
            .unwrap_or_else(|| panic!("unknown fixture id name {name:?}"))
            .as_str()
    }

    pub fn claim_path(&self, id: &str) -> Option<&str> {
        self.claim_paths.get(id).map(String::as_str)
    }

    /// Run one git command in the fixture root and return trimmed stdout.
    pub fn git(&self, args: &[&str]) -> String {
        git_in(self.root(), args)
    }
}

impl Default for GitFixture {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Element tree + layout assertions
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, inner: &Rect, tolerance: f32) -> bool {
        inner.x >= self.x - tolerance
            && inner.y >= self.y - tolerance
            && inner.right() <= self.right() + tolerance
            && inner.bottom() <= self.bottom() + tolerance
    }
}

#[derive(Clone, Debug)]
pub struct TreeElement {
    pub path: String,
    pub key: Option<String>,
    pub role: String,
    pub rect: Rect,
    pub clips: bool,
    pub text: Option<String>,
}

impl TreeElement {
    pub fn parent_path(&self) -> Option<&str> {
        self.path.rsplit_once('/').map(|(parent, _)| parent)
    }
}

#[derive(Clone, Debug)]
pub struct TreeSnapshot {
    pub viewport: (f32, f32),
    pub elements: Vec<TreeElement>,
}

impl TreeSnapshot {
    pub fn parse(json: &str) -> Self {
        let value: Value = serde_json::from_str(json).expect("tree is JSON");
        let viewport = value
            .get("viewport")
            .and_then(Value::as_array)
            .and_then(|items| {
                Some((
                    items.first()?.as_f64()? as f32,
                    items.get(1)?.as_f64()? as f32,
                ))
            })
            .expect("tree carries a two-number viewport");
        let mut elements = Vec::new();
        if let Some(items) = value.get("elements").and_then(Value::as_array) {
            for item in items {
                let Some(path) = item.get("path").and_then(Value::as_str) else {
                    continue;
                };
                let Some(rect_values) = item.get("rect").and_then(Value::as_array) else {
                    continue;
                };
                if rect_values.len() < 4 {
                    continue;
                }
                let number = |index: usize| {
                    rect_values
                        .get(index)
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0) as f32
                };
                elements.push(TreeElement {
                    path: path.to_string(),
                    key: item
                        .get("key")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    role: item
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    rect: Rect {
                        x: number(0),
                        y: number(1),
                        w: number(2),
                        h: number(3),
                    },
                    clips: item.get("clips").and_then(Value::as_bool).unwrap_or(false),
                    text: item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                });
            }
        }
        Self { viewport, elements }
    }

    pub fn element_by_key(&self, key: &str) -> Option<&TreeElement> {
        self.elements.iter().find(|element| element.key.as_deref() == Some(key))
    }

    pub fn element_by_path(&self, path: &str) -> Option<&TreeElement> {
        self.elements.iter().find(|element| element.path == path)
    }

    pub fn rect_by_key(&self, key: &str) -> Option<Rect> {
        self.element_by_key(key).map(|element| element.rect)
    }

    pub fn rect_by_path(&self, path: &str) -> Option<Rect> {
        self.element_by_path(path).map(|element| element.rect)
    }

    pub fn parent_of(&self, element: &TreeElement) -> Option<&TreeElement> {
        element
            .parent_path()
            .and_then(|path| self.element_by_path(path))
    }

    pub fn children_of(&self, parent_path: &str) -> Vec<&TreeElement> {
        let prefix = format!("{parent_path}/");
        self.elements
            .iter()
            .filter(|element| {
                element.path.starts_with(&prefix)
                    && !element.path[prefix.len()..].contains('/')
            })
            .collect()
    }

    /// Whether an ancestor (not the element itself) has `clips: true`.
    pub fn has_clipping_ancestor(&self, path: &str) -> bool {
        let mut current = path;
        while let Some((parent, _)) = current.rsplit_once('/') {
            if self
                .element_by_path(parent)
                .is_some_and(|element| element.clips)
            {
                return true;
            }
            current = parent;
        }
        false
    }

    /// Assert a keyed element exists and its rect is inside the viewport.
    pub fn assert_key_in_window(&self, key: &str, tolerance: f32) {
        let element = self
            .element_by_key(key)
            .unwrap_or_else(|| panic!("expected keyed element {key:?} in tree"));
        let window = Rect {
            x: 0.0,
            y: 0.0,
            w: self.viewport.0,
            h: self.viewport.1,
        };
        assert!(
            window.contains(&element.rect, tolerance),
            "key {key:?} ({path}) rect {:?} is not inside viewport {:?} (tolerance {tolerance})",
            element.rect,
            self.viewport,
            path = element.path
        );
    }

    /// Assert a keyed element exists and its rect is inside its direct parent.
    pub fn assert_key_inside_parent(&self, key: &str, tolerance: f32) {
        let element = self
            .element_by_key(key)
            .unwrap_or_else(|| panic!("expected keyed element {key:?} in tree"));
        let parent = self
            .parent_of(element)
            .unwrap_or_else(|| panic!("keyed element {key:?} has no parent element"));
        assert!(
            parent.rect.contains(&element.rect, tolerance),
            "key {key:?} ({}) rect {:?} is outside parent {} rect {:?} (tolerance {tolerance})",
            element.path,
            element.rect,
            parent.path,
            parent.rect
        );
    }

    pub fn violations(&self, policy: &LayoutPolicy) -> Vec<LayoutViolation> {
        let mut violations = Vec::new();
        let window = Rect {
            x: 0.0,
            y: 0.0,
            w: self.viewport.0,
            h: self.viewport.1,
        };
        for key in &policy.required_keys {
            let Some(element) = self.element_by_key(key) else {
                violations.push(LayoutViolation {
                    kind: ViolationKind::MissingKey,
                    path: String::new(),
                    key: Some(key.clone()),
                    detail: format!("required key {key:?} is absent"),
                });
                continue;
            };
            if self.key_is_skipped(element, policy) {
                continue;
            }
            if policy.check_window {
                if policy.skip_clipped_descendants && self.has_clipping_ancestor(&element.path) {
                    // Clipped by an ancestor; the ancestor itself is checked.
                } else if !window.contains(&element.rect, policy.tolerance) {
                    violations.push(LayoutViolation {
                        kind: ViolationKind::OutsideWindow,
                        path: element.path.clone(),
                        key: element.key.clone(),
                        detail: format!(
                            "rect {:?} is outside viewport {:?}",
                            element.rect, self.viewport
                        ),
                    });
                }
            }
            if policy.check_parent {
                if let Some(parent) = self.parent_of(element) {
                    if !(policy.skip_clipped_descendants
                        && self.has_clipping_ancestor(&element.path))
                        && !parent.rect.contains(&element.rect, policy.tolerance)
                    {
                        violations.push(LayoutViolation {
                            kind: ViolationKind::OutsideParent,
                            path: element.path.clone(),
                            key: element.key.clone(),
                            detail: format!(
                                "rect {:?} is outside parent {} rect {:?}",
                                element.rect, parent.path, parent.rect
                            ),
                        });
                    }
                }
            }
            if policy.require_nonzero_keys.iter().any(|wanted| wanted == key)
                && (element.rect.w <= 0.0 || element.rect.h <= 0.0)
            {
                violations.push(LayoutViolation {
                    kind: ViolationKind::DegenerateRect,
                    path: element.path.clone(),
                    key: element.key.clone(),
                    detail: format!("required key has zero width or height: {:?}", element.rect),
                });
            }
        }

        for element in &self.elements {
            if self.key_is_skipped(element, policy) {
                continue;
            }
            let clipped = policy.skip_clipped_descendants && self.has_clipping_ancestor(&element.path);
            if policy.check_window && !clipped && !window.contains(&element.rect, policy.tolerance) {
                violations.push(LayoutViolation {
                    kind: ViolationKind::OutsideWindow,
                    path: element.path.clone(),
                    key: element.key.clone(),
                    detail: format!(
                        "rect {:?} is outside viewport {:?}",
                        element.rect, self.viewport
                    ),
                });
            }
            if policy.check_parent && !clipped {
                if let Some(parent) = self.parent_of(element) {
                    if !parent.rect.contains(&element.rect, policy.tolerance) {
                        violations.push(LayoutViolation {
                            kind: ViolationKind::OutsideParent,
                            path: element.path.clone(),
                            key: element.key.clone(),
                            detail: format!(
                                "rect {:?} is outside parent {} rect {:?} (role {})",
                                element.rect, parent.path, parent.rect, element.role
                            ),
                        });
                    }
                }
            }
        }
        violations
    }

    fn key_is_skipped(&self, element: &TreeElement, policy: &LayoutPolicy) -> bool {
        if policy.skip_roles.iter().any(|role| role == &element.role) {
            return true;
        }
        if let Some(key) = &element.key {
            if policy
                .skip_key_prefixes
                .iter()
                .any(|prefix| key.starts_with(prefix))
            {
                return true;
            }
        }
        if policy
            .skip_path_contains
            .iter()
            .any(|needle| element.path.contains(needle))
        {
            return true;
        }
        // Also skip descendants of an element whose path hits a skip rule.
        let mut current = element.path.as_str();
        while let Some((parent, _)) = current.rsplit_once('/') {
            if policy
                .skip_path_contains
                .iter()
                .any(|needle| parent.contains(needle))
            {
                return true;
            }
            if self
                .element_by_path(parent)
                .and_then(|element| element.key.as_deref())
                .is_some_and(|key| {
                    policy
                        .skip_key_prefixes
                        .iter()
                        .any(|prefix| key.starts_with(prefix))
                })
            {
                return true;
            }
            current = parent;
        }
        false
    }

    pub fn assert_policy(&self, policy: &LayoutPolicy) {
        let violations = self.violations(policy);
        if !violations.is_empty() {
            let mut report = String::new();
            for violation in violations.iter().take(24) {
                report.push_str(&format!("  - {violation}\n"));
            }
            if violations.len() > 24 {
                report.push_str(&format!("  ... and {} more\n", violations.len() - 24));
            }
            panic!(
                "layout policy failed at viewport {:?} with {} violation(s):\n{report}",
                self.viewport,
                violations.len()
            );
        }
    }

    /// Assert the listed keyed elements do not overlap each other.
    pub fn assert_keys_no_overlap(&self, keys: &[&str], tolerance: f32) {
        let mut seen: Vec<(&str, Rect)> = Vec::new();
        for key in keys {
            let Some(element) = self.element_by_key(key) else {
                continue;
            };
            let rect = element.rect;
            for (other_key, other) in &seen {
                let x_overlap = rect.x < other.right() - tolerance
                    && other.x < rect.right() - tolerance;
                let y_overlap = rect.y < other.bottom() - tolerance
                    && other.y < rect.bottom() - tolerance;
                assert!(
                    !(x_overlap && y_overlap),
                    "keys {other_key:?} {other:?} and {key:?} {rect:?} overlap"
                );
            }
            seen.push((key, rect));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViolationKind {
    MissingKey,
    OutsideWindow,
    OutsideParent,
    DegenerateRect,
}

impl std::fmt::Display for ViolationKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            ViolationKind::MissingKey => "missing-key",
            ViolationKind::OutsideWindow => "outside-window",
            ViolationKind::OutsideParent => "outside-parent",
            ViolationKind::DegenerateRect => "degenerate-rect",
        };
        f.write_str(text)
    }
}

#[derive(Clone, Debug)]
pub struct LayoutViolation {
    pub kind: ViolationKind,
    pub path: String,
    pub key: Option<String>,
    pub detail: String,
}

impl std::fmt::Display for LayoutViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} path={} key={:?} {}",
            self.kind, self.path, self.key, self.detail
        )
    }
}

/// Rules for [`TreeSnapshot::violations`] / [`TreeSnapshot::assert_policy`].
#[derive(Clone, Debug)]
pub struct LayoutPolicy {
    pub tolerance: f32,
    pub check_window: bool,
    pub check_parent: bool,
    pub skip_clipped_descendants: bool,
    pub required_keys: Vec<String>,
    pub require_nonzero_keys: Vec<String>,
    pub skip_key_prefixes: Vec<String>,
    pub skip_path_contains: Vec<String>,
    pub skip_roles: Vec<String>,
}

impl Default for LayoutPolicy {
    fn default() -> Self {
        Self::strict()
    }
}

impl LayoutPolicy {
    /// Strict Stage 3B target: every non-clipped element stays inside its
    /// parent and the window; scroll/clipped content is exempt because its
    /// clipping ancestor must itself stay contained.
    pub fn strict() -> Self {
        Self {
            tolerance: 0.5,
            check_window: true,
            check_parent: true,
            skip_clipped_descendants: true,
            required_keys: Vec::new(),
            require_nonzero_keys: Vec::new(),
            skip_key_prefixes: Vec::new(),
            skip_path_contains: Vec::new(),
            skip_roles: Vec::new(),
        }
    }

    /// Lenient Stage 0 policy documenting the current build's known layout
    /// issues: the status-bar drawer toggle is taller than the 26px bar, the
    /// left rail's history panel can grow past its parent at small heights,
    /// and the legacy graph header controls overflow at 900px width. Stage 3B
    /// removes these exemptions and uses [`LayoutPolicy::strict`].
    pub fn lenient_current() -> Self {
        Self {
            tolerance: 0.5,
            check_window: true,
            check_parent: true,
            skip_clipped_descendants: true,
            required_keys: vec![
                "search".into(),
                "actions-button".into(),
                "filters-button".into(),
                "settings-button".into(),
                "reload-button".into(),
                "graph-canvas".into(),
                "drawer-toggle".into(),
            ],
            require_nonzero_keys: vec![
                "search".into(),
                "graph-canvas".into(),
                "drawer-toggle".into(),
            ],
            skip_key_prefixes: vec![
                "drawer-toggle".into(),
                "history-panel".into(),
                "hidden-".into(),
                "history-path:".into(),
                "history-row:".into(),
                "history-branch:".into(),
            ],
            skip_path_contains: vec![
                // Legacy left rail/history panel and its internal scrollers.
                "history-panel".into(),
                // Legacy node list below the history panel in the left rail.
                "#0/#2/#0/#0/#0".into(),
                // Legacy graph header cluster (removed in Stage 2/3B).
                "#0/#2/#0/#2/#0/#0".into(),
            ],
            skip_roles: Vec::new(),
        }
    }
}
