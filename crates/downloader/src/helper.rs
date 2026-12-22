//! Bridge to `scripts/hongguo.mjs` (Node + openhongguo SDK).

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use ai_dub_core::helper::{run_helper, script_spec, HelperSpec};
use ai_dub_core::util;
use ai_dub_core::{AppConfig, EpisodeMeta, SeriesMeta};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HelperFailure {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NodeSeries {
    pub id: String,
    pub title: String,
    pub description: String,
    pub cover_url: String,
    pub episode_count: u32,
    pub labels: Vec<String>,
    pub season_index: Option<u32>,
    pub is_multi_season: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NodeEpisode {
    pub id: String,
    pub series_id: String,
    pub number: u32,
    pub title: String,
    pub playable: bool,
    pub vertical: bool,
    pub cover_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NodeStream {
    pub definition: String,
    pub quality: String,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub bitrate: u64,
    pub size: u64,
    pub url: String,
    pub backup_url: String,
    pub hls: bool,
    pub dash: bool,
    pub protected: bool,
    pub encryption: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NodePlayback {
    pub protected: bool,
    pub duration_seconds: f64,
    pub streams: Vec<NodeStream>,
    pub content_key: Option<String>,
    pub content_key_version: Option<Value>,
    pub content_key_error: Option<HelperFailure>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NodeSearchItem {
    pub id: String,
    pub title: String,
    pub description: String,
    pub cover_url: String,
    pub episode_count: u32,
}

#[derive(Deserialize)]
struct HelperEnvelope {
    ok: bool,
    #[serde(default)]
    error: Option<HelperFailure>,
    #[serde(flatten)]
    rest: serde_json::Map<String, Value>,
}

fn unique_tag() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{nanos}-{}", std::process::id())
}

/// Run `hongguo.mjs` with `args` and return the parsed JSON envelope's remaining fields.
pub async fn run_node<F>(
    cfg: &AppConfig,
    args_dir: &Path,
    profile: Option<&Path>,
    args: &Value,
    mut on_progress: F,
) -> anyhow::Result<serde_json::Map<String, Value>>
where
    F: FnMut(f32, String) + Send,
{
    let script = cfg.script("hongguo.mjs");
    if !script.is_file() {
        bail!("node helper not found: {}", script.display());
    }
    let tag = unique_tag();
    let args_file = args_dir.join(format!("hongguo-args-{tag}.json"));
    let out_file = args_dir.join(format!("hongguo-out-{tag}.json"));
    std::fs::create_dir_all(args_dir).ok();
    let mut args_with_profile = args.clone();
    if let (Some(p), Some(obj)) = (profile, args_with_profile.as_object_mut()) {
        obj.insert("profile".into(), Value::String(p.to_string_lossy().to_string()));
    }
    util::write_json(&args_file, &args_with_profile)?;
    let _ = std::fs::remove_file(&out_file);

    let mut spec: HelperSpec = script_spec(&cfg.node, &script, &args_file, &out_file);
    // Custom dependency location chosen at first-run setup.
    let node_modules = cfg.node_modules_dir();
    if node_modules.is_dir() {
        spec = spec.env("AI_DUB_NODE_MODULES", node_modules.to_string_lossy().to_string());
    }
    if let Ok(dir) = cfg.resolve_scripts_dir().canonicalize() {
        spec = spec
            .cwd(dir)
            .env("NODE_PATH", node_modules.to_string_lossy().to_string());
    }
    if let Some(parent) = profile.and_then(|p| p.parent()) {
        std::fs::create_dir_all(parent).ok();
    }

    let result = run_helper(&spec, |p, m| on_progress(p, m))
        .await
        .with_context(|| format!("node helper `{}` failed", args.get("cmd").and_then(|c| c.as_str()).unwrap_or("?")));
    let _ = std::fs::remove_file(&args_file);

    let out_exists = out_file.is_file();
    let envelope: Option<HelperEnvelope> = if out_exists {
        util::read_json(&out_file).ok()
    } else {
        None
    };
    let _ = std::fs::remove_file(&out_file);

    match envelope {
        Some(env) if env.ok => Ok(env.rest),
        Some(env) => {
            let failure = env.error.unwrap_or(HelperFailure {
                code: "UNKNOWN".into(),
                message: "helper reported ok=false".into(),
                retryable: false,
            });
            Err(anyhow!(
                "HONGGUO_SDK:{}||{}||{}",
                failure.code,
                failure.retryable,
                failure.message
            ))
        }
        None => match result {
            Ok(()) => Err(anyhow!("hongguo helper exited 0 but wrote no output file")),
            Err(e) => Err(anyhow!("{e:#}")),
        },
    }
}

/// Parse a `HONGGUO_SDK:<code>||<retryable>||<message>` error produced above.
pub fn parse_sdk_failure(err: &anyhow::Error) -> Option<HelperFailure> {
    let text = format!("{err:#}");
    let pos = text.find("HONGGUO_SDK:")?;
    let rest = &text[pos + "HONGGUO_SDK:".len()..];
    let rest = rest.lines().next().unwrap_or(rest);
    let mut parts = rest.splitn(3, "||");
    let code = parts.next().unwrap_or("UNKNOWN").trim().to_string();
    let retryable = parts.next().unwrap_or("false").trim() == "true";
    let message = parts.next().unwrap_or("").trim().to_string();
    Some(HelperFailure { code, message, retryable })
}

/// `search` via the openhongguo SDK.
pub async fn search<F>(
    cfg: &AppConfig,
    args_dir: &Path,
    profile: &Path,
    query: &str,
    page_size: u32,
    mut on_progress: F,
) -> anyhow::Result<Vec<NodeSearchItem>>
where
    F: FnMut(f32, String) + Send,
{
    let args = serde_json::json!({
        "cmd": "search",
        "query": query,
        "page_size": page_size,
        "device_resets": 0,
    });
    let rest = run_node(cfg, args_dir, Some(profile), &args, &mut on_progress).await?;
    let items: Vec<NodeSearchItem> = serde_json::from_value(rest.get("items").cloned().unwrap_or(Value::Array(vec![])))
        .unwrap_or_default();
    Ok(items)
}

/// `series` + `episodes` via the openhongguo SDK.
pub async fn series_and_episodes<F>(
    cfg: &AppConfig,
    args_dir: &Path,
    profile: &Path,
    series_id: &str,
    mut on_progress: F,
) -> anyhow::Result<(NodeSeries, Vec<NodeEpisode>)>
where
    F: FnMut(f32, String) + Send,
{
    let args = serde_json::json!({
        "cmd": "series",
        "series_id": series_id,
        "device_resets": 0,
    });
    let rest = run_node(cfg, args_dir, Some(profile), &args, &mut on_progress).await?;
    let series: NodeSeries = serde_json::from_value(rest.get("series").cloned().unwrap_or(Value::Null))
        .context("hongguo helper returned no series")?;
    let episodes: Vec<NodeEpisode> = serde_json::from_value(rest.get("episodes").cloned().unwrap_or(Value::Array(vec![])))
        .unwrap_or_default();
    Ok((series, episodes))
}

/// `resolve` playback model via the openhongguo SDK.
pub async fn resolve_playback<F>(
    cfg: &AppConfig,
    args_dir: &Path,
    profile: &Path,
    episode_id: &str,
    mut on_progress: F,
) -> anyhow::Result<NodePlayback>
where
    F: FnMut(f32, String) + Send,
{
    let args = serde_json::json!({
        "cmd": "resolve",
        "episode_id": episode_id,
        "device_resets": 1,
    });
    let rest = run_node(cfg, args_dir, Some(profile), &args, &mut on_progress).await?;
    let mut pb: NodePlayback = serde_json::from_value(Value::Object(rest)).unwrap_or_default();
    // Keep only stream URLs that actually exist and are not HLS/DASH manifests.
    pb.streams.retain(|s| s.url.starts_with("http") && !s.hls && !s.dash);
    Ok(pb)
}

pub fn to_series_meta(series: &NodeSeries, series_id: &str) -> SeriesMeta {
    SeriesMeta {
        series_id: if series.id.is_empty() { series_id.to_string() } else { series.id.clone() },
        title: series.title.clone(),
        description: series.description.clone(),
        cover_url: series.cover_url.clone(),
        episode_count: series.episode_count,
        source: "openhongguo".into(),
        fetched_at: util::now_iso(),
        labels: series.labels.clone(),
        season_index: series.season_index,
        is_multi_season: series.is_multi_season,
    }
}

pub fn to_episode_meta(ep: &NodeEpisode, series_id: &str) -> EpisodeMeta {
    EpisodeMeta {
        number: ep.number,
        id: if ep.id.is_empty() { String::new() } else { ep.id.clone() },
        title: ep.title.clone(),
        playable: ep.playable,
        token: None,
        public_access: false,
        vertical: ep.vertical,
        cover_url: ep.cover_url.clone(),
    }
}

/// Build a `HelperSpec` for a python helper script (used by other crates through core).
pub fn python_spec(program: &str, script: &Path, args_file: &Path, out_file: &Path) -> HelperSpec {
    script_spec(program, script, args_file, out_file)
}
