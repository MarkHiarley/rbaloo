use crate::config::Config;
use crate::extract::{self, ExtractSettings};
use crate::schema::{self, INDEX_DIR};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, BoostQuery, Occur, Query, RegexQuery, TermQuery};
use tantivy::schema::{IndexRecordOption, Value};
use tantivy::{Index, TantivyDocument, Term};

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub limit: usize,
    pub any: bool,
    pub name_only: bool,
    pub content_only: bool,
    pub ext: Option<String>,
    pub under: Option<PathBuf>,
    pub snippets: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            limit: 20,
            any: false,
            name_only: false,
            content_only: false,
            ext: None,
            under: None,
            snippets: true,
        }
    }
}

pub fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub score: f32,
    pub snippet: Option<String>,
}

/// Same pipeline as Tantivy's default tokenizer (simple + lowercase + 40-char limit).
pub fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .filter(|t| t.chars().count() <= 40)
        .collect()
}

pub fn search(cfg: &Config, query_text: &str, opts: &SearchOptions) -> Result<Vec<Hit>> {
    ensure!(
        !(opts.name_only && opts.content_only),
        "--name-only and --content-only are mutually exclusive"
    );
    let index_dir = cfg.db_dir().join(INDEX_DIR);
    ensure!(
        index_dir.join("meta.json").exists(),
        "index not found in {} (run `rbaloo scan` first)",
        index_dir.display()
    );
    let index = Index::open_in_dir(&index_dir)
        .with_context(|| format!("opening index {}", index_dir.display()))?;
    let fields = schema::fields_from_schema(&index.schema())?;
    let reader = index.reader()?;
    let searcher = reader.searcher();
    if searcher.num_docs() == 0 {
        return Ok(Vec::new());
    }
    let tokens = tokenize(query_text);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    let token_occur = if opts.any { Occur::Should } else { Occur::Must };
    let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();

    if let Some(ext) = &opts.ext {
        let e = ext
            .trim()
            .trim_start_matches("*.")
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if !e.is_empty() {
            clauses.push((
                Occur::Must,
                Box::new(TermQuery::new(
                    Term::from_field_text(fields.ext, &e),
                    IndexRecordOption::Basic,
                )),
            ));
        }
    }

    if let Some(under) = &opts.under {
        let raw = under.to_string_lossy();
        let trimmed = raw.trim_end_matches('/');
        let pattern = if trimmed.is_empty() {
            "/.*".to_string()
        } else {
            format!("{}/.*", regex_escape(trimmed))
        };
        let rq = RegexQuery::from_pattern(&pattern, fields.path)
            .with_context(|| format!("invalid --under filter: {}", under.display()))?;
        clauses.push((Occur::Must, Box::new(rq)));
    }

    for tok in &tokens {
        let mut parts: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        if !opts.content_only {
            let name_term = TermQuery::new(
                Term::from_field_text(fields.name, tok),
                IndexRecordOption::WithFreqsAndPositions,
            );
            parts.push((
                Occur::Should,
                Box::new(BoostQuery::new(Box::new(name_term), 4.0)),
            ));
            // Directories in the path (e.g. searching "handover" finds files inside that folder).
            let path_term = TermQuery::new(
                Term::from_field_text(fields.path_terms, tok),
                IndexRecordOption::WithFreqsAndPositions,
            );
            parts.push((
                Occur::Should,
                Box::new(BoostQuery::new(Box::new(path_term), 1.5)),
            ));
            // Token prefix in the filename (e.g. "pr62" finds "pr625", "0" finds "03").
            if let Ok(regex) = RegexQuery::from_pattern(&format!("{tok}.*"), fields.name) {
                parts.push((
                    Occur::Should,
                    Box::new(BoostQuery::new(Box::new(regex), 2.0)),
                ));
            }
        }
        if !opts.name_only {
            let content_term = TermQuery::new(
                Term::from_field_text(fields.content, tok),
                IndexRecordOption::WithFreqsAndPositions,
            );
            parts.push((
                Occur::Should,
                Box::new(BoostQuery::new(Box::new(content_term), 1.0)),
            ));
        }
        if parts.is_empty() {
            return Ok(Vec::new());
        }
        clauses.push((token_occur, Box::new(BooleanQuery::new(parts))));
    }

    let query = BooleanQuery::new(clauses);
    let top = searcher.search(&query, &TopDocs::with_limit(opts.limit.max(1)))?;
    let extract_settings = ExtractSettings::from_config(cfg);
    let mut hits = Vec::with_capacity(top.len());
    for (score, addr) in top {
        let doc: TantivyDocument = searcher.doc(addr)?;
        let path = doc
            .get_first(fields.path)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let name = doc
            .get_first(fields.name)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let size = doc
            .get_first(fields.size)
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let mtime_ns = doc
            .get_first(fields.mtime)
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let snippet = if opts.snippets && !opts.name_only {
            extract::extract_content(Path::new(&path), None, &extract_settings)
                .and_then(|text| make_snippet(&text, &tokens))
        } else {
            None
        };
        hits.push(Hit {
            path,
            name,
            size,
            mtime_ns,
            score,
            snippet,
        });
    }
    Ok(hits)
}

/// Paths (relative to `cwd`, or absolute outside it) for the Dolphin
/// `kio_filenamesearch` helper. `cwd == "/"` searches the whole index.
pub fn dolphin_paths(cfg: &Config, query: &str, cwd: &Path) -> Result<Vec<String>> {
    let cwd_abs = crate::config::absolutize(cwd);
    let under = if cwd_abs == Path::new("/") {
        None
    } else {
        Some(cwd_abs.clone())
    };
    let opts = SearchOptions {
        limit: 500,
        any: false,
        name_only: false,
        content_only: false,
        ext: None,
        under,
        snippets: false,
    };
    let hits = search(cfg, query, &opts)?;
    let root = cwd_abs.to_string_lossy();
    let prefix = if root == "/" {
        "/".to_string()
    } else {
        format!("{}/", root.trim_end_matches('/'))
    };
    Ok(hits
        .into_iter()
        .map(|hit| {
            hit.path
                .strip_prefix(&prefix)
                .map(|rel| rel.to_string())
                .unwrap_or(hit.path)
        })
        .collect())
}

/// Runs the search for the Dolphin helper and writes NUL-separated paths.
pub fn dolphin_search(cfg: &Config, query: &str) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let paths = dolphin_paths(cfg, query, &cwd)?;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for path in paths {
        out.write_all(path.as_bytes())?;
        out.write_all(&[0])?;
    }
    out.flush()?;
    Ok(())
}

pub fn make_snippet(text: &str, tokens: &[String]) -> Option<String> {
    let lower = text.to_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for tok in tokens {
        if let Some(pos) = lower.find(tok.as_str()) {
            match best {
                Some((p, _)) if p <= pos => {}
                _ => best = Some((pos, tok.len())),
            }
        }
    }
    let (pos, len) = best?;
    let mut start = pos.saturating_sub(80);
    while start > 0 && !lower.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (pos + len + 120).min(lower.len());
    while end < lower.len() && !lower.is_char_boundary(end) {
        end += 1;
    }
    let mut snippet = lower[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if start > 0 {
        snippet.insert_str(0, "… ");
    }
    if end < lower.len() {
        snippet.push_str(" …");
    }
    Some(snippet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regex_escape_escapes_metachars() {
        assert_eq!(regex_escape("/a.b(c)+d"), "/a\\.b\\(c\\)\\+d");
        assert_eq!(regex_escape("/normal/path_1-x"), "/normal/path_1-x");
    }

    #[test]
    fn tokenizes_like_tantivy() {
        assert_eq!(
            tokenize("Hello, World_foo-bar.rs 12345"),
            vec!["hello", "world", "foo", "bar", "rs", "12345"]
        );
        assert!(tokenize("!!! ...").is_empty());
    }

    #[test]
    fn dolphin_paths_are_relative_to_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            index_paths: vec![dir.path().to_string_lossy().to_string()],
            db_path: dir.path().join("db").to_string_lossy().to_string(),
            content_indexing: true,
            nice: 0,
            ioprio_idle: false,
            threads: 1,
            ..Config::default()
        };
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/a.txt"), "needle_xyz").unwrap();
        let mut engine = crate::indexer::Engine::open(cfg.clone()).unwrap();
        engine
            .scan(crate::indexer::ScanOptions {
                roots: vec![dir.path().to_path_buf()],
                delete_missing: true,
                force: false,
            })
            .unwrap();
        engine.finish().unwrap();
        let paths = dolphin_paths(&cfg, "needle_xyz", dir.path()).unwrap();
        assert_eq!(paths, vec!["sub/a.txt".to_string()]);
        let paths_root = dolphin_paths(&cfg, "needle_xyz", Path::new("/")).unwrap();
        assert_eq!(paths_root.len(), 1);
        assert!(paths_root[0].ends_with("sub/a.txt"));
        assert!(!paths_root[0].starts_with('/'));
    }

    #[test]
    fn snippet_centers_on_match() {
        let text = format!("{} needle {}", "a".repeat(200), "b".repeat(200));
        let s = make_snippet(&text, &["needle".to_string()]).unwrap();
        assert!(s.contains("needle"));
        assert!(s.len() < text.len());
    }

    #[test]
    fn regex_prefix_query_works_on_name_field() {
        let schema = crate::schema::build_schema();
        let fields = crate::schema::fields_from_schema(&schema).unwrap();
        let index = Index::create_in_ram(schema);
        let mut writer: tantivy::IndexWriter<TantivyDocument> =
            index.writer_with_num_threads(1, 50_000_000).unwrap();
        let doc = crate::schema::make_doc(
            &fields,
            "/x/file12_03.txt",
            "file12_03.txt",
            Some("txt"),
            None,
            1,
            0,
        );
        writer.add_document(doc).unwrap();
        writer.commit().unwrap();
        let reader = index.reader().unwrap();
        let searcher = reader.searcher();
        let regex = RegexQuery::from_pattern("0.*", fields.name).unwrap();
        let count = searcher.search(&regex, &tantivy::collector::Count).unwrap();
        assert_eq!(count, 1, "regex `0.*` should match token `03`");

        // Reproduces the exact search() query shape for `--name-only file12_0`.
        let tokens = tokenize("file12_0");
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        for tok in &tokens {
            let mut parts: Vec<(Occur, Box<dyn Query>)> = Vec::new();
            let tq = TermQuery::new(
                Term::from_field_text(fields.name, tok),
                IndexRecordOption::WithFreqsAndPositions,
            );
            parts.push((Occur::Should, Box::new(BoostQuery::new(Box::new(tq), 4.0))));
            if let Ok(rq) = RegexQuery::from_pattern(&format!("{tok}.*"), fields.name) {
                parts.push((Occur::Should, Box::new(BoostQuery::new(Box::new(rq), 2.0))));
            }
            clauses.push((Occur::Must, Box::new(BooleanQuery::new(parts))));
        }
        let query = BooleanQuery::new(clauses);
        let count = searcher.search(&query, &tantivy::collector::Count).unwrap();
        assert_eq!(count, 1, "composed query should match file12_03.txt");
    }
}
