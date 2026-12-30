//! Where things are and how the server starts.
//!
//! Environment (read by [`Config::from_env`]):
//!
//! | variable        | meaning                                                   | default                  |
//! |-----------------|-----------------------------------------------------------|--------------------------|
//! | `QT_ROOT`       | a folder laid out like `reference/` (public/, custom/,    | `.` if it has            |
//! |                 | test/fixtures/, package.json)                             | public/index.html, else `./reference` |
//! | `QT_PUBLIC_DIR` | the screens                                               | `<root>/public`          |
//! | `QT_CUSTOM_DIR` | custom indicator files                                    | `<root>/custom`          |
//! | `QT_DATA_DIR`   | saved state, alerts, keys, imports                        | `<root>/data`            |
//! | `HOST`          | address to listen on                                      | `127.0.0.1`              |
//! | `PORT`          | first port to try (the next 20 are tried if it's taken)   | `3877`                   |
//! | `QT_OFFLINE`    | `1`: serve the test fixtures instead of live market data  | off                      |
//! | `QT_TIMEOUT_MS` | upstream request timeout                                  | `10000`                  |
//!
//! Port 3877, not the original's 3777, so both can run side by side.

use std::path::{Component, Path, PathBuf};

pub const DEFAULT_PORT: u16 = 3877;
pub const DEFAULT_PORT_TRIES: u16 = 20;

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    /// The first port tried.
    pub port: u16,
    /// How many further ports are tried when one is in use (server.js `start(port, tries = 20)`).
    pub port_tries: u16,
    pub root: PathBuf,
    pub public_dir: PathBuf,
    pub custom_dir: PathBuf,
    pub data_dir: PathBuf,
    /// `test/fixtures` under the root: offline mode's market data.
    pub fixtures_dir: PathBuf,
    pub offline: bool,
    /// The app version reported by /api/health and the banner (`version` in `<root>/package.json`).
    pub version: String,
    /// What /api/health reports as `root`.
    pub root_label: String,
    /// Upstream request timeout (`QT_TIMEOUT_MS`, default 10 s).
    pub timeout_ms: u64,
}

impl Config {
    /// A config for a root folder laid out like `reference/`, with every default applied.
    pub fn for_root(root: impl AsRef<Path>) -> Config {
        let root = absolute(root.as_ref());
        let version = std::fs::read_to_string(root.join("package.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v.get("version").and_then(|v| v.as_str()).map(String::from))
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        Config {
            host: "127.0.0.1".into(),
            port: DEFAULT_PORT,
            port_tries: DEFAULT_PORT_TRIES,
            public_dir: root.join("public"),
            custom_dir: root.join("custom"),
            data_dir: root.join("data"),
            fixtures_dir: root.join("test").join("fixtures"),
            offline: false,
            version,
            root_label: root.display().to_string(),
            timeout_ms: 10_000,
            root,
        }
    }

    /// For tests: offline, reading the screens and fixtures from `root` (e.g. `$QT_REFERENCE`) but
    /// keeping data and custom indicators under `scratch` (created as needed), so nothing is ever
    /// written into `root`. Build a state with `qt_engine::state(cfg).await`.
    pub fn isolated(root: impl AsRef<Path>, scratch: impl AsRef<Path>) -> Config {
        let mut c = Config::for_root(root);
        let s = absolute(scratch.as_ref());
        c.data_dir = s.join("data");
        c.custom_dir = s.join("custom");
        c.offline = true;
        c.port = 0; // any free port
        c
    }

    pub fn from_env() -> Config {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let root = match var("QT_ROOT") {
            Some(r) => PathBuf::from(r),
            None => {
                let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                if cwd.join("public").join("index.html").is_file() {
                    cwd
                } else {
                    cwd.join("reference")
                }
            }
        };
        let mut c = Config::for_root(root);
        if let Some(h) = var("HOST") {
            c.host = h;
        }
        // `Number(process.env.PORT) || 3777`: unset, 0 or junk means the default.
        let p = var("PORT").map(|p| crate::jsval::string_to_number(&p)).unwrap_or(f64::NAN);
        if p.is_finite() && p >= 1.0 && p <= 65535.0 && p.fract() == 0.0 {
            c.port = p as u16;
        }
        if let Some(d) = var("QT_PUBLIC_DIR") {
            c.public_dir = absolute(Path::new(&d));
        }
        if let Some(d) = var("QT_CUSTOM_DIR") {
            c.custom_dir = absolute(Path::new(&d));
        }
        if let Some(d) = var("QT_DATA_DIR") {
            c.data_dir = absolute(Path::new(&d));
        }
        c.offline = std::env::var("QT_OFFLINE").as_deref() == Ok("1");
        let t = var("QT_TIMEOUT_MS").map(|t| crate::jsval::string_to_number(&t)).unwrap_or(f64::NAN);
        if t.is_finite() && t > 0.0 {
            c.timeout_ms = t as u64;
        }
        c
    }

    /// True when the server listens on loopback only (server.js: HOST is 127.0.0.1 or localhost).
    pub fn loopback_only(&self) -> bool {
        self.host == "127.0.0.1" || self.host == "localhost"
    }
}

/// An absolute, lexically normalised path (no symlinks resolved: static file checks compare
/// prefixes of this exact path, like path.join/path.normalize in Node).
pub fn absolute(p: &Path) -> PathBuf {
    let p = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(p)
    };
    normalize(&p)
}

/// Lexical normalisation: drops `.`, resolves `..` against the path itself, never touches the disk.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}
