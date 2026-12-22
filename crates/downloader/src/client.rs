//! High-level Hongguo operations: series bundle with public tokens, playback resolution
//! (SDK → public web fallback → optional external resolver), resumable downloads, covers.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use ai_dub_audio::Tools;
use ai_dub_core::util;
use ai_dub_core::{AppConfig, EpisodeMeta, SeriesBundle, SeriesMeta, SeriesPaths};

use crate::helper::{self, NodeSearchItem, NodeStream};
use crate::site::{self, FallbackError};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PlaybackResolution {
    pub url: String,
    pub backup_url: Option<String>,
    /// Origin that produced the URL: "sdk", "web-fallback", "external".
    pub origin: String,
    pub quality: String,
    pub protected: bool,
    pub content_key: Option<String>,
    pub url_expire: Option<i64>,
    pub notes: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    /// The episode is not inside the anonymous public window (no login bypass attempted).
    #[error("{0}")]
    Locked(String),
    #[error("network error: {0}")]
    Transient(String),
}

pub struct Hongguo {
    pub cfg: AppConfig,
    pub http: reqwest::Client,
    pub args_dir: PathBuf,
    pub profile: PathBuf,
}

impl Hongguo {
    pub fn new(cfg: AppConfig, args_dir: PathBuf, profile: PathBuf) -> Self {
        Self {
            cfg,
            http: site::browser_http_client(),
            args_dir,
            profile,
        }
    }

    pub async fn search<F>(&self, query: &str, page_size: u32, on_progress: F) -> anyhow::Result<Vec<NodeSearchItem>>
    where
        F: FnMut(f32, String) + Send,
    {
        helper::search(&self.cfg, &self.args_dir, &self.profile, query, page_size, on_progress).await
    }
}

/// Pick the best progressive stream: prefer h264, non-protected is fine (CENC is handled
/// via ffmpeg), highest resolution then bitrate.
fn pick_stream(streams: &[NodeStream]) -> Option<&NodeStream> {
    streams
        .iter()
        .filter(|s| s.url.starts_with("http"))
        .max_by(|a, b| {
            let key = |s: &NodeStream| {
                let codec_rank = if s.codec.to_ascii_lowercase().contains("h264") || s.codec.is_empty() { 1 } else { 0 };
                (codec_rank, s.height, s.bitrate)
            };
            key(a).cmp(&key(b))
        })
}

fn is_numeric_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 30 && id.chars().all(|c| c.is_ascii_digit())
}

async fn run_external_resolver(
    cfg: &AppConfig,
    series_id: &str,
    ep: &EpisodeMeta,
) -> Result<Option<PlaybackResolution>, ResolveError> {
    let cmd = cfg.external_resolver.trim();
    if cmd.is_empty() {
        return Ok(None);
    }
    // Command template: {id} {token} {episode} {series} are substituted; otherwise appended.
    let mut line = cmd.to_string();
    let mut replaced = false;
    for (needle, value) in [
        ("{id}", ep.id.clone()),
        ("{token}", ep.token.clone().unwrap_or_default()),
        ("{episode}", ep.number.to_string()),
        ("{series}", series_id.to_string()),
    ] {
        if line.contains(needle) {
            line = line.replace(needle, &value);
            replaced = true;
        }
    }
    if !replaced {
        line.push(' ');
        line.push_str(&ep.id);
    }
    let is_ps = cfg!(windows);
    let output = if is_ps {
        tokio::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &line])
            .output()
            .await
    } else {
        tokio::process::Command::new("sh").args(["-c", &line]).output().await
    };
    let output = match output {
        Ok(o) => o,
        Err(e) => return Err(ResolveError::Transient(format!("external resolver failed to start: {e}"))),
    };
    if !output.status.success() {
        return Err(ResolveError::Transient(format!(
            "external resolver exited {}",
            output.status
        )));
    }
    let v: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| ResolveError::Transient(format!("external resolver printed invalid JSON: {e}")))?;
    // Accept { streams:[{url, quality, height, ...}], content_key?, protected? } or { url }.
    let mut best: Option<(u64, String, String)> = None;
    if let Some(arr) = v.get("streams").and_then(|x| x.as_array()) {
        for s in arr {
            let Some(url) = s.get("url").and_then(|u| u.as_str()) else { continue };
            if !url.starts_with("http") {
                continue;
            }
            let h = s.get("height").and_then(|h| h.as_u64()).unwrap_or(0);
            let br = s.get("bitrate").and_then(|h| h.as_u64()).unwrap_or(0);
            let q = s.get("quality").and_then(|q| q.as_str()).unwrap_or("").to_string();
            if best.as_ref().map(|(sc, _, _)| h * 1_000_000 + br > *sc).unwrap_or(true) {
                best = Some((h * 1_000_000 + br, url.to_string(), q));
            }
        }
    } else if let Some(url) = v.get("url").and_then(|u| u.as_str()) {
        best = Some((0, url.to_string(), "external".into()));
    }
    let Some((_, url, quality)) = best else {
        return Ok(None);
    };
    Ok(Some(PlaybackResolution {
        url,
        backup_url: None,
        origin: "external".into(),
        quality,
        protected: v.get("protected").and_then(|x| x.as_bool()).unwrap_or(false),
        content_key: v.get("content_key").and_then(|x| x.as_str()).map(|s| s.to_string()),
        url_expire: v.get("url_expire").and_then(|x| x.as_i64()),
        notes: Vec::new(),
    }))
}

/// Resolve one episode to a downloadable stream.
///
/// order: openhongguo playback model (only when it returns streams) →
///        public web fallback with the numeric id → same with the v1_ token →
///        optional external resolver → `Locked`.
pub async fn resolve_playback<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    ep: &EpisodeMeta,
    mut on_progress: F,
) -> Result<PlaybackResolution, ResolveError>
where
    F: FnMut(f32, String) + Send,
{
    let http = site::browser_http_client();
    resolve_playback_http(cfg, paths, &http, ep, &mut on_progress).await
}

pub async fn resolve_playback_http<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    http: &reqwest::Client,
    ep: &EpisodeMeta,
    on_progress: &mut F,
) -> Result<PlaybackResolution, ResolveError>
where
    F: FnMut(f32, String) + Send,
{
    let mut notes: Vec<String> = Vec::new();
    let episode = ep.number;

    // 1) openhongguo playback model (anonymous devices are currently limited upstream, but
    //    keep the path in case the SDK regains it or a session profile is supplied).
    if cfg.prefer_open_api && is_numeric_id(&ep.id) {
        on_progress(0.05, "checking openhongguo playback model".into());
        let profile = paths.openhongguo_profile();
        std::fs::create_dir_all(paths.args_dir()).ok();
        match helper::resolve_playback(cfg, &paths.args_dir(), &profile, &ep.id, |p, m| on_progress(0.05 + p * 0.15, m)).await {
            Ok(pb) => {
                if let Some(stream) = pick_stream(&pb.streams) {
                    on_progress(0.2, format!("playback model: {} stream(s)", pb.streams.len()));
                    return Ok(PlaybackResolution {
                        url: stream.url.clone(),
                        backup_url: if stream.backup_url.starts_with("http") { Some(stream.backup_url.clone()) } else { None },
                        origin: "sdk".into(),
                        quality: if stream.quality.is_empty() { stream.definition.clone() } else { stream.quality.clone() },
                        protected: pb.protected || stream.protected,
                        content_key: pb.content_key.clone(),
                        url_expire: None,
                        notes,
                    });
                }
                notes.push("openhongguo SDK returned no streams".into());
            }
            Err(err) => {
                let msg = helper::parse_sdk_failure(&err)
                    .map(|f| format!("{}: {}", f.code, f.message))
                    .unwrap_or_else(|| err.to_string().chars().take(200).collect());
                notes.push(format!("openhongguo SDK: {msg}"));
            }
        }
    }

    // 2) public web fallback. Numeric id first, then the v1_ token.
    let mut candidates: Vec<String> = Vec::new();
    if is_numeric_id(&ep.id) {
        candidates.push(ep.id.clone());
    } else if ep.id.starts_with("v") {
        candidates.push(ep.id.clone());
    }
    if let Some(token) = &ep.token {
        if !token.is_empty() && !candidates.contains(token) {
            candidates.push(token.clone());
        }
    }
    let delays_ms = [0u64, 1500, 3000, 4500];
    for item in &candidates {
        for (attempt, delay) in delays_ms.iter().enumerate() {
            if *delay > 0 {
                tokio::time::sleep(Duration::from_millis(*delay)).await;
            }
            let p = 0.25 + 0.15 * attempt as f32;
            on_progress(p, format!("public fallback via {} (try {})", &item[..item.len().min(10)], attempt + 1));
            match site::fallback_play_info(http, item).await {
                Ok(stream) => {
                    let now = chrono::Utc::now().timestamp();
                    if let Some(exp) = stream.url_expire {
                        if exp > 0 && exp <= now + 3 {
                            notes.push(format!("fallback URL for {item} already expired"));
                            continue;
                        }
                    }
                    let expires_in = stream.url_expire.map(|e| (e - now).max(0)).unwrap_or(0);
                    let quality = if stream.main_url.contains("720p") {
                        "720p".to_string()
                    } else if expires_in > 0 && expires_in < 60 {
                        "360p".to_string()
                    } else {
                        "360p".to_string()
                    };
                    return Ok(PlaybackResolution {
                        url: stream.main_url,
                        backup_url: stream.backup_url,
                        origin: "web-fallback".into(),
                        quality,
                        protected: false,
                        content_key: None,
                        url_expire: stream.url_expire,
                        notes,
                    });
                }
                Err(FallbackError::Unavailable { .. }) => {
                    notes.push(format!("fallback unavailable for {}", &item[..item.len().min(16)]));
                    break; // not transient — try next candidate
                }
                Err(FallbackError::Transient { message, .. }) => {
                    notes.push(format!("fallback transient error (try {}): {message}", attempt + 1));
                    continue;
                }
            }
        }
    }

    // 3) optional external resolver.
    if let Some(res) = run_external_resolver(cfg, &paths.series_id, ep).await? {
        return Ok(res);
    }

    let detail = if notes.is_empty() { String::new() } else { format!(" ({})", util::tail_chars(&notes.join("; "), 240)) };
    Err(ResolveError::Locked(format!(
        "LOCKED: episode {episode} has no public playback source on hongguoduanju.com{detail}"
    )))
}

/// Re-exported for callers that resolved a series elsewhere.
pub async fn resolve_episode_id(
    cfg: &AppConfig,
    series_id: &str,
    episode: u32,
    id: &str,
    token: Option<&str>,
) -> Result<PlaybackResolution, ResolveError> {
    let paths = SeriesPaths::new(series_id);
    let ep = EpisodeMeta {
        number: episode,
        id: id.to_string(),
        token: token.map(|s| s.to_string()),
        public_access: token.is_some(),
        ..Default::default()
    };
    resolve_playback(cfg, &paths, &ep, |_, _| {}).await
}

/// Fetch the full series bundle: openhongguo metadata + all episodes (with covers) merged
/// with the public player page's `v1_` tokens and `accessible_episode_cnt`.
pub async fn fetch_series_bundle<F>(
    cfg: &AppConfig,
    series_id: &str,
    on_progress: &mut F,
) -> anyhow::Result<SeriesBundle>
where
    F: FnMut(f32, String) + Send,
{
    let paths = SeriesPaths::new(series_id);
    paths.ensure_dirs().ok();
    let http = site::browser_http_client();
    on_progress(0.03, "loading series from openhongguo".into());
    let args_dir = paths.args_dir();
    let profile = paths.openhongguo_profile();
    let (helper_res, web_res) = {
        let helper_fut = helper::series_and_episodes(
            cfg,
            &args_dir,
            &profile,
            series_id,
            |p, m| on_progress(0.05 + p * 0.55, m),
        );
        let web_fut = site::fetch_player_page(&http, series_id);
        tokio::join!(helper_fut, web_fut)
    };

    let detail = match &web_res {
        Ok(router) => site::parse_player_detail(router),
        Err(_) => None,
    };

    let (mut meta, episodes): (SeriesMeta, Vec<EpisodeMeta>) = match helper_res {
        Ok((series, eps)) => (
            helper::to_series_meta(&series, series_id),
            eps.iter().map(|e| helper::to_episode_meta(e, series_id)).collect(),
        ),
        Err(err) => {
            // Fall back to whatever the public web page exposes (no numeric ids, only tokens).
            if let Some(d) = &detail {
                let meta = SeriesMeta {
                    series_id: series_id.to_string(),
                    title: d.series_name.clone(),
                    description: d.series_intro.clone(),
                    cover_url: d.series_cover.clone(),
                    episode_count: d.episode_cnt,
                    source: "web".into(),
                    fetched_at: util::now_iso(),
                    labels: vec![],
                    season_index: None,
                    is_multi_season: false,
                };
                let eps = (0..d.vid_list.len())
                    .map(|i| EpisodeMeta {
                        number: (i + 1) as u32,
                        id: d.vid_list[i].clone(),
                        title: format!("Episode {}", i + 1),
                        playable: true,
                        token: Some(d.vid_list[i].clone()),
                        public_access: true,
                        vertical: true,
                        cover_url: String::new(),
                    })
                    .collect();
                (meta, eps)
            } else {
                return Err(err).with_context(|| format!("failed to load series {series_id}"));
            }
        }
    };

    on_progress(0.7, "merging public episode tokens".into());
    let mut episodes = episodes;
    episodes.sort_by_key(|e| e.number);
    let mut token_count = 0usize;
    let mut accessible: u32 = 0;
    if let Some(d) = &detail {
        token_count = d.vid_list.len();
        accessible = d.accessible_episode_cnt.max(d.vid_list.len() as u32);
        for (i, token) in d.vid_list.iter().enumerate() {
            let number = (i + 1) as u32;
            if let Some(ep) = episodes.iter_mut().find(|e| e.number == number) {
                ep.token = Some(token.clone());
            }
        }
        if meta.cover_url.is_empty() {
            meta.cover_url = d.series_cover.clone();
        }
        if meta.title.is_empty() {
            meta.title = d.series_name.clone();
        }
        if meta.description.is_empty() {
            meta.description = d.series_intro.clone();
        }
        if meta.episode_count == 0 {
            meta.episode_count = d.episode_cnt;
        }
    }
    if episodes.len() as u32 > meta.episode_count {
        meta.episode_count = episodes.len() as u32;
    }
    // If the player page could not be read, the first 5 episodes are still anonymously
    // reachable via numeric id in practice; don't over-promise.
    // Hongguoduanju locks episodes beyond the public window without mobile app / account session.
    let default_accessible = if accessible == 0 && detail.is_none() { 5 } else { accessible };
    for ep in episodes.iter_mut() {
        ep.public_access = ep.token.is_some() || ep.number <= default_accessible;
    }
    meta.fetched_at = util::now_iso();
    let bundle = SeriesBundle { meta, episodes };
    if bundle.episodes.is_empty() {
        bail!("series {series_id} has no episodes");
    }
    paths.save_series(&bundle)?;
    on_progress(0.85, format!("{} episodes ({} with public tokens)", bundle.episodes.len(), token_count));
    Ok(bundle)
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DownloadOutcome {
    pub episode: u32,
    pub video_path: String,
    pub origin: String,
    pub quality: String,
    pub protected: bool,
    pub bytes: u64,
    pub url_expire: Option<i64>,
    pub downloaded_at: String,
    pub notes: Vec<String>,
}

fn looks_like_mp4(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut head = [0u8; 64];
    let n = f.read(&mut head).unwrap_or(0);
    head[..n].windows(4).any(|w| w == b"ftyp" || w == b"styp")
}

/// Download with HTTP Range resume into `<dest>.part`, then validate and rename.
async fn download_file<F>(
    http: &reqwest::Client,
    url: &str,
    dest: &Path,
    mut on_progress: F,
) -> anyhow::Result<u64>
where
    F: FnMut(f32, String) + Send,
{
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let part = dest.with_extension(format!(
        "{}.part",
        dest.extension().and_then(|e| e.to_str()).unwrap_or("mp4")
    ));
    let existing = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    let mut req = http
        .get(url)
        .header("Accept-Encoding", "identity")
        .header("Referer", format!("{}/", site::SITE_ORIGIN));
    if existing > 0 {
        req = req.header("Range", format!("bytes={existing}-"));
    }
    let resp = req.send().await.context("download request failed")?;
    let status = resp.status();
    if status.as_u16() == 416 {
        // Everything already downloaded; fall through to validation.
        on_progress(0.95, "already complete".into());
        return Ok(existing);
    }
    if !status.is_success() {
        bail!("download returned HTTP {}", status.as_u16());
    }
    let resuming = status.as_u16() == 206 && existing > 0;
    let content_len = resp.content_length().unwrap_or(0);
    let total = if resuming { existing + content_len } else { content_len };
    let mut file = if resuming {
        tokio::fs::OpenOptions::new().append(true).open(&part).await?
    } else {
        tokio::fs::File::create(&part).await?
    };
    let mut written = if resuming { existing } else { 0u64 };
    let mut last_emit = std::time::Instant::now() - Duration::from_secs(1);
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("download stream interrupted")?;
        file.write_all(&chunk).await?;
        written += chunk.len() as u64;
        if last_emit.elapsed() >= Duration::from_millis(300) {
            last_emit = std::time::Instant::now();
            let p = if total > 0 { (written as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
            on_progress(p, format!("{} / {}", human_bytes(written), if total > 0 { human_bytes(total) } else { "?".into() }));
        }
    }
    file.flush().await?;
    file.sync_all().await.ok();
    drop(file);
    if total > 0 && written < total {
        bail!("download incomplete: {written} of {total} bytes");
    }
    // Validate, then move into place.
    if !looks_like_mp4(&part) {
        let _ = tokio::fs::remove_file(&part).await;
        bail!("downloaded file is not an MP4 (no ftyp header)");
    }
    if written < 20_000 {
        let _ = tokio::fs::remove_file(&part).await;
        bail!("downloaded file is suspiciously small ({written} bytes)");
    }
    if dest.exists() {
        let _ = tokio::fs::remove_file(dest).await;
    }
    tokio::fs::rename(&part, dest).await?;
    on_progress(1.0, format!("saved {} ({})", dest.display(), human_bytes(written)));
    Ok(written)
}

pub fn human_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1e9)
    } else if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else if bytes >= 1000 {
        format!("{:.0} KB", bytes as f64 / 1e3)
    } else {
        format!("{bytes} B")
    }
}

/// Download one episode into `source/epNNN.mp4` (resolves playback first, decrypts CENC
/// streams when a content key is provided, records `source/epNNN.source.json`).
pub async fn download_episode<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    ep: &EpisodeMeta,
    tools: &Tools,
    mut on_progress: F,
) -> anyhow::Result<DownloadOutcome>
where
    F: FnMut(f32, String) + Send,
{
    paths.ensure_dirs()?;
    let final_path = paths.video(ep.number);
    let source_meta = paths.source_json(ep.number);
    if ai_dub_core::util::file_nonempty(&final_path) && looks_like_mp4(&final_path) {
        on_progress(1.0, "already downloaded".into());
        let bytes = std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
        let mut outcome: DownloadOutcome = util::read_json_or(&source_meta, DownloadOutcome::default());
        outcome.episode = ep.number;
        outcome.video_path = final_path.to_string_lossy().to_string();
        outcome.bytes = bytes;
        if outcome.downloaded_at.is_empty() {
            outcome.downloaded_at = util::now_iso();
        }
        return Ok(outcome);
    }

    let http = site::browser_http_client();
    on_progress(0.01, "resolving playback source".into());
    let res = resolve_playback_http(cfg, paths, &http, ep, &mut |p, m| on_progress(p * 0.15, m))
        .await
        .map_err(|e| anyhow!("{e}"))?;

    let mut outcome = DownloadOutcome {
        episode: ep.number,
        video_path: final_path.to_string_lossy().to_string(),
        origin: res.origin.clone(),
        quality: res.quality.clone(),
        protected: res.protected,
        bytes: 0,
        url_expire: res.url_expire,
        downloaded_at: String::new(),
        notes: res.notes.clone(),
    };

    let requires_key = res.protected || res.content_key.is_some();
    let enc_path = paths.source_dir().join(format!("{}.enc.mp4", SeriesPaths::ep_tag(ep.number)));
    let target = if requires_key { &enc_path } else { &final_path };

    let mut url = res.url.clone();
    let mut backup = res.backup_url.clone();
    let mut last_err: Option<anyhow::Error> = None;
    for attempt in 0..2 {
        let cur = if attempt == 0 { url.clone() } else { backup.take().unwrap_or_else(|| url.clone()) };
        match download_file(&http, &cur, target, |p, m| on_progress(0.15 + p * 0.75, m)).await {
            Ok(bytes) => {
                outcome.bytes = bytes;
                last_err = None;
                break;
            }
            Err(e) => {
                last_err = Some(e);
                if attempt == 0 {
                    on_progress(0.2, "primary URL failed — retrying backup/resume".into());
                }
            }
        }
    }
    if let Some(e) = last_err {
        return Err(e.context("download failed"));
    }

    if requires_key {
        let Some(key) = res.content_key.as_deref().filter(|k| !k.is_empty()) else {
            bail!("stream is CENC-protected but no content key was returned");
        };
        on_progress(0.92, "decrypting CENC stream".into());
        ai_dub_audio::decrypt_cenc(tools, &enc_path, key, &final_path)
            .await
            .context("CENC decryption failed")?;
        let _ = tokio::fs::remove_file(&enc_path).await;
        if !looks_like_mp4(&final_path) {
            bail!("decrypted output is not a valid MP4");
        }
        outcome.bytes = std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
        outcome.protected = false;
    }
    outcome.downloaded_at = util::now_iso();
    outcome.video_path = final_path.to_string_lossy().to_string();
    util::write_json(&source_meta, &outcome)?;
    on_progress(1.0, format!("{} ready ({})", SeriesPaths::ep_tag(ep.number), human_bytes(outcome.bytes)));
    Ok(outcome)
}

/// Cache a cover image at `dest` (no-op when already cached and non-empty).
pub async fn fetch_cover(http: &reqwest::Client, url: &str, dest: &Path) -> anyhow::Result<PathBuf> {
    if util::file_nonempty(dest) {
        return Ok(dest.to_path_buf());
    }
    if url.trim().is_empty() {
        bail!("empty cover url");
    }
    let resp = http
        .get(url)
        .header("Accept", "image/avif,image/webp,image/png,image/jpeg,image/*")
        .send()
        .await
        .context("cover request failed")?;
    if !resp.status().is_success() {
        bail!("cover returned HTTP {}", resp.status().as_u16());
    }
    let bytes = resp.bytes().await.context("cover read failed")?;
    if bytes.len() < 200 {
        bail!("cover too small ({} bytes)", bytes.len());
    }
    // Normalise the extension by magic bytes so the image decoder gets the right format.
    let is_png = bytes.starts_with(&[0x89, b'P', b'N', b'G']);
    let is_webp = bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    let is_gif = bytes.starts_with(b"GIF8");
    let is_jpeg = bytes.starts_with(&[0xFF, 0xD8]);
    if !(is_png || is_webp || is_gif || is_jpeg) {
        bail!("cover is not a recognised image");
    }
    let final_dest = if is_png {
        dest.with_extension("png")
    } else if is_webp {
        dest.with_extension("webp")
    } else if is_gif {
        dest.with_extension("gif")
    } else {
        dest.with_extension("jpg")
    };
    util::atomic_write(&final_dest, &bytes)?;
    Ok(final_dest)
}

/// Normalise a (possibly empty) cover cache name.
pub fn cover_cache_path(dir: &Path, key: &str) -> PathBuf {
    let safe: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    dir.join(format!("{safe}.img"))
}

#[allow(dead_code)]
fn unused(_: Option<&dyn Fn()>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_best_stream() {
        let mk = |h: u32, br: u64, codec: &str, url: &str| NodeStream {
            height: h,
            bitrate: br,
            codec: codec.into(),
            url: url.into(),
            ..Default::default()
        };
        let streams = vec![
            mk(720, 1000, "hevc", "https://a"),
            mk(1080, 500, "h264", "https://b"),
            mk(1080, 900, "h264", "https://c"),
            mk(2160, 900, "hevc", "https://d"),
        ];
        assert_eq!(pick_stream(&streams).unwrap().url, "https://c");
    }

    #[test]
    fn numeric_id() {
        assert!(is_numeric_id("7720239534608223256"));
        assert!(!is_numeric_id("v1_abc"));
        assert!(!is_numeric_id(""));
    }
}
