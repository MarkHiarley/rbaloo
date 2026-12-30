use crate::classify::Classifier;
use crate::config::Config;
use crate::extract::{self, ExtractSettings};
use crate::schema::{self, Fields};
use crate::state::{self, PersistedState};
use crate::store::{FileState, Store};
use anyhow::{Context, Result};
use crossbeam_channel::{TrySendError, bounded, select};
use ignore::WalkBuilder;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Instant, UNIX_EPOCH};
use tantivy::{Index, IndexWriter, TantivyDocument};

#[derive(Debug, Clone)]
pub struct Candidate {
    pub path: PathBuf,
    pub size: u64,
    pub mtime_ns: i64,
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub roots: Vec<PathBuf>,
    pub delete_missing: bool,
    pub force: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ScanStats {
    pub indexed: usize,
    pub skipped: usize,
    pub removed: usize,
    pub errors: usize,
    pub bytes_indexed: u64,
    pub elapsed_ms: u128,
}

pub fn mtime_ns(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

pub struct Engine {
    pub cfg: Config,
    pub classifier: Classifier,
    pub index: Index,
    pub fields: Fields,
    writer: Option<IndexWriter<TantivyDocument>>,
    pub store: Store,
    pub extract_settings: ExtractSettings,
    pub epoch: u64,
    pub state: PersistedState,
}

impl Engine {
    pub fn open(cfg: Config) -> Result<Self> {
        let db_dir = cfg.db_dir();
        std::fs::create_dir_all(&db_dir)
            .with_context(|| format!("creating index directory {}", db_dir.display()))?;
        let classifier = Classifier::from_config(&cfg)?;
        let store = Store::open(&db_dir)?;
        let (index, fields) = schema::open_or_create_index(&db_dir)?;
        let writer = index
            .writer_with_num_threads::<TantivyDocument>(1, 64_000_000)
            .with_context(|| {
                format!(
                    "opening index for writing in {} (another rbaloo instance running? stop the watcher with `systemctl --user stop rbaloo`)",
                    db_dir.display()
                )
            })?;
        let extract_settings = ExtractSettings::from_config(&cfg);
        let mut persisted = state::load_state(&db_dir);
        if persisted.epoch == 0 {
            persisted.epoch = 1;
            let _ = state::save_state(&db_dir, &persisted);
        }
        let epoch = persisted.epoch;
        Ok(Self {
            cfg,
            classifier,
            index,
            fields,
            writer: Some(writer),
            store,
            extract_settings,
            epoch,
            state: persisted,
        })
    }

    fn writer(&mut self) -> Result<&mut IndexWriter<TantivyDocument>> {
        self.writer
            .as_mut()
            .context("index writer already finished")
    }

    pub fn finish(mut self) -> Result<()> {
        if let Some(writer) = self.writer.take() {
            writer.wait_merging_threads()?;
        }
        Ok(())
    }

    /// Full scan (or incremental; `--force` re-extracts everything).
    pub fn scan(&mut self, opts: ScanOptions) -> Result<ScanStats> {
        let started = Instant::now();
        let mut stats = ScanStats::default();
        let fields = self.fields;
        let epoch = if opts.delete_missing {
            self.epoch + 1
        } else {
            self.epoch.max(1)
        };

        let mut dir_roots = Vec::new();
        for root in &opts.roots {
            if root.is_dir() {
                dir_roots.push(root.clone());
            } else if root.is_file() {
                let mut pending = Vec::new();
                if self.index_file_with(root, opts.force, epoch, &mut pending)? {
                    stats.indexed += 1;
                }
                self.store.put_batch(&pending)?;
            } else {
                eprintln!("rbaloo: warning: path does not exist: {}", root.display());
                stats.errors += 1;
            }
        }

        if !dir_roots.is_empty() {
            self.scan_dirs(
                &dir_roots,
                opts.force,
                opts.delete_missing,
                epoch,
                &mut stats,
            )?;
        }

        if opts.delete_missing {
            loop {
                let stale = self.store.take_stale(epoch, 5000)?;
                if stale.is_empty() {
                    break;
                }
                {
                    let writer = self.writer()?;
                    for p in &stale {
                        writer.delete_term(schema::delete_path_term(&fields, p));
                    }
                    writer.commit()?;
                }
                stats.removed += stale.len();
            }
        }

        self.writer()?.commit()?;
        let elapsed_ms = started.elapsed().as_millis();
        stats.elapsed_ms = elapsed_ms;

        if epoch > self.epoch {
            self.epoch = epoch;
        }
        self.state.epoch = self.state.epoch.max(epoch);
        self.state.last_scan_unix = Some(state::now_unix());
        self.state.last_scan_ms = Some(elapsed_ms as u64);
        self.state.last_indexed = stats.indexed;
        self.state.last_skipped = stats.skipped;
        self.state.last_removed = stats.removed;
        self.state.last_errors = stats.errors;
        self.state.last_bytes_indexed = stats.bytes_indexed;
        state::save_state(&self.cfg.db_dir(), &self.state)?;
        Ok(stats)
    }

    fn scan_dirs(
        &mut self,
        dirs: &[PathBuf],
        force: bool,
        delete_missing: bool,
        epoch: u64,
        stats: &mut ScanStats,
    ) -> Result<()> {
        let fields = self.fields;
        let threads = self.cfg.threads.max(1);
        let (cand_tx, cand_rx) = bounded::<Candidate>(4096);
        let (extract_tx, extract_rx) = bounded::<Candidate>(threads * 16);
        let (res_tx, res_rx) = bounded::<(Candidate, Option<String>)>(threads * 16);
        let walk_errors = Arc::new(AtomicUsize::new(0));

        let walk_handle = {
            let mut builder = WalkBuilder::new(&dirs[0]);
            for d in &dirs[1..] {
                builder.add(d);
            }
            builder
                .hidden(!self.cfg.index_hidden)
                .git_ignore(true)
                .git_exclude(true)
                .git_global(false)
                .parents(true)
                .follow_links(self.cfg.follow_symlinks)
                .threads(threads);
            let classifier = self.classifier.clone();
            builder.filter_entry(move |entry| {
                let path = entry.path();
                classifier.root_for(path).is_some() && !classifier.is_excluded(path)
            });
            let tx = cand_tx.clone();
            let errors = walk_errors.clone();
            thread::spawn(move || {
                let walker = builder.build_parallel();
                walker.run(|| {
                    let tx = tx.clone();
                    let errors = errors.clone();
                    Box::new(move |res| {
                        match res {
                            Ok(entry) => {
                                if let Some(ft) = entry.file_type()
                                    && ft.is_file()
                                {
                                    match entry.metadata() {
                                        Ok(md) => {
                                            let cand = Candidate {
                                                path: entry.into_path(),
                                                size: md.len(),
                                                mtime_ns: mtime_ns(&md),
                                            };
                                            let _ = tx.send(cand);
                                        }
                                        Err(_) => {
                                            errors.fetch_add(1, Ordering::Relaxed);
                                        }
                                    }
                                }
                            }
                            Err(_) => {
                                errors.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        ignore::WalkState::Continue
                    })
                });
            })
        };
        drop(cand_tx);

        let mut workers = Vec::new();
        for _ in 0..threads {
            let rx = extract_rx.clone();
            let tx = res_tx.clone();
            let es = self.extract_settings.clone();
            workers.push(thread::spawn(move || {
                while let Ok(cand) = rx.recv() {
                    let content = extract::extract_content(&cand.path, Some(cand.size), &es);
                    let _ = tx.send((cand, content));
                }
            }));
        }
        drop(extract_rx);
        drop(res_tx);

        enum Event {
            Cand(Result<Candidate, crossbeam_channel::RecvError>),
            Res(Result<(Candidate, Option<String>), crossbeam_channel::RecvError>),
        }

        let mut pending_db: Vec<(String, FileState)> = Vec::with_capacity(1024);
        let mut docs_since_commit = 0usize;
        let mut cand_done = false;
        let mut extract_tx_opt = Some(extract_tx);
        let mut send_queue: VecDeque<Candidate> = VecDeque::new();

        loop {
            // Send without blocking: if the extraction queue is full, drain
            // results first (avoids deadlock when res_rx is also full).
            while let Some(front) = send_queue.front() {
                match extract_tx_opt.as_ref() {
                    Some(tx) => match tx.try_send(front.clone()) {
                        Ok(()) => {
                            send_queue.pop_front();
                        }
                        Err(TrySendError::Full(_)) => break,
                        Err(TrySendError::Disconnected(_)) => {
                            stats.errors += send_queue.len();
                            send_queue.clear();
                            break;
                        }
                    },
                    None => {
                        stats.errors += send_queue.len();
                        send_queue.clear();
                        break;
                    }
                }
            }
            if cand_done && send_queue.is_empty() {
                extract_tx_opt = None;
            }

            let ev = if cand_done {
                match res_rx.recv() {
                    Ok(r) => Event::Res(Ok(r)),
                    Err(e) => Event::Res(Err(e)),
                }
            } else {
                select! {
                    recv(res_rx) -> m => Event::Res(m),
                    recv(cand_rx) -> m => Event::Cand(m),
                }
            };
            match ev {
                Event::Cand(Ok(cand)) => {
                    let pstr = cand.path.to_string_lossy().to_string();
                    let existing = self.store.get(&pstr)?;
                    let unchanged = !force
                        && existing
                            .as_ref()
                            .is_some_and(|s| s.size == cand.size && s.mtime_ns == cand.mtime_ns);
                    if unchanged {
                        if delete_missing {
                            let mut st = existing.expect("checado acima");
                            st.epoch = epoch;
                            pending_db.push((pstr, st));
                            if pending_db.len() >= 2000 {
                                self.store.put_batch(&pending_db)?;
                                pending_db.clear();
                            }
                        }
                        stats.skipped += 1;
                    } else {
                        send_queue.push_back(cand);
                    }
                }
                Event::Cand(Err(_)) => {
                    cand_done = true;
                }
                Event::Res(Ok((cand, content))) => {
                    let pstr = cand.path.to_string_lossy().to_string();
                    let name = cand
                        .path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                    let ext = cand
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase());
                    let doc = schema::make_doc(
                        &fields,
                        &pstr,
                        &name,
                        ext.as_deref(),
                        content.as_deref(),
                        cand.size,
                        cand.mtime_ns,
                    );
                    {
                        let writer = self.writer()?;
                        writer.delete_term(schema::delete_path_term(&fields, &pstr));
                        writer.add_document(doc)?;
                    }
                    if let Some(c) = &content {
                        stats.bytes_indexed += c.len() as u64;
                    }
                    pending_db.push((
                        pstr,
                        FileState {
                            size: cand.size,
                            mtime_ns: cand.mtime_ns,
                            epoch,
                            content_indexed: content.is_some(),
                        },
                    ));
                    stats.indexed += 1;
                    docs_since_commit += 1;
                    if docs_since_commit >= 2000 {
                        self.writer()?.commit()?;
                        docs_since_commit = 0;
                    }
                    if pending_db.len() >= 2000 {
                        self.store.put_batch(&pending_db)?;
                        pending_db.clear();
                    }
                }
                Event::Res(Err(_)) => break,
            }
        }

        self.writer()?.commit()?;
        if !pending_db.is_empty() {
            self.store.put_batch(&pending_db)?;
        }
        let _ = walk_handle.join();
        for w in workers {
            let _ = w.join();
        }
        stats.errors += walk_errors.load(Ordering::Relaxed);
        Ok(())
    }

    /// Indexes (or reindexes) a file; queues metadata into `pending` (commit via `commit_changes`).
    pub fn index_file_with(
        &mut self,
        path: &Path,
        force: bool,
        epoch: u64,
        pending: &mut Vec<(String, FileState)>,
    ) -> Result<bool> {
        let md = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(_) => return Ok(false),
        };
        if !md.is_file() {
            return Ok(false);
        }
        let size = md.len();
        let mtime = mtime_ns(&md);
        let pstr = path.to_string_lossy().to_string();
        if !force
            && let Some(st) = self.store.get(&pstr)?
            && st.size == size
            && st.mtime_ns == mtime
        {
            return Ok(false);
        }
        let content = extract::extract_content(path, Some(size), &self.extract_settings);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        let fields = self.fields;
        let doc = schema::make_doc(
            &fields,
            &pstr,
            &name,
            ext.as_deref(),
            content.as_deref(),
            size,
            mtime,
        );
        {
            let writer = self.writer()?;
            writer.delete_term(schema::delete_path_term(&fields, &pstr));
            writer.add_document(doc)?;
        }
        pending.push((
            pstr,
            FileState {
                size,
                mtime_ns: mtime,
                epoch,
                content_indexed: content.is_some(),
            },
        ));
        Ok(true)
    }

    /// Removes a path from the index (file; or whole tree if `maybe_dir`).
    pub fn delete_path_with(
        &mut self,
        path: &Path,
        maybe_dir: bool,
        pending_del: &mut Vec<String>,
    ) -> Result<usize> {
        let pstr = path.to_string_lossy().to_string();
        let keys = if maybe_dir {
            self.store.collect_prefix(&pstr)?
        } else {
            vec![pstr]
        };
        if keys.is_empty() {
            return Ok(0);
        }
        let fields = self.fields;
        {
            let writer = self.writer()?;
            for k in &keys {
                writer.delete_term(schema::delete_path_term(&fields, k));
            }
        }
        pending_del.extend(keys.iter().cloned());
        Ok(keys.len())
    }

    pub fn commit_changes(
        &mut self,
        puts: &mut Vec<(String, FileState)>,
        deletes: &mut Vec<String>,
    ) -> Result<()> {
        if puts.is_empty() && deletes.is_empty() {
            return Ok(());
        }
        self.writer()?.commit()?;
        if !deletes.is_empty() {
            self.store.delete_batch(deletes)?;
            deletes.clear();
        }
        if !puts.is_empty() {
            self.store.put_batch(puts)?;
            puts.clear();
        }
        Ok(())
    }

    /// Removes specific paths (file or directory prefix) from the index.
    pub fn clear(&mut self, paths: &[PathBuf]) -> Result<usize> {
        let fields = self.fields;
        let mut keys = Vec::new();
        for p in paths {
            let pstr = p.to_string_lossy().to_string();
            keys.extend(self.store.collect_prefix(&pstr)?);
        }
        keys.sort();
        keys.dedup();
        if keys.is_empty() {
            return Ok(0);
        }
        {
            let writer = self.writer()?;
            for k in &keys {
                writer.delete_term(schema::delete_path_term(&fields, k));
            }
            writer.commit()?;
        }
        self.store.delete_batch(&keys)?;
        Ok(keys.len())
    }

    /// Forces a merge of all segments and garbage-collects index files.
    pub fn optimize(&mut self) -> Result<()> {
        let seg_ids = self.index.searchable_segment_ids()?;
        if !seg_ids.is_empty() {
            self.writer()?.merge(&seg_ids).wait()?;
        }
        self.writer()?.garbage_collect_files().wait()?;
        self.writer()?.commit()?;
        Ok(())
    }
}
