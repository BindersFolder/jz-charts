//! market-info.js `parseRss` and `decode`: the reference's regex reading of RSS, kept as it is
//! (an exact `<item>` tag, the first `<tag ...>...</tag>` inside it, CDATA markers dropped, five
//! entities decoded in order with `&amp;` first, then tags stripped).

use crate::jsdate::date_parse;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

static ITEM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?s)<item>(.*?)</item>").unwrap());
static CDATA: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"<!\[CDATA\[|\]\]>").unwrap());
static APOS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"&#0?39;|&apos;").unwrap());
static TAG: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"<[^>]+>").unwrap());
static PICK: LazyLock<Mutex<HashMap<String, regex::Regex>>> = LazyLock::new(Default::default);

/// market-info.js `decode(s)`.
pub fn decode(s: &str) -> String {
    let s = CDATA.replace_all(s, "");
    let s = s.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"");
    let s = APOS.replace_all(&s, "'");
    let s = TAG.replace_all(&s, "");
    crate::jsval::trim(&s).to_string()
}

fn pick(block: &str, tag: &str) -> String {
    let re = {
        let mut m = PICK.lock().unwrap_or_else(|e| e.into_inner());
        m.entry(tag.to_string())
            .or_insert_with(|| regex::Regex::new(&format!(r"(?s)<{tag}[^>]*>(.*?)</{tag}>")).unwrap())
            .clone()
    };
    decode(re.captures(block).and_then(|c| c.get(1)).map_or("", |m| m.as_str()))
}

/// market-info.js `parseRss(xml, source)`: `[{ title, url, source, time, summary }]`.
pub fn parse_rss(xml: &str, source: &str) -> Vec<Value> {
    let mut items = Vec::new();
    for m in ITEM.captures_iter(xml) {
        let block = m.get(1).map_or("", |b| b.as_str());
        let title = pick(block, "title");
        if title.is_empty() {
            continue;
        }
        let t = date_parse(&pick(block, "pubDate"));
        items.push(json!({
            "title": title,
            "url": pick(block, "link"),
            "source": source,
            "time": if t.is_nan() || t == 0.0 { Value::Null } else { crate::jsjson::num(t) },
            "summary": crate::providers::symbols::slice_utf16(&pick(block, "description"), 280),
        }));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_like_the_reference() {
        assert_eq!(decode("<![CDATA[ A &amp;lt;b&amp;gt; &#039;x&#39; &apos;y&apos; <p>z</p> ]]>"), "A  'x' 'y' z");
        assert_eq!(decode("&amp;quot;q&amp;quot; &#8217;"), "\"q\" &#8217;");
        let xml = "<rss><item><title>Hi</title><link>u</link><pubDate>Thu, 03 Dec 2026 06:00:00 +0000</pubDate></item><item><title></title></item></rss>";
        let items = parse_rss(xml, "S");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["time"].as_f64(), Some(1796277600000.0));
        assert_eq!(items[0]["summary"], json!(""));
    }
}
