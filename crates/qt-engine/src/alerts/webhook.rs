//! alerts.js `sendWebhook(url, text, payload)`: the POST made when an alert fires.
//!
//! The body depends on where it goes (by `new URL(url).host`): Discord `{ content }`, Slack and
//! Telegram `{ text }`, anything else `{ text, content, alert, event }`. 10-second timeout. Errors
//! carry the text Node's `fetch` gives, which the log keeps as `webhook: "failed: <text>"`.

use serde_json::{json, Map, Value};
use std::time::Duration;

/// `AbortSignal.timeout(10000)`.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// `new URL(url).host`: lower-cased host, plus `:port` when it isn't the scheme's default.
fn url_host(u: &url::Url) -> String {
    match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => String::new(),
    }
}

/// The JSON body sent to `url`. `payload` is `{ alert, event }`. `Err("Invalid URL")` where
/// `new URL(url)` throws.
pub fn body(url: &str, text: &str, payload: Value) -> Result<Value, String> {
    let u = url::Url::parse(url).map_err(|_| "Invalid URL".to_string())?;
    let host = url_host(&u);
    Ok(if host.contains("discord") {
        json!({ "content": text })
    } else if host.contains("slack.com") || host.contains("telegram.org") {
        json!({ "text": text })
    } else {
        let mut m = Map::new();
        m.insert("text".into(), json!(text));
        m.insert("content".into(), json!(text));
        if let Value::Object(p) = payload {
            m.extend(p);
        }
        Value::Object(m)
    })
}

/// Sends it. `Err` is the error's message as Node reports it.
pub async fn send(client: &reqwest::Client, url: &str, text: &str, payload: Value) -> Result<(), String> {
    let b = body(url, text, payload)?;
    let u = url::Url::parse(url).map_err(|_| "Invalid URL".to_string())?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err(format!("Request cannot be constructed from a URL that includes credentials: {url}"));
    }
    let res = client
        .post(u)
        .header("Content-Type", "application/json")
        .body(crate::jsjson::stringify(&b))
        .timeout(TIMEOUT)
        .send()
        .await
        .map_err(|e| if e.is_timeout() { "The operation was aborted due to timeout".to_string() } else { "fetch failed".to_string() })?;
    if !res.status().is_success() {
        return Err(format!("Webhook returned HTTP {}", res.status().as_u16()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_by_destination() {
        let p = json!({ "alert": { "id": "a" }, "event": { "id": "e" } });
        assert_eq!(body("https://discord.com/api/webhooks/1/x", "hi", p.clone()).unwrap(), json!({ "content": "hi" }));
        assert_eq!(body("https://hooks.slack.com/services/x", "hi", p.clone()).unwrap(), json!({ "text": "hi" }));
        assert_eq!(body("https://api.telegram.org/bot1/sendMessage", "hi", p.clone()).unwrap(), json!({ "text": "hi" }));
        assert_eq!(
            crate::jsjson::stringify(&body("http://example.test/h", "hi", p.clone()).unwrap()),
            r#"{"text":"hi","content":"hi","alert":{"id":"a"},"event":{"id":"e"}}"#
        );
        assert_eq!(body("http://[", "hi", p).unwrap_err(), "Invalid URL");
    }
}
