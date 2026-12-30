use crate::config::Config;
use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Classifier {
    roots: Vec<PathBuf>,
    exclude_names: HashSet<String>,
    exclude_globs: GlobSet,
    index_hidden: bool,
}

impl Classifier {
    pub fn from_config(cfg: &Config) -> Result<Self> {
        let roots = cfg.roots();
        let exclude_names: HashSet<String> = cfg.exclude_names.iter().cloned().collect();
        let mut gb = GlobSetBuilder::new();
        for pat in &cfg.exclude_globs {
            let glob = Glob::new(pat).with_context(|| format!("invalid exclude glob: {pat}"))?;
            gb.add(glob);
        }
        let exclude_globs = gb.build().context("compiling exclude globs")?;
        Ok(Self {
            roots,
            exclude_names,
            exclude_globs,
            index_hidden: cfg.index_hidden,
        })
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Most specific configured root that contains `path`.
    pub fn root_for<'a>(&'a self, path: &'a Path) -> Option<&'a Path> {
        self.roots
            .iter()
            .filter(|r| path.starts_with(r))
            .max_by_key(|r| r.components().count())
            .map(|p| p.as_path())
    }

    /// `true` if the path is outside the roots or matches an exclusion.
    pub fn is_excluded(&self, path: &Path) -> bool {
        let rel = match self.root_for(path) {
            Some(root) => match path.strip_prefix(root) {
                Ok(r) => r,
                Err(_) => return true,
            },
            None => return true,
        };
        if rel.as_os_str().is_empty() {
            return false;
        }
        for comp in rel.components() {
            if let Component::Normal(name) = comp {
                let s = name.to_string_lossy();
                if !self.index_hidden && s.starts_with('.') {
                    return true;
                }
                if self.exclude_names.contains(s.as_ref()) {
                    return true;
                }
            }
        }
        if let Some(name) = rel.file_name()
            && self.exclude_globs.is_match(name.to_string_lossy().as_ref())
        {
            return true;
        }
        if self.exclude_globs.is_match(rel) {
            return true;
        }
        false
    }

    pub fn is_indexable(&self, path: &Path) -> bool {
        self.root_for(path).is_some() && !self.is_excluded(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config {
            index_paths: vec!["/tmp/root".into()],
            ..Config::default()
        }
    }

    #[test]
    fn excludes_hidden_dirs_and_names() {
        let c = Classifier::from_config(&cfg()).unwrap();
        assert!(!c.is_excluded(Path::new("/tmp/root/docs/a.txt")));
        assert!(c.is_excluded(Path::new("/tmp/root/.secret/a.txt")));
        assert!(c.is_excluded(Path::new("/tmp/root/proj/node_modules/x.js")));
    }

    #[test]
    fn excludes_globs() {
        let c = Classifier::from_config(&cfg()).unwrap();
        assert!(c.is_excluded(Path::new("/tmp/root/a.o")));
        assert!(c.is_excluded(Path::new("/tmp/root/sub/a.min.js")));
        assert!(!c.is_excluded(Path::new("/tmp/root/sub/main.rs")));
    }

    #[test]
    fn outside_roots_is_excluded() {
        let c = Classifier::from_config(&cfg()).unwrap();
        assert!(c.is_excluded(Path::new("/etc/passwd")));
        assert!(c.is_indexable(Path::new("/tmp/root/x.txt")));
    }

    #[test]
    fn hidden_can_be_enabled() {
        let mut cfg = cfg();
        cfg.index_hidden = true;
        let c = Classifier::from_config(&cfg).unwrap();
        assert!(!c.is_excluded(Path::new("/tmp/root/.secret/a.toml")));
    }
}
