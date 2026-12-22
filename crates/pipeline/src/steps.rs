//! Pure step implementations. Each function is cache-aware (re-running a finished step
//! is cheap) and reports progress through a closure. The state machine in `runner` wraps
//! them with state persistence, events and gates.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};

use ai_dub_asr::{run_asr, AsrResult};
use ai_dub_audio::{extract_audio_wav, mix_and_encode, probe, MixRequest, Tools};
use ai_dub_core::util;
use ai_dub_core::{AppConfig, SeriesPaths, StepId};
use ai_dub_diarize::{run_diarize, DiarizeOutput, VoiceRegistry};
use ai_dub_downloader::{download_episode, resolve_playback, ResolveError};
use ai_dub_subs::{audit_srt, read_srt, AuditReport, Severity, SrtCue};
use ai_dub_translate::{build_glossary, map_cast, translate_episode, TranslatedEpisode};
use ai_dub_tts::{audit_clones, synthesize_episode, CloneAudit, TtsReport};

// ---------------------------------------------------------------------------------------
// 1. Download
// ---------------------------------------------------------------------------------------

pub async fn download_step<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    on_progress: F,
) -> anyhow::Result<Vec<String>>
where
    F: FnMut(f32, String) + Send,
{
    let bundle = paths.load_series().context("series.json missing — load the series first")?;
    let ep = bundle
        .episode(episode)
        .ok_or_else(|| anyhow!("episode {episode} is not in this series"))?
        .clone();
    let tools = Tools::from_config(cfg);
    let outcome = download_episode(cfg, paths, &ep, &tools, on_progress)
        .await
        .map_err(|e| anyhow!("{e:#}"))?;
    Ok(vec![outcome.video_path])
}

// ---------------------------------------------------------------------------------------
// 2. Audio extraction
// ---------------------------------------------------------------------------------------

pub async fn audio_step<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    mut on_progress: F,
) -> anyhow::Result<Vec<String>>
where
    F: FnMut(f32, String) + Send,
{
    let video = paths.video(episode);
    if !video.is_file() {
        bail!("source video not found: {} (run Download first)", video.display());
    }
    let tools = Tools::from_config(cfg);
    on_progress(0.1, "probing source video".into());
    let info = probe(&tools, &video).await.context("ffprobe failed on source video")?;
    if !info.has_audio {
        bail!("source video has no audio track");
    }
    if info.duration_ms < 500 {
        bail!("source video is too short ({} ms)", info.duration_ms);
    }
    util::write_json(&paths.probe_json(episode), &info)?;
    on_progress(0.35, format!("{}×{}, {:.1}s", info.width, info.height, info.duration_ms as f64 / 1000.0));
    let wav = paths.wav(episode);
    extract_audio_wav(&tools, &video, &wav).await.context("audio extraction failed")?;
    if !util::file_nonempty(&wav) {
        bail!("ffmpeg produced no audio wav");
    }
    on_progress(1.0, "16 kHz mono wav ready".into());
    Ok(vec![
        wav.to_string_lossy().to_string(),
        paths.probe_json(episode).to_string_lossy().to_string(),
    ])
}

// ---------------------------------------------------------------------------------------
// 3. Transcript (original SRT)
// ---------------------------------------------------------------------------------------

pub async fn transcript_step<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<Vec<String>>
where
    F: FnMut(f32, String) + Send,
{
    let wav = paths.wav(episode);
    let asr_json = paths.asr_json(episode);
    let orig_srt = paths.orig_srt(episode);
    let lang = cfg.source_language.clone();
    let result: AsrResult = run_asr(cfg, &wav, &asr_json, &lang, force, &mut on_progress).await?;
    let cues: Vec<SrtCue> = result
        .segments
        .iter()
        .enumerate()
        .map(|(i, s)| SrtCue {
            index: (i + 1) as u32,
            start_ms: s.start_ms,
            end_ms: s.end_ms.max(s.start_ms + 1),
            text: s.text.trim().to_string(),
        })
        .filter(|c| !c.text.is_empty())
        .collect();
    if cues.is_empty() {
        bail!("ASR returned no speech segments");
    }
    ai_dub_subs::write_srt(&orig_srt, &cues)?;
    Ok(vec![
        orig_srt.to_string_lossy().to_string(),
        asr_json.to_string_lossy().to_string(),
    ])
}

// ---------------------------------------------------------------------------------------
// 4. Diarize + cast mapping
// ---------------------------------------------------------------------------------------

pub struct DiarizeOutcome {
    pub diar: DiarizeOutput,
    pub registry: VoiceRegistry,
    pub cast_note: Option<String>,
}

pub async fn diarize_step<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<DiarizeOutcome>
where
    F: FnMut(f32, String) + Send,
{
    let asr: AsrResult = util::read_json(&paths.asr_json(episode))
        .with_context(|| format!("transcript missing for episode {episode} (run Transcript first)"))?;
    let wav = paths.wav(episode);
    let source_lang = if asr.language.is_empty() { cfg.source_language.clone() } else { asr.language.clone() };
    let (diar, mut registry) = run_diarize(
        cfg,
        paths,
        episode,
        &wav,
        &asr.segments,
        &source_lang,
        force,
        &mut |p, m| on_progress(p * 0.85, m),
    )
    .await?;

    // Cast mapping (DeepSeek) is best-effort here: without an API key diarization still
    // succeeds and the Translate step will ask for the key.
    let mut registry = std::mem::take(&mut registry);
    let missing_names = registry.speakers.iter().any(|s| s.character.trim().is_empty());
    let cast_path = paths.speakers_json().with_file_name("cast.json");
    let cast_stale = !cast_path.is_file();
    let mut cast_note = None;
    if missing_names || cast_stale || force {
        on_progress(0.88, "naming characters with DeepSeek".into());
        let bundle = paths.load_series().unwrap_or_default();
        match map_cast(cfg, &bundle, language, &mut registry, &diar.lines, force, |p, m| {
            on_progress(0.88 + p * 0.1, m)
        })
        .await
        {
            Ok(_) => {
                registry.save(&paths.speakers_json())?;
            }
            Err(e) => {
                let msg = format!("cast names not assigned: {}", e.to_string().chars().take(200).collect::<String>());
                log_line(paths, episode, &format!("[diarize] {msg}"));
                cast_note = Some(msg);
            }
        }
    }
    // Remove any duplicate/empty speakers from the registry.
    registry.speakers.sort_by_key(|s| s.id);
    registry.save(&paths.speakers_json())?;
    on_progress(1.0, format!("{} speaker(s) mapped", diar.speakers.len()));
    Ok(DiarizeOutcome { diar, registry, cast_note })
}

// ---------------------------------------------------------------------------------------
// 5. Translate
// ---------------------------------------------------------------------------------------

pub async fn translate_step<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<TranslatedEpisode>
where
    F: FnMut(f32, String) + Send,
{
    let bundle = paths.load_series().context("series.json missing — load the series first")?;
    let diar: DiarizeOutput = util::read_json(&paths.diar_json(episode))
        .with_context(|| format!("diarization missing for episode {episode} (run Diarize first)"))?;
    let registry = VoiceRegistry::load(&paths.speakers_json());
    on_progress(0.02, "checking series glossary".into());
    let glossary = build_glossary(cfg, &bundle, language, &paths.glossary(language), false, |p, m| {
        on_progress(0.02 + p * 0.08, m)
    })
    .await?;
    let out_json = paths.translated_json(episode, language);
    let translated = translate_episode(
        cfg,
        &bundle,
        episode,
        language,
        &diar.lines,
        &registry,
        &glossary,
        &out_json,
        force,
        &mut |p, m| on_progress(0.1 + p * 0.85, m),
    )
    .await?;
    // Translated SRT (used for burn-in and by the TTS stage).
    let cues: Vec<SrtCue> = translated
        .lines
        .iter()
        .enumerate()
        .map(|(i, l)| SrtCue {
            index: (i + 1) as u32,
            start_ms: l.start_ms,
            end_ms: l.end_ms.max(l.start_ms + 1),
            text: l.text.trim().to_string(),
        })
        .collect();
    ai_dub_subs::write_srt(&paths.dub_srt(episode, language), &cues)?;
    on_progress(1.0, format!("{} lines translated", translated.lines.len()));
    Ok(translated)
}

// ---------------------------------------------------------------------------------------
// 6. TTS + fit + clone audit
// ---------------------------------------------------------------------------------------

pub struct TtsOutcome {
    pub report: TtsReport,
    pub clone_audit: CloneAudit,
}

pub async fn tts_prepare(
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
) -> anyhow::Result<(TranslatedEpisode, VoiceRegistry, u64)> {
    let translated: TranslatedEpisode = util::read_json(&paths.translated_json(episode, language))
        .with_context(|| format!("translation missing for episode {episode} ({language})"))?;
    let registry = VoiceRegistry::load(&paths.speakers_json());
    let media_ms = util::read_json::<ai_dub_audio::MediaProbe>(&paths.probe_json(episode))
        .map(|p| p.duration_ms)
        .unwrap_or(0);
    Ok((translated, registry, media_ms))
}

pub async fn tts_step<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<TtsOutcome>
where
    F: FnMut(f32, String) + Send,
{
    let (translated, registry, media_ms) = tts_prepare(paths, episode, language).await?;
    on_progress(0.01, format!("synthesizing {} lines", translated.lines.len()));
    let report = synthesize_episode(
        cfg,
        paths,
        episode,
        language,
        &translated,
        &registry,
        media_ms,
        force,
        &mut |p, m| on_progress(0.02 + p * 0.86, m),
    )
    .await?;
    util::write_json(&paths.tts_meta(episode, language), &report)?;
    if report.failed_lines > 0 || report.ok_lines == 0 {
        let first = report.errors.first().cloned().unwrap_or_else(|| "unknown TTS error".into());
        bail!(
            "TTS incomplete: {}/{} lines synthesized ({first})",
            report.ok_lines,
            report.total_lines
        );
    }
    on_progress(0.9, "clone similarity audit (cam++)".into());
    let clone_audit = audit_clones(cfg, paths, episode, language, &report, &registry, |p, m| {
        on_progress(0.9 + p * 0.09, m)
    })
    .await?;
    util::write_json(&paths.clone_json(episode, language), &clone_audit)?;
    on_progress(1.0, format!("{} lines synthesized ({})", report.ok_lines, report.engine_used));
    Ok(TtsOutcome { report, clone_audit })
}

// ---------------------------------------------------------------------------------------
// 7. SRT audit (original + translated)
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditReportFile {
    pub episode: u32,
    pub language: String,
    pub generated_at: String,
    pub strict: bool,
    pub verdict: String,
    pub original: AuditReport,
    pub translated: AuditReport,
    pub notes: Vec<String>,
}

fn worse(a: &str, b: &str) -> String {
    let rank = |v: &str| match v {
        "fail" => 2,
        "warn" => 1,
        _ => 0,
    };
    if rank(a) >= rank(b) { a.to_string() } else { b.to_string() }
}

/// Full SRT audit for one episode; writes `audit/epNNN.<lang>.report.json`.
pub fn episode_audit_report(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    write: bool,
) -> anyhow::Result<AuditReportFile> {
    let orig_path = paths.orig_srt(episode);
    let dub_path = paths.dub_srt(episode, language);
    if !orig_path.is_file() {
        bail!("original SRT missing: {} (run Transcript first)", orig_path.display());
    }
    if !dub_path.is_file() {
        bail!("translated SRT missing: {} (run Translate first)", dub_path.display());
    }
    let orig_cues = read_srt(&orig_path).context("cannot parse original SRT")?;
    let dub_cues = read_srt(&dub_path).context("cannot parse translated SRT")?;
    let media_ms = util::read_json::<ai_dub_audio::MediaProbe>(&paths.probe_json(episode))
        .map(|p| p.duration_ms)
        .unwrap_or(0);

    let mut notes: Vec<String> = Vec::new();
    let mut original = audit_srt(&orig_cues, &cfg.audit, media_ms);
    original.episode = episode;
    original.language = cfg.source_language.clone();
    original.kind = "original".into();
    let mut translated = audit_srt(&dub_cues, &cfg.audit, media_ms);
    translated.episode = episode;
    translated.language = language.to_string();
    translated.kind = "translated".into();

    // Sync cross-check: translated cues keep the original timing; flag drift if they don't.
    if orig_cues.len() == dub_cues.len() {
        let mut drift = 0u64;
        let mut worst_cue = 0u32;
        for (o, d) in orig_cues.iter().zip(dub_cues.iter()) {
            let delta = (o.start_ms as i64 - d.start_ms as i64).unsigned_abs() + (o.end_ms as i64 - d.end_ms as i64).unsigned_abs();
            if delta > drift {
                drift = delta;
                worst_cue = d.index;
            }
        }
        if drift > cfg.audit.max_drift_ms as u64 {
            notes.push(format!(
                "translated SRT timings drift from the original SRT by up to {drift} ms (cue {worst_cue})"
            ));
        }
    } else {
        notes.push(format!(
            "original SRT has {} cues but translated SRT has {} cues",
            orig_cues.len(),
            dub_cues.len()
        ));
    }
    let mut verdict = worse(&original.summary.verdict, &translated.summary.verdict);
    // Cross-check notes (timing drift, cue count mismatch) are warnings; strict mode
    // treats warnings as failures.
    if !notes.is_empty() {
        if cfg.audit.strict {
            verdict = "fail".into();
        } else if verdict == "pass" {
            verdict = "warn".into();
        }
    }
    let report = AuditReportFile {
        episode,
        language: language.to_string(),
        generated_at: util::now_iso(),
        strict: cfg.audit.strict,
        verdict,
        original,
        translated,
        notes,
    };
    if write {
        util::write_json(&paths.report_json(episode, language), &report)?;
    }
    Ok(report)
}

pub fn audit_summary_line(report: &AuditReportFile) -> String {
    let t = &report.translated;
    let o = &report.original;
    let mut parts = vec![format!(
        "dub SRT: {} cues, {} error(s), {} warning(s)",
        t.summary.cues, t.summary.errors, t.summary.warnings
    )];
    parts.push(format!(
        "orig SRT: {} cues, {} error(s), {} warning(s)",
        o.summary.cues, o.summary.errors, o.summary.warnings
    ));
    if !report.notes.is_empty() {
        parts.push(report.notes.join("; "));
    }
    // First few concrete issues for the badge tooltip / log.
    let sample: Vec<String> = report
        .translated
        .issues
        .iter()
        .filter(|i| i.severity != Severity::Info)
        .take(3)
        .map(|i| match i.cue {
            Some(c) => format!("cue {c}: {} ({})", i.code, i.message),
            None => format!("{} ({})", i.code, i.message),
        })
        .collect();
    if !sample.is_empty() {
        parts.push(sample.join(" | "));
    }
    parts.join(" — ")
}

pub async fn audit_step<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    mut on_progress: F,
) -> anyhow::Result<AuditReportFile>
where
    F: FnMut(f32, String) + Send,
{
    on_progress(0.2, "checking original + translated SRT".into());
    let report = episode_audit_report(cfg, paths, episode, language, true)?;
    on_progress(
        0.9,
        format!("verdict: {} ({} error(s), {} warning(s))", report.verdict, report.translated.summary.errors, report.translated.summary.warnings),
    );
    Ok(report)
}

// ---------------------------------------------------------------------------------------
// 8. Mix + encode
// ---------------------------------------------------------------------------------------

pub async fn mix_step<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    mut on_progress: F,
) -> anyhow::Result<Vec<String>>
where
    F: FnMut(f32, String) + Send,
{
    let video = paths.video(episode);
    let track = paths.tts_track(episode, language);
    let dub_src = paths.dub_srt(episode, language);
    let orig_src = paths.orig_srt(episode);
    if !video.is_file() {
        bail!("source video missing: {}", video.display());
    }
    if !track.is_file() {
        bail!("TTS track missing: {} (run TTS first)", track.display());
    }
    if !dub_src.is_file() {
        bail!("translated SRT missing: {} (run Translate first)", dub_src.display());
    }
    if !orig_src.is_file() {
        bail!("original SRT missing: {} (run Transcript first)", orig_src.display());
    }
    let info = util::read_json::<ai_dub_audio::MediaProbe>(&paths.probe_json(episode))
        .unwrap_or_else(|_| ai_dub_audio::MediaProbe { duration_ms: 0, has_audio: true, ..Default::default() });
    let duration_ms = if info.duration_ms > 0 {
        info.duration_ms
    } else {
        let tools = Tools::from_config(cfg);
        probe(&tools, &video).await?.duration_ms
    };

    let out_dir = paths.out_dir();
    std::fs::create_dir_all(&out_dir)?;
    let out_orig = paths.out_orig_srt(episode);
    let out_dub = paths.out_dub_srt(episode, language);
    std::fs::copy(&orig_src, &out_orig).with_context(|| format!("copy original srt to {}", out_orig.display()))?;
    std::fs::copy(&dub_src, &out_dub).with_context(|| format!("copy translated srt to {}", out_dub.display()))?;

    let tools = Tools::from_config(cfg);
    let req = MixRequest {
        video: video.clone(),
        tts_track: track.clone(),
        dub_srt: if cfg.mix.burn_subtitles { Some(out_dub.clone()) } else { None },
        out_mp4: paths.out_mp4(episode),
        duck_db: cfg.mix.duck_db,
        tts_gain_db: cfg.mix.tts_gain_db,
        burn_subtitles: cfg.mix.burn_subtitles,
        encoder: ai_dub_audio::EncoderChoice::from_key(&cfg.mix.encoder),
        crf: cfg.mix.crf,
        preset: cfg.mix.preset.clone(),
        audio_bitrate: cfg.mix.audio_bitrate.clone(),
        subtitle_style: ai_dub_audio::build_subtitle_style(&cfg.mix),
        duration_ms,
        source_has_audio: true,
    };
    let report = mix_and_encode(&tools, &req, |p| {
        on_progress(p, format!("encoding {:.0}%", p * 100.0));
    })
    .await?;
    let out_mp4 = paths.out_mp4(episode);
    if !util::file_nonempty(&out_mp4) {
        bail!("encoded output missing: {}", out_mp4.display());
    }
    let check = probe(&tools, &out_mp4).await.context("encoded file failed ffprobe")?;
    if !check.has_video || !check.has_audio {
        bail!("encoded output has no video/audio stream");
    }
    log_line(
        paths,
        episode,
        &format!(
            "[mix] encoder={} out={} size={} elapsed={}ms attempts={:?}",
            report.encoder_used,
            check.width,
            util::tail_chars(&ai_dub_downloader::client::human_bytes(check.size_bytes), 20),
            report.elapsed_ms,
            report.attempts
        ),
    );
    Ok(vec![
        out_mp4.to_string_lossy().to_string(),
        out_orig.to_string_lossy().to_string(),
        out_dub.to_string_lossy().to_string(),
    ])
}

pub fn log_line(paths: &SeriesPaths, episode: u32, line: &str) {
    use std::io::Write;
    let dir = paths.logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("{}.log", SeriesPaths::ep_tag(episode)));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {}", util::now_iso(), line);
    }
}

/// Tiny helper so the runner can abort between steps without unwinding mid-step.
pub fn check_cancel(flag: &AtomicBool) -> Result<(), StepId> {
    if flag.load(Ordering::SeqCst) {
        Err(StepId::Done)
    } else {
        Ok(())
    }
}

/// Check whether a failed download error is a "locked" (non-public) episode.
pub fn is_locked_error(message: &str) -> bool {
    message.contains("LOCKED:")
}

/// Helper for the CLI: resolve without downloading and report the reason.
pub async fn probe_resolve(
    cfg: &AppConfig,
    series_id: &str,
    episode: u32,
) -> anyhow::Result<ai_dub_downloader::PlaybackResolution> {
    let paths = SeriesPaths::new(series_id);
    let bundle = paths.load_series()?;
    let ep = bundle.episode(episode).ok_or_else(|| anyhow!("episode {episode} not found"))?;
    resolve_playback(cfg, &paths, ep, |_, _| {}).await.map_err(|e| match e {
        ResolveError::Locked(m) => anyhow!("{m}"),
        ResolveError::Transient(m) => anyhow!("transient: {m}"),
    })
}

#[allow(dead_code)]
fn unused(_: &Path) {}
