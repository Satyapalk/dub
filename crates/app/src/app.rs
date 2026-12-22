//! Root application entity: state, async bridges to the tokio runtime, navigation shell.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, img, px, rgb, AnyElement, ClickEvent, Context, Div, FontWeight, IntoElement, ObjectFit,
    Render, SharedString, Stateful, Window,
};

use ai_dub_core::config::AppConfig;
use ai_dub_core::helper::HelperSpec;
use ai_dub_downloader::fetch_cover;

use crate::dashboard::DashboardState;
use crate::input::InputEvent;
use crate::run::RunState;
use crate::series::SeriesState;
use crate::settings::SettingsState;
use crate::setup::SetupState;
use crate::watch::WatchState;
use crate::theme::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Setup,
    Dashboard,
    Series,
    Run,
    Settings,
    Watch,
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub error: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CoverEntry {
    pub path: Option<PathBuf>,
    pub error: Option<String>,
    pub loading: bool,
}

pub struct AiDubApp {
    pub cfg: AppConfig,
    pub rt: Arc<tokio::runtime::Runtime>,
    pub http: reqwest::Client,
    pub screen: Screen,
    pub covers: HashMap<String, CoverEntry>,
    pub cover_dir: PathBuf,
    pub setup: SetupState,
    pub dashboard: DashboardState,
    pub series: SeriesState,
    pub run: RunState,
    pub settings: SettingsState,
    pub watch: WatchState,
    pub toast: Option<Toast>,
    pub toast_seq: u64,
    pub _subs: Vec<gpui::Subscription>,
}

pub fn series_cover_key(series_id: &str) -> String {
    format!("series:{series_id}")
}

pub fn episode_cover_key(series_id: &str, ep: u32) -> String {
    format!("ep:{series_id}:{ep}")
}

pub fn search_cover_key(id: &str) -> String {
    format!("search:{id}")
}

impl AiDubApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let cfg = AppConfig::load();
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(4)
                .thread_name("ai-dub-worker")
                .build()
                .expect("failed to start tokio runtime"),
        );
        let http = ai_dub_downloader::site::browser_http_client();
        let cover_dir = AppConfig::home().join("covers");
        let _ = std::fs::create_dir_all(&cover_dir);

        let setup = SetupState::new(&cfg, cx);
        let dashboard = DashboardState::new(&cfg, cx);
        let series = SeriesState::new(&cfg);
        let run = RunState::default();
        let settings = SettingsState::new(&cfg, cx);
        let watch = WatchState::default();

        let start = if ai_dub_pipeline::doctor::needs_setup(&cfg) {
            Screen::Dashboard
        } else {
            Screen::Dashboard
        };

        let mut app = Self {
            cfg,
            rt,
            http,
            screen: start,
            covers: HashMap::new(),
            cover_dir,
            setup,
            dashboard,
            series,
            run,
            settings,
            watch,
            toast: None,
            toast_seq: 0,
            _subs: Vec::new(),
        };

        let sub = cx.subscribe(&app.dashboard.search_input, |this, _input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Submitted) {
                this.run_search(cx);
            }
        });
        app._subs.push(sub);

        if app.screen == Screen::Dashboard {
            app.load_page(cx);
        }
        app
    }

    /// Switch screens, kicking off whatever data loading the target needs.
    pub fn go(&mut self, screen: Screen, cx: &mut Context<Self>) {
        match screen {
            Screen::Series if self.series.series_id.is_empty() => {
                self.toast("Pick a series to begin", false, cx);
                self.screen = Screen::Dashboard;
                if self.dashboard.data.is_none() && !self.dashboard.loading {
                    self.load_page(cx);
                }
            }
            Screen::Dashboard => {
                self.screen = Screen::Dashboard;
                if self.dashboard.data.is_none() && !self.dashboard.loading {
                    self.load_page(cx);
                }
            }
            Screen::Settings => {
                self.sync_settings_from_cfg(cx);
                self.screen = Screen::Settings;
            }
            Screen::Series => {
                self.screen = Screen::Series;
                if self.series.bundle.is_some() {
                    self.refresh_episode_states(cx);
                }
            }
            other => {
                self.screen = other;
            }
        }
        cx.notify();
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast = Some(Toast { text: text.into(), error });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(7)).await;
            let _ = this.update(cx, |this, cx| {
                if this.toast_seq == seq {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn dismiss_toast(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.toast = None;
        self.toast_seq += 1;
        cx.notify();
    }

    /// Run a future on the tokio runtime and hand its output back on the GPUI thread.
    pub fn spawn_task<T, F>(
        &mut self,
        cx: &mut Context<Self>,
        fut: F,
        on_done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) where
        T: Send + 'static,
        F: std::future::Future<Output = T> + Send + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.rt.spawn(async move {
            let _ = tx.send(fut.await);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(value) = rx.await {
                let _ = this.update(cx, |this, cx| on_done(this, value, cx));
            }
        })
        .detach();
    }

    /// Start downloading a cover into the local cache (no-op when already present/loading).
    pub fn ensure_cover(&mut self, key: &str, url: &str, cx: &mut Context<Self>) {
        let url = url.trim();
        if url.is_empty() {
            return;
        }
        if let Some(existing) = self.covers.get(key) {
            if existing.loading || existing.path.is_some() {
                return;
            }
        }
        let dest = ai_dub_downloader::client::cover_cache_path(&self.cover_dir, key);
        if dest.is_file() && dest.metadata().map(|m| m.len() > 0).unwrap_or(false) {
            self.covers.insert(
                key.to_string(),
                CoverEntry {
                    path: Some(dest),
                    error: None,
                    loading: false,
                },
            );
            return;
        }
        self.covers.insert(
            key.to_string(),
            CoverEntry {
                path: None,
                error: None,
                loading: true,
            },
        );
        let http = self.http.clone();
        let url = url.to_string();
        let key_owned = key.to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.rt.spawn(async move {
            let res = fetch_cover(&http, &url, &dest).await;
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("cover task was cancelled")));
            let _ = this.update(cx, |this, cx| {
                let entry = this.covers.entry(key_owned).or_default();
                entry.loading = false;
                match res {
                    Ok(path) => {
                        entry.path = Some(path);
                        entry.error = None;
                    }
                    Err(err) => entry.error = Some(format!("{err:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn cover_path(&self, key: &str) -> Option<PathBuf> {
        self.covers.get(key).and_then(|c| c.path.clone())
    }

    // --- top navigation -----------------------------------------------------------------

    fn render_top_bar(&mut self, cx: &mut Context<Self>) -> Div {
        let nav = [
            ("Browse", "nav-browse", Screen::Dashboard),
            ("Series", "nav-series", Screen::Series),
            ("Run", "nav-run", Screen::Run),
            ("Setup", "nav-setup", Screen::Setup),
            ("Settings", "nav-settings", Screen::Settings),
        ];
        let active = self.screen;
        let items = nav.into_iter().map(|(label, id, target)| {
            let is_active = active == target;
            let target2 = target;
            div()
                .id(id)
                .h(px(34.))
                .px_3()
                .rounded_md()
                .flex()
                .items_center()
                .text_size(px(13.))
                .font_family("Inter")
                .font_weight(if is_active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if is_active { rgb(0xA5F3FC) } else { rgb(MUTED) })
                .bg(if is_active { rgb(PRIMARY_BG) } else { rgb(0x00000000) })
                .cursor_pointer()
                .hover(|s| s.bg(rgb(SURFACE)).text_color(rgb(BODY)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| this.go(target2, cx)))
                .child(label)
        });

        let mut bar = div()
            .flex_none()
            .w_full()
            .h(px(56.))
            .px_5()
            .flex()
            .flex_row()
            .items_center()
            .gap_5()
            .bg(rgb(BG_DEEP))
            .border_b_1()
            .border_color(rgb(BORDER));

        // Brand mark: cyan rounded square + wordmark.
        bar = bar.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .size(px(26.))
                        .rounded_md()
                        .bg(rgb(PRIMARY))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(INK))
                        .font_family("JetBrains Mono")
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(13.))
                        .child("ad"),
                )
                .child(
                    div()
                        .text_color(rgb(WHITE))
                        .font_family("Inter")
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(16.))
                        .child("ai-dub"),
                ),
        );
        bar = bar.child(div().flex_1());
        bar = bar.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .children(items),
        );
        bar = bar.child(div().flex_1()).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().size(px(6.)).rounded_full().bg(rgb(OK)))
                .child(mono("hongguoduanju.com", 11., MUTED)),
        );
        bar
    }

    fn render_toast(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let toast = self.toast.clone()?;
        let (fg, bg, border) = if toast.error {
            (0xFCA5A5, ERROR_BG, 0x7F1D1D)
        } else {
            (0xA5F3FC, PRIMARY_BG, PRIMARY_DARK)
        };
        Some(
            div()
                .flex_none()
                .w_full()
                .px_5()
                .py_2()
                .bg(rgb(bg))
                .border_b_1()
                .border_color(rgb(border))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(12.5))
                        .font_family("Inter")
                        .text_color(rgb(fg))
                        .child(toast.text)
                        .line_clamp(2),
                )
                .child(
                    div()
                        .id("toast-close")
                        .cursor_pointer()
                        .px_2()
                        .text_color(rgb(fg))
                        .text_size(px(12.))
                        .font_family("Inter")
                        .hover(|s| s.opacity(0.7))
                        .on_click(cx.listener(Self::dismiss_toast))
                        .child("Dismiss"),
                ),
        )
    }
}

impl Render for AiDubApp {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let body: AnyElement = match self.screen {
            Screen::Setup => self.render_setup(_cx).into_any_element(),
            Screen::Dashboard => self.render_dashboard(_cx).into_any_element(),
            Screen::Series => self.render_series(_cx).into_any_element(),
            Screen::Run => self.render_run(_cx).into_any_element(),
            Screen::Settings => self.render_settings(_cx).into_any_element(),
            Screen::Watch => self.render_watch(_cx).into_any_element(),
        };
        let toast = self.render_toast(_cx);
        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(BODY))
            .font_family("Inter")
            .child(self.render_top_bar(_cx));
        if let Some(t) = toast {
            root = root.child(t);
        }
        root.child(div().flex_1().min_h(px(0.)).child(body))
    }
}

// --- shared small helpers used across screens ------------------------------------------

/// Fixed-size cover tile: image when loaded, placeholder glyph otherwise.
pub fn cover_tile(path: Option<PathBuf>, w: f32, h: f32, placeholder: impl Into<SharedString>) -> Div {
    let mut tile = div()
        .w(px(w))
        .h(px(h))
        .flex_none()
        .rounded_md()
        .overflow_hidden()
        .bg(rgb(BG_DEEP))
        .border_1()
        .border_color(rgb(BORDER))
        .flex()
        .items_center()
        .justify_center();
    match path {
        Some(p) => {
            tile = tile.child(img(p).size_full().object_fit(ObjectFit::Cover));
        }
        None => {
            tile = tile.child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(16.))
                    .text_color(rgb(0x475569))
                    .child(placeholder.into()),
            );
        }
    }
    tile
}

/// Small pill used for metadata (episode counts, ratings, tags...).
pub fn meta_pill(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .h(px(22.))
        .px_2()
        .rounded_md()
        .bg(rgb(BG_DEEP))
        .border_1()
        .border_color(rgb(BORDER))
        .text_color(rgb(MUTED))
        .font_family("JetBrains Mono")
        .text_size(px(10.5))
        .whitespace_nowrap()
        .child(text.into())
}

/// Checkbox row toggling an option; `toggle` receives a click event with the current value
/// flipped by the caller.
pub fn toggle_row(
    id: &'static str,
    label: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    checked: bool,
) -> Stateful<Div> {
    let hint = hint.into();
    let mut row = div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .py_1()
        .cursor_pointer()
        .child(checkbox_glyph(checked))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_family("Inter")
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(BODY))
                        .child(label.into()),
                ),
        );
    if !hint.is_empty() {
        row = row.child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(11.5))
                .font_family("Inter")
                .text_color(rgb(MUTED))
                .child(hint)
                .line_clamp(2),
        );
    } else {
        row = row.child(div().flex_1());
    }
    row
}

/// Build a HelperSpec for a Python/Node script following the ai-dub helper contract.
pub fn helper_spec_for(
    program: &str,
    script: &std::path::Path,
    args_file: &std::path::Path,
    out_file: &std::path::Path,
) -> HelperSpec {
    ai_dub_core::helper::script_spec(program, script, args_file, out_file)
}
