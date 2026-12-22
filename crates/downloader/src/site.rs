//! Public web endpoints of hongguoduanju.com used for the dashboard and for the
//! anonymous 360p playback fallback. No login, no request signing.

use anyhow::{anyhow, bail, Context};
use serde::Deserialize;
use serde_json::Value;

pub const SITE_ORIGIN: &str = "https://hongguoduanju.com";
pub const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Content tabs shown on the site's category pages. `content_type=0`/empty is the
/// mixed recommendation feed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentTab {
    pub key: &'static str,
    pub label: &'static str,
    pub content_type: &'static str,
}

pub const CONTENT_TABS: &[ContentTab] = &[
    ContentTab { key: "recommended", label: "Recommended", content_type: "0" },
    ContentTab { key: "ai-drama", label: "AI drama", content_type: "4" },
    ContentTab { key: "real-drama", label: "Real drama", content_type: "1" },
    ContentTab { key: "comic-drama", label: "Comic drama", content_type: "3" },
    ContentTab { key: "comic", label: "Comic", content_type: "2" },
];

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct BrowseItem {
    pub series_id: String,
    pub series_name: String,
    pub series_cover: String,
    pub series_intro: String,
    pub tags: Vec<String>,
    pub episode_cnt: u32,
    pub accessible_episode_cnt: u32,
    pub episode_right_text: String,
    pub rating: f32,
    /// `v1_...` tokens when the feed includes them (usually empty).
    pub vid_list: Vec<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BrowsePage {
    pub items: Vec<BrowseItem>,
    pub total: u32,
    pub page_num: u32,
    pub page_size: u32,
    pub has_more: bool,
    pub content_type: String,
}

#[derive(Deserialize)]
struct CategoryResp {
    #[serde(default, rename = "isSuccess")]
    is_success: bool,
    #[serde(default, rename = "recommendList")]
    recommend_list: Option<Vec<Value>>,
    #[serde(default)]
    total: Option<u32>,
    #[serde(default, rename = "pageNum")]
    page_num: Option<u32>,
    #[serde(default, rename = "pageSize")]
    page_size: Option<u32>,
    #[serde(default, rename = "hasMore")]
    has_more: Option<bool>,
}

fn str_of(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn u32_of(v: &Value, key: &str) -> u32 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0) as u32,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn f32_of(v: &Value, key: &str) -> f32 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) as f32,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn strings_of(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| match x {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_browse_item(v: &Value) -> BrowseItem {
    let mut episode_cnt = u32_of(v, "episode_cnt");
    let right_text = str_of(v, "episode_right_text");
    if episode_cnt == 0 {
        // e.g. "全142集" / "更新至第12集" — take the first run of digits.
        let digits: String = right_text
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit())
            .collect();
        episode_cnt = digits.parse().unwrap_or(0);
    }
    BrowseItem {
        series_id: str_of(v, "series_id"),
        series_name: str_of(v, "series_name"),
        series_cover: str_of(v, "series_cover"),
        series_intro: str_of(v, "series_intro"),
        tags: strings_of(v, "tags"),
        episode_cnt,
        accessible_episode_cnt: u32_of(v, "accessible_episode_cnt"),
        episode_right_text: right_text,
        rating: f32_of(v, "rating"),
        vid_list: strings_of(v, "vid_list"),
    }
}

pub fn browser_http_client() -> reqwest::Client {
    let mut headers = reqwest::header::HeaderMap::new();
    // Load cookies from C:\ai-dub\runtime\cookies.txt if present
    if let Ok(cookie_content) = std::fs::read_to_string("C:\\ai-dub\\runtime\\cookies.txt") {
        let mut cookie_str = String::new();
        for line in cookie_content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 7 {
                let name = parts[5];
                let val = parts[6];
                if !cookie_str.is_empty() {
                    cookie_str.push_str("; ");
                }
                cookie_str.push_str(&format!("{}={}", name, val));
            }
        }
        if !cookie_str.is_empty() {
            if let Ok(val) = reqwest::header::HeaderValue::from_str(&cookie_str) {
                headers.insert(reqwest::header::COOKIE, val);
            }
        }
    }

    reqwest::Client::builder()
        .user_agent(WEB_UA)
        .default_headers(headers)
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(40))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// `GET /api/category/page` — the dashboard feed (24 series per page with covers).
pub async fn browse(http: &reqwest::Client, content_type: &str, page: u32) -> anyhow::Result<BrowsePage> {
    let ct = if content_type == "recommended" { "0" } else { content_type };
    let page = page.max(1);
    let url = format!(
        "{SITE_ORIGIN}/api/category/page?page_num={page}&tab=1&content_type={ct}&sort_type=0"
    );
    let resp = http
        .get(&url)
        .header("Accept", "application/json")
        .header("Referer", format!("{SITE_ORIGIN}/"))
        .send()
        .await
        .context("category/page request failed")?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("category/page returned HTTP {}: {}", status.as_u16(), text.chars().take(200).collect::<String>());
    }
    let parsed: CategoryResp = serde_json::from_str(&text).context("category/page returned invalid JSON")?;
    if !parsed.is_success {
        bail!("category/page reported isSuccess=false");
    }
    let items: Vec<BrowseItem> = parsed
        .recommend_list
        .unwrap_or_default()
        .iter()
        .map(parse_browse_item)
        .filter(|i| !i.series_id.is_empty())
        .collect();
    let page_size = parsed.page_size.unwrap_or(items.len() as u32);
    Ok(BrowsePage {
        total: parsed.total.unwrap_or(items.len() as u32),
        page_num: parsed.page_num.unwrap_or(page),
        page_size,
        has_more: parsed.has_more.unwrap_or(false),
        content_type: ct.to_string(),
        items,
    })
}

/// `GET /player/<series_id>` — the SSR page carries `_ROUTER_DATA` with `seriesDetail`,
/// including `vid_list` (`v1_...` tokens for the publicly accessible episodes).
pub async fn fetch_player_page(http: &reqwest::Client, series_id: &str) -> anyhow::Result<Value> {
    let url = format!("{SITE_ORIGIN}/player/{series_id}");
    let resp = http
        .get(&url)
        .header("Accept", "text/html,application/xhtml+xml")
        .header("Referer", format!("{SITE_ORIGIN}/"))
        .send()
        .await
        .context("player page request failed")?;
    let status = resp.status();
    let html = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("player page returned HTTP {}", status.as_u16());
    }
    extract_router_data(&html).ok_or_else(|| anyhow!("player page has no _ROUTER_DATA"))
}

/// Extract and parse the `_ROUTER_DATA` JSON embedded in a Next.js-style SSR page.
pub fn extract_router_data(html: &str) -> Option<Value> {
    // Preferred: <script id="..._ROUTER_DATA" type="application/json"> {...}</script>
    let mut search_from = 0usize;
    while let Some(rel) = html[search_from..].find("_ROUTER_DATA") {
        let idx = search_from + rel;
        let tag_start = html[..idx].rfind("<script").unwrap_or(idx);
        let after = idx + "_ROUTER_DATA".len();
        if let Some(tag_end_rel) = html[after..].find('>') {
            let tag_end = after + tag_end_rel;
            let open_tag = &html[tag_start..tag_end];
            if open_tag.contains("application/json") || open_tag.contains("data-fn-name") {
                let rest = &html[tag_end + 1..];
                if let Some(close) = rest.find("</script>") {
                    let body = rest[..close].trim();
                    if open_tag.contains("application/json") {
                        if let Ok(v) = serde_json::from_str::<Value>(body) {
                            return Some(v);
                        }
                    } else if let Ok(v) = serde_json::from_str::<Value>(body) {
                        return Some(v);
                    }
                }
            }
            search_from = tag_end;
        } else {
            search_from = after;
        }
    }
    // Fallback: `_ROUTER_DATA = {...};` assignment inside a script.
    if let Some(pos) = html.find("_ROUTER_DATA") {
        let rest = &html[pos..];
        if let Some(eq) = rest.find('=') {
            let after_eq = rest[eq + 1..].trim_start();
            if let Ok(v) = serde_json::from_str::<Value>(take_balanced_json(after_eq).unwrap_or("")) {
                return Some(v);
            }
        }
    }
    None
}

fn take_balanced_json(text: &str) -> Option<&str> {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    for (i, ch) in text.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[..i + ch.len_utf8()]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Recursively find an object containing `vid_list` (the `seriesDetail` record).
pub fn find_series_detail(v: &Value) -> Option<&Value> {
    if v.is_object() && v.get("vid_list").map(|x| x.is_array()).unwrap_or(false) {
        if v.get("series_id").is_some() || v.get("series_name").is_some() || v.get("episode_cnt").is_some() {
            return Some(v);
        }
    }
    match v {
        Value::Object(map) => map.values().find_map(find_series_detail),
        Value::Array(arr) => arr.iter().find_map(find_series_detail),
        _ => None,
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PlayerPageDetail {
    pub series_id: String,
    pub series_name: String,
    pub series_cover: String,
    pub series_intro: String,
    pub episode_cnt: u32,
    pub accessible_episode_cnt: u32,
    pub vid_list: Vec<String>,
    pub protected_playback: bool,
}

pub fn parse_player_detail(router: &Value) -> Option<PlayerPageDetail> {
    let detail = find_series_detail(router)?;
    let vid_list: Vec<String> = detail
        .get("vid_list")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .filter(|s| s.starts_with("v1_") || s.starts_with("v"))
                .collect()
        })
        .unwrap_or_default();
    let episode_cnt = detail
        .get("series_episode_info")
        .and_then(|x| x.get("episode_cnt"))
        .and_then(|x| x.as_u64())
        .map(|x| x as u32)
        .or_else(|| u32_of_opt(detail, "episode_cnt"))
        .unwrap_or(vid_list.len() as u32);
    let accessible = u32_of_opt(detail, "accessible_episode_cnt").unwrap_or(vid_list.len() as u32);
    Some(PlayerPageDetail {
        series_id: str_of(detail, "series_id"),
        series_name: str_of(detail, "series_name"),
        series_cover: str_of(detail, "series_cover"),
        series_intro: str_of(detail, "series_intro"),
        episode_cnt,
        accessible_episode_cnt: accessible,
        vid_list,
        protected_playback: detail.get("protectedPlayback").and_then(|x| x.as_bool()).unwrap_or(false),
    })
}

fn u32_of_opt(v: &Value, key: &str) -> Option<u32> {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_u64().map(|x| x as u32),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct FallbackStream {
    pub main_url: String,
    pub backup_url: Option<String>,
    pub url_expire: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub enum FallbackError {
    /// The episode is outside the anonymous public window (HTTP 403 / public_fallback_unavailable).
    #[error("public fallback unavailable for {item_id}")]
    Unavailable { item_id: String },
    #[error("transient fallback error for {item_id}: {message}")]
    Transient { item_id: String, message: String },
}

impl FallbackError {
    pub fn is_transient(&self) -> bool {
        matches!(self, FallbackError::Transient { .. })
    }
}

#[derive(Deserialize)]
struct FallbackResp {
    #[serde(default)]
    main_url: Option<String>,
    #[serde(default)]
    backup_url: Option<String>,
    #[serde(default)]
    url_expire: Option<Value>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    code: Option<Value>,
}

/// `POST /api/video/protected/fallback-play-info` `{ "item_id": "<numeric id | v1_token>" }`.
/// Works only for public episodes and is flaky (403 `public_fallback_unavailable`
/// sometimes even for public ones) — callers retry.
pub async fn fallback_play_info(http: &reqwest::Client, item_id: &str) -> Result<FallbackStream, FallbackError> {
    let url = format!("{SITE_ORIGIN}/api/video/protected/fallback-play-info");
    let resp = http
        .post(&url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("Referer", format!("{SITE_ORIGIN}/"))
        .json(&serde_json::json!({ "item_id": item_id }))
        .send()
        .await
        .map_err(|e| FallbackError::Transient { item_id: item_id.to_string(), message: e.to_string() })?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if status.as_u16() == 403 {
        return Err(FallbackError::Unavailable { item_id: item_id.to_string() });
    }
    if !status.is_success() {
        // 5xx is transient; other 4xx are not.
        if status.is_server_error() || status.as_u16() == 429 {
            return Err(FallbackError::Transient {
                item_id: item_id.to_string(),
                message: format!("HTTP {}: {}", status.as_u16(), text.chars().take(160).collect::<String>()),
            });
        }
        return Err(FallbackError::Unavailable { item_id: item_id.to_string() });
    }
    let parsed: FallbackResp = serde_json::from_str(&text).map_err(|e| FallbackError::Transient {
        item_id: item_id.to_string(),
        message: format!("invalid JSON: {e}"),
    })?;
    if let Some(err) = parsed.error.as_deref() {
        if err.contains("public_fallback_unavailable") || err.contains("unavailable") {
            return Err(FallbackError::Unavailable { item_id: item_id.to_string() });
        }
        return Err(FallbackError::Transient { item_id: item_id.to_string(), message: err.to_string() });
    }
    if let Some(code) = &parsed.code {
        let nonzero = match code {
            Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
            Value::String(s) => !s.is_empty() && s != "0",
            _ => false,
        };
        if nonzero {
            return Err(FallbackError::Transient {
                item_id: item_id.to_string(),
                message: format!("upstream code {code}"),
            });
        }
    }
    let main_url = match parsed.main_url.as_deref() {
        Some(u) if u.starts_with("http") => u.to_string(),
        _ => return Err(FallbackError::Unavailable { item_id: item_id.to_string() }),
    };
    let url_expire = parsed.url_expire.and_then(|v| match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    });
    Ok(FallbackStream {
        main_url,
        backup_url: parsed.backup_url.filter(|u| u.starts_with("http")),
        url_expire,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_router_data_from_script() {
        let html = r#"<html><head></head><body><script id="x_ROUTER_DATA" type="application/json">{"loaderData":{"player_(series_id)/page":{"seriesDetail":{"series_id":"1","series_name":"T","vid_list":["v1_aaaaaaaa","v1_bbbbbbbb"],"series_episode_info":{"episode_cnt":2},"accessible_episode_cnt":2}}}}</script></body></html>"#;
        let v = extract_router_data(html).unwrap();
        let d = parse_player_detail(&v).unwrap();
        assert_eq!(d.series_name, "T");
        assert_eq!(d.vid_list.len(), 2);
        assert_eq!(d.episode_cnt, 2);
    }

    #[test]
    fn parses_browse_item_fallbacks() {
        let v = serde_json::json!({"series_id":"42","series_name":"N","episode_right_text":"全84集","tags":["a"]});
        let item = parse_browse_item(&v);
        assert_eq!(item.episode_cnt, 84);
        assert_eq!(item.tags, vec!["a"]);
    }
}
