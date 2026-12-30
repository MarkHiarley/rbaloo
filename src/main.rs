use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use rbaloo::config::{self, Config};
use rbaloo::indexer::{Engine, ScanOptions};
use rbaloo::search::{self, SearchOptions};
use rbaloo::status;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "rbaloo",
    version,
    about = "Lightweight full-text file indexer and search in Rust (Baloo replacement)"
)]
struct Cli {
    /// Configuration file (default: ~/.config/rbaloo/config.toml)
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Index configured roots (incremental; removes orphans) or specific paths
    Scan {
        /// Re-extract content even for unchanged files
        #[arg(long)]
        force: bool,
        /// Specific paths (does not sweep missing files)
        paths: Vec<PathBuf>,
    },
    /// Index and watch for changes in real time (daemon)
    Watch {
        /// Skip the initial incremental scan
        #[arg(long)]
        no_initial_scan: bool,
    },
    /// Search file names, path directories and content
    Search {
        /// Search terms
        #[arg(required = true)]
        query: Vec<String>,
        /// Maximum results
        #[arg(short = 'n', long = "limit", default_value_t = 20)]
        limit: usize,
        /// JSON output
        #[arg(long)]
        json: bool,
        /// Match any term (default: all)
        #[arg(long)]
        any: bool,
        /// Search file name and path only
        #[arg(long)]
        name_only: bool,
        /// Search content only
        #[arg(long)]
        content_only: bool,
        /// Filter by extension (e.g. pdf)
        #[arg(long)]
        ext: Option<String>,
        /// Restrict the search to a directory (includes subdirectories)
        #[arg(long)]
        under: Option<PathBuf>,
        /// Do not generate context snippets
        #[arg(long)]
        no_snippet: bool,
    },
    /// Index status
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Delete index and metadata
    Purge {
        #[arg(long)]
        yes: bool,
    },
    /// Force segment merge and garbage-collect the index
    Optimize,
    /// Remove specific paths from the index
    Clear { paths: Vec<PathBuf> },
    /// Show effective configuration
    Config,
    /// D-Bus service for KRunner (org.kde.krunner1)
    Krunner,
    /// Helper for Dolphin search (kio_filenamesearch)
    #[command(hide = true)]
    DolphinSearch {
        /// Check index availability (exit 0/127)
        #[arg(long)]
        check: bool,
        /// Run the search and print NUL-separated paths
        #[arg(long, value_name = "PATTERN")]
        run: Option<String>,
    },
}

fn main() {
    if let Err(err) = run() {
        eprintln!("rbaloo: error: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let cli_config = cli.config.clone();
    let (cfg, cfg_path) = Config::load(cli_config.as_deref())?;
    match cli.command {
        Command::Scan { force, paths } => {
            rbaloo::system::apply_priority(cfg.nice, cfg.ioprio_idle);
            let delete_missing = paths.is_empty();
            let roots: Vec<PathBuf> = if paths.is_empty() {
                cfg.roots()
            } else {
                paths
                    .iter()
                    .map(|p| config::absolutize(&config::expand_path(&p.to_string_lossy())))
                    .collect()
            };
            let mut engine = Engine::open(cfg)?;
            let stats = engine.scan(ScanOptions {
                roots,
                delete_missing,
                force,
            })?;
            engine.finish()?;
            println!(
                "indexed: {} | unchanged: {} | removed: {} | errors: {} | {:.2}s | content: {}",
                stats.indexed,
                stats.skipped,
                stats.removed,
                stats.errors,
                stats.elapsed_ms as f64 / 1000.0,
                status::human_size(stats.bytes_indexed)
            );
        }
        Command::Watch { no_initial_scan } => {
            rbaloo::system::apply_priority(cfg.nice, cfg.ioprio_idle);
            let engine = Engine::open(cfg)?;
            rbaloo::watcher::run_watch(engine, no_initial_scan)?;
        }
        Command::Search {
            query,
            limit,
            json,
            any,
            name_only,
            content_only,
            ext,
            under,
            no_snippet,
        } => {
            let q = query.join(" ");
            let opts = SearchOptions {
                limit,
                any,
                name_only,
                content_only,
                ext,
                under: under
                    .map(|p| config::absolutize(&config::expand_path(&p.to_string_lossy()))),
                snippets: !no_snippet,
            };
            let hits = search::search(&cfg, &q, &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else {
                for hit in &hits {
                    println!("{}", hit.path);
                    if let Some(snippet) = &hit.snippet {
                        println!("    {snippet}");
                    }
                }
            }
        }
        Command::Status { json } => {
            let out = status::collect(&cfg, &cfg_path)?;
            status::print_status(&out, json)?;
        }
        Command::Purge { yes } => {
            let dir = cfg.db_dir();
            if !dir.exists() {
                println!("nothing to remove: {} does not exist", dir.display());
                return Ok(());
            }
            if !yes {
                bail!(
                    "this deletes {} (index + metadata). Confirm with: rbaloo purge --yes",
                    dir.display()
                );
            }
            std::fs::remove_dir_all(&dir)?;
            println!("removed: {}", dir.display());
        }
        Command::Optimize => {
            rbaloo::system::apply_priority(cfg.nice, cfg.ioprio_idle);
            let mut engine = Engine::open(cfg)?;
            engine.optimize()?;
            engine.finish()?;
            println!("index optimized");
        }
        Command::Clear { paths } => {
            let abs: Vec<PathBuf> = paths
                .iter()
                .map(|p| config::absolutize(&config::expand_path(&p.to_string_lossy())))
                .collect();
            let mut engine = Engine::open(cfg)?;
            let n = engine.clear(&abs)?;
            engine.finish()?;
            println!("removed from index: {n}");
        }
        Command::Config => {
            println!("# {}", cfg_path.display());
            print!("{}", toml::to_string_pretty(&cfg)?);
        }
        Command::Krunner => {
            rbaloo::krunner::run(cli_config)?;
        }
        Command::DolphinSearch { check, run } => {
            if check {
                let index_exists = cfg
                    .db_dir()
                    .join(rbaloo::schema::INDEX_DIR)
                    .join("meta.json")
                    .exists();
                std::process::exit(if index_exists { 0 } else { 127 });
            }
            match run {
                Some(pattern) => rbaloo::search::dolphin_search(&cfg, &pattern)?,
                None => bail!("use --check or --run <pattern>"),
            }
        }
    }
    Ok(())
}
