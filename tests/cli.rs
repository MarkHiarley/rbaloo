use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    cfg: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let db = tmp.path().join("db");
        fs::create_dir_all(&root).unwrap();
        let cfg = tmp.path().join("config.toml");
        let cfg_text = format!(
            r#"
index_paths = [{}]
db_path = {}
exclude_names = ["node_modules", ".cache", "target", ".hidden"]
exclude_globs = ["*.o", "*.min.js"]
index_hidden = false
content_indexing = true
max_content_bytes = 1048576
max_pdf_bytes = 10485760
threads = 2
nice = 0
ioprio_idle = false
"#,
            serde_json::to_string(&root.to_string_lossy()).unwrap(),
            serde_json::to_string(&db.to_string_lossy()).unwrap(),
        );
        fs::write(&cfg, cfg_text).unwrap();
        Self {
            _tmp: tmp,
            root,
            cfg,
        }
    }

    fn write(&self, rel: &str, content: &[u8]) -> PathBuf {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
        path
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_rbaloo"))
            .arg("--config")
            .arg(&self.cfg)
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "rbaloo {:?} failed: stderr={}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    fn search_paths(&self, args: &[&str]) -> Vec<String> {
        self.try_search_paths(args).unwrap()
    }

    /// Returns None while the index does not exist yet (useful with the watcher).
    fn try_search_paths(&self, args: &[&str]) -> Option<Vec<String>> {
        let mut full = vec!["search", "--json"];
        full.extend_from_slice(args);
        let out = self.run(&full);
        if !out.status.success() {
            return None;
        }
        let parsed: Value = serde_json::from_slice(&out.stdout).ok()?;
        Some(
            parsed
                .as_array()?
                .iter()
                .map(|h| h["path"].as_str().unwrap_or("").to_string())
                .collect(),
        )
    }
}

fn bytes(v: &str) -> &[u8] {
    v.as_bytes()
}

#[test]
fn scan_search_update_delete_cycle() {
    let fx = Fixture::new();
    let notes = fx.write("docs/notes.txt", bytes("the quick brown fox jumps"));
    let main_rs = fx.write(
        "src/main.rs",
        bytes("fn main() { println!(\"hello rbaloo\"); }"),
    );
    fx.write(
        "web/index.html",
        bytes("<html><body><p>special html content</p></body></html>"),
    );
    fx.write("proj/node_modules/secret.js", bytes("forbidden content"));
    fx.write(".hidden/hidden.txt", bytes("hidden content"));
    fx.write("data/blob.dat", b"binary\x00payload unique_x");

    // 4 indexed files: notes, main.rs, index.html and blob.dat (name only).
    let scan = fx.ok(&["scan"]);
    assert!(scan.contains("indexed: 4"), "scan: {scan}");

    assert_eq!(fx.search_paths(&["quick"]), vec![notes.to_string_lossy()]);
    assert_eq!(fx.search_paths(&["main"]), vec![main_rs.to_string_lossy()]);
    assert_eq!(
        fx.search_paths(&["println"]),
        vec![main_rs.to_string_lossy()]
    );
    assert_eq!(
        fx.search_paths(&["special"]),
        vec![fx.root.join("web/index.html").to_string_lossy()]
    );
    assert_eq!(
        fx.search_paths(&["blob"]),
        vec![fx.root.join("data/blob.dat").to_string_lossy()]
    );
    assert_eq!(
        fx.search_paths(&["--name-only", "docs"]),
        vec![notes.to_string_lossy()]
    );
    let docs_dir = fx.root.join("docs");
    assert_eq!(
        fx.search_paths(&["--under", docs_dir.to_str().unwrap(), "quick"]),
        vec![notes.to_string_lossy()]
    );
    assert!(
        fx.search_paths(&["--under", fx.root.join("web").to_str().unwrap(), "quick"])
            .is_empty()
    );
    assert_eq!(
        fx.search_paths(&["--under", fx.root.join("src").to_str().unwrap(), "hello"]),
        vec![main_rs.to_string_lossy()]
    );
    assert!(fx.search_paths(&["forbidden"]).is_empty());
    assert!(fx.search_paths(&["hidden"]).is_empty());
    assert!(fx.search_paths(&["unique_x"]).is_empty());
    assert_eq!(
        fx.search_paths(&["--name-only", "quick"]),
        Vec::<String>::new()
    );
    assert_eq!(
        fx.search_paths(&["--content-only", "main"]),
        vec![main_rs.to_string_lossy()]
    );
    assert_eq!(
        fx.search_paths(&["--ext", "rs", "hello"]),
        vec![main_rs.to_string_lossy()]
    );
    assert!(fx.search_paths(&["--ext", "txt", "hello"]).is_empty());

    // JSON includes a snippet.
    let out = fx.ok(&["search", "--json", "quick"]);
    let parsed: Value = serde_json::from_str(&out).unwrap();
    let snippet = parsed[0]["snippet"].as_str().unwrap();
    assert!(snippet.contains("quick"), "snippet: {snippet}");

    // Incremental: change 1 file, 3 stay unchanged.
    fs::write(&notes, "lazy dog sleeps").unwrap();
    let scan = fx.ok(&["scan"]);
    assert!(scan.contains("indexed: 1"), "scan: {scan}");
    assert!(scan.contains("unchanged: 3"), "scan: {scan}");
    assert!(fx.search_paths(&["quick"]).is_empty());
    assert_eq!(fx.search_paths(&["lazy"]), vec![notes.to_string_lossy()]);

    // Remove a file and confirm cleanup.
    fs::remove_file(&main_rs).unwrap();
    let scan = fx.ok(&["scan"]);
    assert!(scan.contains("removed: 1"), "scan: {scan}");
    assert!(fx.search_paths(&["println"]).is_empty());

    // No changes: everything unchanged.
    let scan = fx.ok(&["scan"]);
    assert!(scan.contains("indexed: 0"), "scan: {scan}");
    assert!(scan.contains("unchanged: 3"), "scan: {scan}");

    // Status JSON.
    let status: Value = serde_json::from_str(&fx.ok(&["status", "--json"])).unwrap();
    assert_eq!(status["documents"].as_u64().unwrap(), 3);
    assert!(status["index_size_bytes"].as_u64().unwrap() > 0);

    // Clear a specific file.
    let clear = fx.ok(&["clear", notes.to_str().unwrap()]);
    assert!(clear.contains("removed from index: 1"), "clear: {clear}");
    assert!(fx.search_paths(&["lazy"]).is_empty());

    // Purge requires --yes.
    let out = fx.run(&["purge"]);
    assert!(!out.status.success());
    fx.ok(&["purge", "--yes"]);
    let status: Value = serde_json::from_str(&fx.ok(&["status", "--json"])).unwrap();
    assert_eq!(status["documents"].as_u64().unwrap(), 0);
    assert!(!status["db_exists"].as_bool().unwrap());
}

#[test]
fn dolphin_search_helper_outputs_nul_paths() {
    let fx = Fixture::new();
    fx.write("docs/needle.txt", bytes("dolphin_unique_word"));
    fx.write("src/other.rs", bytes("fn dolphin_extra_content() {}"));
    fx.ok(&["scan"]);

    let check = fx.run(&["dolphin-search", "--check"]);
    assert!(check.status.success());

    let out = Command::new(env!("CARGO_BIN_EXE_rbaloo"))
        .arg("--config")
        .arg(&fx.cfg)
        .args(["dolphin-search", "--run", "dolphin_unique_word"])
        .current_dir(&fx.root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"docs/needle.txt\0");

    // Searching from a subdirectory returns a path relative to it.
    let out = Command::new(env!("CARGO_BIN_EXE_rbaloo"))
        .arg("--config")
        .arg(&fx.cfg)
        .args(["dolphin-search", "--run", "dolphin_extra_content"])
        .current_dir(fx.root.join("src"))
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"other.rs\0");
}

#[test]
fn scan_specific_path_does_not_delete_others() {
    let fx = Fixture::new();
    let a = fx.write("docs/a.txt", bytes("alpha content"));
    fx.write("docs/sub/b.txt", bytes("beta content"));
    fx.ok(&["scan"]);
    let c = fx.write("extra/c.txt", bytes("gamma content"));

    // Scanning a specific path indexes it without deleting the rest.
    let out = fx.ok(&["scan", fx.root.join("extra").to_str().unwrap()]);
    assert!(out.contains("indexed: 1"), "scan path: {out}");
    assert_eq!(fx.search_paths(&["alpha"]), vec![a.to_string_lossy()]);
    assert_eq!(fx.search_paths(&["gamma"]), vec![c.to_string_lossy()]);
    assert_eq!(
        fx.search_paths(&["beta"]),
        vec![fx.root.join("docs/sub/b.txt").to_string_lossy()]
    );
}

fn wait_for<F: Fn() -> bool>(timeout: Duration, f: F) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn spawn_watch(fx: &Fixture) -> Child {
    Command::new(env!("CARGO_BIN_EXE_rbaloo"))
        .arg("--config")
        .arg(&fx.cfg)
        .args(["watch"])
        .stderr(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn watcher_indexes_modifies_and_deletes_files() {
    let fx = Fixture::new();
    let initial = fx.write("initial.txt", bytes("initial marker"));
    fx.write("docs/keep.txt", bytes("keep content"));
    let mut child = spawn_watch(&fx);
    // Wait for the initial scan to finish.
    assert!(
        wait_for(Duration::from_secs(10), || {
            fx.try_search_paths(&["initial"])
                .is_some_and(|p| p.len() == 1)
        }),
        "watcher did not index the initial file"
    );

    let created = fx.write("new/new_note.txt", bytes("new_watcher_word"));
    assert!(
        wait_for(Duration::from_secs(10), || {
            fx.try_search_paths(&["new_watcher_word"])
                .is_some_and(|ps| ps.iter().any(|p| Path::new(p) == created))
        }),
        "watcher did not index the created file"
    );

    fs::write(&initial, "updated_watcher_content").unwrap();
    assert!(
        wait_for(Duration::from_secs(10), || {
            fx.try_search_paths(&["updated_watcher_content"])
                .is_some_and(|ps| ps.iter().any(|p| Path::new(p) == initial))
        }),
        "watcher did not reindex the modified file"
    );

    fs::remove_file(&created).unwrap();
    assert!(
        wait_for(Duration::from_secs(10), || {
            fx.try_search_paths(&["new_watcher_word"])
                .is_some_and(|ps| ps.is_empty())
        }),
        "watcher did not remove the deleted file"
    );

    let _ = child.kill();
    let _ = child.wait();
}
