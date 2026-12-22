//! First-run setup screen: install the Python venv, Node helper and models into a
//! user-chosen folder, then verify the installation with the doctor.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{div, px, rgb, ClickEvent, Context, Entity, FontWeight, IntoElement, Window};
use serde_json::Value;

use ai_dub_core::config::AppConfig;
use ai_dub_core::helper::run_helper;
use ai_dub_core::util;
use ai_dub_pipeline::{run_doctor, DoctorReport};

use crate::app::{helper_spec_for, toggle_row, AiDubApp, Screen};
use crate::input::TextInput;
use crate::theme::*;

/// (key, label, description). Keys must match `scripts/setup.py` component names.
pub const SETUP_COMPONENTS: &[(&str, &str, &str)] = &[
    ("venv", "Python virtual environment", "A private venv folded into the install folder."),
    (
        "python",
        "Python packages",
        "torch (CUDA or CPU), faster-whisper, voxcpm, edge-tts and funasr.",
    ),
    ("node", "Node helper (openhongguo)", "Series metadata and playback resolution helper."),
    (
        "model_voxcpm",
        "VoxCPM2 voice-cloning model",
        "Zero-shot voice cloning for Chinese, English, Japanese and Korean.",
    ),
    (
        "model_whisper",
        "faster-whisper large-v3 + medium",
        "Speech recognition, with medium as the 4 GB laptop fallback.",
    ),
    ("model_campplus", "cam++ speaker model", "Per-line speaker embeddings for cast clustering."),
];

const COMP_IDS: [&str; 6] = [
    "setup-comp-0",
    "setup-comp-1",
    "setup-comp-2",
    "setup-comp-3",
    "setup-comp-4",
    "setup-comp-5",
];

#[derive(Clone, Debug)]
pub struct CompResult {
    pub name: String,
    pub ok: bool,
    pub message: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct SetupResult {
    pub success: bool,
    pub install_dir: String,
    pub manifest: String,
    pub error: Option<String>,
    pub components: Vec<CompResult>,
}

pub struct SetupState {
    pub dir_input: Entity<TextInput>,
    pub cuda: bool,
    pub components: [bool; 6],
    pub running: bool,
    pub progress: f32,
    pub message: String,
    pub log_lines: Vec<String>,
    pub result: Option<SetupResult>,
    pub error: Option<String>,
    pub verify_running: bool,
    pub verify_report: Option<DoctorReport>,
}

enum SetupMsg {
    Progress(f32, String),
    Done(Result<Option<Value>, String>),
}

impl SetupState {
    pub fn new(cfg: &AppConfig, cx: &mut Context<AiDubApp>) -> Self {
        let initial = cfg.effective_install_dir().to_string_lossy().to_string();
        let dir_input = cx.new(|cx| TextInput::new(cx, "setup-dir", "D:\\ai-dub\\runtime", initial, false));
        Self {
            dir_input,
            cuda: true,
            components: [true; 6],
            running: false,
            progress: 0.0,
            message: String::new(),
            log_lines: Vec::new(),
            result: None,
            error: None,
            verify_running: false,
            verify_report: None,
        }
    }
}

fn parse_setup_result(value: &Value) -> SetupResult {
    let success = value.get("success").and_then(|v| v.as_bool()).unwrap_or(false);
    let install_dir = value
        .get("install_dir")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let manifest = value
        .get("manifest")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let raw_error = match value.get("error") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::Object(o)) => o
            .get("message")
            .and_then(|m| m.as_str())
            .map(|s| s.to_string())
            .or_else(|| Some("Setup failed".to_string())),
        _ => None,
    };
    let error = raw_error.or_else(|| {
        if success {
            None
        } else {
            Some("Setup finished with failures — see the components below.".to_string())
        }
    });
    let mut components = Vec::new();
    if let Some(obj) = value.get("components").and_then(|c| c.as_object()) {
        for (name, c) in obj {
            components.push(CompResult {
                name: name.clone(),
                ok: c.get("ok").and_then(|x| x.as_bool()).unwrap_or(false),
                message: c.get("message").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                detail: c.get("detail").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            });
        }
    }
    components.sort_by_key(|c| {
        SETUP_COMPONENTS
            .iter()
            .position(|(k, _, _)| *k == c.name)
            .unwrap_or(99)
    });
    SetupResult {
        success,
        install_dir,
        manifest,
        error,
        components,
    }
}

impl AiDubApp {
    /// Read the install-dir input into the config and persist it.
    fn apply_setup_dir(&mut self, cx: &mut Context<Self>) -> String {
        let typed = self.setup.dir_input.read(cx).value().trim().to_string();
        let dir = if typed.is_empty() {
            AppConfig::default_install_dir().to_string_lossy().to_string()
        } else {
            typed
        };
        self.cfg.install_dir = dir.clone();
        self.cfg.sanitize();
        let _ = self.cfg.save();
        dir
    }

    pub fn start_setup(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.setup.running {
            return;
        }
        self.apply_setup_dir(cx);
        self.setup.error = None;
        self.setup.verify_report = None;

        let selected: Vec<String> = SETUP_COMPONENTS
            .iter()
            .enumerate()
            .filter(|(i, _)| self.setup.components[*i])
            .map(|(_, (k, _, _))| k.to_string())
            .collect();
        if selected.is_empty() {
            self.setup.error = Some("Select at least one component to install.".into());
            cx.notify();
            return;
        }
        let script = self.cfg.script("setup.py");
        if !script.is_file() {
            self.setup.error = Some(format!("setup.py was not found at {}", script.display()));
            cx.notify();
            return;
        }
        let out_dir = AppConfig::home().join("state");
        if let Err(err) = std::fs::create_dir_all(&out_dir) {
            self.setup.error = Some(format!("Could not create {}: {err}", out_dir.display()));
            cx.notify();
            return;
        }
        let args_file = out_dir.join("setup.args.json");
        let out_file = out_dir.join("setup.out.json");
        let install_dir = self.cfg.effective_install_dir();
        let args_value = serde_json::json!({
            "install_dir": install_dir.to_string_lossy(),
            "components": selected,
            "cuda": self.setup.cuda,
            "torch_index": null,
            "node": self.cfg.node,
            "npm": if cfg!(windows) { "npm.cmd" } else { "npm" },
            "out": out_file.to_string_lossy(),
        });
        if let Err(err) = util::write_json(&args_file, &args_value) {
            self.setup.error = Some(format!("Could not write setup args: {err:#}"));
            cx.notify();
            return;
        }
        let _ = std::fs::remove_file(&out_file);
        // Setup runs with the system Python: the script creates the venv itself.
        let program = {
            let p = self.cfg.python.trim();
            if p.is_empty() {
                "python".to_string()
            } else {
                p.to_string()
            }
        };
        let spec = helper_spec_for(&program, &script, &args_file, &out_file)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .timeout(Duration::from_secs(60 * 60 * 6));

        self.setup.running = true;
        self.setup.progress = 0.0;
        self.setup.message = "Starting installer…".into();
        self.setup.log_lines.clear();
        self.setup.log_lines.push("Starting installer process...".into());
        self.setup.result = None;
        cx.notify();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<SetupMsg>();
        self.rt.spawn(async move {
            let res = run_helper(&spec, |p, m| {
                let _ = tx.send(SetupMsg::Progress(p, m));
            })
            .await;
            let value: Option<Value> = util::read_json(&out_file).ok();
            let _ = std::fs::remove_file(&args_file);
            let done = match res {
                Ok(()) => Ok(value),
                Err(err) => {
                    if value.is_some() {
                        Ok(value)
                    } else {
                        Err(err.to_string())
                    }
                }
            };
            let _ = tx.send(SetupMsg::Done(done));
        });
        cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.recv().await {
                let is_done = matches!(msg, SetupMsg::Done(_));
                let _ = this.update(cx, |this, cx| this.on_setup_msg(msg, cx));
                if is_done {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_setup_msg(&mut self, msg: SetupMsg, cx: &mut Context<Self>) {
        match msg {
            SetupMsg::Progress(p, m) => {
                self.setup.progress = p.clamp(0.0, 1.0);
                if !m.is_empty() {
                    self.setup.message = m.clone();
                    self.setup.log_lines.push(m);
                    if self.setup.log_lines.len() > 100 {
                        self.setup.log_lines.remove(0);
                    }
                }
            }
            SetupMsg::Done(Ok(Some(value))) => {
                self.setup.running = false;
                self.setup.progress = 1.0;
                self.setup.message = "Installer finished".into();
                self.setup.result = Some(parse_setup_result(&value));
            }
            SetupMsg::Done(Ok(None)) => {
                self.setup.running = false;
                self.setup.error =
                    Some("The installer exited without writing its result file.".into());
            }
            SetupMsg::Done(Err(err)) => {
                self.setup.running = false;
                self.setup.error = Some(format!(
                    "The installer could not be started or crashed: {err}"
                ));
            }
        }
        cx.notify();
    }

    pub fn start_verify(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.setup.running || self.setup.verify_running {
            return;
        }
        self.apply_setup_dir(cx);
        let cfg = self.cfg.clone();
        self.setup.verify_running = true;
        self.setup.verify_report = None;
        cx.notify();
        self.spawn_task(
            cx,
            async move { run_doctor(&cfg, true).await },
            |this, report, cx| {
                this.setup.verify_running = false;
                this.setup.verify_report = Some(report);
                cx.notify();
            },
        );
    }

    pub fn render_setup(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let default_dir = AppConfig::default_install_dir().to_string_lossy().to_string();
        let typed_dir = self.setup.dir_input.read(cx).value().trim().to_string();
        let dir_display = if typed_dir.is_empty() { default_dir } else { typed_dir };
        let last_dir = self
            .setup
            .result
            .as_ref()
            .map(|r| r.install_dir.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or(dir_display);

        // --- header ---------------------------------------------------------------------
        let header = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.))
                    .text_color(rgb(PRIMARY))
                    .child("FIRST-RUN SETUP"),
            )
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(26.))
                    .text_color(rgb(WHITE))
                    .child("Choose where ai-dub keeps its runtime"),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(13.5))
                    .text_color(rgb(MUTED))
                    .child(
                        "ai-dub installs its own Python venv, Node helper (openhongguo) and model weights. \
                         Everything lives inside one folder you pick, so the app can be moved between drives \
                         and nothing is written to the project tree.",
                    )
                    .line_clamp(3),
            );

        // --- install location card ------------------------------------------------------
        let path_line = |label: &'static str, path: String| {
            div()
                .flex()
                .flex_row()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .w(px(64.))
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(rgb(BODY))
                        .child(path)
                        .whitespace_nowrap()
                        .overflow_hidden(),
                )
        };
        let join = |sub: &str| {
            let base = last_dir.trim_end_matches(['/', '\\']);
            format!("{base}\\{sub}")
        };
        let location_card = card()
            .p_5()
            .gap_3()
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.5))
                    .text_color(rgb(BODY))
                    .child("Install location"),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child("Any drive with about 15 GB free. Edit the path before installing if you want it elsewhere.")
                    .line_clamp(2),
            )
            .child(self.setup.dir_input.clone())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .mt_1()
                    .child(path_line("venv", join("venv")))
                    .child(path_line("models", join("models")))
                    .child(path_line("node", join("node")))
                    .child(path_line("manifest", join("install.json"))),
            );

        // --- options card ----------------------------------------------------------------
        let cuda_id = self.setup.cuda;
        let mut options_card = card().p_5().gap_2().child(
            div()
                .font_family("Inter")
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(13.5))
                .text_color(rgb(BODY))
                .child("Components & options"),
        );
        options_card = options_card
            .child(
                toggle_row(
                    "setup-cuda",
                    "Use NVIDIA GPU (CUDA 12.6 wheels)",
                    "Recommended for the RTX 3050 laptop. Uncheck for CPU-only PyTorch.",
                    cuda_id,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                    this.setup.cuda = !this.setup.cuda;
                    cx.notify();
                })),
            )
            .child(divider())
            .child(section_label("INSTALL THESE COMPONENTS"));
        for (idx, (_, label, desc)) in SETUP_COMPONENTS.iter().enumerate() {
            let id = COMP_IDS[idx];
            let checked = self.setup.components[idx];
            options_card = options_card.child(
                toggle_row(id, *label, *desc, checked).on_click(cx.listener(
                    move |this, _: &ClickEvent, _w, cx| {
                        this.setup.components[idx] = !this.setup.components[idx];
                        cx.notify();
                    },
                )),
            );
        }

        // --- actions ---------------------------------------------------------------------
        let running = self.setup.running;
        let verify_running = self.setup.verify_running;
        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(
                btn_primary("setup-install")
                    .opacity(if running { 0.6 } else { 1.0 })
                    .on_click(cx.listener(Self::start_setup))
                    .child(if running { "Installing…" } else { "Install runtime" }),
            )
            .child(
                btn_secondary("setup-verify")
                    .opacity(if running || verify_running { 0.6 } else { 1.0 })
                    .on_click(cx.listener(Self::start_verify))
                    .child(if verify_running { "Checking…" } else { "Verify installation" }),
            )
            .child(div().flex_1())
            .child(
                btn_secondary("setup-continue")
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.go(Screen::Dashboard, cx)))
                    .child("Continue to dashboard →"),
            );

        // --- progress / result -----------------------------------------------------------
        let mut body = div()
            .flex()
            .flex_col()
            .gap_5()
            .child(header)
            .child(location_card)
            .child(options_card)
            .child(actions);

        if running {
            let pct = (self.setup.progress * 100.0).round() as i32;
            let mut log_box = div()
                .flex()
                .flex_col()
                .gap_1()
                .max_h(px(160.))
                .p_3()
                .rounded_md()
                .bg(rgb(BG_DEEP))
                .border_1()
                .border_color(rgb(BORDER));
            
            let recent_logs: Vec<String> = self.setup.log_lines.iter().rev().take(12).cloned().collect();
            for line in recent_logs.into_iter().rev() {
                log_box = log_box.child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(10.5))
                        .text_color(rgb(MUTED))
                        .child(line),
                );
            }

            body = body.child(
                card()
                    .p_5()
                    .gap_3()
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
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.))
                                    .text_color(rgb(0xA5F3FC))
                                    .child("Installing runtime"),
                            )
                            .child(mono(format!("{pct:>3}%"), 12., PRIMARY)),
                    )
                    .child(progress_bar(self.setup.progress, PRIMARY))
                    .child(log_box)
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(rgb(MUTED))
                            .child("PyTorch (CUDA 12.6 wheels) is ~2.5 GB and takes time to download from PyPI over HTTPS. Keep this window open."),
                    ),
            );
        }

        if let Some(err) = &self.setup.error {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(ERROR_BG))
                    .border_1()
                    .border_color(rgb(0x7F1D1D))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.))
                            .text_color(rgb(0xFCA5A5))
                            .child("Installer error"),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(rgb(0xFECACA))
                            .child(err.clone()),
                    ),
            );
        }

        if let Some(result) = &self.setup.result {
            let (head_bg, head_border, head_fg, title) = if result.success {
                (OK_BG, 0x166534, 0x86EFAC, "Runtime installed")
            } else {
                (ERROR_BG, 0x7F1D1D, 0xFCA5A5, "Setup finished with problems")
            };
            let mut res_card = card().p_5().gap_3();
            res_card = res_card.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(badge(if result.success { "OK" } else { "FAILED" }, head_fg, head_bg))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .text_color(rgb(WHITE))
                            .child(title),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(rgb(MUTED))
                            .child("Re-run Install runtime after fixing a failed component; finished components are skipped."),
                    ),
            );
            if let Some(err) = &result.error {
                res_card = res_card.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(head_bg))
                        .border_1()
                        .border_color(rgb(head_border))
                        .font_family("Inter")
                        .text_size(px(12.))
                        .text_color(rgb(head_fg))
                        .child(err.clone()),
                );
            }
            for comp in &result.components {
                let label = SETUP_COMPONENTS
                    .iter()
                    .find(|(k, _, _)| *k == comp.name)
                    .map(|(_, l, _)| *l)
                    .unwrap_or(comp.name.as_str());
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(BG_DEEP))
                    .border_1()
                    .border_color(rgb(if comp.ok { 0x1E3A2A } else { 0x7F1D1D }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(if comp.ok {
                                badge("OK", OK, OK_BG)
                            } else {
                                badge("FAILED", ERROR, ERROR_BG)
                            })
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(12.5))
                                    .text_color(rgb(BODY))
                                    .child(label.to_string()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .font_family("Inter")
                                    .text_size(px(11.5))
                                    .text_color(rgb(MUTED))
                                    .child(comp.message.clone())
                                    .line_clamp(2),
                            ),
                    );
                if !comp.ok && !comp.detail.trim().is_empty() {
                    let tail: Vec<&str> = comp.detail.lines().rev().take(5).collect();
                    let tail_text = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
                    row = row.child(
                        div()
                            .mt_1()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(0x140A0A))
                            .font_family("JetBrains Mono")
                            .text_size(px(10.5))
                            .text_color(rgb(0xFCA5A5))
                            .child(tail_text),
                    );
                }
                res_card = res_card.child(row);
            }
            if !result.manifest.is_empty() {
                res_card = res_card.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .items_center()
                        .child(section_label("MANIFEST"))
                        .child(mono(result.manifest.clone(), 11., MUTED)),
                );
            }
            body = body.child(res_card);
        }

        if verify_running {
            body = body.child(
                card().p_5().gap_2().child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .text_color(rgb(0xA5F3FC))
                        .child("Verifying installation…"),
                ).child(
                    div()
                        .font_family("Inter")
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child("Probing Python imports, CUDA availability, the Node helper, ffmpeg and model weights."),
                ),
            );
        }

        if let Some(report) = &self.setup.verify_report {
            let mut vcard = card().p_5().gap_3();
            vcard = vcard.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.5))
                            .text_color(rgb(BODY))
                            .child("Verification report"),
                    )
                    .child(if report.ready {
                        badge("READY", OK, OK_BG)
                    } else {
                        badge("NOT READY", WARN, WARN_BG)
                    })
                    .child(div().flex_1())
                    .child(mono(
                        format!(
                            "{} ok · {} warn · {} failed",
                            report.ok, report.warnings, report.failed
                        ),
                        11.,
                        MUTED,
                    )),
            );
            for check in &report.checks {
                let (label, fg, bg) = match check.status.as_str() {
                    "ok" => ("OK", OK, OK_BG),
                    "warn" => ("WARN", WARN, WARN_BG),
                    _ => ("FAIL", ERROR, ERROR_BG),
                };
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .py_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(badge(label, fg, bg))
                            .child(
                                div()
                                    .w(px(190.))
                                    .flex_none()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(12.5))
                                    .text_color(rgb(BODY))
                                    .child(check.label.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .child(check.detail.clone()),
                            ),
                    );
                if !check.hint.is_empty() && check.status != "ok" {
                    row = row.child(
                        div()
                            .pl(px(58.))
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(rgb(WARN))
                            .child(format!("→ {}", check.hint)),
                    );
                }
                vcard = vcard.child(row);
            }
            body = body.child(vcard);
        }

        div()
            .id("setup-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .px_6()
                    .py_6()
                    .child(body.w_full().max_w(px(980.))),
            )
    }
}
