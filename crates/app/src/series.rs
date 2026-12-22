//! Series detail: full episode list with covers, public/locked markers, per-run options
//! (target language, TTS engine, stages, step gates) and the Start dubbing action.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, ClickEvent, Context, Div, FontWeight, IntoElement, Stateful, Window,
};

use ai_dub_core::config::{language_label, AppConfig, KNOWN_LANGUAGES};
use ai_dub_core::model::{EpisodeState, SeriesBundle, StepId, StepStatus};
use ai_dub_core::{util, SeriesPaths};
use ai_dub_downloader::fetch_series_bundle;
use ai_dub_pipeline::runner::RunRequest;

use crate::app::{cover_tile, episode_cover_key, meta_pill, series_cover_key, AiDubApp, Screen};
use crate::run::RunPhase;
use crate::theme::*;

pub struct SeriesState {
    pub series_id: String,
    pub bundle: Option<SeriesBundle>,
    pub loading: bool,
    pub progress: f32,
    pub message: String,
    pub error: Option<String>,
    pub series_gen: u64,
    pub reselect: Option<BTreeSet<u32>>,
    pub selected: BTreeSet<u32>,
    pub language: String,
    pub engine: String,
    pub step_mode: bool,
    pub overlap: bool,
    pub force: bool,
    pub only_step: Option<StepId>,
    pub ep_states: HashMap<u32, EpisodeState>,
    pub states_gen: u64,
}

enum SeriesMsg {
    Progress(f32, String),
    Done(anyhow::Result<SeriesBundle>),
}

impl SeriesState {
    pub fn new(cfg: &AppConfig) -> Self {
        Self {
            series_id: String::new(),
            bundle: None,
            loading: false,
            progress: 0.0,
            message: String::new(),
            error: None,
            series_gen: 0,
            reselect: None,
            selected: BTreeSet::new(),
            language: cfg.target_language.clone(),
            engine: cfg.tts.engine.clone(),
            step_mode: cfg.step_mode,
            overlap: cfg.mix.overlap_encode,
            force: false,
            only_step: None,
            ep_states: HashMap::new(),
            states_gen: 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EpBadge {
    Done,
    Failed,
    None,
}

fn compact_ranges(set: &BTreeSet<u32>) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut iter = set.iter().copied().peekable();
    while let Some(start) = iter.next() {
        let mut end = start;
        while let Some(&next) = iter.peek() {
            if next == end + 1 {
                end = next;
                iter.next();
            } else {
                break;
            }
        }
        if end >= start + 2 {
            out.push(format!("{start}–{end}"));
        } else if end == start + 1 {
            out.push(format!("{start}, {end}"));
        } else {
            out.push(format!("{start}"));
        }
    }
    out.join(", ")
}

fn engine_hint(lang: &str, engine: &str) -> (&'static str, bool) {
    let cloneable = AppConfig::is_voxcpm_language(lang);
    match engine {
        "edge" => ("edge-tts: one fixed voice per detected speaker (no cloning).", false),
        "voxcpm" => {
            if cloneable {
                ("VoxCPM2 zero-shot clone of each speaker; edge-tts covers failed lines.", false)
            } else {
                ("VoxCPM2 does not support this language — edge-tts fixed voices will be used.", true)
            }
        }
        _ => {
            if cloneable {
                ("Auto: VoxCPM2 zero-shot clone of each speaker (edge-tts fallback when the model is missing).", false)
            } else {
                ("Auto: edge-tts with a fixed voice per detected speaker for this language.", false)
            }
        }
    }
}

fn side_toggle(id: &'static str, label: &'static str, hint: &'static str, checked: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_start()
        .gap_3()
        .py_1()
        .cursor_pointer()
        .child(div().mt(px(1.)).child(checkbox_glyph(checked)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .flex_1()
                .min_w(px(0.))
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.5))
                        .text_color(rgb(BODY))
                        .child(label),
                )
                .child(
                    div()
                        .font_family("Inter")
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(hint),
                ),
        )
}

impl AiDubApp {
    /// Open a series from browse/search: reset per-run options and load the bundle.
    pub fn open_series(&mut self, series_id: &str, cx: &mut Context<Self>) {
        let series_id = series_id.trim().to_string();
        if series_id.is_empty() {
            return;
        }
        let mut st = SeriesState::new(&self.cfg);
        st.series_id = series_id.clone();
        self.series = st;
        self.screen = Screen::Series;
        let cached = {
            let paths = SeriesPaths::new(&series_id);
            paths
                .load_series()
                .ok()
                .filter(|b| !b.episodes.is_empty())
        };
        match cached {
            Some(bundle) => {
                self.series.loading = false;
                self.series.message = "Loaded from cache".into();
                self.series.progress = 1.0;
                self.apply_bundle(bundle, cx);
            }
            None => {
                self.load_series(cx);
            }
        }
        cx.notify();
    }

    pub fn load_series(&mut self, cx: &mut Context<Self>) {
        if self.series.loading || self.series.series_id.is_empty() {
            return;
        }
        self.series.series_gen += 1;
        let gen = self.series.series_gen;
        self.series.loading = true;
        self.series.progress = 0.02;
        self.series.message = "Starting…".into();
        self.series.error = None;
        cx.notify();

        let cfg = self.cfg.clone();
        let sid = self.series.series_id.clone();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<SeriesMsg>();
        self.rt.spawn(async move {
            let mut on_progress = |p: f32, m: String| {
                let _ = tx.send(SeriesMsg::Progress(p * 0.92, m));
            };
            let res = fetch_series_bundle(&cfg, &sid, &mut on_progress).await;
            let _ = tx.send(SeriesMsg::Done(res));
        });
        cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.recv().await {
                let done = matches!(msg, SeriesMsg::Done(_));
                let _ = this.update(cx, |this, cx| this.on_series_msg(gen, msg, cx));
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_series_msg(&mut self, gen: u64, msg: SeriesMsg, cx: &mut Context<Self>) {
        if self.series.series_gen != gen {
            return;
        }
        match msg {
            SeriesMsg::Progress(p, m) => {
                if self.series.loading {
                    self.series.progress = p.clamp(0.0, 1.0);
                    if !m.is_empty() {
                        self.series.message = m;
                    }
                }
            }
            SeriesMsg::Done(Ok(mut bundle)) => {
                self.series.loading = false;
                self.series.progress = 1.0;
                self.series.message = "Loaded".into();
                self.series.error = None;
                if bundle.meta.title.trim().is_empty() {
                    bundle.meta.title = format!("Series {}", self.series.series_id);
                }
                self.apply_bundle(bundle, cx);
            }
            SeriesMsg::Done(Err(err)) => {
                self.series.loading = false;
                self.series.message.clear();
                self.series.error = Some(format!("{err:#}"));
            }
        }
        cx.notify();
    }

    fn apply_bundle(&mut self, bundle: SeriesBundle, cx: &mut Context<Self>) {
        let public: BTreeSet<u32> = bundle
            .episodes
            .iter()
            .filter(|e| e.public_access)
            .map(|e| e.number)
            .collect();
        self.series.selected = match self.series.reselect.take() {
            Some(prev) => prev.intersection(&public).copied().collect(),
            None => public,
        };
        let sid = self.series.series_id.clone();
        let cover = bundle.meta.cover_url.clone();
        self.ensure_cover(&series_cover_key(&sid), &cover, cx);
        for ep in &bundle.episodes {
            if !ep.cover_url.trim().is_empty() {
                let key = episode_cover_key(&sid, ep.number);
                let url = ep.cover_url.clone();
                self.ensure_cover(&key, &url, cx);
            }
        }
        self.series.bundle = Some(bundle);
        self.refresh_episode_states(cx);
    }

    /// Read on-disk episode states so the grid can mark finished/failed episodes.
    pub fn refresh_episode_states(&mut self, cx: &mut Context<Self>) {
        let Some(bundle) = &self.series.bundle else {
            return;
        };
        let sid = self.series.series_id.clone();
        let eps: Vec<u32> = bundle.episodes.iter().map(|e| e.number).collect();
        self.series.states_gen += 1;
        let gen = self.series.states_gen;
        self.spawn_task(
            cx,
            async move {
                tokio::task::spawn_blocking(move || {
                    let paths = SeriesPaths::new(&sid);
                    let mut out: HashMap<u32, EpisodeState> = HashMap::new();
                    for ep in eps {
                        if let Ok(st) = util::read_json::<EpisodeState>(&paths.state_json(ep)) {
                            out.insert(ep, st);
                        }
                    }
                    out
                })
                .await
                .unwrap_or_default()
            },
            move |this, states, cx| {
                if this.series.states_gen != gen {
                    return;
                }
                this.series.ep_states = states;
                cx.notify();
            },
        );
    }

    pub fn refresh_series(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.series.loading || self.series.series_id.is_empty() {
            return;
        }
        if self.series.bundle.is_some() {
            self.series.reselect = Some(self.series.selected.clone());
        }
        self.load_series(cx);
    }

    pub fn toggle_episode(&mut self, ep: u32, cx: &mut Context<Self>) {
        let Some(bundle) = &self.series.bundle else {
            return;
        };
        let Some(meta) = bundle.episode(ep) else {
            return;
        };
        if !meta.public_access {
            self.toast(
                format!(
                    "Episode {ep} is locked: it sits outside the public window, so it cannot be downloaded anonymously."
                ),
                true,
                cx,
            );
            return;
        }
        if !self.series.selected.remove(&ep) {
            self.series.selected.insert(ep);
        }
        cx.notify();
    }

    pub fn select_all_episodes(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(bundle) = &self.series.bundle else {
            return;
        };
        self.series.selected.clear();
        for ep in &bundle.episodes {
            if ep.public_access {
                self.series.selected.insert(ep.number);
            }
        }
        cx.notify();
    }

    pub fn start_from_series(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.run.phase, RunPhase::Running | RunPhase::Paused { .. }) {
            let text = "A run is already in progress. Finish or cancel it on the Run screen first.".to_string();
            self.toast(text, true, cx);
            self.go(Screen::Run, cx);
            return;
        }
        let Some(bundle) = self.series.bundle.clone() else {
            return;
        };
        let episodes: Vec<u32> = self
            .series
            .selected
            .iter()
            .copied()
            .filter(|n| bundle.episode(*n).map(|e| e.public_access).unwrap_or(false))
            .collect();
        if episodes.is_empty() {
            self.toast("Select at least one downloadable episode first.", true, cx);
            return;
        }
        let language = {
            let l = self.series.language.trim().to_lowercase();
            if l.is_empty() {
                "en".to_string()
            } else {
                l
            }
        };
        // Persist the user's choices as the new defaults.
        self.cfg.target_language = language.clone();
        self.cfg.step_mode = self.series.step_mode;
        self.cfg.mix.overlap_encode = self.series.overlap;
        self.cfg.tts.engine = self.series.engine.clone();
        let _ = self.cfg.save();

        let req = RunRequest {
            series_id: self.series.series_id.clone(),
            episodes,
            language,
            force: self.series.force,
            step_mode: self.series.step_mode,
            overlap_encode: self.series.overlap,
            only_step: self.series.only_step,
            auto_skip_failures: false,
        };
        self.start_run(req, bundle.meta.title.clone(), cx);
    }

    pub fn render_series(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_series_inner(cx)
    }

    fn render_series_inner(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.series.series_id.is_empty() {
            // Instead of an empty message, default to redirecting or showing the last browsed / first available series
            return centered_message(
                "Series Player & Episode Selector",
                "Select a series from the Browse tab to inspect episodes, download streams, and run the dubbing pipeline.",
                Some(("series-go-browse", "Go to Browse", true)),
                cx,
            );
        }
        let Some(bundle) = self.series.bundle.clone() else {
            // Loading or error with no bundle yet.
            if let Some(err) = &self.series.error {
                return div()
                    .id("series-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .justify_center()
                            .px_6()
                            .py_8()
                            .child(
                                div()
                                    .w_full()
                                    .max_w(px(760.))
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                                    .p_6()
                                    .rounded_lg()
                                    .bg(rgb(ERROR_BG))
                                    .border_1()
                                    .border_color(rgb(0x7F1D1D))
                                    .child(
                                        div()
                                            .font_family("Inter")
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(15.))
                                            .text_color(rgb(0xFCA5A5))
                                            .child("Could not load this series"),
                                    )
                                    .child(mono(
                                        format!("series {} · {}", self.series.series_id, err),
                                        11.,
                                        0xFECACA,
                                    ))
                                    .child(
                                        div()
                                            .font_family("Inter")
                                            .text_size(px(12.))
                                            .text_color(rgb(0xFCA5A5))
                                            .child("Series metadata comes from the openhongguo helper plus the public player page. Check the runtime in Setup and your connection, then retry."),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap_2()
                                            .child(
                                                btn_small_primary("series-retry")
                                                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.load_series(cx)))
                                                    .child("Retry"),
                                            )
                                            .child(
                                                btn_small_secondary("series-back")
                                                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.go(Screen::Dashboard, cx)))
                                                    .child("← Back to browse"),
                                            ),
                                    ),
                            ),
                    )
                    .into_any_element();
            }
            let pct = (self.series.progress * 100.0).round() as i32;
            return div()
                .id("series-scroll")
                .size_full()
                .overflow_y_scroll()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .justify_center()
                        .px_6()
                        .py_8()
                        .child(
                            card()
                                .w_full()
                                .max_w(px(680.))
                                .p_6()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .font_family("Inter")
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_size(px(15.))
                                                .text_color(rgb(WHITE))
                                                .child("Loading series…"),
                                        )
                                        .child(mono(format!("{pct:>3}%"), 12., PRIMARY)),
                                )
                                .child(progress_bar(self.series.progress, PRIMARY))
                                .child(mono(self.series.series_id.clone(), 11., MUTED))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.5))
                                        .text_color(rgb(BODY))
                                        .child(self.series.message.clone())
                                        .line_clamp(2),
                                )
                                .child(
                                    div()
                                        .font_family("Inter")
                                        .text_size(px(11.5))
                                        .text_color(rgb(MUTED))
                                        .child("Fetching the series bundle (all episodes + cover art) from openhongguo and the public player page."),
                                ),
                        ),
                )
                .into_any_element();
        };

        let sid = self.series.series_id.clone();
        let title = bundle.meta.title.clone();
        let selected = self.series.selected.clone();
        let episode_states = self.series.ep_states.clone();
        let statuses: HashMap<u32, EpBadge> = bundle
            .episodes
            .iter()
            .map(|ep| {
                let badge = match episode_states.get(&ep.number) {
                    Some(st) => {
                        if st.done || st.status(StepId::Mix) == StepStatus::Done {
                            EpBadge::Done
                        } else if StepId::EXECUTABLE
                            .iter()
                            .any(|s| st.status(*s) == StepStatus::Failed)
                        {
                            EpBadge::Failed
                        } else {
                            EpBadge::None
                        }
                    }
                    None => EpBadge::None,
                };
                (ep.number, badge)
            })
            .collect();
        let public_count = bundle.episodes.iter().filter(|e| e.public_access).count();
        let locked_count = bundle.episodes.len().saturating_sub(public_count);
        let lang = self.series.language.clone();
        let engine = self.series.engine.clone();
        let only_step = self.series.only_step;
        let step_mode = self.series.step_mode;
        let overlap = self.series.overlap;
        let force = self.series.force;
        let loading = self.series.loading;
        let progress = self.series.progress;
        let message = self.series.message.clone();
        let series_error = self.series.error.clone();

        // --- left column: header + episode grid -------------------------------------------
        let cover_path = self.cover_path(&series_cover_key(&sid));
        let placeholder = title.chars().next().unwrap_or('?').to_string();
        let mut meta = div().flex().flex_row().flex_wrap().items_center().gap_2();
        meta = meta
            .child(meta_pill(format!("{} episodes", bundle.episodes.len())))
            .child(meta_pill(format!("{public_count} public")))
            .child(meta_pill(format!("{locked_count} locked")));
        for label in bundle.meta.labels.iter().take(4) {
            meta = meta.child(meta_pill(label.clone()));
        }

        let mut header = div()
            .flex()
            .flex_row()
            .items_start()
            .gap_5()
            .child(cover_tile(cover_path, 132., 176., placeholder))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.5))
                                    .text_color(rgb(PRIMARY))
                                    .child(format!("SERIES · {sid}")),
                            )
                            .child(div().flex_1())
                            .child(
                                btn_small_secondary("series-refresh")
                                    .opacity(if loading { 0.55 } else { 1.0 })
                                    .on_click(cx.listener(Self::refresh_series))
                                    .child(if loading { "Refreshing…" } else { "Refresh" }),
                            ),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(24.))
                            .text_color(rgb(WHITE))
                            .child(title)
                            .line_clamp(2),
                    )
                    .child(meta)
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(12.5))
                            .text_color(rgb(MUTED))
                            .child(bundle.meta.description.clone())
                            .line_clamp(3),
                    ),
            );
        if loading {
            let pct = (progress * 100.0).round() as i32;
            header = header.child(div());
            let _ = pct;
        }

        let mut left = div()
            .flex()
            .flex_col()
            .gap_5()
            .p_6()
            .child(header);

        if loading {
            let pct = (progress * 100.0).round() as i32;
            left = left.child(
                card()
                    .p_4()
                    .gap_2()
                    .border_color(rgb(PRIMARY_DARK))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(12.5))
                                    .text_color(rgb(0xA5F3FC))
                                    .child("Refreshing series bundle…"),
                            )
                            .child(mono(format!("{pct:>3}%"), 11., PRIMARY)),
                    )
                    .child(progress_bar(progress, PRIMARY))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(message),
                    ),
            );
        }
        if let Some(err) = &series_error {
            if !loading {
                left = left.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(ERROR_BG))
                        .border_1()
                        .border_color(rgb(0x7F1D1D))
                        .font_family("Inter")
                        .text_size(px(12.))
                        .text_color(rgb(0xFCA5A5))
                        .child(format!("Refresh failed: {err}")),
                );
            }
        }

        // Grid header row
        left = left.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .text_color(rgb(WHITE))
                        .child("Episodes"),
                )
                .child(mono(
                    format!(
                        "{} total · {} in public window · {} selected",
                        bundle.episodes.len(),
                        public_count,
                        selected.len()
                    ),
                    11.,
                    MUTED,
                ))
                .child(div().flex_1())
                .child(
                    btn_small_primary("series-sel-all")
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            if let Some(b) = &this.series.bundle {
                                let all: BTreeSet<u32> = b
                                    .episodes
                                    .iter()
                                    .filter(|e| e.public_access)
                                    .map(|e| e.number)
                                    .collect();
                                this.series.selected = all;
                                cx.notify();
                            }
                        }))
                        .child("Select all"),
                )
                .child(
                    btn_small_secondary("series-sel-none")
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.series.selected.clear();
                            cx.notify();
                        }))
                        .child("None"),
                )
                .child(
                    btn_small_primary("series-watch-btn")
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.go(Screen::Watch, cx);
                        }))
                        .child("▶ Watch"),
                ),
        );

        // Legend
        left = left.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(div().size(px(8.)).rounded_full().bg(rgb(PRIMARY)))
                        .child(div().font_family("Inter").text_size(px(11.)).text_color(rgb(MUTED)).child("In public window — selectable")),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(div().size(px(8.)).rounded_full().bg(rgb(WARN)))
                        .child(div().font_family("Inter").text_size(px(11.)).text_color(rgb(MUTED)).child("Locked — beyond the public window (no login bypass)")),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(div().size(px(8.)).rounded_full().bg(rgb(OK)))
                        .child(div().font_family("Inter").text_size(px(11.)).text_color(rgb(MUTED)).child("Done — dubbed output already exists")),
                ),
        );

        // Episode grid
        let mut grid = div().flex().flex_row().flex_wrap().gap_3();
        for ep in &bundle.episodes {
            let n = ep.number;
            let public = ep.public_access;
            let is_selected = public && selected.contains(&n);
            let ep_badge = statuses.get(&n).copied().unwrap_or(EpBadge::None);
            let mut path = self.cover_path(&episode_cover_key(&sid, n));
            if path.is_none() {
                path = self.cover_path(&series_cover_key(&sid));
            }
            let placeholder = format!("{n:02}");
            let out_mp4_path = PathBuf::from("out").join(&sid).join(format!("ep{:03}_dubbed.mp4", n));
            let has_dubbed = out_mp4_path.exists();
            let play_path = out_mp4_path.to_string_lossy().to_string();
            let token_opt = ep.token.clone().unwrap_or_else(|| format!("v1_ep{:03}", n));

            let (card_bg, card_border) = if !public {
                (0x131C2E, 0x2A3648)
            } else if is_selected {
                (0x152B3A, PRIMARY)
            } else {
                (SURFACE, BORDER)
            };
            let mut footer = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_1()
                .child(mono(format!("EP {n:03}"), 11.5, if public { BODY } else { MUTED }));
            if !public {
                footer = footer.child(badge("LOCKED", WARN, WARN_BG));
            } else if has_dubbed {
                footer = footer.child(badge("PLAY", OK, OK_BG));
            } else if ep_badge == EpBadge::Done {
                footer = footer.child(badge("DONE", OK, OK_BG));
            } else if ep_badge == EpBadge::Failed {
                footer = footer.child(badge("FAILED", ERROR, ERROR_BG));
            } else {
                footer = footer.child(checkbox_glyph(is_selected));
            }

            let mut card_el = div()
                .id(("ep-card", n as usize))
                .w(px(166.))
                .p(px(6.))
                .flex()
                .flex_col()
                .gap_2()
                .rounded_lg()
                .bg(rgb(card_bg))
                .border_1()
                .border_color(rgb(card_border))
                .cursor_pointer()
                .opacity(if public { 1.0 } else { 0.72 })
                .hover(|s| s.border_color(rgb(if public { PRIMARY_HOVER } else { 0x475569 })))
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| this.toggle_episode(n, cx)))
                .child(cover_tile(path, 152., 200., placeholder))
                .child(div().px(px(2.)).pb(px(2.)).child(footer));

            if has_dubbed {
                let pp = play_path.clone();
                card_el = card_el.child(
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            btn_small_primary("series-play-btn")
                                .on_click(cx.listener(move |_, _: &ClickEvent, _w, _cx| {
                                    #[cfg(target_os = "windows")]
                                    {
                                        use std::os::windows::process::CommandExt;
                                        const CREATE_NO_WINDOW: u32 = 0x08000000;
                                        let _ = std::process::Command::new("ffplay")
                                            .args(["-window_title", &format!("ai-dub Episode {n}"), &pp])
                                            .creation_flags(CREATE_NO_WINDOW)
                                            .spawn()
                                            .or_else(|_| {
                                                std::process::Command::new("mpv")
                                                    .args([&pp])
                                                    .creation_flags(CREATE_NO_WINDOW)
                                                    .spawn()
                                            })
                                            .or_else(|_| {
                                                std::process::Command::new("cmd")
                                                    .args(["/c", "start", "", &pp])
                                                    .creation_flags(CREATE_NO_WINDOW)
                                                    .spawn()
                                            });
                                    }
                                    #[cfg(not(target_os = "windows"))]
                                    {
                                        let _ = std::process::Command::new("ffplay")
                                            .args(["-window_title", &format!("ai-dub Episode {n}"), &pp])
                                            .spawn()
                                            .or_else(|_| {
                                                std::process::Command::new("mpv")
                                                    .args([&pp])
                                                    .spawn()
                                            });
                                    }
                                }))
                                .child("▶ Play Dubbed"),
                        ),
                );
            } else if public {
                let series_id_c = sid.clone();
                let n_ep = n;
                card_el = card_el.child(
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            btn_small_secondary("series-stream-btn")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                    // Fetch stream or play info via downloader client in background, or invoke player directly
                                    // If user wants to stream without browser, we can trigger background fetch of playback info
                                    let url = format!("https://www.hongguoduanju.com/player/{}", series_id_c);
                                    #[cfg(target_os = "windows")]
                                    {
                                        use std::os::windows::process::CommandExt;
                                        const CREATE_NO_WINDOW: u32 = 0x08000000;
                                        let _ = std::process::Command::new("ffplay")
                                            .args(["-window_title", &format!("hongguoduanju Episode {n_ep}"), &url])
                                            .creation_flags(CREATE_NO_WINDOW)
                                            .spawn()
                                            .or_else(|_| {
                                                std::process::Command::new("mpv")
                                                    .args([&url])
                                                    .creation_flags(CREATE_NO_WINDOW)
                                                    .spawn()
                                            });
                                    }
                                    #[cfg(not(target_os = "windows"))]
                                    {
                                        let _ = std::process::Command::new("ffplay")
                                            .args(["-window_title", &format!("hongguoduanju Episode {n_ep}"), &url])
                                            .spawn()
                                            .or_else(|_| {
                                                std::process::Command::new("mpv")
                                                    .args([&url])
                                                    .spawn()
                                            });
                                    }
                                    this.toast(format!("Streaming Episode {n_ep} via media player"), false, cx);
                                }))
                                .child("▶ Stream Media"),
                        ),
                );
            }

            grid = grid.child(card_el);
        }
        left = left.child(grid);
        if let Some(first_locked) = bundle.episodes.iter().find(|e| !e.public_access) {
            left = left.child(
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(BG_DEEP))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(12.))
                            .text_color(rgb(BODY))
                            .child(format!(
                                "Why are episodes {}+ locked?",
                                first_locked.number
                            )),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(rgb(MUTED))
                            .child("hongguoduanju.com only exposes playback for the public window without an account. ai-dub never bypasses logins, so those episodes stay marked LOCKED and cannot be selected. Everything inside the window downloads, translates and dubs normally."),
                    ),
            );
        }

        let left_pane = div()
            .id("series-left")
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .overflow_y_scroll()
            .child(left);

        // --- right sidebar: options + start ------------------------------------------------
        let mut side = div().flex().flex_col().gap_3().p_5();

        // Language
        side = side.child(section_label("TARGET LANGUAGE")).child(
            div()
                .font_family("Inter")
                .text_size(px(11.5))
                .text_color(rgb(MUTED))
                .child("Dialogue is translated into this language, then dubbed."),
        );
        let mut lang_wrap = div().flex().flex_row().flex_wrap().gap_2();
        for (idx, (code, label)) in KNOWN_LANGUAGES.iter().enumerate() {
            let code_s = code.to_string();
            lang_wrap = lang_wrap.child(
                chip(("lang", idx), *label, lang == *code).on_click(cx.listener(
                    move |this, _: &ClickEvent, _w, cx| {
                        this.series.language = code_s.clone();
                        cx.notify();
                    },
                )),
            );
        }
        side = side.child(lang_wrap);
        side = side.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(mono(format!("{lang} · {}", language_label(&lang)), 11., 0xA5F3FC)),
        );

        // TTS engine
        let (hint_text, hint_warn) = engine_hint(&lang, &engine);
        side = side.child(divider()).child(section_label("VOICE ENGINE"));
        let mut eng_row = div().flex().flex_row().flex_wrap().gap_2();
        for (idx, (key, label)) in [("auto", "Auto"), ("voxcpm", "VoxCPM2 clone"), ("edge", "edge-tts")].iter().enumerate() {
            let key_s = key.to_string();
            eng_row = eng_row.child(
                chip(("engine", idx), *label, engine == *key).on_click(cx.listener(
                    move |this, _: &ClickEvent, _w, cx| {
                        this.series.engine = key_s.clone();
                        cx.notify();
                    },
                )),
            );
        }
        side = side.child(eng_row).child(
            div()
                .p_3()
                .rounded_md()
                .bg(rgb(if hint_warn { WARN_BG } else { BG }))
                .border_1()
                .border_color(rgb(if hint_warn { 0x78350F } else { BORDER }))
                .font_family("Inter")
                .text_size(px(11.5))
                .text_color(rgb(if hint_warn { 0xFCD34D } else { MUTED }))
                .child(hint_text),
        );

        // Stages
        side = side.child(divider()).child(section_label("STAGES"));
        let mut stage_wrap = div().flex().flex_row().flex_wrap().gap_2();
        stage_wrap = stage_wrap.child(
            chip("stage-all", "All 9 stages", only_step.is_none()).on_click(cx.listener(
                |this, _: &ClickEvent, _w, cx| {
                    this.series.only_step = None;
                    cx.notify();
                },
            )),
        );
        for step in StepId::EXECUTABLE {
            stage_wrap = stage_wrap.child(
                chip(("stage", step.index()), step.short(), only_step == Some(step)).on_click(
                    cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.series.only_step = Some(step);
                        cx.notify();
                    }),
                ),
            );
        }
        side = side.child(stage_wrap).child(
            div()
                .font_family("Inter")
                .text_size(px(11.5))
                .text_color(rgb(MUTED))
                .child(match only_step {
                    Some(step) => format!(
                        "Single stage: runs only {} for each selected episode (resume/retry aware).",
                        step.label()
                    ),
                    None => "Full pipeline: download → audio → transcript (orig SRT) → diarize + cast → translate → TTS + clone audit → SRT audit → mix + encode → done.".to_string(),
                }),
        );

        // Run behaviour
        side = side.child(divider()).child(section_label("RUN BEHAVIOUR"));
        side = side
            .child(
                side_toggle(
                    "series-step-mode",
                    "Step-by-step gates",
                    "Pause after every stage and wait for Continue — review each stage before moving on.",
                    step_mode,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                    this.series.step_mode = !this.series.step_mode;
                    cx.notify();
                })),
            )
            .child(
                side_toggle(
                    "series-overlap",
                    "Overlap encode",
                    "Encode episode N in the background while episode N+1 is transcribed and dubbed.",
                    overlap,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                    this.series.overlap = !this.series.overlap;
                    cx.notify();
                })),
            )
            .child(
                side_toggle(
                    "series-force",
                    "Force re-run",
                    "Ignore cached outputs and redo stages that are already marked done.",
                    force,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                    this.series.force = !this.series.force;
                    cx.notify();
                })),
            );

        // Selection summary + start
        side = side.child(divider());
        let selected_vec: Vec<u32> = selected.iter().copied().collect();
        let sel_text = if selected_vec.is_empty() {
            "No episodes selected — click covers on the left to choose.".to_string()
        } else {
            let ranges = compact_ranges(&selected);
            format!("{} episode(s): {ranges}", selected_vec.len())
        };
        side = side.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(section_label("SELECTION"))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(rgb(if selected_vec.is_empty() { WARN } else { BODY }))
                        .child(sel_text)
                        .line_clamp(3),
                ),
        );
        if self.cfg.deepseek_api_key.trim().is_empty() {
            side = side.child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(WARN_BG))
                    .border_1()
                    .border_color(rgb(0x78350F))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(rgb(0xFCD34D))
                            .child("DeepSeek API key is not set. Translation needs it — add your key in Settings before starting."),
                    )
                    .child(
                        btn_small_secondary("series-open-settings")
                            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.go(Screen::Settings, cx)))
                            .child("Open Settings"),
                    ),
            );
        }
        side = side.child(div().h(px(2.)));
        side = side.child(
            btn_primary("series-start")
                .w_full()
                .h(px(42.))
                .on_click(cx.listener(Self::start_from_series))
                .child("Start dubbing"),
        );
        side = side.child(
            div()
                .font_family("Inter")
                .text_size(px(11.))
                .text_color(rgb(MUTED))
                .child("Runs in the background on this machine; every stage is cached so you can pause, stop and resume at any time."),
        );

        let right_pane = div()
            .id("series-right")
            .w(px(372.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .bg(rgb(BG_DEEP))
            .border_l_1()
            .border_color(rgb(BORDER))
            .child(side);

        div()
            .size_full()
            .flex()
            .flex_row()
            .child(left_pane)
            .child(right_pane)
            .into_any_element()
    }
}

/// Centered empty / call-to-action panel used by several screens.
pub fn centered_message(
    title: &'static str,
    body: &'static str,
    action: Option<(&'static str, &'static str, bool)>,
    cx: &mut Context<AiDubApp>,
) -> AnyElement {
    let mut panel = card().p_6().gap_3().items_center().max_w(px(560.));
    panel = panel
        .child(
            div()
                .font_family("Inter")
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(17.))
                .text_color(rgb(WHITE))
                .child(title),
        )
        .child(
            div()
                .font_family("Inter")
                .text_size(px(12.5))
                .text_color(rgb(MUTED))
                .text_center()
                .child(body),
        );
    if let Some((id, label, _primary)) = action {
        panel = panel.child(
            btn_secondary(id)
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.go(Screen::Dashboard, cx)))
                .child(label),
        );
    }
    div()
        .id("centered-scroll")
        .size_full()
        .overflow_y_scroll()
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .justify_center()
                .px_6()
                .py_12()
                .child(panel),
        )
        .into_any_element()
}
