use crate::config::Config;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct ExtractSettings {
    pub enabled: bool,
    pub max_content_bytes: u64,
    pub max_pdf_bytes: u64,
    pub pdf_enabled: bool,
}

impl ExtractSettings {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            enabled: cfg.content_indexing,
            max_content_bytes: cfg.max_content_bytes,
            max_pdf_bytes: cfg.max_pdf_bytes,
            pdf_enabled: cfg.pdf_extractor != "off",
        }
    }
}

const TEXT_EXTS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "rst",
    "org",
    "tex",
    "adoc",
    "csv",
    "tsv",
    "json",
    "jsonl",
    "ndjson",
    "yaml",
    "yml",
    "toml",
    "ini",
    "cfg",
    "conf",
    "properties",
    "xml",
    "html",
    "htm",
    "xhtml",
    "css",
    "scss",
    "sass",
    "less",
    "js",
    "mjs",
    "cjs",
    "jsx",
    "ts",
    "tsx",
    "mts",
    "cts",
    "vue",
    "svelte",
    "astro",
    "rs",
    "py",
    "pyi",
    "rb",
    "php",
    "go",
    "java",
    "kt",
    "kts",
    "scala",
    "c",
    "h",
    "cc",
    "cpp",
    "cxx",
    "hpp",
    "hh",
    "cs",
    "swift",
    "m",
    "mm",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "bat",
    "cmd",
    "sql",
    "graphql",
    "gql",
    "proto",
    "tf",
    "tfvars",
    "hcl",
    "nix",
    "lua",
    "vim",
    "el",
    "lisp",
    "clj",
    "cljs",
    "ex",
    "exs",
    "erl",
    "hs",
    "ml",
    "mli",
    "zig",
    "dart",
    "groovy",
    "gradle",
    "cmake",
    "lock",
    "env",
    "log",
    "diff",
    "patch",
    "srt",
    "vtt",
    "svg",
];

const BINARY_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tiff", "tif", "psd", "mp3", "wav", "flac",
    "ogg", "oga", "opus", "m4a", "aac", "mp4", "mkv", "avi", "mov", "webm", "flv", "wmv", "zip",
    "rar", "7z", "tar", "gz", "zst", "bz2", "xz", "z", "o", "a", "so", "dylib", "dll", "exe",
    "class", "jar", "war", "ear", "pyc", "pyo", "wasm", "iso", "img", "vmdk", "vdi", "qcow2",
    "sqlite", "sqlite3", "db", "lmdb", "ttf", "otf", "woff", "woff2", "doc", "xls", "ppt", "docx",
    "xlsx", "pptx", "odt", "ods", "odp", "epub", "mobi", "dmg", "pkg", "apk", "deb", "rpm", "msi",
    "bin", "dat", "pack", "idx", "bundle", "rlib", "rmeta", "pdb", "bak",
];

pub fn extract_content(
    path: &Path,
    size_hint: Option<u64>,
    st: &ExtractSettings,
) -> Option<String> {
    if !st.enabled {
        return None;
    }
    let size = match size_hint {
        Some(s) => s,
        None => std::fs::metadata(path).ok()?.len(),
    };
    if size == 0 {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "pdf" {
        if !st.pdf_enabled || size > st.max_pdf_bytes {
            return None;
        }
        return extract_pdf(path, st.max_content_bytes as usize);
    }
    if size > st.max_content_bytes {
        return None;
    }
    let known_text = TEXT_EXTS.contains(&ext.as_str());
    let known_binary = BINARY_EXTS.contains(&ext.as_str());
    if known_binary {
        return None;
    }

    // Unknown/extensionless files: sniff the first 8 KiB before reading everything.
    if !known_text {
        let mut head = [0u8; 8192];
        let mut f = File::open(path).ok()?;
        let n = f.read(&mut head).ok()?;
        if !sniff_text(&head[..n]) {
            return None;
        }
    }

    match mime_guess::from_path(path).first_raw() {
        Some(m) if m.starts_with("image/") && ext != "svg" => return None,
        _ => {}
    }

    let mut buf = Vec::with_capacity((size as usize).min(st.max_content_bytes as usize));
    File::open(path)
        .ok()?
        .take(st.max_content_bytes)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.contains(&0) {
        return None;
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if matches!(ext.as_str(), "html" | "htm" | "xhtml") {
        text = strip_html(&text);
    }
    truncate_string(&mut text, st.max_content_bytes as usize);
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn extract_pdf(path: &Path, max_bytes: usize) -> Option<String> {
    let out = Command::new("pdftotext")
        .arg("-q")
        .arg(path)
        .arg("-")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    truncate_string(&mut text, max_bytes);
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

pub fn sniff_text(data: &[u8]) -> bool {
    if data.is_empty() {
        return false;
    }
    let sample = &data[..data.len().min(8192)];
    if sample.contains(&0) {
        return false;
    }
    let text = String::from_utf8_lossy(sample);
    let mut total = 0usize;
    let mut printable = 0usize;
    for ch in text.chars() {
        total += 1;
        if !ch.is_control() || matches!(ch, '\n' | '\r' | '\t') {
            printable += 1;
        }
    }
    total > 0 && (printable as f64 / total as f64) >= 0.85
}

pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_string(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_is_stripped() {
        let s =
            strip_html("<html><body><p>Hello &amp; world</p><script>x=1</script></body></html>");
        assert!(s.contains("Hello & world"));
        assert!(!s.contains("<p>"));
    }

    #[test]
    fn sniff_detects_binary() {
        assert!(!sniff_text(&[0, 1, 2, 3, 0, 5]));
        assert!(sniff_text(b"hello world, this is text\n"));
        assert!(!sniff_text(&[]));
    }

    #[test]
    fn text_and_binary_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("a.txt");
        std::fs::write(&txt, "searchable content").unwrap();
        let png = dir.path().join("b.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n\x00\x00").unwrap();
        let docx = dir.path().join("c.docx");
        std::fs::write(&docx, b"PK\x03\x04binary").unwrap();

        let st = ExtractSettings {
            enabled: true,
            max_content_bytes: 1_000_000,
            max_pdf_bytes: 1_000_000,
            pdf_enabled: false,
        };
        assert_eq!(
            extract_content(&txt, None, &st).as_deref(),
            Some("searchable content")
        );
        assert!(extract_content(&png, None, &st).is_none());
        assert!(extract_content(&docx, None, &st).is_none());
    }

    #[test]
    fn respects_max_size() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("big.txt");
        std::fs::write(&txt, "x".repeat(1000)).unwrap();
        let st = ExtractSettings {
            enabled: true,
            max_content_bytes: 100,
            max_pdf_bytes: 100,
            pdf_enabled: false,
        };
        assert!(extract_content(&txt, None, &st).is_none());
    }
}
