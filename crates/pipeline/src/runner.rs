//! Run orchestration: executes the nine-stage state machine for a queue of episodes
//! with pause/resume gates, step-mode, retry/skip, cancellation, resumable per-episode
//! state files and optional background encoding (encode episode N while processing N+1).

use std::time::SystemTime;

use anyhow::anyhow;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;

use ai_dub_core::util;
use ai_dub_core::{AppConfig, EpisodeState, PipelineEvent, SeriesPaths, StepId, StepStatus};
use ai_dub_downloader::client::human_bytes;

use crate::steps::{self, audit_summary_line};

// ---------------------------------------------------------------------------------------
// Public request / control / summary types
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RunRequest {
    pub series_id: String,
    pub episodes: Vec<u32>,
    pub language: String,
    /// Re-run steps even when their state says Done (step implementations still reuse
    /// caches unless they support a force flag).
    pub force: bool,
    /// Pause after every completed step and wait for `ControlMsg::Resume`.
    pub step_mode: bool,
    /// Encode episode N in the background while episode N+1 is processed.
    pub overlap_encode: bool,
    /// Run only this single step for each episode (used for single-step re-runs).
    pub only_step: Option<StepId>,
    /// Non-interactive runs: a failed step aborts the rest of its episode (marked failed)
    /// and the runner moves on to the next episode instead of waiting for Retry/Skip.
    pub auto_skip_failures: bool,
}

impl Default for RunRequest {
    fn default() -> Self {
        Self {
            series_id: String::new(),
            episodes: Vec::new(),
            language: "en".into(),
            force: false,
            step_mode: false,
            overlap_encode: false,
            only_step: None,
            auto_skip_failures: false,
        }
    }
}

impl RunRequest {
    pub fn from_config(cfg: &AppConfig, series_id: &str, episodes: Vec<u32>, language: &str) -> Self {
        Self {
            series_id: series_id.to_string(),
            episodes,
            language: language.to_string(),
            force: false,
            step_mode: cfg.step_mode,
            overlap_encode: cfg.mix.overlap_encode,
            only_step: None,
            auto_skip_failures: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlMsg {
    /// Finish the current step, then hold before the next one.
    Pause,
    /// Continue from a pause, step-mode gate or failure gate.
    Resume,
    /// Stop the run (current step completes, then the run ends with `cancelled=true`).
    Cancel,
    /// Re-run the step that failed / is paused on.
    Retry,
    /// Skip the paused/failed step (or, in step-mode, the rest of the episode).
    Skip,
    /// Toggle step-by-step mode for the rest of the run.
    SetStepMode(bool),
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct EpisodeOutcome {
    pub episode: u32,
    /// "done" | "failed" | "cancelled" | "already_done"
    pub status: String,
    pub out_mp4: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RunSummary {
    pub series_id: String,
    pub language: String,
    pub ok: u32,
    pub failed: u32,
    pub skipped: u32,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub episodes: Vec<EpisodeOutcome>,
    pub error: Option<String>,
}

pub struct RunHandle {
    pub control: UnboundedSender<ControlMsg>,
    pub events: UnboundedReceiver<PipelineEvent>,
    pub join: JoinHandle<RunSummary>,
}

/// Spawn a pipeline run on the current tokio runtime.
pub fn spawn_run(cfg: AppConfig, req: RunRequest) -> RunHandle {
    let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<ControlMsg>();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<PipelineEvent>();
    let join = tokio::spawn(async move {
        let emitter = Emitter { tx: ev_tx };
        run_engine(cfg, req, ctrl_rx, emitter).await
    });
    RunHandle { control: ctrl_tx, events: ev_rx, join }
}

/// Convenience wrapper used by the CLI and tests: run to completion with a fixed policy.
/// When `auto_skip_failures` is false this waits on the control channel, so pass `true`
/// for unattended runs.
pub async fn run_blocking(
    cfg: AppConfig,
    req: RunRequest,
    mut on_event: impl FnMut(&PipelineEvent),
) -> RunSummary {
    let RunHandle { control: _keep_open, mut events, join } = spawn_run(cfg, req);
    // `_keep_open` stays alive until the run ends so a closed control channel never
    // cancels the run. Use `auto_skip_failures = true` for unattended runs.
    while let Some(ev) = events.recv().await {
        on_event(&ev);
    }
    join.await.unwrap_or_else(|e| RunSummary {
        error: Some(format!("runner task panicked: {e}")),
        ..Default::default()
    })
}

// ---------------------------------------------------------------------------------------
// Emitter
// ---------------------------------------------------------------------------------------

#[derive(Clone)]
struct Emitter {
    tx: UnboundedSender<PipelineEvent>,
}

impl Emitter {
    fn send(&self, ev: PipelineEvent) {
        let _ = self.tx.send(ev);
    }
    fn log(&self, episode: Option<u32>, level: &str, message: impl Into<String>) {
        self.send(PipelineEvent::Log { episode, level: level.into(), message: message.into() });
    }
}

// ---------------------------------------------------------------------------------------
// Control gates
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    Continue,
    Retry,
    SkipStep,
    SkipEpisode,
    Cancel,
}

struct Ctrl {
    rx: UnboundedReceiver<ControlMsg>,
    paused: bool,
    step_mode: bool,
    cancel: bool,
}

impl Ctrl {
    /// Next control message; a closed channel behaves like Cancel so a dropped UI never
    /// leaves the runner waiting forever.
    async fn recv(&mut self) -> ControlMsg {
        match self.rx.recv().await {
            Some(m) => m,
            None => ControlMsg::Cancel,
        }
    }

    /// Apply control messages that arrived while a step/helper was running. The runner
    /// calls this between steps so Pause/Cancel take effect at the next safe boundary.
    fn drain_pending(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                ControlMsg::Pause => self.paused = true,
                ControlMsg::Resume => self.paused = false,
                ControlMsg::Cancel => self.cancel = true,
                ControlMsg::SetStepMode(v) => self.step_mode = v,
                ControlMsg::Retry | ControlMsg::Skip => {}
            }
        }
    }

    /// If a Pause was requested, announce the pause and wait for Resume / Skip / Cancel.
    async fn hold_if_paused(&mut self, em: &Emitter, episode: Option<u32>, after_step: Option<StepId>) -> Decision {
        if !self.paused {
            return Decision::Continue;
        }
        self.paused = false;
        em.send(PipelineEvent::Paused { episode, after_step });
        loop {
            match self.recv().await {
                ControlMsg::Resume => {
                    em.send(PipelineEvent::Resumed);
                    return Decision::Continue;
                }
                ControlMsg::Pause => {
                    // Already paused; keep waiting.
                }
                ControlMsg::Cancel => {
                    self.cancel = true;
                    return Decision::Cancel;
                }
                ControlMsg::Skip => return Decision::SkipEpisode,
                ControlMsg::SetStepMode(v) => self.step_mode = v,
                ControlMsg::Retry => {}
            }
        }
    }

    /// Step-mode gate after a completed step.
    async fn step_gate(&mut self, em: &Emitter, episode: u32, after_step: StepId) -> Decision {
        self.paused = false;
        em.send(PipelineEvent::Paused { episode: Some(episode), after_step: Some(after_step) });
        loop {
            match self.recv().await {
                ControlMsg::Resume => {
                    em.send(PipelineEvent::Resumed);
                    return Decision::Continue;
                }
                ControlMsg::Skip => return Decision::SkipEpisode,
                ControlMsg::Cancel => {
                    self.cancel = true;
                    return Decision::Cancel;
                }
                ControlMsg::Pause => {}
                ControlMsg::Retry => {}
                ControlMsg::SetStepMode(v) => self.step_mode = v,
            }
        }
    }

    /// Failure gate: the failed step stays visible in state until the user decides.
    async fn failure_gate(&mut self, em: &Emitter, episode: u32, step: StepId) -> Decision {
        self.paused = false;
        em.send(PipelineEvent::Paused { episode: Some(episode), after_step: Some(step) });
        loop {
            match self.recv().await {
                ControlMsg::Retry | ControlMsg::Resume => {
                    em.send(PipelineEvent::Resumed);
                    return Decision::Retry;
                }
                ControlMsg::Skip => return Decision::SkipStep,
                ControlMsg::Cancel => {
                    self.cancel = true;
                    return Decision::Cancel;
                }
                ControlMsg::Pause => {}
                ControlMsg::SetStepMode(v) => self.step_mode = v,
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Power plan guard (optional, Windows)
// ---------------------------------------------------------------------------------------

struct PowerGuard {
    previous: Option<String>,
}

#[cfg(windows)]
async fn active_power_plan() -> Option<String> {
    let out = tokio::process::Command::new("powercfg").arg("/getactivescheme").output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for token in text.split(|c: char| !(c.is_ascii_hexdigit() || c == '-')) {
        if token.len() == 36 && token.split('-').map(|p| p.len()).eq([8, 4, 4, 4, 12]) {
            return Some(token.to_string());
        }
    }
    None
}

async fn engage_power(cfg: &AppConfig) -> PowerGuard {
    #[cfg(windows)]
    {
        if !cfg.power.enabled {
            return PowerGuard { previous: None };
        }
        let prev = active_power_plan().await;
        let target = cfg.power.high_performance_guid.trim();
        if target.is_empty() || prev.as_deref() == Some(target) {
            return PowerGuard { previous: None };
        }
        let ok = tokio::process::Command::new("powercfg")
            .args(["/setactive", target])
            .output()
            .await
            .map(|o| o.status.success())
            .unwrap_or(false);
        return PowerGuard { previous: if ok { prev } else { None } };
    }
    #[cfg(not(windows))]
    {
        let _ = cfg;
        PowerGuard { previous: None }
    }
}

impl Drop for PowerGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(prev) = self.previous.take() {
            let _ = std::process::Command::new("powercfg").args(["/setactive", &prev]).output();
        }
    }
}

// ---------------------------------------------------------------------------------------
// Single step execution
// ---------------------------------------------------------------------------------------

struct StepDone {
    artifacts: Vec<String>,
    message: String,
}

async fn execute_step(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    language: &str,
    step: StepId,
    force: bool,
    em: &Emitter,
) -> anyhow::Result<StepDone> {
    let prog = |p: f32, m: String| {
        em.send(PipelineEvent::StepProgress { episode, step, progress: p.clamp(0.0, 1.0), message: m });
    };
    match step {
        StepId::Download => {
            let bundle = paths.load_series()?;
            let epm = bundle
                .episode(episode)
                .ok_or_else(|| anyhow!("episode {episode} is not in this series"))?
                .clone();
            if !epm.public_access && cfg.external_resolver.trim().is_empty() {
                let public_count = bundle.episodes.iter().filter(|e| e.public_access).count();
                anyhow::bail!(
                    "LOCKED: episode {episode} is outside the public window of hongguoduanju.com ({public_count} of {} episodes are available without an account). ai-dub does not bypass logins, paywalls or region locks.",
                    bundle.episodes.len()
                );
            }
            let outcome = ai_dub_downloader::download_episode(cfg, paths, &epm, &ai_dub_audio::Tools::from_config(cfg), |p, m| prog(p * 0.98, m))
                .await
                .map_err(|e| anyhow!("{e:#}"))?;
            let msg = format!("{} ({}, {})", outcome.origin, outcome.quality, human_bytes(outcome.bytes));
            prog(1.0, msg.clone());
            Ok(StepDone { artifacts: vec![paths.video(episode).to_string_lossy().to_string()], message: msg })
        }
        StepId::Audio => {
            let artifacts = steps::audio_step(cfg, paths, episode, |p, m| prog(p, m)).await?;
            Ok(StepDone { artifacts, message: "16 kHz mono wav ready".into() })
        }
        StepId::Transcript => {
            let artifacts = steps::transcript_step(cfg, paths, episode, force, |p, m| prog(p, m)).await?;
            let count = ai_dub_core::util::read_json::<serde_json::Value>(&paths.asr_json(episode))
                .ok()
                .and_then(|v| v.get("segments").and_then(|s| s.as_array()).map(|a| a.len()))
                .unwrap_or(0);
            Ok(StepDone { artifacts, message: format!("{count} subtitle cue(s) transcribed") })
        }
        StepId::Diarize => {
            let out = steps::diarize_step(cfg, paths, episode, language, force, |p, m| prog(p, m)).await?;
            let mut artifacts = vec![
                paths.diar_json(episode).to_string_lossy().to_string(),
                paths.speakers_json().to_string_lossy().to_string(),
            ];
            artifacts.dedup();
            let msg = match out.cast_note {
                Some(note) => format!("{} speaker(s) clustered — {note}", out.diar.speakers.len()),
                None => format!("{} speaker(s) clustered and named", out.diar.speakers.len()),
            };
            Ok(StepDone { artifacts, message: msg })
        }
        StepId::Translate => {
            let tr = steps::translate_step(cfg, paths, episode, language, force, |p, m| prog(p, m)).await?;
            let artifacts = vec![
                paths.translated_json(episode, language).to_string_lossy().to_string(),
                paths.dub_srt(episode, language).to_string_lossy().to_string(),
            ];
            Ok(StepDone { artifacts, message: format!("{} line(s) translated", tr.lines.len()) })
        }
        StepId::Tts => {
            let out = steps::tts_step(cfg, paths, episode, language, force, |p, m| prog(p, m)).await?;
            let artifacts = vec![
                paths.tts_meta(episode, language).to_string_lossy().to_string(),
                paths.tts_track(episode, language).to_string_lossy().to_string(),
                paths.clone_json(episode, language).to_string_lossy().to_string(),
            ];
            let r = &out.report;
            let msg = format!(
                "{} / {} lines synthesized ({}, {} sped, {} overflow)",
                r.ok_lines, r.total_lines, r.engine_used, r.sped_lines, r.overflow_lines
            );
            Ok(StepDone { artifacts, message: msg })
        }
        StepId::SrtAudit => {
            let report = steps::audit_step(cfg, paths, episode, language, |p, m| prog(p, m)).await?;
            let summary = audit_summary_line(&report);
            let artifacts = vec![paths.report_json(episode, language).to_string_lossy().to_string()];
            prog(1.0, format!("SRT audit: {}", report.verdict));
            if report.strict && report.verdict == "fail" {
                anyhow::bail!("SRT audit failed in strict mode — {summary}");
            }
            Ok(StepDone { artifacts, message: format!("SRT audit {} — {}", report.verdict, summary) })
        }
        StepId::Mix => {
            let artifacts = steps::mix_step(cfg, paths, episode, language, |p, m| prog(p, m)).await?;
            let size = std::fs::metadata(paths.out_mp4(episode)).map(|m| m.len()).unwrap_or(0);
            let msg = format!("encoded {} ({})", paths.out_mp4(episode).file_name().and_then(|n| n.to_str()).unwrap_or("mp4"), human_bytes(size));
            Ok(StepDone { artifacts, message: msg })
        }
        StepId::Done => Ok(StepDone { artifacts: Vec::new(), message: "complete".into() }),
    }
}

fn mtime(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Emit clone / SRT audit badges if the step produced (or refreshed) an audit file.
fn emit_audit_badges(em: &Emitter, paths: &SeriesPaths, episode: u32, language: &str, step: StepId, since: SystemTime) {
    let fresh = |p: &std::path::Path| mtime(p).map(|t| t + std::time::Duration::from_secs(1) >= since).unwrap_or(false);
    match step {
        StepId::Tts => {
            let p = paths.clone_json(episode, language);
            if fresh(&p) {
                if let Ok(audit) = util::read_json::<ai_dub_tts::CloneAudit>(&p) {
                    let compared: Vec<f32> = audit.speakers.iter().filter_map(|s| s.cosine).collect();
                    let mut parts = vec![format!("clone audit: {}", audit.verdict)];
                    if audit.verdict == "na" {
                        parts = vec![format!("clone audit: n/a — {}", audit.note.chars().take(90).collect::<String>())];
                    } else if !compared.is_empty() {
                        let min = compared.iter().cloned().fold(f32::INFINITY, f32::min);
                        let avg = compared.iter().sum::<f32>() / compared.len() as f32;
                        parts.push(format!(
                            "{} speaker(s), cam++ cosine avg {:.2} / min {:.2} (threshold {:.2})",
                            compared.len(),
                            avg,
                            min,
                            audit.threshold
                        ));
                    }
                    em.send(PipelineEvent::AuditBadge {
                        episode,
                        audit: "clone".into(),
                        severity: audit.verdict.clone(),
                        summary: parts.join(" — "),
                    });
                }
            }
        }
        StepId::SrtAudit => {
            let p = paths.report_json(episode, language);
            if fresh(&p) {
                if let Ok(report) = util::read_json::<steps::AuditReportFile>(&p) {
                    em.send(PipelineEvent::AuditBadge {
                        episode,
                        audit: "srt".into(),
                        severity: report.verdict.clone(),
                        summary: audit_summary_line(&report),
                    });
                }
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------------------
// Background encode task
// ---------------------------------------------------------------------------------------

struct EncodeBgResult {
    episode: u32,
    ok: bool,
    error: Option<String>,
}

struct PendingEncode {
    episode: u32,
    handle: JoinHandle<EncodeBgResult>,
}

fn spawn_encode_bg(cfg: &AppConfig, paths: &SeriesPaths, episode: u32, language: &str, em: Emitter) -> PendingEncode {
    let cfg = cfg.clone();
    let paths = paths.clone();
    let language = language.to_string();
    let handle = tokio::spawn(async move {
        let state_path = paths.state_json(episode);
        let mut state = EpisodeState::load_or_new(&state_path, episode, &language);
        state.language = language.clone();
        state.done = false;
        state.set_running(StepId::Mix);
        let _ = state.save(&state_path);
        em.send(PipelineEvent::StepStarted {
            episode,
            step: StepId::Mix,
            attempt: state.step(StepId::Mix).attempts,
        });
        let since = SystemTime::now();
        let res = execute_step(&cfg, &paths, episode, &language, StepId::Mix, false, &em).await;
        emit_audit_badges(&em, &paths, episode, &language, StepId::Mix, since);
        match res {
            Ok(done) => {
                state.set_done(StepId::Mix, done.artifacts.clone(), &done.message);
                let complete = StepId::EXECUTABLE
                    .iter()
                    .all(|s| matches!(state.status(*s), StepStatus::Done | StepStatus::Skipped));
                if complete {
                    state.done = true;
                    state.set_done(StepId::Done, Vec::new(), "complete");
                }
                let _ = state.save(&state_path);
                em.send(PipelineEvent::StepFinished {
                    episode,
                    step: StepId::Mix,
                    status: StepStatus::Done,
                    message: done.message.clone(),
                });
                if complete {
                    em.send(PipelineEvent::StepFinished {
                        episode,
                        step: StepId::Done,
                        status: StepStatus::Done,
                        message: "episode complete".into(),
                    });
                }
                steps::log_line(&paths, episode, &format!("[mix] background encode ok: {}", done.message));
                EncodeBgResult { episode, ok: true, error: None }
            }
            Err(e) => {
                let msg = util::tail_chars(format!("{e:#}").trim(), 1200);
                state.set_failed(StepId::Mix, &msg);
                let _ = state.save(&state_path);
                steps::log_line(&paths, episode, &format!("[mix] background encode FAILED: {msg}"));
                em.send(PipelineEvent::StepFailed {
                    episode,
                    step: StepId::Mix,
                    error: msg.clone(),
                    retryable: !steps::is_locked_error(&msg),
                });
                EncodeBgResult { episode, ok: false, error: Some(msg) }
            }
        }
    });
    PendingEncode { episode, handle }
}

/// Wait for the in-flight background encode (if any), applying the failure gate when it
/// failed. Returns false when the run was cancelled.
async fn settle_pending_encode(
    pending: &mut Option<PendingEncode>,
    ctrl: &mut Ctrl,
    em: &Emitter,
    cfg: &AppConfig,
    paths: &SeriesPaths,
    req: &RunRequest,
    summary: &mut RunSummary,
) -> bool {
    while let Some(p) = pending.take() {
        let res = match p.handle.await {
            Ok(r) => r,
            Err(e) => EncodeBgResult {
                episode: p.episode,
                ok: false,
                error: Some(format!("encode task failed: {e}")),
            },
        };
        if res.ok {
            let out = paths.out_mp4(res.episode).to_string_lossy().to_string();
            em.send(PipelineEvent::EpisodeFinished {
                episode: res.episode,
                ok: true,
                out_mp4: Some(out.clone()),
                error: None,
            });
            summary.ok += 1;
            summary.episodes.push(EpisodeOutcome {
                episode: res.episode,
                status: "done".into(),
                out_mp4: Some(out),
                error: None,
            });
            continue;
        }
        let err = res.error.unwrap_or_else(|| "encode failed".to_string());
        let decision = if req.auto_skip_failures || ctrl.cancel {
            Decision::SkipEpisode
        } else {
            ctrl.failure_gate(em, res.episode, StepId::Mix).await
        };
        match decision {
            Decision::Retry => {
                *pending = Some(spawn_encode_bg(cfg, paths, res.episode, &req.language, em.clone()));
                // loop continues and awaits the new attempt
            }
            Decision::Cancel => {
                ctrl.cancel = true;
                summary.cancelled = true;
                em.send(PipelineEvent::EpisodeFinished {
                    episode: res.episode,
                    ok: false,
                    out_mp4: None,
                    error: Some("cancelled".into()),
                });
                summary.episodes.push(EpisodeOutcome {
                    episode: res.episode,
                    status: "cancelled".into(),
                    out_mp4: None,
                    error: Some(err),
                });
                return false;
            }
            _ => {
                // SkipStep / SkipEpisode: the episode finished without its dubbed MP4.
                // Mark the Mix step skipped in state? No: keep it Failed so the UI shows
                // why, and report the episode as failed.
                em.send(PipelineEvent::EpisodeFinished {
                    episode: res.episode,
                    ok: false,
                    out_mp4: None,
                    error: Some(err.clone()),
                });
                summary.failed += 1;
                summary.episodes.push(EpisodeOutcome {
                    episode: res.episode,
                    status: "failed".into(),
                    out_mp4: None,
                    error: Some(err),
                });
            }
        }
    }
    true
}

// ---------------------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------------------

async fn run_engine(
    cfg: AppConfig,
    req: RunRequest,
    ctrl_rx: UnboundedReceiver<ControlMsg>,
    em: Emitter,
) -> RunSummary {
    let started = std::time::Instant::now();
    let language = if req.language.trim().is_empty() { cfg.target_language.clone() } else { req.language.trim().to_string() };
    let mut summary = RunSummary {
        series_id: req.series_id.clone(),
        language: language.clone(),
        ..Default::default()
    };
    let mut ctrl = Ctrl { rx: ctrl_rx, paused: false, step_mode: req.step_mode, cancel: false };
    let paths = SeriesPaths::new(&req.series_id);

    if let Err(e) = paths.ensure_dirs() {
        summary.error = Some(format!("cannot create series folders: {e}"));
        return summary;
    }

    // Series header + basic validation.
    let bundle = match paths.load_series() {
        Ok(b) => b,
        Err(e) => {
            let msg = format!("series {} is not loaded (load it on the dashboard first): {e}", req.series_id);
            em.send(PipelineEvent::Log { episode: None, level: "error".into(), message: msg.clone() });
            summary.error = Some(msg);
            emit_run_finished(&em, &summary, started);
            return summary;
        }
    };
    em.send(PipelineEvent::SeriesLoaded {
        series_id: req.series_id.clone(),
        title: bundle.meta.title.clone(),
        episodes: bundle.episodes.len(),
    });

    let mut episodes = req.episodes.clone();
    if episodes.is_empty() {
        episodes = bundle.episodes.iter().map(|e| e.number).collect();
    }
    episodes.sort_unstable();
    episodes.dedup();

    let guard = engage_power(&cfg).await;
    let run_all = req.only_step.is_none();
    let mut pending: Option<PendingEncode> = None;

    for &ep in &episodes {
        ctrl.drain_pending();
        if ctrl.cancel {
            summary.cancelled = true;
            break;
        }
        if ctrl.paused {
            // A Pause requested during the previous episode's last step takes effect here.
            match ctrl.hold_if_paused(&em, None, None).await {
                Decision::Cancel => {
                    summary.cancelled = true;
                    break;
                }
                _ => {}
            }
        }
        if bundle.episode(ep).is_none() {
            let msg = format!("episode {ep} does not exist in series {} ({} episodes)", req.series_id, bundle.episodes.len());
            em.send(PipelineEvent::EpisodeQueued { episode: ep });
            em.send(PipelineEvent::EpisodeFinished { episode: ep, ok: false, out_mp4: None, error: Some(msg.clone()) });
            summary.failed += 1;
            summary.episodes.push(EpisodeOutcome { episode: ep, status: "failed".into(), out_mp4: None, error: Some(msg) });
            continue;
        }
        em.send(PipelineEvent::EpisodeQueued { episode: ep });

        let state_path = paths.state_json(ep);
        let mut state = EpisodeState::load_or_new(&state_path, ep, &language);
        if state.language != language {
            if !state.language.is_empty() {
                // Language-specific stages depend on the previous language.
                state.invalidate_from(StepId::Translate);
            }
            state.language = language.clone();
        }
        let _ = state.save(&state_path);

        if run_all && !req.force && state.done && state.is_done(StepId::Mix) && state.all_executable_done() {
            let out = paths.out_mp4(ep);
            let out_s = if out.is_file() { Some(out.to_string_lossy().to_string()) } else { None };
            em.log(Some(ep), "info", "episode already complete — skipped (use force to re-run)");
            em.send(PipelineEvent::EpisodeFinished { episode: ep, ok: true, out_mp4: out_s.clone(), error: None });
            summary.ok += 1;
            summary.episodes.push(EpisodeOutcome { episode: ep, status: "already_done".into(), out_mp4: out_s, error: None });
            continue;
        }

        let steps_to_run: Vec<StepId> = match req.only_step {
            Some(s) if s != StepId::Done => vec![s],
            Some(_) => Vec::new(),
            None => StepId::EXECUTABLE.to_vec(),
        };

        let mut episode_aborted = false;
        let mut deferred_mix = false;
        let mut last_step: Option<StepId> = None;
        let mut last_error: Option<String> = None;
        let mut skipped_any = false;

        for step in steps_to_run {
            ctrl.drain_pending();
            if ctrl.cancel {
                break;
            }
            let st = state.status(step);
            if !req.force && req.only_step.is_none() && matches!(st, StepStatus::Done | StepStatus::Skipped) {
                last_step = Some(step);
                continue;
            }
            // Only one encode at a time: settle the previous background encode before we
            // are about to start the next Mix step.
            if step == StepId::Mix && pending.is_some() {
                if !settle_pending_encode(&mut pending, &mut ctrl, &em, &cfg, &paths, &req, &mut summary).await {
                    episode_aborted = true;
                    break;
                }
            }
            // Honour a Pause requested while the previous step was running.
            if ctrl.paused {
                match ctrl.hold_if_paused(&em, Some(ep), last_step).await {
                    Decision::Continue => {}
                    Decision::SkipEpisode => {
                        episode_aborted = true;
                        skipped_any = true;
                        break;
                    }
                    Decision::Cancel => {
                        episode_aborted = true;
                        break;
                    }
                    _ => {}
                }
            }

            let mut step_finished: Option<StepStatus> = None;
            loop {
                ctrl.drain_pending();
                if ctrl.cancel {
                    break;
                }
                // Background-encode episode N while episode N+1 is processed.
                if step == StepId::Mix
                    && run_all
                    && req.overlap_encode
                    && req.only_step.is_none()
                {
                    pending = Some(spawn_encode_bg(&cfg, &paths, ep, &language, em.clone()));
                    deferred_mix = true;
                    step_finished = Some(StepStatus::Running);
                    break;
                }

                state.set_running(step);
                let _ = state.save(&state_path);
                let attempt = state.step(step).attempts;
                em.send(PipelineEvent::StepStarted { episode: ep, step, attempt });
                let since = SystemTime::now();
                let res = execute_step(&cfg, &paths, ep, &language, step, req.force, &em).await;
                ctrl.drain_pending();
                emit_audit_badges(&em, &paths, ep, &language, step, since);

                match res {
                    Ok(done) => {
                        state.set_done(step, done.artifacts, &done.message);
                        let _ = state.save(&state_path);
                        em.send(PipelineEvent::StepFinished {
                            episode: ep,
                            step,
                            status: StepStatus::Done,
                            message: done.message.clone(),
                        });
                        last_step = Some(step);
                        step_finished = Some(StepStatus::Done);
                        break;
                    }
                    Err(e) => {
                        let msg = util::tail_chars(format!("{e:#}").trim(), 1200);
                        let locked = steps::is_locked_error(&msg);
                        state.set_failed(step, &msg);
                        let _ = state.save(&state_path);
                        steps::log_line(&paths, ep, &format!("[{}] FAILED: {msg}", step.short()));
                        em.send(PipelineEvent::StepFailed {
                            episode: ep,
                            step,
                            error: msg.clone(),
                            retryable: !locked,
                        });
                        last_error = Some(msg.clone());
                        step_finished = Some(StepStatus::Failed);

                        if req.auto_skip_failures || locked {
                            episode_aborted = true;
                            break;
                        }
                        match ctrl.failure_gate(&em, ep, step).await {
                            Decision::Retry => {
                                // Loop and try the same step again.
                                last_error = None;
                                step_finished = None;
                                continue;
                            }
                            Decision::SkipStep => {
                                state.set_skipped(step, "skipped by user");
                                let _ = state.save(&state_path);
                                em.send(PipelineEvent::StepSkipped {
                                    episode: ep,
                                    step,
                                    reason: "skipped by user".into(),
                                });
                                last_step = Some(step);
                                step_finished = Some(StepStatus::Skipped);
                                skipped_any = true;
                                break;
                            }
                            Decision::SkipEpisode | Decision::Cancel => {
                                if ctrl.cancel {
                                    // handled after the loop
                                }
                                episode_aborted = true;
                                skipped_any = true;
                                break;
                            }
                            Decision::Continue => {}
                        }
                    }
                }
            } // attempt loop

            ctrl.drain_pending();
            if ctrl.cancel {
                break;
            }
            if episode_aborted || deferred_mix {
                break;
            }
            let Some(fin) = step_finished else { break };
            if fin == StepStatus::Failed {
                break;
            }
            // Step-mode gate after each completed/skipped step (not after the last stage).
            if ctrl.step_mode && run_all && step != StepId::Mix && state.next_open_step().is_some() {
                match ctrl.step_gate(&em, ep, step).await {
                    Decision::Continue => {}
                    Decision::SkipEpisode => {
                        episode_aborted = true;
                        skipped_any = true;
                        break;
                    }
                    Decision::Cancel => {
                        episode_aborted = true;
                        break;
                    }
                    _ => {}
                }
            }
        } // step loop

        // ----- Episode finalize -----
        if deferred_mix {
            // The background encode task updates state; EpisodeFinished is sent when it
            // is settled (before the next Mix step or at the end of the run).
            continue;
        }
        ctrl.drain_pending();
        if ctrl.paused && !ctrl.cancel {
            // Pause was requested while the last step ran: hold before wrapping up.
            let _ = ctrl.hold_if_paused(&em, Some(ep), last_step).await;
        }
        if ctrl.cancel {
            summary.cancelled = true;
            em.send(PipelineEvent::EpisodeFinished {
                episode: ep,
                ok: false,
                out_mp4: None,
                error: Some("cancelled".into()),
            });
            summary.episodes.push(EpisodeOutcome {
                episode: ep,
                status: "cancelled".into(),
                out_mp4: None,
                error: last_error,
            });
            break;
        }

        if run_all && state.is_done(StepId::Mix) && state.all_executable_done() {
            state.done = true;
            state.set_done(StepId::Done, Vec::new(), "complete");
            let _ = state.save(&state_path);
            em.send(PipelineEvent::StepFinished {
                episode: ep,
                step: StepId::Done,
                status: StepStatus::Done,
                message: "episode complete".into(),
            });
            let out = paths.out_mp4(ep);
            let out_s = if out.is_file() { Some(out.to_string_lossy().to_string()) } else { None };
            em.send(PipelineEvent::EpisodeFinished { episode: ep, ok: true, out_mp4: out_s.clone(), error: None });
            summary.ok += 1;
            summary.episodes.push(EpisodeOutcome { episode: ep, status: "done".into(), out_mp4: out_s, error: None });
        } else if !run_all && !episode_aborted {
            // Single-step run: the step itself succeeded (failures abort above).
            em.send(PipelineEvent::EpisodeFinished { episode: ep, ok: true, out_mp4: None, error: None });
            summary.ok += 1;
            summary.episodes.push(EpisodeOutcome { episode: ep, status: "done".into(), out_mp4: None, error: None });
        } else {
            let err = last_error.clone().unwrap_or_else(|| {
                if skipped_any {
                    "episode skipped — output was not produced".into()
                } else {
                    "episode incomplete".into()
                }
            });
            if skipped_any && last_error.is_none() {
                summary.skipped += 1;
                summary.episodes.push(EpisodeOutcome {
                    episode: ep,
                    status: "skipped".into(),
                    out_mp4: None,
                    error: Some(err.clone()),
                });
            } else {
                summary.failed += 1;
                summary.episodes.push(EpisodeOutcome {
                    episode: ep,
                    status: "failed".into(),
                    out_mp4: None,
                    error: Some(err.clone()),
                });
            }
            em.send(PipelineEvent::EpisodeFinished { episode: ep, ok: false, out_mp4: None, error: Some(err) });
        }
    } // episodes

    // Settle any in-flight background encode before finishing the run.
    if pending.is_some() {
        if !settle_pending_encode(&mut pending, &mut ctrl, &em, &cfg, &paths, &req, &mut summary).await {
            summary.cancelled = true;
        }
    }
    if ctrl.cancel {
        summary.cancelled = true;
    }

    drop(guard);
    emit_run_finished(&em, &summary, started);
    summary
}

fn emit_run_finished(em: &Emitter, summary: &RunSummary, started: std::time::Instant) {
    em.send(PipelineEvent::RunFinished {
        series_id: summary.series_id.clone(),
        ok: summary.ok,
        failed: summary.failed,
        skipped: summary.skipped,
        cancelled: summary.cancelled,
    });
    em.log(
        None,
        "info",
        format!(
            "run finished: {} ok, {} failed, {} skipped{} in {:.1}s",
            summary.ok,
            summary.failed,
            summary.skipped,
            if summary.cancelled { " (cancelled)" } else { "" },
            started.elapsed().as_secs_f32()
        ),
    );
}
