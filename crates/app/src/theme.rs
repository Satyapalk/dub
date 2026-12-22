//! Design tokens and small reusable GPUI building blocks for the ai-dub desktop UI.
//! Palette: slate-950 base, slate-800 surfaces, cyan primary, amber/red/green audit states.

use gpui::prelude::*;
use gpui::{
    div, px, relative, rgb, rgba, Div, FontWeight, Hsla, SharedString, Stateful,
};

// --- palette ---------------------------------------------------------------------------

pub const BG: u32 = 0x141414;
pub const BG_DEEP: u32 = 0x0B0B0B;
pub const SURFACE: u32 = 0x262626;
pub const SURFACE_2: u32 = 0x333333;
pub const BORDER: u32 = 0x404040;
pub const PRIMARY: u32 = 0xE50914;
pub const PRIMARY_HOVER: u32 = 0xF40612;
pub const PRIMARY_DARK: u32 = 0xB20710;
pub const PRIMARY_BG: u32 = 0x3D0B0D;
pub const MUTED: u32 = 0xA3A3A3;
pub const BODY: u32 = 0xE5E5E5;
pub const WHITE: u32 = 0xFFFFFF;
pub const INK: u32 = 0xFFFFFF;
pub const ERROR: u32 = 0xEF4444;
pub const ERROR_BG: u32 = 0x450A0A;
pub const WARN: u32 = 0xF59E0B;
pub const WARN_BG: u32 = 0x451A03;
pub const OK: u32 = 0x22C55E;
pub const OK_BG: u32 = 0x052E16;

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

// --- buttons ---------------------------------------------------------------------------

fn btn_base(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_2()
        .h(px(36.))
        .px_4()
        .rounded_md()
        .border_1()
        .cursor_pointer()
        .font_family("Inter")
        .text_size(px(13.5))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
}

/// Cyan primary call-to-action (one per screen: "Start dubbing", "Save", "Install").
pub fn btn_primary(id: &'static str) -> Stateful<Div> {
    btn_base(id)
        .bg(rgba(0xE50914DD))
        .border_color(rgba(0xFFFFFF44))
        .text_color(rgb(WHITE))
        .hover(|s| s.bg(rgb(PRIMARY_HOVER)).border_color(rgba(0xFFFFFF88)))
}

pub fn btn_secondary(id: &'static str) -> Stateful<Div> {
    btn_base(id)
        .bg(rgba(0x26262688))
        .border_color(rgba(0xFFFFFF22))
        .text_color(rgb(BODY))
        .hover(|s| s.bg(rgba(0x333333AA)).border_color(rgba(0xFFFFFF44)))
}

pub fn btn_ghost(id: &'static str) -> Stateful<Div> {
    btn_base(id)
        .bg(rgb(0x00000000))
        .border_color(rgb(0x00000000))
        .text_color(rgb(MUTED))
        .hover(|s| s.bg(rgb(SURFACE)).text_color(rgb(BODY)))
}

pub fn btn_danger(id: &'static str) -> Stateful<Div> {
    btn_base(id)
        .bg(rgb(ERROR_BG))
        .border_color(rgb(0x7F1D1D))
        .text_color(rgb(0xFCA5A5))
        .hover(|s| s.bg(rgb(0x7F1D1D)).text_color(rgb(WHITE)))
}

pub fn btn_small_secondary(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1()
        .h(px(28.))
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(rgba(0xFFFFFF22))
        .bg(rgba(0x26262688))
        .text_color(rgb(BODY))
        .text_size(px(12.))
        .font_family("Inter")
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0x333333AA)).border_color(rgba(0xFFFFFF44)))
}

pub fn btn_small_primary(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1()
        .h(px(28.))
        .px_3()
        .rounded_md()
        .border_1()
        .border_color(rgb(PRIMARY))
        .bg(rgb(PRIMARY))
        .text_color(rgb(INK))
        .text_size(px(12.))
        .font_family("Inter")
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(PRIMARY_HOVER)))
}

// --- chips / tabs / badges --------------------------------------------------------------

pub fn chip(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .h(px(32.))
        .px_3()
        .rounded_full()
        .border_1()
        .border_color(if active { rgb(PRIMARY) } else { rgb(BORDER) })
        .bg(if active { rgb(PRIMARY_BG) } else { rgb(SURFACE) })
        .text_color(if active { rgb(0xA5F3FC) } else { rgb(MUTED) })
        .hover(|s| s.bg(rgb(SURFACE_2)).text_color(rgb(BODY)))
        .text_size(px(12.5))
        .font_family("Inter")
        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .cursor_pointer()
        .whitespace_nowrap()
        .child(label)
}

pub fn badge(label: impl Into<SharedString>, fg: u32, bg: u32) -> Div {
    let label: SharedString = label.into();
    div()
        .flex()
        .flex_row()
        .items_center()
        .px(px(7.))
        .py(px(2.))
        .rounded_md()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(10.5))
        .font_family("JetBrains Mono")
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label)
}

/// Map an audit severity string (pass|warn|fail|na) to (label, fg, bg).
pub fn audit_colors(severity: &str) -> (&'static str, u32, u32) {
    match severity {
        "pass" | "ok" => ("PASS", OK, OK_BG),
        "warn" | "warning" => ("WARN", WARN, WARN_BG),
        "fail" | "error" => ("FAIL", ERROR, ERROR_BG),
        _ => ("N/A", MUTED, SURFACE_2),
    }
}

pub fn audit_badge(prefix: &str, severity: &str) -> Div {
    let (label, fg, bg) = audit_colors(severity);
    badge(format!("{prefix} {label}"), fg, bg)
}

// --- cards / layout ---------------------------------------------------------------------

pub fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
        .rounded_lg()
}

pub fn kv(key: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    let key: SharedString = key.into();
    let value: SharedString = value.into();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w(px(120.))
        .child(
            div()
                .text_size(px(10.5))
                .font_family("JetBrains Mono")
                .text_color(rgb(MUTED))
                .child(key),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_family("Inter")
                .text_color(rgb(BODY))
                .child(value),
        )
}

pub fn progress_bar(fraction: f32, fg: u32) -> Div {
    let f = fraction.clamp(0.0, 1.0);
    div()
        .w_full()
        .h(px(6.))
        .rounded_full()
        .bg(rgb(BG_DEEP))
        .overflow_hidden()
        .child(div().h_full().w(relative(f)).bg(rgb(fg)).rounded_full())
}

pub fn divider() -> Div {
    div().w_full().h(px(1.)).bg(rgb(BORDER))
}

/// Monospace path / code text.
pub fn mono(text: impl Into<SharedString>, size: f32, color: u32) -> Div {
    let text: SharedString = text.into();
    div()
        .font_family("JetBrains Mono")
        .text_size(px(size))
        .text_color(rgb(color))
        .child(text)
}

/// A section label in small caps (tracking + uppercase).
pub fn section_label(text: &'static str) -> Div {
    div()
        .text_size(px(11.))
        .font_family("Inter")
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(text)
}

/// Small checkbox-looking square rendered as text glyph; `checked` controls color.
pub fn checkbox_glyph(checked: bool) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded(px(4.))
        .border_1()
        .border_color(if checked { rgb(PRIMARY) } else { rgb(0x475569) })
        .bg(if checked { rgb(PRIMARY) } else { rgb(BG_DEEP) })
        .text_color(rgb(INK))
        .text_size(px(12.))
        .font_weight(FontWeight::BOLD)
        .child(if checked { "✓" } else { "" })
}
