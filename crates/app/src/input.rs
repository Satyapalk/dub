//! Minimal single-line text input for the GPUI shell.
//! Handles printable characters, backspace, Enter (Submitted), Escape (Cancelled) and
//! Ctrl+V paste; emits `InputEvent` so parent views can react without polling.

use gpui::prelude::*;
use gpui::{
    div, px, rgb, App, Context, CursorStyle, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, MouseButton, Render, SharedString, Window,
};

use crate::theme::{BG_DEEP, BODY, BORDER, MUTED, PRIMARY};

#[derive(Clone, Debug)]
pub enum InputEvent {
    Changed,
    Submitted,
    Cancelled,
}

pub struct TextInput {
    id: &'static str,
    focus_handle: FocusHandle,
    pub value: String,
    placeholder: SharedString,
    masked: bool,
    /// Optional character filter: only these extra chars are accepted beyond alphanumerics.
    max_len: usize,
}

impl TextInput {
    pub fn new(
        cx: &mut Context<Self>,
        id: &'static str,
        placeholder: impl Into<SharedString>,
        initial: impl Into<String>,
        masked: bool,
    ) -> Self {
        Self {
            id,
            focus_handle: cx.focus_handle(),
            value: initial.into(),
            placeholder: placeholder.into(),
            masked,
            max_len: 2048,
        }
    }

    pub fn set_value(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        let v = value.into();
        if self.value != v {
            self.value = v;
            cx.notify();
        }
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn on_mouse_down(&mut self, _ev: &gpui::MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let key = ks.key.as_str();
        let mods = ks.modifiers;
        let cmd = mods.control || mods.platform;

        if cmd && key.eq_ignore_ascii_case("v") {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                let room = self.max_len.saturating_sub(self.value.chars().count());
                self.value.extend(clean.chars().take(room));
                cx.emit(InputEvent::Changed);
                cx.notify();
            }
            return;
        }
        if cmd && key.eq_ignore_ascii_case("a") {
            // No selection model: Ctrl+A clears (fast way to retype a field).
            self.value.clear();
            cx.emit(InputEvent::Changed);
            cx.notify();
            return;
        }
        if mods.control && !mods.alt && (key.eq_ignore_ascii_case("u")) {
            self.value.clear();
            cx.emit(InputEvent::Changed);
            cx.notify();
            return;
        }
        match key {
            "backspace" => {
                if self.value.pop().is_some() {
                    cx.emit(InputEvent::Changed);
                    cx.notify();
                }
                return;
            }
            "enter" => {
                cx.emit(InputEvent::Submitted);
                return;
            }
            "escape" => {
                cx.emit(InputEvent::Cancelled);
                return;
            }
            _ => {}
        }
        if mods.control || mods.platform || mods.alt {
            return;
        }
        if let Some(text) = &ks.key_char {
            let mut inserted = false;
            let mut count = self.value.chars().count();
            for ch in text.chars() {
                if ch.is_control() || ch == '\u{7f}' {
                    continue;
                }
                if count >= self.max_len {
                    break;
                }
                self.value.push(ch);
                count += 1;
                inserted = true;
            }
            if inserted {
                cx.emit(InputEvent::Changed);
                cx.notify();
            }
        }
    }
}

impl EventEmitter<InputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        let empty = self.value.is_empty();
        let shown: String = if empty {
            self.placeholder.to_string()
        } else if self.masked {
            "•".repeat(self.value.chars().count().min(48))
        } else {
            self.value.clone()
        };
        let text_color = if empty { MUTED } else { BODY };
        div()
            .id(self.id)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .w_full()
            .h(px(36.))
            .px_3()
            .rounded_md()
            .border_1()
            .border_color(rgb(if focused { PRIMARY } else { BORDER }))
            .bg(rgb(BG_DEEP))
            .cursor(CursorStyle::IBeam)
            .font_family("Inter")
            .text_size(px(13.5))
            .text_color(rgb(text_color))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(shown),
            )
            .children(if focused {
                Some(div().w(px(1.5)).h(px(16.)).bg(rgb(PRIMARY)).flex_none())
            } else {
                None
            })
    }
}
