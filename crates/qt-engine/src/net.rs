//! Outgoing HTTP for every module that talks to the internet: one shared client, the reference's
//! `getJson` (providers.js) with its timeout, headers and "host down for a minute" rule, and its
//! `cached()` (a bounded TTL cache that also merges identical requests in flight).
//!
//! * The client is rustls + gzip and honours `HTTPS_PROXY` / `HTTP_PROXY` / `NO_PROXY` (reqwest
//!   reads them itself), which is what proxy.js arranges for Node.
//! * Timeout: `QT_TIMEOUT_MS` (default 10 s) via [`Net::timeout`].
//! * Errors are [`AppError::upstream`] with the reference's texts:
//!   `"<host> isn't reachable from here (trying again in a minute)"`,
//!   `"<host> couldn't be reached (<why>)"`, `"<host> returned HTTP <status>"`.

use crate::error::{AppError, Result};
use futures_util::future::{BoxFuture, FutureExt, Shared};
use indexmap::IndexMap;
use serde_json::Value;
use std::any::Any;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// providers.js `UA`: the browser User-Agent most public sources expect.
pub const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";
/// providers.js `YAHOO`: Yahoo answers 429 to a full browser User-Agent but 200 to a bare one.
pub const YAHOO_HEADERS: &[(&str, &str)] = &[("User-Agent", "Mozilla/5.0")];
/// providers.js `NQ`: what api.nasdaq.com wants to see.
pub const NQ_HEADERS: &[(&str, &str)] = &[("Origin", "https://www.nasdaq.com"), ("Referer", "https://www.nasdaq.com/")];
/// The defaults `fetchJson` sends; per-call headers override them.
pub const DEFAULT_HEADERS: &[(&str, &str)] = &[
    ("User-Agent", UA),
    ("Accept", "application/json, text/plain, */*"),
    ("Accept-Language", "en-US,en;q=0.9"),
];
/// providers.js `CACHE_MAX`.
pub const CACHE_MAX: usize = 400;
const HOST_DOWN_FOR: Duration = Duration::from_secs(60);

type AnyArc = Arc<dyn Any + Send + Sync>;
type SharedFut = Shared<BoxFuture<'static, std::result::Result<AnyArc, AppError>>>;

enum Slot {
    Pending(SharedFut),
    Ready { at: Instant, value: AnyArc },
}

#[derive(Clone)]
pub struct Net {
    client: reqwest::Client,
    timeout: Duration,
    host_down: Arc<Mutex<HashMap<String, Instant>>>,
    cache: Arc<Mutex<IndexMap<String, Slot>>>,
}

impl std::fmt::Debug for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Net").field("timeout", &self.timeout).finish()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Net {
    pub fn new(timeout_ms: u64) -> Net {
        let client = reqwest::Client::builder()
            .gzip(true)
            .build()
            .expect("the HTTP client builds (rustls, no system libraries)");
        Net {
            client,
            timeout: Duration::from_millis(timeout_ms),
            host_down: Default::default(),
            cache: Default::default(),
        }
    }

    /// The shared client, for requests that aren't a plain GET (webhooks, PTQ, POSTs).
    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// `TIMEOUT_MS`.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// `new URL(url).host`: host plus `:port` when the port isn't the scheme's default.
    pub fn host_of(url: &str) -> String {
        match url::Url::parse(url) {
            Ok(u) => match (u.host_str(), u.port()) {
                (Some(h), Some(p)) => format!("{h}:{p}"),
                (Some(h), None) => h.to_string(),
                _ => String::new(),
            },
            Err(_) => String::new(),
        }
    }

    /// Why a request failed, in the words the reference uses: "timed out", or Node's error code
    /// (ECONNREFUSED, ENOTFOUND, ECONNRESET, ...), or the error text.
    pub fn failure_reason(e: &reqwest::Error) -> String {
        if e.is_timeout() {
            return "timed out".into();
        }
        let mut src: Option<&(dyn std::error::Error + 'static)> = Some(e);
        while let Some(s) = src {
            if let Some(io) = s.downcast_ref::<std::io::Error>() {
                use std::io::ErrorKind::*;
                match io.kind() {
                    ConnectionRefused => return "ECONNREFUSED".into(),
                    ConnectionReset => return "ECONNRESET".into(),
                    TimedOut => return "ETIMEDOUT".into(),
                    _ => {}
                }
            }
            let text = s.to_string();
            if text.contains("dns error") || text.contains("failed to lookup address") {
                return "ENOTFOUND".into();
            }
            src = s.source();
        }
        e.to_string()
    }

    /// A GET with the default headers (overridden by `headers`) and the timeout. No status check.
    pub async fn get(&self, url: &str, headers: &[(&str, &str)]) -> std::result::Result<reqwest::Response, reqwest::Error> {
        let mut req = self.client.get(url).timeout(self.timeout);
        for (k, v) in DEFAULT_HEADERS.iter().filter(|(k, _)| !headers.iter().any(|(h, _)| h.eq_ignore_ascii_case(k))) {
            req = req.header(*k, *v);
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        req.send().await
    }

    async fn checked(&self, url: &str, headers: &[(&str, &str)]) -> Result<(String, reqwest::Response)> {
        let host = Self::host_of(url);
        if lock(&self.host_down).get(&host).is_some_and(|until| *until > Instant::now()) {
            return Err(AppError::upstream(format!("{host} isn't reachable from here (trying again in a minute)"), None));
        }
        let res = match self.get(url, headers).await {
            Ok(r) => r,
            Err(e) => {
                lock(&self.host_down).insert(host.clone(), Instant::now() + HOST_DOWN_FOR);
                return Err(AppError::upstream(format!("{host} couldn't be reached ({})", Self::failure_reason(&e)), None));
            }
        };
        lock(&self.host_down).remove(&host);
        if !res.status().is_success() {
            let s = res.status().as_u16();
            return Err(AppError::upstream(format!("{host} returned HTTP {s}"), Some(s)));
        }
        Ok((host, res))
    }

    /// providers.js `getJson(url, headers)`.
    pub async fn get_json(&self, url: &str, headers: &[(&str, &str)]) -> Result<Value> {
        let (host, res) = self.checked(url, headers).await?;
        let text = res
            .text()
            .await
            .map_err(|e| AppError::upstream(format!("{host} couldn't be reached ({})", Self::failure_reason(&e)), None))?;
        crate::jsjson::parse(&text).map_err(|e| AppError::internal(format!("{host} sent something that isn't JSON ({e})")))
    }

    /// Like [`Net::get_json`] but returns the body as text (RSS, CSV).
    pub async fn get_text(&self, url: &str, headers: &[(&str, &str)]) -> Result<String> {
        let (host, res) = self.checked(url, headers).await?;
        res.text()
            .await
            .map_err(|e| AppError::upstream(format!("{host} couldn't be reached ({})", Self::failure_reason(&e)), None))
    }

    /// providers.js `cached(key, ttlMs, fn)`: a fresh hit returns the cached value; a request already
    /// in flight is shared; a failure is not cached. Bounded to [`CACHE_MAX`] entries (oldest
    /// finished ones go first). Values are typed: one key must always hold the same `T`.
    pub async fn cached<T, F>(&self, key: &str, ttl: Duration, make: F) -> Result<T>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let fut = {
            let mut m = lock(&self.cache);
            match m.get(key) {
                Some(Slot::Ready { at, value }) if at.elapsed() < ttl => return downcast::<T>(value),
                Some(Slot::Pending(f)) => f.clone(),
                _ => {
                    if m.len() >= CACHE_MAX {
                        let old: Vec<String> = m
                            .iter()
                            .filter(|(_, s)| matches!(s, Slot::Ready { .. }))
                            .map(|(k, _)| k.clone())
                            .collect();
                        for k in old {
                            if m.len() < CACHE_MAX * 9 / 10 {
                                break;
                            }
                            m.shift_remove(&k);
                        }
                    }
                    let map = self.cache.clone();
                    let k = key.to_string();
                    let job = tokio::spawn(make);
                    let fut: SharedFut = async move {
                        let r = match job.await {
                            Ok(r) => r,
                            Err(e) => Err(AppError::internal(e.to_string())),
                        };
                        let mut m = lock(&map);
                        match r {
                            Ok(v) => {
                                let value: AnyArc = Arc::new(v);
                                m.insert(k, Slot::Ready { at: Instant::now(), value: value.clone() });
                                Ok(value)
                            }
                            Err(e) => {
                                m.shift_remove(&k);
                                Err(e)
                            }
                        }
                    }
                    .boxed()
                    .shared();
                    m.insert(key.to_string(), Slot::Pending(fut.clone()));
                    // Finish and record the result even if every caller goes away.
                    tokio::spawn(fut.clone());
                    fut
                }
            }
        };
        let v = fut.await?;
        downcast::<T>(&v)
    }

    /// Drops one cached entry (or all with `None`).
    pub fn forget(&self, key: Option<&str>) {
        let mut m = lock(&self.cache);
        match key {
            Some(k) => {
                m.shift_remove(k);
            }
            None => m.clear(),
        }
    }
}

fn downcast<T: Clone + 'static>(v: &AnyArc) -> Result<T> {
    v.downcast_ref::<T>()
        .cloned()
        .ok_or_else(|| AppError::internal("cache entry holds a different type (two callers share one cache key)"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn cached_merges_in_flight_and_skips_failures() {
        let net = Net::new(1000);
        let calls = Arc::new(AtomicUsize::new(0));
        let run = |n: Arc<AtomicUsize>| async move {
            n.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok::<_, AppError>(7u32)
        };
        let (a, b) = tokio::join!(
            net.cached("k", Duration::from_secs(5), run(calls.clone())),
            net.cached("k", Duration::from_secs(5), run(calls.clone()))
        );
        assert_eq!((a.unwrap(), b.unwrap()), (7, 7));
        assert_eq!(net.cached("k", Duration::from_secs(5), run(calls.clone())).await.unwrap(), 7);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let e = net.cached::<u32, _>("bad", Duration::from_secs(5), async { Err(AppError::bad_request("no")) }).await;
        assert_eq!(e.unwrap_err().message, "no");
        assert_eq!(net.cached("bad", Duration::from_secs(5), async { Ok(1u32) }).await.unwrap(), 1);
        assert_eq!(Net::host_of("https://api.binance.com/api/v3/ping"), "api.binance.com");
        assert_eq!(Net::host_of("http://127.0.0.1:8787/api"), "127.0.0.1:8787");
    }

    #[tokio::test]
    async fn unreachable_host_is_an_upstream_error_and_rests() {
        let net = Net::new(2000);
        // Port 9 on loopback: nothing listens there.
        let e = net.get_json("http://127.0.0.1:9/x", &[]).await.unwrap_err();
        assert!(e.upstream && e.message.starts_with("127.0.0.1:9 couldn't be reached ("), "{}", e.message);
        let e = net.get_json("http://127.0.0.1:9/x", &[]).await.unwrap_err();
        assert_eq!(e.message, "127.0.0.1:9 isn't reachable from here (trying again in a minute)");
    }
}
