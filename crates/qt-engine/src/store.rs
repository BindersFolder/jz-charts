//! Port of reference/lib/store.js: everything the app saves lives in `<data dir>/<name>.json` as
//! plain JSON, pretty-printed with two spaces (`JSON.stringify(v, null, 2)`). Writes go to a temp
//! file first and are renamed over the old one, so a crash can't leave half a file.
//!
//! Node runs one thing at a time, so a read-modify-write in the reference can't interleave with
//! another. Here requests run in parallel, so [`Store::update`] does the read-modify-write under a
//! lock, and plain writes take the same lock (two writers would otherwise share a temp file name).

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl Store {
    /// Opens (and creates) the data folder, as store.js does when it loads.
    pub fn new(dir: impl Into<PathBuf>) -> std::io::Result<Store> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Store { dir, lock: Arc::new(Mutex::new(())) })
    }

    /// `DATA_DIR`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.json"))
    }

    /// `read(name, fallback)`: the parsed file, or `fallback` if it is missing or not valid JSON.
    pub fn read(&self, name: &str, fallback: Value) -> Value {
        std::fs::read(self.path(name))
            .ok()
            .and_then(|b| crate::jsjson::parse(&String::from_utf8_lossy(&b)).ok())
            .unwrap_or(fallback)
    }

    /// `write(name, value)`.
    pub fn write(&self, name: &str, value: &Value) -> std::io::Result<()> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.write_locked(name, value)
    }

    /// Read, change and write back one file with no other write in between. Returns what was saved.
    pub fn update(
        &self,
        name: &str,
        fallback: Value,
        f: impl FnOnce(Value) -> Value,
    ) -> std::io::Result<Value> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let next = f(self.read(name, fallback));
        self.write_locked(name, &next)?;
        Ok(next)
    }

    fn write_locked(&self, name: &str, value: &Value) -> std::io::Result<()> {
        let file = self.path(name);
        let tmp = PathBuf::from(format!("{}.{}.tmp", file.display(), std::process::id()));
        let text = crate::jsjson::stringify_pretty(value);
        std::fs::write(&tmp, &text)?;
        if let Err(e) = std::fs::rename(&tmp, &file) {
            // Windows refuses to rename over a file that antivirus or the indexer has open.
            // Fall back to writing in place rather than losing the save.
            if e.kind() != std::io::ErrorKind::PermissionDenied && e.raw_os_error() != Some(16) {
                return Err(e);
            }
            std::fs::write(&file, &text)?;
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("qt-store-{}-{}", std::process::id(), uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn read_write_round_trip_and_format() {
        let d = temp();
        let s = Store::new(d.join("data")).unwrap();
        assert_eq!(s.read("state", json!({})), json!({}));
        s.write("state", &json!({ "watchlists": { "Main": ["BINANCE:BTCUSDT"] }, "n": 1.0 })).unwrap();
        let text = std::fs::read_to_string(s.path("state")).unwrap();
        assert_eq!(text, "{\n  \"watchlists\": {\n    \"Main\": [\n      \"BINANCE:BTCUSDT\"\n    ]\n  },\n  \"n\": 1\n}");
        assert_eq!(s.read("state", json!(null))["n"], json!(1));
        std::fs::write(s.path("bad"), "{nope").unwrap();
        assert_eq!(s.read("bad", json!([])), json!([]));
        let saved = s
            .update("state", json!({}), |mut v| {
                v["x"] = json!(2);
                v
            })
            .unwrap();
        assert_eq!(saved["x"], json!(2));
        assert!(std::fs::read_dir(s.dir()).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
        std::fs::remove_dir_all(d).unwrap();
    }
}
