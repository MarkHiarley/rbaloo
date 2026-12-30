use crate::config::Config;
use crate::schema::INDEX_DIR;
use crate::state::{self, PersistedState};
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use tantivy::Index;

#[derive(Debug, Clone, Serialize)]
pub struct StatusOut {
    pub config_path: String,
    pub config_exists: bool,
    pub db_path: String,
    pub db_exists: bool,
    pub index_size_bytes: u64,
    pub db_files: Option<usize>,
    pub documents: u64,
    pub roots: Vec<String>,
    pub content_indexing: bool,
    pub threads: usize,
    pub nice: i32,
    pub state: PersistedState,
}

pub fn collect(cfg: &Config, config_path: &Path) -> Result<StatusOut> {
    let db_dir = cfg.db_dir();
    let index_dir = db_dir.join(INDEX_DIR);
    let documents = if index_dir.join("meta.json").exists() {
        let index = Index::open_in_dir(&index_dir)
            .with_context(|| format!("opening index {}", index_dir.display()))?;
        let reader = index.reader()?;
        reader.searcher().num_docs()
    } else {
        0
    };
    Ok(StatusOut {
        config_path: config_path.display().to_string(),
        config_exists: config_path.exists(),
        db_path: db_dir.display().to_string(),
        db_exists: db_dir.exists(),
        index_size_bytes: dir_size(&db_dir),
        db_files: None,
        documents,
        roots: cfg
            .roots()
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        content_indexing: cfg.content_indexing,
        threads: cfg.threads,
        nice: cfg.nice,
        state: state::load_state(&db_dir),
    })
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < UNITS.len() {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

fn dir_size(root: &Path) -> u64 {
    if !root.exists() {
        return 0;
    }
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let Ok(md) = entry.metadata() else {
                continue;
            };
            if md.is_dir() {
                stack.push(entry.path());
            } else if md.is_file() {
                total += md.len();
            }
        }
    }
    total
}

fn format_age(last_scan_unix: Option<i64>) -> String {
    let Some(unix) = last_scan_unix else {
        return "nunca".into();
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(unix);
    let delta = (now - unix).max(0);
    if delta < 60 {
        format!("{delta}s ago")
    } else if delta < 3600 {
        format!("{}min ago", delta / 60)
    } else if delta < 86400 {
        format!("{}h ago", delta / 3600)
    } else {
        format!("{}d ago", delta / 86400)
    }
}

pub fn print_status(out: &StatusOut, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(out)?);
        return Ok(());
    }
    println!(
        "config:           {} ({})",
        out.config_path,
        if out.config_exists {
            "file"
        } else {
            "defaults"
        }
    );
    println!(
        "database/index:   {} ({})",
        out.db_path,
        if out.db_exists { "exists" } else { "missing" }
    );
    println!("index size:       {}", human_size(out.index_size_bytes));
    println!("documents:        {}", out.documents);
    println!("roots:            {}", out.roots.join(", "));
    println!(
        "content:          {} | threads: {} | nice: {}",
        if out.content_indexing { "on" } else { "off" },
        out.threads,
        out.nice
    );
    println!(
        "last scan:        {} (indexed {}, unchanged {}, removed {}, errors {}, {} ms)",
        format_age(out.state.last_scan_unix),
        out.state.last_indexed,
        out.state.last_skipped,
        out.state.last_removed,
        out.state.last_errors,
        out.state.last_scan_ms.unwrap_or(0)
    );
    Ok(())
}
