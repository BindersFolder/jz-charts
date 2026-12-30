//! Custom indicators: plain JS files in the custom folder (server.js `listCustom`, `loadCustom`,
//! `customErrors`, and the save/refuse/restore logic of `POST /api/custom`).
//!
//! Saves are serialised with a lock: in Node one save can't interleave with another between its
//! write and its restore, and here requests run in parallel.

use crate::error::{AppError, Result};
use crate::jsjson;
use crate::jsval;
use crate::state::AppState;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Default)]
pub struct CustomIndicators {
    /// `customErrors`: file name -> why it didn't load.
    errors: Mutex<HashMap<String, String>>,
    /// One save (write, load, maybe restore) at a time.
    save_lock: tokio::sync::Mutex<()>,
    /// Added to the `?v=` cache-buster, so two loads in the same millisecond still re-import.
    loads: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `custom:<file without .js>`.
pub fn id_of(file: &str) -> String {
    format!("custom:{}", file.strip_suffix(".js").unwrap_or(file))
}

/// server.js `slug(s)`: lower case, runs of anything but a-z0-9 become "-", trimmed, 60 chars.
pub fn slug(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut out = String::new();
    let mut dash = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    let t = out.strip_prefix('-').unwrap_or(&out);
    let t = t.strip_suffix('-').unwrap_or(t);
    let t: String = t.chars().take(60).collect();
    if t.is_empty() {
        "indicator".into()
    } else {
        t
    }
}

impl CustomIndicators {
    pub fn new() -> Self {
        Self::default()
    }

    /// The error recorded for `file`, if its last load failed.
    pub fn error_of(&self, file: &str) -> Option<String> {
        lock(&self.errors).get(file).cloned()
    }

    fn set_error(&self, file: &str, e: Option<String>) {
        let mut m = lock(&self.errors);
        match e {
            Some(e) => {
                m.insert(file.to_string(), e);
            }
            None => {
                m.remove(file);
            }
        }
    }
}

fn dir(state: &AppState) -> &PathBuf {
    &state.cfg.custom_dir
}

/// `listCustom()`: `[{ file, id, mtime, error }]` for every `.js` file, sorted by name.
pub fn list(state: &AppState) -> Result<Value> {
    std::fs::create_dir_all(dir(state))?;
    let mut files: Vec<String> = std::fs::read_dir(dir(state))?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|f| f.ends_with(".js"))
        .collect();
    files.sort(); // libuv's scandir sorts, so Node lists them in byte order
    let mut out = vec![];
    for f in files {
        let meta = std::fs::metadata(dir(state).join(&f))?;
        out.push(json!({
            "file": f,
            "id": id_of(&f),
            "mtime": jsjson::num(jsval::mtime_ms(&meta)),
            "error": state.custom.error_of(&f),
        }));
    }
    Ok(Value::Array(out))
}

/// `loadCustom(file)`: import it fresh and register it; a failure is recorded, never thrown.
pub async fn load(state: &AppState, file: &str) {
    let full = dir(state).join(file);
    let version = match std::fs::metadata(&full) {
        Ok(m) => format!(
            "{}-{}",
            jsjson::number_to_string(jsval::mtime_ms(&m)),
            state.custom.loads.fetch_add(1, Ordering::Relaxed)
        ),
        Err(e) => {
            state.custom.set_error(file, Some(node_fs_message(&e, "stat", &full)));
            return;
        }
    };
    match state.js.load_custom(full, id_of(file), version).await {
        Ok(()) => state.custom.set_error(file, None),
        Err(e) => state.custom.set_error(file, Some(e.message)),
    }
}

/// Loads every file in the custom folder (at start, before the server listens).
pub async fn load_all(state: &AppState) -> Result<()> {
    let list = list(state)?;
    for c in list.as_array().into_iter().flatten() {
        if let Some(f) = c["file"].as_str() {
            load(state, f).await;
        }
    }
    Ok(())
}

/// Writes `code` to `file`, loads it, and if it is refused puts back what was there (or nothing),
/// so a broken save never replaces a working file. `Err` is the refusal message. Shared by
/// `POST /api/custom` and `POST /api/import/signal`.
pub async fn save_and_load(state: &AppState, file: &str, code: &[u8]) -> Result<std::result::Result<(), String>> {
    let _g = state.custom.save_lock.lock().await;
    let full = dir(state).join(file);
    std::fs::create_dir_all(dir(state))?;
    let before = std::fs::read(&full).ok();
    std::fs::write(&full, code)?;
    load(state, file).await;
    if let Some(error) = state.custom.error_of(file) {
        // The refused code never registered, so the working version is still the one loaded.
        match before {
            None => {
                let _ = std::fs::remove_file(&full);
            }
            Some(b) => std::fs::write(&full, b)?,
        }
        state.custom.set_error(file, None);
        return Ok(Err(error));
    }
    Ok(Ok(()))
}

static EXPORT_DEFAULT: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(&format!("export[{}]+default", jsval::JS_WS_CLASS)).unwrap());
static MODULE_EXPORTS: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(&format!(r"module\.exports[{}]*=", jsval::JS_WS_CLASS)).unwrap());
static PINE: LazyLock<regex::Regex> = LazyLock::new(|| {
    let s = jsval::JS_WS_CLASS;
    regex::Regex::new(&format!(r"(?mR)//[{s}]*@version|^[{s}]*(indicator|study|strategy)[{s}]*\(")).unwrap()
});

pub const PINE_MESSAGE: &str = "This is Pine Script. Quant Terminal indicators are JavaScript, so it can't run as is. Ask your Claude or Codex: \"turn this Pine Script into a Quant Terminal custom indicator\" and paste the code it writes here, or let it save the file for you.";
pub const FORMAT_MESSAGE: &str = "The file must `export default { name, calc(bars, params, ta) { ... } }`. Start from the template (New indicator), or ask your Claude or Codex to write it in the format in docs/custom-indicators.md.";

/// `POST /api/custom` with the parsed body: `(status, answer)`.
pub async fn save(state: &AppState, body: &serde_json::Map<String, Value>) -> Result<(u16, Value)> {
    let name = body.get("name");
    // code = String(code || ""); agents often write CommonJS, which means the same thing.
    let mut code = jsval::or_str(body.get("code"), "");
    if !EXPORT_DEFAULT.is_match(&code) && MODULE_EXPORTS.is_match(&code) {
        code = MODULE_EXPORTS.replacen(&code, 1, "export default").into_owned();
    }
    if !EXPORT_DEFAULT.is_match(&code) {
        return Err(AppError::bad_request(if PINE.is_match(&code) { PINE_MESSAGE } else { FORMAT_MESSAGE }));
    }
    let file = format!("{}.js", slug(&jsval::to_string(name)));
    match save_and_load(state, &file, code.as_bytes()).await? {
        Err(error) => Ok((400, json!({ "error": error, "file": file }))),
        Ok(()) => Ok((200, json!({ "ok": true, "file": file, "id": id_of(&file) }))),
    }
}

/// `DELETE /api/custom/<file>`: removes the file (`path.basename` of what follows the slash). As
/// in the reference, an indicator that was loaded stays registered until restart.
pub fn delete(state: &AppState, rest: &str) -> Result<()> {
    let file = basename(rest);
    let full = dir(state).join(&file);
    match std::fs::remove_file(&full) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(AppError::internal(node_fs_message(&e, "rm", &full))),
    }
}

/// Node's `path.basename` (posix): the last segment, trailing slashes ignored.
pub fn basename(p: &str) -> String {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string()
}

/// An fs error in Node's words: `ENOENT: no such file or directory, stat '<path>'`.
pub fn node_fs_message(e: &std::io::Error, syscall: &str, path: &std::path::Path) -> String {
    use std::io::ErrorKind::*;
    let (code, text) = match e.kind() {
        NotFound => ("ENOENT", "no such file or directory"),
        PermissionDenied => ("EACCES", "permission denied"),
        IsADirectory => ("EISDIR", "illegal operation on a directory"),
        _ => return e.to_string(),
    };
    format!("{code}: {text}, {syscall} '{}'", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_names() {
        assert_eq!(slug("Test format check"), "test-format-check");
        assert_eq!(slug("  --Hello, World!--  "), "hello-world");
        assert_eq!(slug("!!!"), "indicator");
        assert_eq!(slug(&"a".repeat(80)).len(), 60);
        assert_eq!(slug("undefined"), "undefined");
        assert_eq!(basename("a/b.js"), "b.js");
        assert_eq!(basename("x.js/"), "x.js");
        assert_eq!(id_of("trend-signals.js"), "custom:trend-signals");
    }

    #[test]
    fn code_checks() {
        assert!(PINE.is_match("//@version=5\nindicator(\"My RSI\")"));
        assert!(PINE.is_match("x\n  strategy (\"a\")"));
        assert!(!PINE.is_match("export default {}"));
        assert!(EXPORT_DEFAULT.is_match("export\u{a0}default {}"));
        let c = MODULE_EXPORTS.replacen("module.exports = { a: 1 }; module.exports = 2", 1, "export default");
        assert_eq!(c, "export default { a: 1 }; module.exports = 2");
    }
}
