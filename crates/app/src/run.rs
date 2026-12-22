//! Run screen: live 9-stage episode board, pause/resume/retry/skip/cancel controls,
//! audit badges, step-mode toggle and an activity log tail.

use std::collections::{BTreeMap, HashMap, VecDeque};

use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, ClickEvent, Context, Div, FontWeight, IntoElement, Window};

use ai_dub_core::config::language_label;
use ai_dub_core::model::{StepId, StepStatus};
use ai_dub_core::PipelineEvent;
use ai_dub_pipeline::runner::{spawn_run, ControlMsg, RunHandle, RunRequest, RunSummary};

use crate::app::{AiDubApp, Screen};
use crate::series::centered_message;
use crate::theme::*;

#[derive(Clone, Debug)]
pub struct StepView {
    pub status: StepStatus,
    pub progress: f32,
    pub message: String,
    pub error: Option<String>,
    pub attempt: u32,
}

impl Default for StepView {
    fn default() -> Self {
        Self {
            status: StepStatus::Pending,
            progress: 0.0,
            message: String::new(),
            error: None,
            attempt: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EpUiStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

pub struct EpisodeUi {
    pub number: u32,
    pub status: EpUiStatus,
    pub steps: BTreeMap<StepId, StepView>,
    pub current_step: Option<StepId>,
    pub out_mp4: Option<String>,
    pub error: Option<String>,
}

impl EpisodeUi {
    fn new(number: u32) -> Self {
        let mut steps = BTreeMap::new();
        for step in StepId::ALL {
            steps.insert(step, StepView::default());
        }
        Self {
            number,
            status: EpUiStatus::Queued,
            steps,
            current_step: None,
            out_mp4: None,
            error: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RunPhase {
    Idle,
    Running,
    Paused {
        episode: Option<u32>,
        after_step: Option<StepId>,
        failed: bool,
    },
    Finished,
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub ts: String,
    pub episode: Option<u32>,
    pub level: String,
    pub message: String,
}

pub struct RunState {
    pub phase: RunPhase,
    pub series_id: String,
    pub title: String,
    pub language: String,
    pub episodes: Vec<u32>,
    pub ep_state: BTreeMap<u32, EpisodeUi>,
    pub control: Option<tokio::sync::mpsc::UnboundedSender<ControlMsg>>,
    pub pause_requested: bool,
    pub cancel_requested: bool,
    pub step_mode: bool,
    pub last_failed: Option<(u32, StepId)>,
    pub audits: HashMap<(u32, String), (String, String)>,
    pub logs: VecDeque<LogLine>,
    pub summary: Option<RunSummary>,
    pub started_at: Option<String>,
    pub run_gen: u64,
}

impl Default for RunState {
    fn default() -> Self {
        Self {
            phase: RunPhase::Idle,
            series_id: String::new(),
            title: String::new(),
            language: "en".into(),
            episodes: Vec::new(),
            ep_state: BTreeMap::new(),
            control: None,
            pause_requested: false,
            cancel_requested: false,
            step_mode: false,
            last_failed: None,
            audits: HashMap::new(),
            logs: VecDeque::new(),
            summary: None,
            started_at: None,
            run_gen: 0,
        }
    }
}

impl RunState {
    pub fn is_active(&self) -> bool {
        matches!(self.phase, RunPhase::Running | RunPhase::Paused { .. })
    }

    pub fn push_log(&mut self, episode: Option<u32>, level: &str, message: impl Into<String>) {
        if self.logs.len() >= 600 {
            self.logs.pop_front();
        }
        self.logs.push_back(LogLine {
            ts: chrono::Local::now().format("%H:%M:%S").to_string(),
            episode,
            level: level.to_string(),
            message: message.into(),
        });
    }
}

fn fmt_elapsed(ms: u64) -> String {
    let secs = ms / 1000;
    if secs >= 3600 {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn ep_status_badge(status: EpUiStatus) -> Div {
    match status {
        EpUiStatus::Queued => badge("QUEUED", MUTED, SURFACE_2),
        EpUiStatus::Running => badge("RUNNING", 0xA5F3FC, PRIMARY_BG),
        EpUiStatus::Done => badge("DONE", OK, OK_BG),
        EpUiStatus::Failed => badge("FAILED", ERROR, ERROR_BG),
        EpUiStatus::Cancelled => badge("CANCELLED", WARN, WARN_BG),
    }
}

fn status_pill(status: StepStatus) -> (&'static str, u32, u32, u32) {
    // (glyph, fg, bg, border)
    match status {
        StepStatus::Pending => ("○", MUTED, BG_DEEP, BORDER),
        StepStatus::Running => ("●", 0xA5F3FC, PRIMARY_BG, PRIMARY),
        StepStatus::Done => ("✓", 0x86EFAC, OK_BG, 0x166534),
        StepStatus::Failed => ("×", 0xFCA5A5, ERROR_BG, 0x7F1D1D),
        StepStatus::Skipped => ("»", 0xFCD34D, WARN_BG, 0x78350F),
        StepStatus::Stale => ("!", 0xFCD34D, WARN_BG, 0x78350F),
    }
}

impl AiDubApp {
    /// Start a pipeline run and stream its events into the Run screen.
    pub fn start_run(&mut self, req: RunRequest, title: String, cx: &mut Context<Self>) {
        if self.run.is_active() {
            self.toast(
                "A run is already in progress — finish or cancel it on the Run screen first.",
                true,
                cx,
            );
            return;
        }
        let gen = self.run.run_gen + 1;
        let mut run = RunState {
            run_gen: gen,
            phase: RunPhase::Running,
            series_id: req.series_id.clone(),
            title: if title.trim().is_empty() {
                format!("Series {}", req.series_id)
            } else {
                title
            },
            language: req.language.clone(),
            step_mode: req.step_mode,
            episodes: req.episodes.clone(),
            started_at: Some(chrono::Local::now().format("%H:%M:%S").to_string()),
            ..Default::default()
        };
        run.run_gen = gen;
        for &ep in &req.episodes {
            run.ep_state.insert(ep, EpisodeUi::new(ep));
        }
        let mode = if req.step_mode { "step-by-step" } else { "run all" };
        let only = req
            .only_step
            .map(|s| format!(" · only {}", s.label()))
            .unwrap_or_default();
        run.push_log(
            None,
            "info",
            format!(
                "Run started: {} episode(s) · {} · {}{}{}",
                req.episodes.len(),
                req.language,
                mode,
                only,
                if req.overlap_encode { " · overlap encode" } else { "" }
            ),
        );

        let handle = {
            let _guard = self.rt.enter();
            spawn_run(self.cfg.clone(), req)
        };
        let RunHandle {
            control,
            mut events,
            join,
        } = handle;
        run.control = Some(control);
        self.run = run;
        self.screen = Screen::Run;
        cx.notify();

        cx.spawn(async move |this, cx| {
            while let Some(ev) = events.recv().await {
                if this
                    .update(cx, |this, cx| {
                        if this.run.run_gen == gen {
                            this.on_pipeline_event(ev, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
            let summary = join.await.unwrap_or_else(|err| RunSummary {
                error: Some(format!("runner task failed: {err}")),
                ..Default::default()
            });
            let _ = this.update(cx, |this, cx| {
                if this.run.run_gen != gen {
                    return;
                }
                this.run.phase = RunPhase::Finished;
                this.run.control = None;
                this.run.pause_requested = false;
                this.run.cancel_requested = false;
                if let Some(err) = &summary.error {
                    let msg = format!("Run error: {err}");
                    this.run.push_log(None, "error", msg);
                }
                let line = format!(
                    "Run finished: {} ok · {} failed · {} skipped{} · {}",
                    summary.ok,
                    summary.failed,
                    summary.skipped,
                    if summary.cancelled { " · cancelled" } else { "" },
                    fmt_elapsed(summary.elapsed_ms)
                );
                this.run.push_log(None, "info", line);
                this.run.summary = Some(summary);
                cx.notify();
            });
        })
        .detach();
    }

    fn on_pipeline_event(&mut self, ev: PipelineEvent, cx: &mut Context<Self>) {
        match ev {
            PipelineEvent::SeriesLoaded {
                title, episodes, ..
            } => {
                if !title.is_empty() && self.run.title.is_empty() {
                    self.run.title = title.clone();
                }
                self.run.push_log(
                    None,
                    "info",
                    format!("Series: {title} — {episodes} episode(s)"),
                );
            }
            PipelineEvent::EpisodeQueued { episode } => {
                let ep = self
                    .run
                    .ep_state
                    .entry(episode)
                    .or_insert_with(|| EpisodeUi::new(episode));
                ep.status = EpUiStatus::Queued;
                ep.error = None;
                self.run
                    .push_log(Some(episode), "info", format!("Episode {episode} queued"));
            }
            PipelineEvent::StepStarted {
                episode,
                step,
                attempt,
            } => {
                let ep = self
                    .run
                    .ep_state
                    .entry(episode)
                    .or_insert_with(|| EpisodeUi::new(episode));
                ep.status = EpUiStatus::Running;
                ep.current_step = Some(step);
                ep.error = None;
                let sv = ep.steps.entry(step).or_default();
                sv.status = StepStatus::Running;
                sv.progress = 0.0;
                sv.message.clear();
                sv.error = None;
                sv.attempt = attempt;
                let attempt_txt = if attempt > 1 {
                    format!(" · attempt {attempt}")
                } else {
                    String::new()
                };
                self.run.push_log(
                    Some(episode),
                    "info",
                    format!("ep{episode:03} ▸ {} ({}){attempt_txt}", step.label(), step.short()),
                );
            }
            PipelineEvent::StepProgress {
                episode,
                step,
                progress,
                message,
            } => {
                if let Some(ep) = self.run.ep_state.get_mut(&episode) {
                    let sv = ep.steps.entry(step).or_default();
                    sv.progress = progress.clamp(0.0, 1.0);
                    if !message.is_empty() {
                        sv.message = message;
                    }
                    ep.current_step = Some(step);
                }
            }
            PipelineEvent::StepFinished {
                episode,
                step,
                status,
                message,
            } => {
                if let Some(ep) = self.run.ep_state.get_mut(&episode) {
                    let sv = ep.steps.entry(step).or_default();
                    sv.status = status;
                    if status == StepStatus::Done {
                        sv.progress = 1.0;
                    }
                    sv.message = message.clone();
                    sv.error = None;
                    if ep.current_step == Some(step) {
                        ep.current_step = None;
                    }
                }
                self.run.push_log(
                    Some(episode),
                    "ok",
                    format!("ep{episode:03} ✓ {} — {message}", step.short()),
                );
                if self
                    .run
                    .last_failed
                    .map(|(e, s)| e == episode && s == step)
                    .unwrap_or(false)
                {
                    self.run.last_failed = None;
                }
            }
            PipelineEvent::StepFailed {
                episode,
                step,
                error,
                retryable,
            } => {
                if let Some(ep) = self.run.ep_state.get_mut(&episode) {
                    let sv = ep.steps.entry(step).or_default();
                    sv.status = StepStatus::Failed;
                    sv.error = Some(error.clone());
                    sv.message = error.clone();
                    ep.error = Some(error.clone());
                }
                self.run.last_failed = Some((episode, step));
                self.run.push_log(
                    Some(episode),
                    "error",
                    format!(
                        "ep{episode:03} × {} failed: {error}{}",
                        step.short(),
                        if retryable { "" } else { " (not retryable)" }
                    ),
                );
            }
            PipelineEvent::StepSkipped {
                episode,
                step,
                reason,
            } => {
                if let Some(ep) = self.run.ep_state.get_mut(&episode) {
                    let sv = ep.steps.entry(step).or_default();
                    sv.status = StepStatus::Skipped;
                    sv.message = reason.clone();
                    if ep.current_step == Some(step) {
                        ep.current_step = None;
                    }
                }
                self.run.push_log(
                    Some(episode),
                    "warn",
                    format!("ep{episode:03} » {} skipped: {reason}", step.short()),
                );
            }
            PipelineEvent::AuditBadge {
                episode,
                audit,
                severity,
                summary,
            } => {
                self.run
                    .audits
                    .insert((episode, audit.clone()), (severity.clone(), summary.clone()));
                self.run.push_log(
                    Some(episode),
                    "info",
                    format!("ep{episode:03} audit {audit}: {severity} — {summary}"),
                );
            }
            PipelineEvent::Paused {
                episode,
                after_step,
            } => {
                let failed = matches!(
                    (episode, after_step),
                    (Some(e), Some(s)) if self.run.last_failed == Some((e, s))
                );
                self.run.phase = RunPhase::Paused {
                    episode,
                    after_step,
                    failed,
                };
                self.run.pause_requested = false;
                let where_txt = match (episode, after_step) {
                    (Some(e), Some(s)) => format!("after {} on episode {e}", s.short()),
                    (Some(e), None) => format!("before episode {e}"),
                    _ => "between episodes".to_string(),
                };
                if failed {
                    self.run.push_log(
                        episode,
                        "error",
                        format!("Paused at failure gate {where_txt} — waiting for Retry, Skip or Cancel"),
                    );
                } else {
                    self.run.push_log(
                        episode,
                        "warn",
                        format!("Paused {where_txt} — waiting for Continue, Skip or Cancel"),
                    );
                }
            }
            PipelineEvent::Resumed => {
                self.run.phase = RunPhase::Running;
                self.run.pause_requested = false;
                self.run.last_failed = None;
                self.run.push_log(None, "info", "Resumed");
            }
            PipelineEvent::Log {
                episode,
                level,
                message,
            } => {
                if level != "debug" {
                    self.run.push_log(episode, &level, message);
                }
            }
            PipelineEvent::EpisodeFinished {
                episode,
                ok,
                out_mp4,
                error,
            } => {
                if let Some(ep) = self.run.ep_state.get_mut(&episode) {
                    ep.status = if ok {
                        EpUiStatus::Done
                    } else if self.run.cancel_requested {
                        EpUiStatus::Cancelled
                    } else {
                        EpUiStatus::Failed
                    };
                    ep.current_step = None;
                    ep.out_mp4 = out_mp4.clone();
                    ep.error = error.clone();
                }
                if ok {
                    let msg = match &out_mp4 {
                        Some(p) => format!("ep{episode:03} done → {p}"),
                        None => format!("ep{episode:03} done"),
                    };
                    self.run.push_log(Some(episode), "ok", msg);
                } else {
                    self.run.push_log(
                        Some(episode),
                        "error",
                        format!(
                            "ep{episode:03} failed: {}",
                            error.unwrap_or_else(|| "unknown error".into())
                        ),
                    );
                }
            }
            PipelineEvent::RunFinished {
                ok,
                failed,
                skipped,
                cancelled,
                ..
            } => {
                self.run.push_log(
                    None,
                    if cancelled { "warn" } else { "info" },
                    format!(
                        "Runner finished: {ok} ok · {failed} failed · {skipped} skipped{}",
                        if cancelled { " · cancelled" } else { "" }
                    ),
                );
            }
        }
        cx.notify();
    }

    fn send_control(&mut self, msg: ControlMsg, cx: &mut Context<Self>) {
        if let Some(tx) = &self.run.control {
            let _ = tx.send(msg);
        }
        cx.notify();
    }

    pub fn run_pause(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.run.phase == RunPhase::Running && !self.run.pause_requested {
            self.run.pause_requested = true;
            self.run
                .push_log(None, "warn", "Pause requested — holding after the current stage completes");
            self.send_control(ControlMsg::Pause, cx);
        }
    }

    pub fn run_resume(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.run.phase == RunPhase::Running
            || matches!(self.run.phase, RunPhase::Paused { .. })
        {
            self.run.phase = RunPhase::Running;
            self.run.pause_requested = false;
            self.run.last_failed = None;
            self.send_control(ControlMsg::Resume, cx);
        }
    }

    pub fn run_retry(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.run.phase, RunPhase::Paused { .. }) {
            self.run.phase = RunPhase::Running;
            self.run.pause_requested = false;
            self.run.last_failed = None;
            self.send_control(ControlMsg::Retry, cx);
        }
    }

    pub fn run_skip(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.run.phase, RunPhase::Paused { .. }) {
            self.run.phase = RunPhase::Running;
            self.run.pause_requested = false;
            self.run.last_failed = None;
            self.send_control(ControlMsg::Skip, cx);
        }
    }

    pub fn run_cancel(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.run.is_active() && !self.run.cancel_requested {
            self.run.cancel_requested = true;
            self.run
                .push_log(None, "warn", "Cancel requested — stopping after the current stage completes");
            self.send_control(ControlMsg::Cancel, cx);
        }
    }

    pub fn run_toggle_step_mode(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.run.is_active() {
            return;
        }
        let value = !self.run.step_mode;
        self.run.step_mode = value;
        self.run.push_log(
            None,
            "info",
            format!("Step-by-step mode {}", if value { "on" } else { "off" }),
        );
        self.send_control(ControlMsg::SetStepMode(value), cx);
    }

    pub fn render_run(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_run_inner(cx)
    }

    fn render_run_inner(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.run.phase == RunPhase::Idle && self.run.ep_state.is_empty() {
            return centered_message(
                "No run yet",
                "Pick a series, choose its episodes and a target language, then press Start dubbing. Each episode's nine stages appear here with live progress, pause/resume gates, retry/skip controls and audit badges.",
                Some(("run-empty-browse", "Pick a series to begin", true)),
                cx,
            );
        }

        let phase = self.run.phase.clone();
        let title = if self.run.title.trim().is_empty() {
            format!("Series {}", self.run.series_id)
        } else {
            self.run.title.clone()
        };
        let language = self.run.language.clone();

        // --- overall progress ---------------------------------------------------------------
        let mut units = 0.0f32;
        let mut total_units = 0.0f32;
        let mut done_eps = 0usize;
        let mut failed_eps = 0usize;
        let mut showing = 0usize;
        for ep in self.run.ep_state.values() {
            match ep.status {
                EpUiStatus::Done => done_eps += 1,
                EpUiStatus::Failed => failed_eps += 1,
                EpUiStatus::Running => showing += 1,
                _ => {}
            }
            for step in StepId::ALL {
                let sv = ep.steps.get(&step).cloned().unwrap_or_default();
                total_units += 1.0;
                units += match sv.status {
                    StepStatus::Done => 1.0,
                    StepStatus::Skipped => 1.0,
                    StepStatus::Running => sv.progress.clamp(0.0, 1.0),
                    _ => 0.0,
                };
            }
        }
        let overall = if total_units > 0.0 { units / total_units } else { 0.0 };

        // --- header -------------------------------------------------------------------------
        let active = self.run.is_active();
        let mut controls = div().flex().flex_row().items_center().gap_2();
        if active {
            controls = controls.child(
                btn_small_secondary("run-stepmode")
                    .on_click(cx.listener(Self::run_toggle_step_mode))
                    .child(format!(
                        "Step gates: {}",
                        if self.run.step_mode { "ON" } else { "OFF" }
                    )),
            );
            if phase == RunPhase::Running {
                controls = controls.child(
                    btn_small_secondary("run-pause")
                        .opacity(if self.run.pause_requested || self.run.cancel_requested { 0.55 } else { 1.0 })
                        .on_click(cx.listener(Self::run_pause))
                        .child(if self.run.pause_requested { "Pausing…" } else { "Pause" }),
                );
            }
            controls = controls.child(
                btn_small_secondary("run-cancel")
                    .bg(rgb(ERROR_BG))
                    .border_color(rgb(0x7F1D1D))
                    .text_color(rgb(0xFCA5A5))
                    .opacity(if self.run.cancel_requested { 0.55 } else { 1.0 })
                    .on_click(cx.listener(Self::run_cancel))
                    .child(if self.run.cancel_requested { "Cancelling…" } else { "Cancel run" }),
            );
        } else {
            controls = controls
                .child(
                    btn_small_secondary("run-back-series")
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.go(Screen::Series, cx)))
                        .child("Back to series"),
                )
                .child(
                    btn_small_secondary("run-back-browse")
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.go(Screen::Dashboard, cx)))
                        .child("Browse catalog"),
                );
        }

        let header = div()
            .flex()
            .flex_row()
            .items_start()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.5))
                            .text_color(rgb(PRIMARY))
                            .child(format!("RUN · SERIES {}", self.run.series_id)),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(22.))
                            .text_color(rgb(WHITE))
                            .child(title)
                            .line_clamp(2),
                    )
                    .child(mono(
                        format!(
                            "{} · {} episode(s) · {} · started {}{}",
                            language_label(&language),
                            self.run.episodes.len(),
                            if self.run.step_mode { "step-by-step" } else { "run all" },
                            self.run.started_at.clone().unwrap_or_else(|| "—".into()),
                            self.run
                                .summary
                                .as_ref()
                                .map(|s| format!(" · elapsed {}", fmt_elapsed(s.elapsed_ms)))
                                .unwrap_or_default()
                        ),
                        11.,
                        MUTED,
                    )),
            )
            .child(controls);

        // --- overall progress card ---------------------------------------------------------
        let pct = (overall * 100.0).round() as i32;
        let running_note = {
            let mut note = String::new();
            for ep in self.run.ep_state.values() {
                if ep.status == EpUiStatus::Running {
                    if let Some(step) = ep.current_step {
                        let sv = ep.steps.get(&step).cloned().unwrap_or_default();
                        let msg = if sv.message.trim().is_empty() {
                            "working…".to_string()
                        } else {
                            sv.message.clone()
                        };
                        note = format!(
                            "ep{:03} · {} · {}% — {}",
                            ep.number,
                            step.label(),
                            (sv.progress.clamp(0.0, 1.0) * 100.0).round() as i32,
                            msg
                        );
                    }
                    break;
                }
            }
            note
        };
        let mut progress_card = card().p_4().gap_2().child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(mono(format!("{pct:>3}%"), 13., if active { 0xA5F3FC } else { BODY }))
                .child(
                    div()
                        .flex_1()
                        .child(progress_bar(overall, if failed_eps > 0 && !active { WARN } else { PRIMARY })),
                )
                .child(mono(
                    format!(
                        "{done_eps} done · {failed_eps} failed · {} queued/active",
                        self.run.ep_state.len().saturating_sub(done_eps + failed_eps)
                    ),
                    11.,
                    MUTED,
                )),
        );
        if active && !running_note.is_empty() {
            progress_card = progress_card.child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.))
                    .text_color(rgb(BODY))
                    .child(running_note)
                    .whitespace_nowrap()
                    .overflow_hidden(),
            );
        }
        let _ = showing;

        // --- phase banners -------------------------------------------------------------------
        let mut banners: Vec<AnyElement> = Vec::new();
        match &phase {
            RunPhase::Running => {
                if self.run.cancel_requested {
                    banners.push(
                        div()
                            .p_4()
                            .rounded_lg()
                            .bg(rgb(ERROR_BG))
                            .border_1()
                            .border_color(rgb(0x7F1D1D))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.))
                                    .text_color(rgb(0xFCA5A5))
                                    .child("Cancelling — the current stage will finish, then the run stops."),
                            )
                            .into_any_element(),
                    );
                } else if self.run.pause_requested {
                    banners.push(
                        div()
                            .p_4()
                            .rounded_lg()
                            .bg(rgb(WARN_BG))
                            .border_1()
                            .border_color(rgb(0x78350F))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.))
                                    .text_color(rgb(0xFCD34D))
                                    .child("Pausing after the current stage…"),
                            )
                            .child(
                                div()
                                    .font_family("Inter")
                                    .text_size(px(11.5))
                                    .text_color(rgb(0xFDE68A))
                                    .child("The stage in progress is not interrupted. The run holds at the next safe boundary and waits for Continue, Skip or Cancel."),
                            )
                            .into_any_element(),
                    );
                }
            }
            RunPhase::Paused {
                episode,
                after_step,
                failed,
            } => {
                if *failed {
                    let ep_num = episode.unwrap_or(0);
                    let step = after_step.unwrap_or(StepId::Done);
                    let err = self
                        .run
                        .ep_state
                        .get(&ep_num)
                        .and_then(|e| e.steps.get(&step))
                        .and_then(|s| s.error.clone())
                        .unwrap_or_else(|| "unknown error".into());
                    banners.push(
                        div()
                            .p_4()
                            .rounded_lg()
                            .bg(rgb(ERROR_BG))
                            .border_1()
                            .border_color(rgb(0x7F1D1D))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(14.))
                                    .text_color(rgb(0xFCA5A5))
                                    .child(format!(
                                        "Failure gate — ep{ep_num:03} · {}",
                                        step.label()
                                    )),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.))
                                    .text_color(rgb(0xFECACA))
                                    .child(err)
                                    .line_clamp(4),
                            )
                            .child(
                                div()
                                    .font_family("Inter")
                                    .text_size(px(11.5))
                                    .text_color(rgb(0xFCA5A5))
                                    .child("Retry re-runs this stage from its cache; Skip marks it skipped and moves on; Cancel stops the run and keeps everything already finished."),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        btn_small_primary("gate-retry")
                                            .on_click(cx.listener(Self::run_retry))
                                            .child("Retry stage"),
                                    )
                                    .child(
                                        btn_small_secondary("gate-skip")
                                            .on_click(cx.listener(Self::run_skip))
                                            .child("Skip stage"),
                                    )
                                    .child(
                                        btn_small_secondary("gate-cancel")
                                            .bg(rgb(0x2A0B0B))
                                            .border_color(rgb(0x7F1D1D))
                                            .text_color(rgb(0xFCA5A5))
                                            .on_click(cx.listener(Self::run_cancel))
                                            .child("Cancel run"),
                                    ),
                            )
                            .into_any_element(),
                    );
                } else {
                    let where_txt = match (episode, after_step) {
                        (Some(e), Some(s)) => format!(
                            "ep{e:03} finished {} · next up: {}",
                            s.label(),
                            s.next_executable()
                                .map(|n| n.label())
                                .unwrap_or("finalize episode")
                        ),
                        (Some(e), None) => format!("holding before episode {e}"),
                        _ => "holding between episodes".to_string(),
                    };
                    let mut row = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            btn_small_primary("gate-continue")
                                .on_click(cx.listener(Self::run_resume))
                                .child("Continue"),
                        );
                    if episode.is_some() {
                        row = row.child(
                            btn_small_secondary("gate-skip-ep")
                                .on_click(cx.listener(Self::run_skip))
                                .child("Skip rest of episode"),
                        );
                    }
                    row = row.child(
                        btn_small_secondary("gate-cancel-2")
                            .bg(rgb(0x2A0B0B))
                            .border_color(rgb(0x7F1D1D))
                            .text_color(rgb(0xFCA5A5))
                            .on_click(cx.listener(Self::run_cancel))
                            .child("Cancel run"),
                    );
                    banners.push(
                        div()
                            .p_4()
                            .rounded_lg()
                            .bg(rgb(PRIMARY_BG))
                            .border_1()
                            .border_color(rgb(PRIMARY_DARK))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .font_family("Inter")
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(14.))
                                            .text_color(rgb(0xA5F3FC))
                                            .child("Paused — step-by-step review"),
                                    )
                                    .child(mono(where_txt, 11., MUTED)),
                            )
                            .child(
                                div()
                                    .font_family("Inter")
                                    .text_size(px(11.5))
                                    .text_color(rgb(0xBAE6FD))
                                    .child("Inspect the stage results on the board below, then Continue, skip the rest of this episode, or cancel. Finished stages stay cached."),
                            )
                            .child(row)
                            .into_any_element(),
                    );
                }
            }
            _ => {}
        }

        // --- finished summary ---------------------------------------------------------------
        if phase == RunPhase::Finished {
            if let Some(summary) = self.run.summary.clone() {
                let title_txt = if summary.cancelled {
                    "Run cancelled"
                } else if summary.failed > 0 {
                    "Run finished with failures"
                } else {
                    "Run complete"
                };
                let mut sum = card()
                    .p_5()
                    .gap_3()
                    .border_color(rgb(if summary.failed > 0 && !summary.cancelled { 0x7F1D1D } else { BORDER }));
                sum = sum.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .font_family("Inter")
                                .font_weight(FontWeight::BOLD)
                                .text_size(px(17.))
                                .text_color(rgb(WHITE))
                                .child(title_txt),
                        )
                        .child(div().flex_1())
                        .child(mono(
                            format!(
                                "elapsed {} · language {}",
                                fmt_elapsed(summary.elapsed_ms),
                                self.run.language
                            ),
                            11.,
                            MUTED,
                        )),
                );
                sum = sum.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_5()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(badge("OK", OK, OK_BG))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(20.))
                                        .text_color(rgb(0x86EFAC))
                                        .child(format!("{}", summary.ok)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(badge("FAILED", ERROR, ERROR_BG))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(20.))
                                        .text_color(rgb(if summary.failed > 0 { 0xFCA5A5 } else { MUTED }))
                                        .child(format!("{}", summary.failed)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(badge("SKIPPED", WARN, WARN_BG))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(20.))
                                        .text_color(rgb(if summary.skipped > 0 { 0xFCD34D } else { MUTED }))
                                        .child(format!("{}", summary.skipped)),
                                ),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .font_family("Inter")
                                .text_size(px(11.5))
                                .text_color(rgb(MUTED))
                                .child("Outputs: out/epNNN_dubbed.mp4 · out/epNNN.<lang>.srt · out/epNNN_orig.srt"),
                        ),
                );
                if let Some(err) = &summary.error {
                    sum = sum.child(
                        div()
                            .p_3()
                            .rounded_md()
                            .bg(rgb(ERROR_BG))
                            .border_1()
                            .border_color(rgb(0x7F1D1D))
                            .font_family("JetBrains Mono")
                            .text_size(px(11.))
                            .text_color(rgb(0xFECACA))
                            .child(err.clone()),
                    );
                }
                for out in summary.episodes.iter().filter(|o| o.status == "failed") {
                    let msg = out.error.clone().unwrap_or_else(|| "unknown error".into());
                    sum = sum.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap_3()
                            .child(badge(format!("EP {:03}", out.episode), ERROR, ERROR_BG))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.))
                                    .text_color(rgb(0xFECACA))
                                    .child(msg)
                                    .line_clamp(3),
                            ),
                    );
                }
                for out in summary
                    .episodes
                    .iter()
                    .filter(|o| o.status == "done" || o.status == "already_done")
                {
                    if let Some(mp4) = &out.out_mp4 {
                        sum = sum.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_3()
                                .child(badge(
                                    format!("EP {:03}", out.episode),
                                    OK,
                                    OK_BG,
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .font_family("JetBrains Mono")
                                        .text_size(px(10.5))
                                        .text_color(rgb(MUTED))
                                        .child(mp4.clone())
                                        .whitespace_nowrap()
                                        .overflow_hidden(),
                                ),
                        );
                    }
                }
                banners.push(sum.into_any_element());
            }
        }

        // --- episode board -------------------------------------------------------------------
        let mut board = div().flex().flex_col().gap_3();
        for (ep_num, ep) in &self.run.ep_state {
            let ep_num = *ep_num;
            let is_current = ep.status == EpUiStatus::Running
                || matches!(&phase, RunPhase::Paused { episode: Some(e), .. } if *e == ep_num);
            let border = match ep.status {
                EpUiStatus::Running => PRIMARY_DARK,
                EpUiStatus::Done => 0x166534,
                EpUiStatus::Failed => 0x7F1D1D,
                EpUiStatus::Cancelled => 0x78350F,
                EpUiStatus::Queued => {
                    if is_current {
                        WARN
                    } else {
                        BORDER
                    }
                }
            };
            let mut card_el = div()
                .id(("run-ep", ep_num as usize))
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded_lg()
                .bg(rgb(if ep.status == EpUiStatus::Queued && !is_current {
                    0x172033
                } else {
                    SURFACE
                }))
                .border_1()
                .border_color(rgb(border));

            // Header row: EP number, status, audits, output path
            let mut head = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(13.))
                        .text_color(rgb(WHITE))
                        .child(format!("EP {ep_num:03}")),
                )
                .child(ep_status_badge(ep.status));
            for (audit, label) in [("srt", "SRT"), ("clone", "CLONE")] {
                if let Some((severity, summary)) = self.run.audits.get(&(ep_num, audit.to_string())) {
                    head = head.child(audit_badge(label, severity));
                    if !summary.trim().is_empty() {
                        head = head.child(
                            div()
                                .max_w(px(420.))
                                .font_family("JetBrains Mono")
                                .text_size(px(10.))
                                .text_color(rgb(MUTED))
                                .child(summary.clone())
                                .line_clamp(1),
                        );
                    }
                }
            }
            head = head.child(div().flex_1());
            let inferred_mp4 = ep.out_mp4.clone().unwrap_or_else(|| {
                // Fallback: construct standard path in workspace out/<series_id>/epNNN_dubbed.mp4
                let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                let s_id = if self.run.series_id.is_empty() { "series".into() } else { self.run.series_id.clone() };
                cwd.join("out").join(s_id).join(format!("ep{:03}_dubbed.mp4", ep_num)).to_string_lossy().to_string()
            });
            let play_path = inferred_mp4.clone();
            head = head.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .max_w(px(280.))
                            .font_family("JetBrains Mono")
                            .text_size(px(10.))
                            .text_color(rgb(0x86EFAC))
                            .child(play_path.clone())
                            .whitespace_nowrap()
                            .overflow_hidden(),
                    )
                    .child(
                        btn_small_primary("run-play-ep")
                            .on_click(cx.listener(move |_, _: &ClickEvent, _w, _cx| {
                                let _ = std::process::Command::new("cmd")
                                    .args(["/c", "start", "", &play_path])
                                    .spawn();
                            }))
                            .child("▶ Play"),
                    ),
            );
            card_el = card_el.child(head);

            // Status / message line
            let line: (String, u32) = match ep.status {
                EpUiStatus::Running => {
                    if let Some(step) = ep.current_step {
                        let sv = ep.steps.get(&step).cloned().unwrap_or_default();
                        let msg = if sv.message.trim().is_empty() {
                            "working…".to_string()
                        } else {
                            sv.message.clone()
                        };
                        (
                            format!(
                                "{} · {}% · {}",
                                step.label(),
                                (sv.progress.clamp(0.0, 1.0) * 100.0).round() as i32,
                                msg
                            ),
                            BODY,
                        )
                    } else if matches!(&phase, RunPhase::Paused { episode: Some(e), .. } if *e == ep_num) {
                        ("Paused — waiting for your decision above.".to_string(), 0xFCD34D)
                    } else {
                        ("Preparing episode…".to_string(), MUTED)
                    }
                }
                EpUiStatus::Queued => (
                    if is_current {
                        "Paused before this episode.".to_string()
                    } else {
                        "Waiting for earlier episodes.".to_string()
                    },
                    MUTED,
                ),
                EpUiStatus::Done => (
                    "All nine stages done — dubbed MP4, subtitles and audit report saved.".to_string(),
                    0x86EFAC,
                ),
                EpUiStatus::Failed => (
                    ep.error
                        .clone()
                        .unwrap_or_else(|| "Episode failed.".into()),
                    0xFCA5A5,
                ),
                EpUiStatus::Cancelled => (
                    ep.error
                        .clone()
                        .unwrap_or_else(|| "Stopped before this episode finished.".into()),
                    0xFCD34D,
                ),
            };
            card_el = card_el.child(
                div()
                    .font_family("Inter")
                    .text_size(px(11.5))
                    .text_color(rgb(line.1))
                    .child(line.0)
                    .line_clamp(2),
            );

            // Nine-stage strip
            let mut strip = div().flex().flex_row().items_stretch().gap_2();
            for (idx, step) in StepId::ALL.iter().copied().enumerate() {
                let sv = ep.steps.get(&step).cloned().unwrap_or_default();
                let (glyph, fg, bg, border) = status_pill(sv.status);
                let mut pill = div()
                    .id(("step-pill", ep_num as usize * 16 + idx))
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(bg))
                    .border_1()
                    .border_color(rgb(border))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.5))
                                    .text_color(rgb(fg))
                                    .child(glyph),
                            )
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(10.5))
                                    .text_color(rgb(fg))
                                    .child(step.short())
                                    .whitespace_nowrap()
                                    .overflow_hidden(),
                            ),
                    );
                if sv.status == StepStatus::Running {
                    pill = pill.child(progress_bar(sv.progress, PRIMARY));
                } else {
                    let txt = match sv.status {
                        StepStatus::Done => "done".to_string(),
                        StepStatus::Failed => "failed".to_string(),
                        StepStatus::Skipped => "skipped".to_string(),
                        StepStatus::Stale => "stale".to_string(),
                        _ => "—".to_string(),
                    };
                    pill = pill.child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(9.))
                            .text_color(rgb(MUTED))
                            .child(txt),
                    );
                }
                strip = strip.child(pill);
            }
            card_el = card_el.child(strip);
            board = board.child(card_el);
        }

        // --- activity log tail ---------------------------------------------------------------
        let total_logs = self.run.logs.len();
        let skip = total_logs.saturating_sub(16);
        let mut log_lines = div().flex().flex_col().gap(px(3.));
        for log in self.run.logs.iter().skip(skip) {
            let color = match log.level.as_str() {
                "error" => 0xFCA5A5,
                "warn" | "warning" => 0xFCD34D,
                "ok" => 0x86EFAC,
                _ => BODY,
            };
            let mut row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .min_w(px(0.))
                .child(mono(log.ts.clone(), 10., 0x64748B));
            if let Some(ep) = log.episode {
                row = row.child(mono(format!("ep{ep:03}"), 10., MUTED));
            }
            row = row.child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .font_family("JetBrains Mono")
                    .text_size(px(10.5))
                    .text_color(rgb(color))
                    .child(log.message.clone())
                    .whitespace_nowrap()
                    .overflow_hidden(),
            );
            log_lines = log_lines.child(row);
        }
        let log_card = card().p_4().gap_2().child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(section_label("ACTIVITY LOG"))
                .child(mono(
                    format!("last {} of {} lines", total_logs.min(16), total_logs),
                    10.,
                    MUTED,
                )),
        ).child(log_lines);

        // --- assemble -------------------------------------------------------------------------
        let mut inner = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(header)
            .child(progress_card);
        for b in banners {
            inner = inner.child(b);
        }
        inner = inner
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(section_label("EPISODE BOARD"))
                    .child(mono(
                        format!("{} episode(s) in this run", self.run.ep_state.len()),
                        10.5,
                        MUTED,
                    )),
            )
            .child(board)
            .child(log_card);

        div().id("run-scroll").size_full().overflow_y_scroll().child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .justify_center()
                .px_6()
                .py_5()
                .child(inner.max_w(px(1320.))),
        )
        .into_any_element()
    }
}

