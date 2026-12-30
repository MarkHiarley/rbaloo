use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const STATE_FILE: &str = "state.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedState {
    pub version: u32,
    /// Index generation; incremented on every full scan to sweep orphans.
    pub epoch: u64,
    pub last_scan_unix: Option<i64>,
    pub last_scan_ms: Option<u64>,
    pub last_indexed: usize,
    pub last_skipped: usize,
    pub last_removed: usize,
    pub last_errors: usize,
    pub last_bytes_indexed: u64,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            version: 1,
            epoch: 0,
            last_scan_unix: None,
            last_scan_ms: None,
            last_indexed: 0,
            last_skipped: 0,
            last_removed: 0,
            last_errors: 0,
            last_bytes_indexed: 0,
        }
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn load_state(db_dir: &Path) -> PersistedState {
    let path = db_dir.join(STATE_FILE);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_state(db_dir: &Path, state: &PersistedState) -> Result<()> {
    std::fs::create_dir_all(db_dir)
        .with_context(|| format!("creating state directory {}", db_dir.display()))?;
    let path = db_dir.join(STATE_FILE);
    let tmp = db_dir.join(format!("{STATE_FILE}.tmp"));
    let data = serde_json::to_vec_pretty(state)?;
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}
