#![windows_subsystem = "windows"]

mod app;
mod dashboard;
mod input;
mod run;
mod series;
mod settings;
mod setup;
mod theme;
mod watch;

use std::borrow::Cow;

use gpui::prelude::*;
use gpui::{px, size, App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions};
use gpui_platform::application;

use app::{AiDubApp, Screen};

fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter-SemiBold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter-Bold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf")),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("warning: could not load bundled fonts: {err:#}");
    }
}

fn main() {
    application().run(|cx: &mut App| {
        load_fonts(cx);
        let bounds = Bounds::centered(None, size(px(1360.), px(860.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1080.), px(700.))),
                app_id: Some("dev.aidub.desktop".into()),
                titlebar: Some(TitlebarOptions {
                    title: Some("ai-dub".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_window, cx| {
                let entity = cx.new(AiDubApp::new);
                let args: Vec<String> = std::env::args().collect();
                let screen_arg = args
                    .iter()
                    .position(|a| a == "--screen")
                    .and_then(|i| args.get(i + 1))
                    .cloned();
                if let Some(name) = screen_arg.as_ref() {
                    let s = match name.to_ascii_lowercase().as_str() {
                        "dashboard" | "browse" => Screen::Dashboard,
                        "series" => Screen::Series,
                        "run" => Screen::Run,
                        "setup" => Screen::Setup,
                        "settings" => Screen::Settings,
                        "watch" => Screen::Watch,
                        _ => Screen::Dashboard,
                    };
                    entity.update(cx, |a, cx| {
                        a.screen = s;
                        cx.notify();
                    });
                }
                entity
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
