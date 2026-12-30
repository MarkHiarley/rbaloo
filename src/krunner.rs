use crate::config::Config;
use crate::search::{self, SearchOptions};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use zbus::blocking::Connection;
use zbus::interface;
use zbus::zvariant::{OwnedValue, Value};

pub const SERVICE_NAME: &str = "org.kde.rbaloo";
pub const OBJECT_PATH: &str = "/runner";
/// KRunner::QueryMatch::CategoryRelevance::Moderate (vale 50)
const CATEGORY_RELEVANCE: i32 = 50;
const MAX_MATCHES: usize = 12;

type Properties = HashMap<String, OwnedValue>;
/// (id, text, iconName, categoryRelevance, relevance, properties) -> `(sssida{sv})`
type RemoteMatch = (String, String, String, i32, f64, Properties);

pub struct RbalooKrunner {
    config_path: Option<PathBuf>,
    activation_token: Mutex<Option<String>>,
}

impl RbalooKrunner {
    pub fn new(config_path: Option<PathBuf>) -> Self {
        Self {
            config_path,
            activation_token: Mutex::new(None),
        }
    }
}

fn owned<'a, T: Into<Value<'a>>>(value: T) -> OwnedValue {
    OwnedValue::try_from(value.into()).expect("converter propriedade D-Bus")
}

fn file_url(path: &str) -> String {
    let mut out = String::from("file://");
    for byte in path.as_bytes() {
        let c = *byte as char;
        if c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn abbreviate_home(path: &str) -> String {
    if let Ok(home) = std::env::var("HOME")
        && let Some(rest) = path.strip_prefix(&home)
    {
        return format!("~{rest}");
    }
    path.to_string()
}

fn icon_for(path: &str) -> String {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" => return "text-markdown".to_string(),
        "ts" | "tsx" | "mts" | "cts" | "service" | "conf" | "cfg" | "ini" | "toml" | "yaml"
        | "yml" | "sh" | "zsh" | "bash" | "fish" | "log" | "lock" | "sql" | "css" | "scss"
        | "html" | "htm" | "xml" | "json" | "jsonl" | "csv" => return "text-x-generic".to_string(),
        "desktop" => return "application-x-desktop".to_string(),
        _ => {}
    }
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let essence = mime.essence_str();
    if essence == "application/octet-stream" {
        "application-octet-stream".to_string()
    } else {
        essence.replace('/', "-")
    }
}

/// Only accepts existing absolute local paths (no option injection).
fn safe_local_path(match_id: &str) -> Option<PathBuf> {
    if match_id.starts_with('-') || !match_id.starts_with('/') {
        return None;
    }
    let path = Path::new(match_id);
    if path.is_absolute() && path.exists() {
        Some(path.to_path_buf())
    } else {
        None
    }
}

fn spawn_detached(cmd: &mut Command, token: Option<&str>) {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(token) = token {
        cmd.env("XDG_ACTIVATION_TOKEN", token);
    }
    let _ = cmd.spawn();
}

#[interface(name = "org.kde.krunner1")]
impl RbalooKrunner {
    #[zbus(name = "Match")]
    fn match_query(&self, query: String) -> Vec<RemoteMatch> {
        let q = query.trim();
        if q.chars().count() < 2 {
            return Vec::new();
        }
        let Ok((cfg, _)) = Config::load(self.config_path.as_deref()) else {
            return Vec::new();
        };
        let opts = SearchOptions {
            limit: MAX_MATCHES,
            any: false,
            name_only: false,
            content_only: false,
            ext: None,
            under: None,
            snippets: false,
        };
        let Ok(hits) = search::search(&cfg, q, &opts) else {
            return Vec::new();
        };
        let mut matches = Vec::with_capacity(hits.len());
        for (idx, hit) in hits.iter().enumerate() {
            let mut props = Properties::new();
            let parent = Path::new(&hit.path)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let subtext = abbreviate_home(&parent);
            props.insert("subtext".to_string(), owned(subtext.as_str()));
            props.insert("urls".to_string(), owned(vec![file_url(&hit.path)]));
            props.insert("multiline".to_string(), owned(false));
            let relevance = (0.85 - idx as f64 * 0.02).max(0.5);
            matches.push((
                hit.path.clone(),
                hit.name.clone(),
                icon_for(&hit.path),
                CATEGORY_RELEVANCE,
                relevance,
                props,
            ));
        }
        matches
    }

    #[zbus(name = "Actions")]
    fn actions(&self) -> Vec<(String, String, String)> {
        vec![(
            "reveal".to_string(),
            "Open containing folder".to_string(),
            "folder-open".to_string(),
        )]
    }

    #[zbus(name = "Run")]
    fn run(&self, match_id: String, action_id: String) {
        let token = self
            .activation_token
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        let Some(path) = safe_local_path(&match_id) else {
            return;
        };
        match action_id.as_str() {
            "reveal" => {
                let mut cmd = Command::new("dolphin");
                cmd.arg("--select").arg(&path);
                spawn_detached(&mut cmd, token.as_deref());
            }
            "" => {
                let mut cmd = Command::new("xdg-open");
                cmd.arg(&path);
                spawn_detached(&mut cmd, token.as_deref());
            }
            _ => {}
        }
    }

    #[zbus(name = "Teardown")]
    fn teardown(&self) {}

    #[zbus(name = "SetActivationToken")]
    fn set_activation_token(&self, token: String) {
        if let Ok(mut guard) = self.activation_token.lock() {
            *guard = Some(token);
        }
    }
}

pub fn run(config_path: Option<PathBuf>) -> Result<()> {
    let conn = Connection::session().context("connecting to the D-Bus session bus")?;
    conn.object_server()
        .at(OBJECT_PATH, RbalooKrunner::new(config_path))?;
    conn.request_name(SERVICE_NAME)
        .with_context(|| format!("requesting D-Bus name {SERVICE_NAME}"))?;
    loop {
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_url_encodes_specials() {
        assert_eq!(
            file_url("/home/u/a b#c.pdf"),
            "file:///home/u/a%20b%23c.pdf"
        );
    }

    #[test]
    fn safe_local_path_requires_existing_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(safe_local_path(file.to_str().unwrap()), Some(file.clone()));
        assert!(safe_local_path("relative/path").is_none());
        assert!(safe_local_path("--help").is_none());
        assert!(safe_local_path("/definitely/not/here").is_none());
    }

    #[test]
    fn icon_for_uses_mime_name() {
        assert_eq!(icon_for("/x/relatorio.pdf"), "application-pdf");
        assert_eq!(icon_for("/x/binario.bin"), "application-octet-stream");
        assert_eq!(icon_for("/x/app.ts"), "text-x-generic");
        assert_eq!(icon_for("/x/README.md"), "text-markdown");
        assert_eq!(icon_for("/x/app.desktop"), "application-x-desktop");
    }
}
