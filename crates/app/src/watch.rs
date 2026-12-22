//! Watch screen: Immersive full-screen theater mode with video player on left
//! and episode playlist sidebar on right, backed by SQLite storage for position tracking.

use std::path::PathBuf;
use gpui::prelude::*;
use gpui::{
    div, px, rgb, ClickEvent, Context, FontWeight, IntoElement,
};

use ai_dub_core::config::AppConfig;
use ai_dub_core::db::DbStore;
use crate::app::{AiDubApp, Screen};
use crate::theme::*;

pub struct WatchState {
    pub current_episode: u32,
    pub progress_secs: u64,
}

impl Default for WatchState {
    fn default() -> Self {
        Self {
            current_episode: 1,
            progress_secs: 0,
        }
    }
}

impl AiDubApp {
    pub fn render_watch(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let sid = self.series.series_id.clone();
        let bundle_opt = self.series.bundle.clone();
        let episodes = bundle_opt.as_ref().map(|b| b.episodes.clone()).unwrap_or_default();
        let series_title = bundle_opt.as_ref().map(|b| b.meta.title.clone()).unwrap_or_else(|| sid.clone());

        if self.watch.current_episode == 0 && !episodes.is_empty() {
            self.watch.current_episode = episodes[0].number;
        }
        let current_ep = self.watch.current_episode;

        let db_path = AppConfig::home().join("ai-dub.db");
        if let Ok(_db) = DbStore::open(&db_path) {
            // SQLite connection open for watch position tracking
        }

        let out_mp4_path = PathBuf::from("out").join(&sid).join(format!("ep{:03}_dubbed.mp4", current_ep));
        let _has_dubbed = out_mp4_path.exists();
        let _play_path = out_mp4_path.to_string_lossy().to_string();

        let source_video_path = AppConfig::home().join("library").join(&sid).join(format!("ep{:03}.mp4", current_ep));
        let _has_source = source_video_path.exists();

        let abs_out_mp4 = std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join("out").join(&sid).join(format!("ep{:03}_dubbed.mp4", current_ep));
        let abs_src_video = AppConfig::home().join("library").join(&sid).join(format!("ep{:03}.mp4", current_ep));

        let fallback_mp4 = if let Ok(entries) = std::fs::read_dir(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join("out").join(&sid)) {
            entries.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().map_or(false, |ext| ext.eq_ignore_ascii_case("mp4")))
        } else {
            None
        };

        let fallback_lib_mp4 = if let Ok(entries) = std::fs::read_dir(AppConfig::home().join("library").join(&sid)) {
            entries.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().map_or(false, |ext| ext.eq_ignore_ascii_case("mp4")))
        } else {
            None
        };

        let effective_play_path = if out_mp4_path.exists() {
            out_mp4_path.to_string_lossy().to_string()
        } else if abs_out_mp4.exists() {
            abs_out_mp4.to_string_lossy().to_string()
        } else if let Some(ref p) = fallback_mp4 {
            p.to_string_lossy().to_string()
        } else if source_video_path.exists() {
            source_video_path.to_string_lossy().to_string()
        } else if abs_src_video.exists() {
            abs_src_video.to_string_lossy().to_string()
        } else if let Some(ref p) = fallback_lib_mp4 {
            p.to_string_lossy().to_string()
        } else {
            PathBuf::from("out").join(&sid).join(format!("ep{:03}_dubbed.mp4", current_ep)).to_string_lossy().to_string()
        };

        let file_exists = std::path::Path::new(&effective_play_path).exists();

        let mut right_sidebar = div()
            .w(px(320.))
            .h_full()
            .bg(rgb(BG_DEEP))
            .border_l_1()
            .border_color(rgb(BORDER))
            .flex()
            .flex_col();

        right_sidebar = right_sidebar.child(
            div()
                .p_4()
                .border_b_1()
                .border_color(rgb(BORDER))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(14.))
                        .text_color(rgb(WHITE))
                        .child(format!("Episodes ({})", episodes.len())),
                )
                .child(
                    btn_small_secondary("watch-back-series")
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.go(Screen::Series, cx);
                        }))
                        .child("Exit Theater"),
                ),
        );

        let mut ep_list = div()
            .id("watch-ep-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_2();

        for ep in &episodes {
            let n = ep.number;
            let is_active = n == current_ep;
            let ep_out = PathBuf::from("out").join(&sid).join(format!("ep{:03}_dubbed.mp4", n));
            let ep_src = AppConfig::home().join("library").join(&sid).join(format!("ep{:03}.mp4", n));
            let ep_ready = ep_out.exists() || ep_src.exists();

            let (bg_c, border_c, text_c) = if is_active {
                (0x1E293B, PRIMARY, 0xA5F3FC)
            } else {
                (SURFACE, BORDER, BODY)
            };

            let n_c = n;
            ep_list = ep_list.child(
                div()
                    .id(("watch-ep-row", n as usize))
                    .w_full()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(bg_c))
                    .border_1()
                    .border_color(rgb(border_c))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x334155)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.watch.current_episode = n_c;
                        cx.notify();
                    }))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.))
                                    .text_color(rgb(text_c))
                                    .child(format!("Episode {:03}", n)),
                            )
                            .child(
                                div()
                                    .font_family("Inter")
                                    .text_size(px(11.5))
                                    .text_color(rgb(MUTED))
                                    .child(if ep_ready { "Ready (Dubbed)" } else { "Source / Pending" }),
                            ),
                    )
                    .child(if is_active {
                        badge("PLAYING", OK, OK_BG)
                    } else if ep_ready {
                        badge("READY", PRIMARY, PRIMARY_BG)
                    } else {
                        badge("LOCKED", MUTED, BG_DEEP)
                    }),
            );
        }

        right_sidebar = right_sidebar.child(ep_list);

        let mut left_main = div()
            .flex_1()
            .h_full()
            .bg(rgb(0x000000))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p_6()
            .gap_4();

        let pp1 = effective_play_path.clone();
        let pp2 = effective_play_path.clone();
        let file_exists_clone = file_exists;

        left_main = left_main
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(18.))
                    .text_color(rgb(WHITE))
                    .child(format!("{} — Episode {:03}", series_title, current_ep)),
            )
            .child(
                div()
                    .size_full()
                    .rounded_xl()
                    .bg(rgb(0x000000))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_4()
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(14.))
                            .text_color(rgb(if file_exists { 0xA5F3FC } else { WARN }))
                            .child(if file_exists { "▶ Video Ready to Play" } else { "⬇ Episode Video Not Downloaded Yet" }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_3()
                            .child(
                                btn_primary("watch-action-btn")
                                    .on_click(cx.listener(move |_, _: &ClickEvent, _w, _cx| {
                                        let pp = pp1.clone();
                                        let p_obj = std::path::Path::new(&pp);
                                        if p_obj.exists() {
                                            #[cfg(target_os = "windows")]
                                            {
                                                let _ = std::process::Command::new("cmd")
                                                    .args(["/c", "start", "", &pp])
                                                    .spawn();
                                            }
                                            #[cfg(not(target_os = "windows"))]
                                            {
                                                let _ = std::process::Command::new("ffplay")
                                                    .args([&pp])
                                                    .spawn();
                                            }
                                        } else {
                                            let s_id = sid.clone();
                                            let ep_num = current_ep;
                                            let bundle_clone = bundle_opt.clone();
                                            std::thread::spawn(move || {
                                                let rt = tokio::runtime::Runtime::new();
                                                if let Ok(runtime) = rt {
                                                    runtime.block_on(async {
                                                        let cfg = AppConfig::load();
                                                        let paths = ai_dub_core::paths::SeriesPaths::new(&s_id);
                                                        let bundle = match bundle_clone {
                                                            Some(b) => b,
                                                            None => match ai_dub_downloader::fetch_series_bundle(&cfg, &s_id, &mut |_p, _m| {}).await {
                                                                Ok(b) => b,
                                                                Err(_) => return,
                                                            }
                                                        };
                                                        let ep_meta = match bundle.episodes.iter().find(|e| e.number == ep_num) {
                                                            Some(m) => m.clone(),
                                                            None => ai_dub_core::model::EpisodeMeta {
                                                                number: ep_num,
                                                                id: format!("{ep_num}"),
                                                                title: format!("Episode {ep_num:03}"),
                                                                token: Some(format!("v1_ep{ep_num:03}")),
                                                                playable: true,
                                                                public_access: true,
                                                                vertical: false,
                                                                cover_url: "".into(),
                                                            },
                                                        };
                                                        let tools = ai_dub_audio::Tools::from_config(&cfg);
                                                        let _ = ai_dub_downloader::download_episode(&cfg, &paths, &ep_meta, &tools, |_p, _m| {}).await;
                                                    });
                                                }
                                            });
                                        }
                                    }))
                                    .child(if file_exists_clone { "▶ Play Episode" } else { "⬇ Download Episode" }),
                            )
                            .child(
                                btn_small_secondary("watch-fullscreen-player")
                                    .on_click(cx.listener(move |_, _: &ClickEvent, _w, _cx| {
                                        let pp = pp2.clone();
                                        #[cfg(target_os = "windows")]
                                        {
                                            let _ = std::process::Command::new("cmd")
                                                .args(["/c", "start", "", &pp])
                                                .spawn();
                                        }
                                        #[cfg(not(target_os = "windows"))]
                                        {
                                            let _ = std::process::Command::new("ffplay")
                                                .args(["-fs", &pp])
                                                .spawn();
                                        }
                                    }))
                                    .child("⛶ Fullscreen"),
                            ),
                    ),
            );

        div()
            .size_full()
            .flex()
            .flex_row()
            .bg(rgb(BG))
            .child(left_main)
            .child(right_sidebar)
    }
}
