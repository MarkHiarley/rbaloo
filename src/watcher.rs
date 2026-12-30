use crate::indexer::{Engine, ScanOptions};
use crate::store::FileState;
use anyhow::{Context, Result, bail};
use ignore::WalkBuilder;
use notify::event::{EventKind, ModifyKind, RemoveKind};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Pending {
    first: Instant,
    maybe_dir: bool,
}

const DEBOUNCE: Duration = Duration::from_millis(700);
const MAX_PENDING: usize = 2048;

fn configured_walker(engine: &Engine, root: &PathBuf) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(!engine.cfg.index_hidden)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .parents(true)
        .follow_links(engine.cfg.follow_symlinks)
        .threads(1);
    let classifier = engine.classifier.clone();
    builder.filter_entry(move |entry| {
        let path = entry.path();
        classifier.root_for(path).is_some() && !classifier.is_excluded(path)
    });
    builder
}

/// Directories visible to scan/indexing (respecting hidden/excludes/gitignore).
fn indexable_dirs(engine: &Engine, roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let walker = configured_walker(engine, root).build();
        for entry in walker.flatten() {
            if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                dirs.push(entry.into_path());
            }
        }
    }
    dirs
}

/// Registers non-recursive watches (one per indexable directory).
fn watch_dirs(watcher: &mut RecommendedWatcher, dirs: &[PathBuf]) -> (usize, usize) {
    let mut ok = 0usize;
    let mut errs = 0usize;
    for dir in dirs {
        match watcher.watch(dir, RecursiveMode::NonRecursive) {
            Ok(()) => ok += 1,
            Err(err) => {
                errs += 1;
                if errs <= 3 {
                    eprintln!("[rbaloo] watch: could not watch {}: {err}", dir.display());
                }
            }
        }
    }
    (ok, errs)
}

pub fn run_watch(mut engine: Engine, no_initial_scan: bool) -> Result<()> {
    let roots = engine.classifier.roots().to_vec();
    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })
    .context("creating inotify watcher")?;

    // Watch only directories that would be indexed (does not enter .cache,
    // node_modules, .git, snap, trash, etc.), avoiding useless watches and
    // permission errors in excluded directories.
    let dirs = indexable_dirs(&engine, &roots);
    let (ok, errs) = watch_dirs(&mut watcher, &dirs);
    if errs > 0 {
        eprintln!(
            "[rbaloo] watch: {ok} directorie(s) watched, {errs} skipped due to error/permission"
        );
    } else {
        eprintln!("[rbaloo] watch: watching {ok} indexable directorie(s)");
    }
    if let Ok(text) = std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
        && let Ok(max) = text.trim().parse::<usize>()
        && dirs.len() > max
    {
        eprintln!(
            "[rbaloo] warning: {} directories > max_user_watches={max}; raise fs.inotify.max_user_watches",
            dirs.len()
        );
    }
    if ok == 0 && !dirs.is_empty() {
        bail!("could not watch any directory (check permissions/inotify)");
    }

    if !no_initial_scan {
        let opts = ScanOptions {
            roots: roots.clone(),
            delete_missing: true,
            force: false,
        };
        let stats = engine.scan(opts)?;
        eprintln!(
            "[rbaloo] initial scan: {} indexed, {} unchanged, {} removed, {} errors in {:.2}s",
            stats.indexed,
            stats.skipped,
            stats.removed,
            stats.errors,
            stats.elapsed_ms as f64 / 1000.0
        );
    }
    eprintln!("[rbaloo] watcher ativo (debounce 700ms)");

    let mut pending: HashMap<PathBuf, Pending> = HashMap::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Ok(event)) => {
                let interesting = match event.kind {
                    EventKind::Access(_) => false,
                    EventKind::Create(_)
                    | EventKind::Remove(_)
                    | EventKind::Modify(_)
                    | EventKind::Any
                    | EventKind::Other => true,
                };
                if interesting {
                    let maybe_dir = matches!(
                        event.kind,
                        EventKind::Remove(RemoveKind::Folder)
                            | EventKind::Modify(ModifyKind::Name(_))
                    );
                    for path in event.paths {
                        if engine.classifier.is_indexable(&path) {
                            let entry = pending.entry(path).or_insert(Pending {
                                first: Instant::now(),
                                maybe_dir: false,
                            });
                            entry.maybe_dir |= maybe_dir;
                        }
                    }
                }
            }
            Ok(Err(err)) => eprintln!("[rbaloo] watch: inotify error: {err}"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        let due =
            pending.len() >= MAX_PENDING || pending.values().any(|p| p.first.elapsed() >= DEBOUNCE);
        if due && !pending.is_empty() {
            flush_pending(&mut engine, &mut watcher, &mut pending)?;
        }
    }
    if !pending.is_empty() {
        flush_pending(&mut engine, &mut watcher, &mut pending)?;
    }
    Ok(())
}

fn flush_pending(
    engine: &mut Engine,
    watcher: &mut RecommendedWatcher,
    pending: &mut HashMap<PathBuf, Pending>,
) -> Result<()> {
    let items: Vec<(PathBuf, bool)> = pending.drain().map(|(p, v)| (p, v.maybe_dir)).collect();
    let mut puts: Vec<(String, FileState)> = Vec::new();
    let mut dels: Vec<String> = Vec::new();
    let mut added = 0usize;
    let mut removed = 0usize;
    let epoch = engine.epoch.max(1);

    for (path, maybe_dir) in items {
        if !engine.classifier.is_indexable(&path) {
            continue;
        }
        let md = std::fs::metadata(&path).ok();
        match md {
            Some(m) if m.is_dir() => {
                let mut new_dirs = Vec::new();
                let walker = configured_walker(engine, &path).build();
                for entry in walker.flatten() {
                    if let Some(ft) = entry.file_type() {
                        if ft.is_dir() {
                            new_dirs.push(entry.into_path());
                        } else if ft.is_file()
                            && engine.index_file_with(entry.path(), false, epoch, &mut puts)?
                        {
                            added += 1;
                        }
                    }
                }
                let (_, errs) = watch_dirs(watcher, &new_dirs);
                if errs > 0 {
                    eprintln!("[rbaloo] watch: {errs} new directorie(s) not watched");
                }
            }
            Some(m) if m.is_file() => {
                if engine.index_file_with(&path, false, epoch, &mut puts)? {
                    added += 1;
                }
            }
            Some(_) => {}
            None => {
                removed += engine.delete_path_with(&path, maybe_dir, &mut dels)?;
            }
        }
    }

    engine.commit_changes(&mut puts, &mut dels)?;
    if added > 0 || removed > 0 {
        eprintln!("[rbaloo] watch: {added} updated, {removed} removed");
    }
    Ok(())
}
