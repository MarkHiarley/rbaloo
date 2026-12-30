use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn default_exclude_names() -> Vec<String> {
    [
        "node_modules",
        "target",
        "dist",
        "build",
        ".git",
        ".svn",
        ".hg",
        ".next",
        ".nuxt",
        ".output",
        ".turbo",
        ".venv",
        "venv",
        "env",
        "__pycache__",
        ".mypy_cache",
        ".pytest_cache",
        ".gradle",
        ".idea",
        ".dart_tool",
        "Pods",
        "DerivedData",
        "snap",
        ".cache",
        ".local",
        ".npm",
        ".cargo",
        ".rustup",
        ".pnpm-store",
        ".config",
        "Trash",
        "baloo",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

fn default_exclude_globs() -> Vec<String> {
    [
        "*.o",
        "*.a",
        "*.so",
        "*.so.*",
        "*.dylib",
        "*.dll",
        "*.exe",
        "*.pyc",
        "*.pyo",
        "*.class",
        "*.jar",
        "*.min.js",
        "*.min.css",
        "*.map",
        "*.tsbuildinfo",
        "*.iso",
        "*.img",
        "*.vmdk",
        "*.qcow2",
        "*.deb",
        "*.rpm",
        "*.AppImage",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    if let Ok(x) = std::env::var("XDG_CONFIG_HOME")
        && !x.is_empty()
    {
        return PathBuf::from(x).join("rbaloo").join("config.toml");
    }
    home_dir()
        .join(".config")
        .join("rbaloo")
        .join("config.toml")
}

/// Expands `~` and `~/...`. Relative paths are resolved against the cwd.
pub fn expand_path(s: &str) -> PathBuf {
    let p = if s == "~" {
        home_dir()
    } else if let Some(rest) = s.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        PathBuf::from(s)
    };
    absolutize(&p)
}

pub fn absolutize(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Indexed roots (`~` accepted).
    pub index_paths: Vec<String>,
    /// File/directory names ignored at any depth.
    pub exclude_names: Vec<String>,
    /// Ignored glob patterns (basename or relative path).
    pub exclude_globs: Vec<String>,
    /// Index hidden files and directories (`.`).
    pub index_hidden: bool,
    /// Extract and index text/PDF content (otherwise only name/metadata).
    pub content_indexing: bool,
    /// Maximum text file size for content extraction.
    pub max_content_bytes: u64,
    /// Maximum PDF size for extraction via pdftotext.
    pub max_pdf_bytes: u64,
    /// Walker + extractor threads.
    pub threads: usize,
    /// Process nice level (0-19).
    pub nice: i32,
    /// Use idle I/O class (Linux ionice).
    pub ioprio_idle: bool,
    /// Index + metadata database directory.
    pub db_path: String,
    /// Follow symlinks while walking.
    pub follow_symlinks: bool,
    /// "auto" uses pdftotext if available; "off" disables PDF.
    pub pdf_extractor: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            index_paths: vec!["~".into()],
            exclude_names: default_exclude_names(),
            exclude_globs: default_exclude_globs(),
            index_hidden: false,
            content_indexing: true,
            max_content_bytes: 2 * 1024 * 1024,
            max_pdf_bytes: 20 * 1024 * 1024,
            threads: 2,
            nice: 10,
            ioprio_idle: true,
            db_path: "~/.local/share/rbaloo".into(),
            follow_symlinks: false,
            pdf_extractor: "auto".into(),
        }
    }
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<(Self, PathBuf)> {
        let path = path.map(Path::to_path_buf).unwrap_or_else(config_path);
        let cfg: Config = if path.exists() {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading config {}", path.display()))?;
            toml::from_str(&text).with_context(|| format!("parsing config {}", path.display()))?
        } else {
            Config::default()
        };
        cfg.validate()?;
        Ok((cfg, path))
    }

    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            !self.index_paths.is_empty(),
            "index_paths must not be empty"
        );
        anyhow::ensure!(
            (1..=32).contains(&self.threads),
            "threads must be between 1 and 32 (current: {})",
            self.threads
        );
        anyhow::ensure!(
            (0..=19).contains(&self.nice),
            "nice must be between 0 and 19 (current: {})",
            self.nice
        );
        anyhow::ensure!(self.max_content_bytes > 0, "max_content_bytes must be > 0");
        anyhow::ensure!(self.max_pdf_bytes > 0, "max_pdf_bytes must be > 0");
        Ok(())
    }

    pub fn db_dir(&self) -> PathBuf {
        expand_path(&self.db_path)
    }

    pub fn roots(&self) -> Vec<PathBuf> {
        self.index_paths.iter().map(|s| expand_path(s)).collect()
    }
}
