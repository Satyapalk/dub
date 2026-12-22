//! TTS stage: per-line synthesis with speaker-cloned VoxCPM2 voices (or edge-tts fixed
//! voices per speaker for languages VoxCPM2 does not cover), timing fit (speed-up up to
//! `max_speedup`), 48 kHz dub-track assembly, and the clone-similarity audit.

pub mod voices;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use ai_dub_audio::{apply_tempo, assemble_track, read_wav, to_mono_at, track_duration_ms, write_wav_mono16, Tools, TrackClip};
use ai_dub_core::helper::{run_helper, script_spec, HelperSpec};
use ai_dub_core::util;
use ai_dub_core::{AppConfig, SeriesPaths};
use ai_dub_diarize::{compare_clips, VoiceRegistry};
use ai_dub_translate::TranslatedEpisode;

pub use voices::{edge_voice_for_speaker, edge_voices_for};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TtsLineResult {
    pub id: usize,
    pub speaker: u32,
    pub character: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub slot_ms: u64,
    pub text: String,
    pub source: String,
    /// "voxcpm" | "edge" | "none"
    pub engine: String,
    pub voice: String,
    pub wav: String,
    pub raw_duration_ms: u64,
    /// Tempo factor applied (1.0 = none).
    pub speed: f32,
    pub fitted_duration_ms: u64,
    pub placed_start_ms: u64,
    pub placed_end_ms: u64,
    pub overflow_ms: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TtsReport {
    pub episode: u32,
    pub language: String,
    pub engine_requested: String,
    pub engine_used: String,
    pub fallback_used: bool,
    pub fallback_reason: Option<String>,
    pub device_used: String,
    pub sample_rate: u32,
    pub track_wav: String,
    pub track_duration_ms: u64,
    pub total_lines: usize,
    pub ok_lines: usize,
    pub failed_lines: usize,
    pub sped_lines: usize,
    pub overflow_lines: usize,
    pub lines: Vec<TtsLineResult>,
    pub errors: Vec<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CloneSpeakerAudit {
    pub speaker: u32,
    pub character: String,
    pub ref_wav: String,
    pub sample_wav: String,
    pub cosine: Option<f32>,
    /// "pass" | "warn" | "na"
    pub verdict: String,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CloneAudit {
    pub engine: String,
    pub threshold: f32,
    /// "pass" | "warn" | "fail" | "na"
    pub verdict: String,
    pub speakers: Vec<CloneSpeakerAudit>,
    pub audited_at: String,
    pub note: String,
}

/// True when a VoxCPM2 model directory can be found for the configured location.
pub fn voxcpm_model_ready(cfg: &AppConfig) -> bool {
    let explicit = cfg.tts.model_path.trim();
    if !explicit.is_empty() {
        return std::path::Path::new(explicit).join("config.json").is_file();
    }
    let base = cfg.effective_voxcpm_dir();
    let pm = std::path::Path::new(&base).join("pretrained_models");
    if let Ok(entries) = std::fs::read_dir(&pm) {
        for entry in entries.flatten() {
            if entry.path().join("config.json").is_file() {
                return true;
            }
        }
    }
    std::path::Path::new(&base).join("config.json").is_file()
}

fn parse_lines(value: &Value) -> Vec<Value> {
    value.get("lines").and_then(|l| l.as_array()).cloned().unwrap_or_default()
}

#[derive(Clone, Debug, Default)]
struct SynthLine {
    engine: String,
    voice: String,
    wav: Option<PathBuf>,
    duration_ms: u64,
    error: Option<String>,
}

async fn synth_voxcpm<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    lines: &[(usize, String, PathBuf, String)], // id, text, ref wav, ref_text
    on_progress: &mut F,
) -> anyhow::Result<(HashMap<usize, SynthLine>, String, bool, Option<String>)>
where
    F: FnMut(f32, String) + Send,
{
    let mut out_map: HashMap<usize, SynthLine> = HashMap::new();
    if lines.is_empty() {
        return Ok((out_map, String::new(), false, None));
    }
    let script = cfg.script("tts_voxcpm.py");
    if !script.is_file() {
        bail!("VoxCPM helper not found: {}", script.display());
    }
    let out_dir = paths.tts_lines_dir(episode, &cfg.target_language);
    let args = serde_json::json!({
        "out_dir": out_dir.to_string_lossy(),
        "out": paths.tts_dir().join(format!("{}.voxcpm.json", SeriesPaths::ep_tag(episode))).to_string_lossy(),
        "voxcpm_dir": cfg.effective_voxcpm_dir(),
        "model_path": cfg.tts.model_path,
        "device": cfg.tts.device,
        "cfg_value": cfg.tts.cfg_value,
        "inference_timesteps": cfg.tts.inference_timesteps,
        "normalize": cfg.tts.normalize,
        "lines": lines.iter().map(|(id, text, ref_wav, ref_text)| json!({
            "id": *id, "text": text, "ref_wav": ref_wav.to_string_lossy(), "ref_text": ref_text,
        })).collect::<Vec<_>>(),
    });
    let out_file = cfg_out_json(&args);
    let args_file = paths.args_dir().join(format!("voxcpm-{}.args.json", SeriesPaths::ep_tag(episode)));
    util::write_json(&args_file, &args)?;
    let _ = std::fs::remove_file(&out_file);

    let spec: HelperSpec = script_spec(&cfg.effective_python(), &script, &args_file, &out_file)
        .with_envs(&cfg.helper_env())
        .timeout(Duration::from_secs(60 * 60 * 4));
    let run_result = run_helper(&spec, |p, m| on_progress(p, m)).await;
    let _ = std::fs::remove_file(&args_file);

    let value: Value = match util::read_json(&out_file) {
        Ok(v) => v,
        Err(_) => {
            let msg = match run_result {
                Err(e) => format!("VoxCPM helper failed: {e}"),
                Ok(()) => "VoxCPM helper exited without writing output".to_string(),
            };
            for (id, _, _, _) in lines {
                out_map.insert(*id, SynthLine { engine: "voxcpm".into(), wav: None, error: Some(msg.clone()), ..Default::default() });
            }
            return Ok((out_map, String::new(), false, Some(msg)));
        }
    };
    let device_used = value.get("device_used").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let fallback_used = value.get("fallback_used").and_then(|x| x.as_bool()).unwrap_or(false);
    let top_error = if value.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        None
    } else {
        Some(
            value
                .pointer("/error/message")
                .and_then(|x| x.as_str())
                .unwrap_or("VoxCPM synthesis failed")
                .chars()
                .take(400)
                .collect::<String>(),
        )
    };
    for item in parse_lines(&value) {
        let Some(id) = item.get("id").and_then(|v| v.as_u64()) else { continue };
        let id = id as usize;
        let err = item.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()).or_else(|| top_error.clone());
        let wav = item.get("wav").and_then(|w| w.as_str()).map(PathBuf::from).filter(|p| p.is_file());
        let duration_ms = item.get("duration_ms").and_then(|d| d.as_u64()).unwrap_or(0);
        let error = if wav.is_some() && err.is_none() { None } else { Some(err.unwrap_or_else(|| "VoxCPM produced no audio".into())) };
        out_map.insert(
            id,
            SynthLine { engine: "voxcpm".into(), voice: String::new(), wav: if error.is_none() { wav } else { None }, duration_ms, error },
        );
    }
    for (id, _, _, _) in lines {
        out_map.entry(*id).or_insert_with(|| SynthLine {
            engine: "voxcpm".into(),
            error: Some(top_error.clone().unwrap_or_else(|| "line missing from VoxCPM result".into())),
            ..Default::default()
        });
    }
    Ok((out_map, device_used, fallback_used, top_error))
}

fn cfg_out_json(args: &Value) -> PathBuf {
    PathBuf::from(args.get("out").and_then(|o| o.as_str()).unwrap_or(""))
}

async fn synth_edge<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    lines: &[(usize, String, String)], // id, text, voice
    on_progress: &mut F,
) -> HashMap<usize, SynthLine>
where
    F: FnMut(f32, String) + Send,
{
    let mut out_map: HashMap<usize, SynthLine> = HashMap::new();
    if lines.is_empty() {
        return out_map;
    }
    let script = cfg.script("tts_edge.py");
    if !script.is_file() {
        for (id, _, voice) in lines {
            out_map.insert(
                *id,
                SynthLine { engine: "edge".into(), voice: voice.clone(), error: Some("tts_edge.py not found".into()), ..Default::default() },
            );
        }
        return out_map;
    }
    let out_dir = paths.tts_lines_dir(episode, language);
    let out_file = paths.tts_dir().join(format!("{}.edge.json", SeriesPaths::ep_tag(episode)));
    let args = serde_json::json!({
        "out_dir": out_dir.to_string_lossy(),
        "out": out_file.to_string_lossy(),
        "ffmpeg": cfg.ffmpeg,
        "lines": lines.iter().map(|(id, text, voice)| json!({
            "id": *id, "text": text, "voice": voice, "rate": cfg.tts.edge_rate,
        })).collect::<Vec<_>>(),
    });
    let args_file = paths.args_dir().join(format!("edge-{}.args.json", SeriesPaths::ep_tag(episode)));
    if let Err(e) = util::write_json(&args_file, &args) {
        for (id, _, voice) in lines {
            out_map.insert(*id, SynthLine { engine: "edge".into(), voice: voice.clone(), error: Some(e.to_string()), ..Default::default() });
        }
        return out_map;
    }
    let _ = std::fs::remove_file(&out_file);
    let spec = script_spec(&cfg.effective_python(), &script, &args_file, &out_file)
        .with_envs(&cfg.helper_env())
        .timeout(Duration::from_secs(60 * 60));
    let run_result = run_helper(&spec, |p, m| on_progress(p, m)).await;
    let _ = std::fs::remove_file(&args_file);
    let value: Option<Value> = util::read_json(&out_file).ok();
    match value {
        Some(v) => {
            let top_error = if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                None
            } else {
                Some(v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("edge-tts failed").to_string())
            };
            for (id, _, voice) in lines {
                out_map.entry(*id).or_insert_with(|| SynthLine {
                    engine: "edge".into(),
                    voice: voice.clone(),
                    error: Some(top_error.clone().unwrap_or_else(|| "line missing from edge-tts result".into())),
                    ..Default::default()
                });
            }
            for item in parse_lines(&v) {
                let Some(id) = item.get("id").and_then(|x| x.as_u64()) else { continue };
                let id = id as usize;
                let voice_now = lines.iter().find(|(lid, _, _)| *lid == id).map(|(_, _, v)| v.clone()).unwrap_or_default();
                let err = item.get("error").and_then(|e| e.as_str()).map(|s| s.to_string());
                let wav = item.get("wav").and_then(|w| w.as_str()).map(PathBuf::from).filter(|p| p.is_file());
                let duration_ms = item.get("duration_ms").and_then(|d| d.as_u64()).unwrap_or(0);
                let error = if wav.is_some() && err.is_none() { None } else { Some(err.unwrap_or_else(|| "edge-tts produced no audio".into())) };
                out_map.insert(
                    id,
                    SynthLine { engine: "edge".into(), voice: voice_now, wav: if error.is_none() { wav } else { None }, duration_ms, error },
                );
            }
        }
        None => {
            let msg = match run_result {
                Err(e) => format!("edge-tts helper failed: {e}"),
                Ok(()) => "edge-tts helper exited without output".to_string(),
            };
            for (id, _, voice) in lines {
                out_map.insert(*id, SynthLine { engine: "edge".into(), voice: voice.clone(), error: Some(msg.clone()), ..Default::default() });
            }
        }
    }
    out_map
}

/// Compute the usable time slot for line `i` (in start order): its own cue duration,
/// capped by the gap to the next line start, with a small breathing gap.
pub fn compute_slot_ms(lines: &[(usize, u64, u64)], i: usize) -> u64 {
    let (_, start, end) = lines[i];
    let own = end.saturating_sub(start).max(300);
    if let Some((_, next_start, _)) = lines.get(i + 1) {
        if *next_start > start {
            let gap_window = (next_start - start).saturating_sub(40).max(250);
            return own.min(gap_window).max(250);
        }
    }
    own.max(250)
}

/// Synthesize + fit + assemble the dub track for one episode.
pub async fn synthesize_episode<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    translated: &TranslatedEpisode,
    registry: &VoiceRegistry,
    media_duration_ms: u64,
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<TtsReport>
where
    F: FnMut(f32, String) + Send,
{
    let meta_path = paths.tts_meta(episode, language);
    let track_path = paths.tts_track(episode, language);
    if !force && util::file_nonempty(&meta_path) && util::file_nonempty(&track_path) {
        if let Ok(cached) = util::read_json::<TtsReport>(&meta_path) {
            if cached.language == language && cached.total_lines == translated.lines.len() && cached.failed_lines == 0 {
                on_progress(1.0, "using cached TTS track".into());
                return Ok(cached);
            }
        }
    }
    let mut ordered: Vec<_> = translated.lines.iter().collect();
    ordered.sort_by_key(|l| (l.start_ms, l.id));
    if ordered.is_empty() {
        bail!("no translated lines to synthesize");
    }

    let requested = cfg.tts.engine.trim().to_ascii_lowercase();
    let lang_supported = AppConfig::is_voxcpm_language(language);
    let mut want_vox = match requested.as_str() {
        "edge" => false,
        "voxcpm" => true,
        _ => lang_supported && voxcpm_model_ready(cfg),
    };
    let mut fallback_reason: Option<String> = None;
    if want_vox && !lang_supported {
        want_vox = cfg.tts.fallback_to_edge;
        fallback_reason = Some(format!("VoxCPM2 does not clone {language} — using edge-tts voices"));
    }
    if !want_vox && requested != "edge" && !lang_supported {
        fallback_reason = Some(format!("VoxCPM2 does not cover {language}; edge-tts fixed voice per speaker"));
    }
    let engine_requested = if requested.is_empty() { "auto".to_string() } else { requested.clone() };

    let mut results: HashMap<usize, SynthLine> = HashMap::new();
    let mut device_used = String::new();
    let mut vox_fallback_used = false;

    // ---- VoxCPM2 clone pass ----
    if want_vox {
        let mut vox_lines: Vec<(usize, String, PathBuf, String)> = Vec::new();
        for line in &ordered {
            let profile = registry.speaker(line.speaker);
            let ref_rel = profile.map(|p| p.ref_wav.clone()).unwrap_or_default();
            let ref_abs = paths.root().join(&ref_rel);
            if ref_rel.is_empty() || !ref_abs.is_file() {
                results.insert(
                    line.id,
                    SynthLine {
                        engine: "none".into(),
                        error: Some(format!("speaker {} has no reference clip", line.speaker)),
                        ..Default::default()
                    },
                );
                continue;
            }
            let ref_text = profile.map(|p| p.ref_text.clone()).unwrap_or_default();
            vox_lines.push((line.id, line.text.clone(), ref_abs, ref_text));
        }
        if !vox_lines.is_empty() {
            let n_vox = vox_lines.len();
            match synth_voxcpm(cfg, paths, episode, &vox_lines, &mut |p, m| {
                on_progress(0.03 + p * 0.55, m)
            })
            .await
            {
                Ok((map, device, fb, top_err)) => {
                    device_used = device;
                    vox_fallback_used = fb;
                    if let Some(e) = top_err {
                        fallback_reason = Some(format!("VoxCPM2: {e}"));
                    }
                    let mut failed = 0usize;
                    for (id, v) in map {
                        if v.error.is_some() && v.wav.is_none() {
                            failed += 1;
                        }
                        results.insert(id, v);
                    }
                    if failed == n_vox && n_vox > 0 {
                        want_vox = cfg.tts.fallback_to_edge;
                    } else if failed > 0 {
                        // partial failures are retried with edge below
                    }
                }
                Err(e) => {
                    fallback_reason = Some(format!("VoxCPM2 unavailable: {e}"));
                    want_vox = cfg.tts.fallback_to_edge;
                }
            }
        }
    }

    // ---- edge-tts pass for lines without audio ----
    let mut edge_needed: Vec<(usize, String, String)> = Vec::new();
    for line in &ordered {
        let ok = results.get(&line.id).map(|s| s.wav.is_some() && s.error.is_none()).unwrap_or(false);
        if ok {
            continue;
        }
        let prev_reason = results.get(&line.id).and_then(|s| s.error.clone());
        let allow_edge = requested != "voxcpm" || cfg.tts.fallback_to_edge || prev_reason.as_deref().map(|r| !r.contains("no reference clip")).unwrap_or(true);
        if !allow_edge {
            continue;
        }
        if !lang_supported {
            // always edge for unsupported languages
        }
        let voice = edge_voice_for_speaker(cfg, language, registry, line.speaker);
        if let Some(reason) = prev_reason {
            if !fallback_reason.is_some() && want_vox {
                fallback_reason = Some(format!("some VoxCPM2 lines failed ({reason}) — re-synthesized with edge-tts"));
            }
        }
        edge_needed.push((line.id, line.text.clone(), voice));
    }
    if !edge_needed.is_empty() {
        let edge_map = synth_edge(cfg, paths, episode, language, &edge_needed, &mut |p, m| {
            on_progress(0.58 + p * 0.14, m)
        })
        .await;
        for (id, mut sl) in edge_map {
            // keep old error only when edge also failed
            if sl.wav.is_none() && sl.error.is_none() {
                sl.error = Some("edge-tts produced no audio".into());
            }
            results.insert(id, sl);
        }
    }

    // ---- fit + assemble ----
    let tools = Tools::from_config(cfg);
    let lines_dir = paths.tts_lines_dir(episode, language);
    std::fs::create_dir_all(&lines_dir)?;
    let start_list: Vec<(usize, u64, u64)> = ordered.iter().map(|l| (l.id, l.start_ms, l.end_ms)).collect();
    let total = ordered.len();
    let mut report_lines: Vec<TtsLineResult> = Vec::with_capacity(total);
    let mut clips: Vec<TrackClip> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut used_vox = 0usize;
    let mut used_edge = 0usize;
    let mut sped_lines = 0usize;
    let mut overflow_lines = 0usize;

    for (i, line) in ordered.iter().enumerate() {
        let profile = registry.speaker(line.speaker);
        let character = profile.map(|p| p.character.clone()).unwrap_or_default();
        let slot_ms = compute_slot_ms(&start_list, i);
        let mut entry = TtsLineResult {
            id: line.id,
            speaker: line.speaker,
            character,
            start_ms: line.start_ms,
            end_ms: line.end_ms,
            slot_ms,
            text: line.text.clone(),
            source: line.source.clone(),
            engine: "none".into(),
            ..Default::default()
        };
        let synth = results.get(&line.id);
        let Some(synth) = synth else {
            entry.error = Some("line was not synthesized".into());
            errors.push(format!("line {}: not synthesized", line.id + 1));
            report_lines.push(entry);
            continue;
        };
        entry.engine = synth.engine.clone();
        entry.voice = synth.voice.clone();
        entry.raw_duration_ms = synth.duration_ms;
        entry.error = synth.error.clone();
        let Some(wav_path) = synth.wav.clone() else {
            errors.push(format!("line {}: {}", line.id + 1, synth.error.clone().unwrap_or_else(|| "no audio".into())));
            report_lines.push(entry);
            continue;
        };
        entry.wav = wav_path.to_string_lossy().to_string();
        let raw = match read_wav(&wav_path) {
            Ok(w) => w,
            Err(e) => {
                entry.error = Some(format!("cannot read synthesized wav: {e}"));
                errors.push(format!("line {}: {}", line.id + 1, entry.error.clone().unwrap_or_default()));
                report_lines.push(entry);
                continue;
            }
        };
        let raw_ms = if raw.duration_ms() > 0 { raw.duration_ms() } else { synth.duration_ms };
        entry.raw_duration_ms = raw_ms;
        let mut speed = 1.0f32;
        if raw_ms > slot_ms && slot_ms > 0 {
            speed = (raw_ms as f32 / slot_ms as f32).clamp(1.0, cfg.tts.max_speedup.max(1.0));
        }
        let (mono48, fitted_ms) = if speed > 1.02 {
            let fit_path = lines_dir.join(format!("line_{:04}.fit.wav", line.id));
            match apply_tempo(&tools, &wav_path, &fit_path, speed).await {
                Ok(()) => match read_wav(&fit_path) {
                    Ok(fitted) => {
                        let m = to_mono_at(&fitted, ai_dub_audio::TRACK_SAMPLE_RATE);
                        let ms = (m.len() as u64 * 1000) / ai_dub_audio::TRACK_SAMPLE_RATE as u64;
                        (m, ms)
                    }
                    Err(e) => {
                        entry.error = Some(format!("fitted wav unreadable: {e}"));
                        errors.push(format!("line {}: {}", line.id + 1, entry.error.clone().unwrap_or_default()));
                        report_lines.push(entry);
                        continue;
                    }
                },
                Err(e) => {
                    entry.error = Some(format!("tempo fit failed: {e}"));
                    errors.push(format!("line {}: {}", line.id + 1, entry.error.clone().unwrap_or_default()));
                    report_lines.push(entry);
                    continue;
                }
            }
        } else {
            let m = to_mono_at(&raw, ai_dub_audio::TRACK_SAMPLE_RATE);
            let ms = (m.len() as u64 * 1000) / ai_dub_audio::TRACK_SAMPLE_RATE as u64;
            (m, ms)
        };
        entry.speed = speed;
        entry.fitted_duration_ms = fitted_ms;
        entry.placed_start_ms = line.start_ms;
        entry.placed_end_ms = line.start_ms.saturating_add(fitted_ms);
        entry.overflow_ms = fitted_ms.saturating_sub(slot_ms);
        if speed > 1.02 {
            sped_lines += 1;
        }
        if entry.overflow_ms > 0 {
            overflow_lines += 1;
        }
        if synth.engine == "voxcpm" {
            used_vox += 1;
        } else if synth.engine == "edge" {
            used_edge += 1;
        }
        clips.push(TrackClip { start_ms: line.start_ms, samples: mono48 });
        report_lines.push(entry);
        on_progress(0.72 + 0.18 * (i + 1) as f32 / total as f32, format!("fitting line {}/{}", i + 1, total));
    }

    let track = assemble_track(&clips, media_duration_ms, 250);
    let track_ms = track_duration_ms(&track);
    write_wav_mono16(&track_path, ai_dub_audio::TRACK_SAMPLE_RATE, &track)?;
    on_progress(0.95, "dub track assembled".into());

    let ok_lines = report_lines.iter().filter(|l| l.error.is_none() && !l.wav.is_empty()).count();
    let engine_used = match (used_vox > 0, used_edge > 0) {
        (true, true) => "voxcpm+edge",
        (true, false) => "voxcpm",
        (false, true) => "edge",
        (false, false) => "none",
    }
    .to_string();
    let report = TtsReport {
        episode,
        language: language.to_string(),
        engine_requested,
        engine_used: engine_used.clone(),
        fallback_used: vox_fallback_used || (!want_vox && requested != "edge") || engine_used == "voxcpm+edge" || engine_used == "edge" && requested == "voxcpm",
        fallback_reason,
        device_used,
        sample_rate: ai_dub_audio::TRACK_SAMPLE_RATE,
        track_wav: track_path.to_string_lossy().to_string(),
        track_duration_ms: track_ms,
        total_lines: report_lines.len(),
        ok_lines,
        failed_lines: report_lines.len().saturating_sub(ok_lines),
        sped_lines,
        overflow_lines,
        lines: report_lines,
        errors,
        created_at: util::now_iso(),
    };
    util::write_json(&meta_path, &report)?;
    on_progress(1.0, format!("TTS done: {ok_lines}/{} lines ({engine_used})", report.total_lines));
    Ok(report)
}

/// Clone-similarity audit: picks one synthesized sample per VoxCPM-cloned speaker, saves it
/// under `tts/samples/`, and compares it with the original actor reference clip using the
/// same cam++ model as diarization (cosine similarity).
pub async fn audit_clones<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    report: &TtsReport,
    registry: &VoiceRegistry,
    on_progress: F,
) -> anyhow::Result<CloneAudit>
where
    F: FnMut(f32, String) + Send,
{
    let samples_dir = paths.tts_dir().join("samples");
    std::fs::create_dir_all(&samples_dir)?;
    let mut speakers: Vec<CloneSpeakerAudit> = Vec::new();
    if report.engine_used == "edge" || report.engine_used == "none" {
        for sp in &report.lines {
            let _ = sp;
        }
        let audit = CloneAudit {
            engine: report.engine_used.clone(),
            threshold: cfg.tts.clone_audit_threshold,
            verdict: "na".into(),
            speakers: Vec::new(),
            audited_at: util::now_iso(),
            note: "edge-tts uses fixed stock voices — voice-clone similarity does not apply".into(),
        };
        return Ok(audit);
    }

    // Best sample per speaker: prefer a raw VoxCPM line between 1.5 s and 12 s, the longest one.
    let mut speaker_ids: Vec<u32> = report.lines.iter().filter(|l| l.engine == "voxcpm" && l.error.is_none()).map(|l| l.speaker).collect();
    speaker_ids.sort_unstable();
    speaker_ids.dedup();
    let mut pairs: Vec<(String, PathBuf, PathBuf)> = Vec::new();
    let mut meta: Vec<CloneSpeakerAudit> = Vec::new();
    for sid in speaker_ids {
        let profile = registry.speaker(sid);
        let character = profile.map(|p| p.character.clone()).unwrap_or_default();
        let ref_abs = profile.map(|p| paths.root().join(&p.ref_wav)).unwrap_or_default();
        let candidates: Vec<&TtsLineResult> = report
            .lines
            .iter()
            .filter(|l| l.speaker == sid && l.engine == "voxcpm" && l.error.is_none() && !l.wav.is_empty())
            .collect();
        let best = candidates
            .iter()
            .filter(|l| l.raw_duration_ms >= 1500 && l.raw_duration_ms <= 12000)
            .max_by_key(|l| l.raw_duration_ms)
            .or_else(|| candidates.iter().max_by_key(|l| l.raw_duration_ms));
        let Some(best) = best else { continue };
        if !ref_abs.is_file() {
            meta.push(CloneSpeakerAudit {
                speaker: sid,
                character,
                ref_wav: ref_abs.to_string_lossy().to_string(),
                sample_wav: String::new(),
                cosine: None,
                verdict: "na".into(),
                note: "reference clip missing".into(),
            });
            continue;
        }
        let sample_path = samples_dir.join(format!("{}.spk{sid}_sample.wav", SeriesPaths::ep_tag(episode)));
        if std::fs::copy(&best.wav, &sample_path).is_err() {
            meta.push(CloneSpeakerAudit {
                speaker: sid,
                character,
                ref_wav: ref_abs.to_string_lossy().to_string(),
                sample_wav: String::new(),
                cosine: None,
                verdict: "na".into(),
                note: "could not copy sample".into(),
            });
            continue;
        }
        pairs.push((sid.to_string(), ref_abs.clone(), sample_path.clone()));
        meta.push(CloneSpeakerAudit {
            speaker: sid,
            character,
            ref_wav: ref_abs.to_string_lossy().to_string(),
            sample_wav: sample_path.to_string_lossy().to_string(),
            cosine: None,
            verdict: "warn".into(),
            note: String::new(),
        });
    }
    let scores = compare_clips(cfg, &pairs, on_progress).await?;
    let by_speaker: HashMap<String, f32> = scores.into_iter().collect();
    let threshold = cfg.tts.clone_audit_threshold;
    let mut any_warn = false;
    for m in meta.iter_mut() {
        if let Some(cos) = by_speaker.get(&m.speaker.to_string()) {
            m.cosine = Some(*cos);
            let verdict = if *cos >= threshold { "pass" } else { "warn" };
            if verdict == "warn" {
                any_warn = true;
            }
            m.verdict = verdict.to_string();
            m.note = format!("cam++ cosine {:.2} vs threshold {:.2}", cos, threshold);
        } else if m.cosine.is_none() && m.note.is_empty() {
            m.note = "not compared".into();
        }
    }
    let compared = meta.iter().filter(|m| m.cosine.is_some()).count();
    let verdict = if compared == 0 {
        "na"
    } else if any_warn {
        "warn"
    } else {
        "pass"
    };
    Ok(CloneAudit {
        engine: report.engine_used.clone(),
        threshold,
        verdict: verdict.to_string(),
        speakers: meta,
        audited_at: util::now_iso(),
        note: "cam++ cosine between the original actor reference clip and a synthesized sample — a timbre/accent proxy, not strict identity. Low scores usually mean the reference clip is noisy or very short.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_uses_own_duration_and_caps_by_next_line() {
        let lines = vec![(0usize, 1000u64, 3000u64), (1, 5000, 7000), (2, 5050, 6000)];
        assert_eq!(compute_slot_ms(&lines, 0), 2000); // own 2000 < gap 3960
        assert_eq!(compute_slot_ms(&lines, 1), 250); // next starts 50 ms later -> min 250
        assert_eq!(compute_slot_ms(&lines, 2), 950); // last line uses own duration
    }
}
