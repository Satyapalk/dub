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

use app::AiDubApp;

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
            |_window, cx| cx.new(AiDubApp::new),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
