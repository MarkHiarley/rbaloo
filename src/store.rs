use anyhow::{Context, Result, bail};
use redb::{Database, DatabaseError, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILES: TableDefinition<&str, &[u8]> = TableDefinition::new("files");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileState {
    pub size: u64,
    pub mtime_ns: i64,
    pub epoch: u64,
    pub content_indexed: bool,
}

pub struct Store {
    db: Database,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join("meta.redb");
        let db = match Database::builder()
            .set_cache_size(128 * 1024 * 1024)
            .create(&path)
        {
            Ok(db) => db,
            Err(DatabaseError::DatabaseAlreadyOpen) => {
                bail!(
                    "another rbaloo instance is using {} (stop the watcher with: systemctl --user stop rbaloo)",
                    path.display()
                )
            }
            Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
        };
        {
            let write = db.begin_write()?;
            {
                let _ = write.open_table(FILES)?;
            }
            write.commit()?;
        }
        Ok(Self { db })
    }

    pub fn get(&self, path: &str) -> Result<Option<FileState>> {
        let read = self.db.begin_read()?;
        let table = read.open_table(FILES)?;
        match table.get(path)? {
            Some(v) => Ok(Some(serde_json::from_slice(v.value())?)),
            None => Ok(None),
        }
    }

    pub fn put_batch(&self, items: &[(String, FileState)]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let write = self.db.begin_write()?;
        {
            let mut table = write.open_table(FILES)?;
            for (k, v) in items {
                let bytes = serde_json::to_vec(v)?;
                table.insert(k.as_str(), bytes.as_slice())?;
            }
        }
        write.commit()?;
        Ok(())
    }

    pub fn put_one(&self, path: &str, state: &FileState) -> Result<()> {
        self.put_batch(&[(path.to_string(), state.clone())])
    }

    pub fn delete_batch(&self, keys: &[String]) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let write = self.db.begin_write()?;
        {
            let mut table = write.open_table(FILES)?;
            for k in keys {
                table.remove(k.as_str())?;
            }
        }
        write.commit()?;
        Ok(())
    }

    /// Removes and returns up to `limit` entries whose epoch differs from the current one.
    pub fn take_stale(&self, epoch: u64, limit: usize) -> Result<Vec<String>> {
        let stale: Vec<String> = {
            let read = self.db.begin_read()?;
            let table = read.open_table(FILES)?;
            let mut out = Vec::new();
            for item in table.iter()? {
                let (k, v) = item?;
                let st: FileState = serde_json::from_slice(v.value())?;
                if st.epoch != epoch {
                    out.push(k.value().to_string());
                    if out.len() >= limit {
                        break;
                    }
                }
            }
            out
        };
        if !stale.is_empty() {
            self.delete_batch(&stale)?;
        }
        Ok(stale)
    }

    /// Returns keys equal to `prefix` or under `prefix/` (file or directory).
    pub fn collect_prefix(&self, prefix: &str) -> Result<Vec<String>> {
        let prefix = prefix.trim_end_matches('/');
        let prefix_slash = format!("{prefix}/");
        let read = self.db.begin_read()?;
        let table = read.open_table(FILES)?;
        let mut out = Vec::new();
        for item in table.iter()? {
            let (k, _) = item?;
            let ks = k.value();
            if ks == prefix || ks.starts_with(&prefix_slash) {
                out.push(ks.to_string());
            }
        }
        Ok(out)
    }

    pub fn count(&self) -> Result<usize> {
        let read = self.db.begin_read()?;
        let table = read.open_table(FILES)?;
        let mut n = 0usize;
        for item in table.iter()? {
            item?;
            n += 1;
        }
        Ok(n)
    }
}
