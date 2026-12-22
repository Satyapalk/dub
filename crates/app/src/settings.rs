//! Settings screen: DeepSeek credentials, default language, runtime paths, ASR / TTS /
//! mix / audit / power options, saving to config.json and running the doctor.

use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, ClickEvent, Context, Div, Entity, FontWeight, IntoElement, Stateful,
    Window,
};

use ai_dub_core::config::{AppConfig, KNOWN_LANGUAGES};
use ai_dub_pipeline::{run_doctor, DoctorReport};

use crate::app::AiDubApp;
use crate::input::TextInput;
use crate::theme::*;

pub struct SettingsFields {
    pub ds_key: Entity<TextInput>,
    pub ds_base: Entity<TextInput>,
    pub ds_model: Entity<TextInput>,
    pub install_dir: Entity<TextInput>,
    pub python: Entity<TextInput>,
    pub node: Entity<TextInput>,
    pub ffmpeg: Entity<TextInput>,
    pub ffprobe: Entity<TextInput>,
    pub asr_model: Entity<TextInput>,
    pub asr_fallback: Entity<TextInput>,
    pub voxcpm_dir: Entity<TextInput>,
    pub clone_threshold: Entity<TextInput>,
    pub duck_db: Entity<TextInput>,
    pub max_line_chars: Entity<TextInput>,
    pub max_cps: Entity<TextInput>,
}

pub struct SettingsState {
    pub fields: SettingsFields,
    pub language: String,
    pub asr_device: String,
    pub asr_compute: String,
    pub asr_vad: bool,
    pub tts_engine: String,
    pub tts_device: String,
    pub tts_fallback: bool,
    pub encoder: String,
    pub burn_subs: bool,
    pub overlap: bool,
    pub strict: bool,
    pub power_enabled: bool,
    pub feedback: Option<(bool, String)>,
    pub doctor_running: bool,
    pub doctor: Option<DoctorReport>,
}

impl SettingsState {
    pub fn new(cfg: &AppConfig, cx: &mut Context<AiDubApp>) -> Self {
        let mk = |cx: &mut Context<AiDubApp>,
                  id: &'static str,
                  placeholder: &'static str,
                  value: String,
                  masked: bool| {
            cx.new(|cx| TextInput::new(cx, id, placeholder, value, masked))
        };
        let vox_placeholder: &'static str =
            Box::leak(format!("auto: {}", cfg.effective_voxcpm_dir()).into_boxed_str());
        let fields = SettingsFields {
            ds_key: mk(cx, "set-ds-key", "sk-… (stored in config.json)", cfg.deepseek_api_key.clone(), true),
            ds_base: mk(cx, "set-ds-base", "https://api.deepseek.com", cfg.deepseek_base_url.clone(), false),
            ds_model: mk(cx, "set-ds-model", "deepseek-chat", cfg.deepseek_model.clone(), false),
            install_dir: mk(
                cx,
                "set-install-dir",
                "D:\\ai-dub\\runtime",
                cfg.effective_install_dir().to_string_lossy().to_string(),
                false,
            ),
            python: mk(cx, "set-python", "python (or full path)", cfg.python.clone(), false),
            node: mk(cx, "set-node", "node", cfg.node.clone(), false),
            ffmpeg: mk(cx, "set-ffmpeg", "ffmpeg", cfg.ffmpeg.clone(), false),
            ffprobe: mk(cx, "set-ffprobe", "ffprobe", cfg.ffprobe.clone(), false),
            asr_model: mk(cx, "set-asr-model", "large-v3", cfg.asr.model.clone(), false),
            asr_fallback: mk(cx, "set-asr-fallback", "medium", cfg.asr.fallback_model.clone(), false),
            voxcpm_dir: mk(cx, "set-vox-dir", vox_placeholder, cfg.tts.voxcpm_dir.clone(), false),
            clone_threshold: mk(
                cx,
                "set-clone-thr",
                "0.5",
                format!("{}", cfg.tts.clone_audit_threshold),
                false,
            ),
            duck_db: mk(cx, "set-duck", "-15", format!("{}", cfg.mix.duck_db), false),
            max_line_chars: mk(
                cx,
                "set-max-chars",
                "42",
                format!("{}", cfg.audit.max_line_chars),
                false,
            ),
            max_cps: mk(cx, "set-max-cps", "17", format!("{}", cfg.audit.max_cps), false),
        };
        Self {
            fields,
            language: cfg.target_language.clone(),
            asr_device: cfg.asr.device.clone(),
            asr_compute: cfg.asr.compute_type.clone(),
            asr_vad: cfg.asr.vad_filter,
            tts_engine: cfg.tts.engine.clone(),
            tts_device: cfg.tts.device.clone(),
            tts_fallback: cfg.tts.fallback_to_edge,
            encoder: cfg.mix.encoder.clone(),
            burn_subs: cfg.mix.burn_subtitles,
            overlap: cfg.mix.overlap_encode,
            strict: cfg.audit.strict,
            power_enabled: cfg.power.enabled,
            feedback: None,
            doctor_running: false,
            doctor: None,
        }
    }
}

fn field_row(label: &'static str, hint: &'static str, input: impl IntoElement) -> Div {
    let mut text_col = div()
        .w(px(220.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .font_family("Inter")
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(12.5))
                .text_color(rgb(BODY))
                .child(label),
        );
    if !hint.is_empty() {
        text_col = text_col.child(
            div()
                .font_family("Inter")
                .text_size(px(11.))
                .text_color(rgb(MUTED))
                .child(hint),
        );
    }
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_4()
        .py_1()
        .child(text_col)
        .child(div().flex_1().min_w(px(0.)).child(input))
}

fn setting_toggle(
    id: &'static str,
    label: &'static str,
    hint: &'static str,
    checked: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_4()
        .py_1()
        .cursor_pointer()
        .child(
            div()
                .w(px(220.))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(checkbox_glyph(checked))
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.5))
                        .text_color(rgb(BODY))
                        .child(label),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .font_family("Inter")
                .text_size(px(11.5))
                .text_color(rgb(MUTED))
                .child(hint),
        )
}

fn settings_card(title: &'static str, desc: &'static str) -> Div {
    let mut c = card().p_5().gap_2().child(
        div()
            .font_family("Inter")
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(14.))
            .text_color(rgb(WHITE))
            .child(title),
    );
    if !desc.is_empty() {
        c = c.child(
            div()
                .font_family("Inter")
                .text_size(px(11.5))
                .text_color(rgb(MUTED))
                .child(desc)
                .line_clamp(3),
        );
    }
    c.child(div().h(px(2.)))
}

impl AiDubApp {
    /// Refresh the settings inputs and chip mirrors from the current config.
    pub fn sync_settings_from_cfg(&mut self, cx: &mut Context<Self>) {
        let cfg = self.cfg.clone();
        let set = |input: &Entity<TextInput>, value: String, cx: &mut Context<AiDubApp>| {
            input.update(cx, |inp, cx| inp.set_value(value, cx));
        };
        let f = &self.settings.fields;
        set(&f.ds_key, cfg.deepseek_api_key.clone(), cx);
        set(&f.ds_base, cfg.deepseek_base_url.clone(), cx);
        set(&f.ds_model, cfg.deepseek_model.clone(), cx);
        set(
            &f.install_dir,
            cfg.effective_install_dir().to_string_lossy().to_string(),
            cx,
        );
        set(&f.python, cfg.python.clone(), cx);
        set(&f.node, cfg.node.clone(), cx);
        set(&f.ffmpeg, cfg.ffmpeg.clone(), cx);
        set(&f.ffprobe, cfg.ffprobe.clone(), cx);
        set(&f.asr_model, cfg.asr.model.clone(), cx);
        set(&f.asr_fallback, cfg.asr.fallback_model.clone(), cx);
        set(&f.voxcpm_dir, cfg.tts.voxcpm_dir.clone(), cx);
        set(
            &f.clone_threshold,
            format!("{}", cfg.tts.clone_audit_threshold),
            cx,
        );
        set(&f.duck_db, format!("{}", cfg.mix.duck_db), cx);
        set(&f.max_line_chars, format!("{}", cfg.audit.max_line_chars), cx);
        set(&f.max_cps, format!("{}", cfg.audit.max_cps), cx);

        self.settings.language = cfg.target_language.clone();
        self.settings.asr_device = cfg.asr.device.clone();
        self.settings.asr_compute = cfg.asr.compute_type.clone();
        self.settings.asr_vad = cfg.asr.vad_filter;
        self.settings.tts_engine = cfg.tts.engine.clone();
        self.settings.tts_device = cfg.tts.device.clone();
        self.settings.tts_fallback = cfg.tts.fallback_to_edge;
        self.settings.encoder = cfg.mix.encoder.clone();
        self.settings.burn_subs = cfg.mix.burn_subtitles;
        self.settings.overlap = cfg.mix.overlap_encode;
        self.settings.strict = cfg.audit.strict;
        self.settings.power_enabled = cfg.power.enabled;
        cx.notify();
    }

    pub fn save_settings(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let f = &self.settings.fields;
        let val = |input: &Entity<TextInput>, cx: &Context<AiDubApp>| input.read(cx).value().trim().to_string();
        let clone_thr_raw = val(&f.clone_threshold, cx);
        let duck_raw = val(&f.duck_db, cx);
        let max_chars_raw = val(&f.max_line_chars, cx);
        let max_cps_raw = val(&f.max_cps, cx);

        let mut errors: Vec<String> = Vec::new();
        let clone_thr: f32 = match clone_thr_raw.parse() {
            Ok(v) if (0.0..=1.0).contains(&v) => v,
            _ => {
                errors.push("Clone similarity threshold must be a number between 0 and 1 (default 0.5).".into());
                0.5
            }
        };
        let duck_db: f32 = match duck_raw.parse() {
            Ok(v) if (-40.0..=0.0).contains(&v) => v,
            _ => {
                errors.push("Original-audio ducking must be between -40 and 0 dB (default -15).".into());
                -15.0
            }
        };
        let max_chars: u32 = match max_chars_raw.parse() {
            Ok(v) if (10..=200).contains(&v) => v,
            _ => {
                errors.push("Max subtitle line length must be a whole number between 10 and 200.".into());
                42
            }
        };
        let max_cps: f32 = match max_cps_raw.parse() {
            Ok(v) if (5.0..=40.0).contains(&v) => v,
            _ => {
                errors.push("Max characters per second must be between 5 and 40 (default 17).".into());
                17.0
            }
        };
        if !errors.is_empty() {
            self.settings.feedback = Some((true, errors.join("  ")));
            cx.notify();
            return;
        }

        let mut cfg = self.cfg.clone();
        cfg.deepseek_api_key = val(&f.ds_key, cx);
        cfg.deepseek_base_url = val(&f.ds_base, cx);
        cfg.deepseek_model = val(&f.ds_model, cx);
        cfg.install_dir = val(&f.install_dir, cx);
        cfg.python = val(&f.python, cx);
        cfg.node = val(&f.node, cx);
        cfg.ffmpeg = val(&f.ffmpeg, cx);
        cfg.ffprobe = val(&f.ffprobe, cx);
        cfg.target_language = self.settings.language.clone();

        cfg.asr.model = val(&f.asr_model, cx);
        cfg.asr.fallback_model = val(&f.asr_fallback, cx);
        cfg.asr.device = self.settings.asr_device.clone();
        cfg.asr.compute_type = self.settings.asr_compute.clone();
        cfg.asr.vad_filter = self.settings.asr_vad;

        cfg.tts.engine = self.settings.tts_engine.clone();
        cfg.tts.device = self.settings.tts_device.clone();
        cfg.tts.voxcpm_dir = val(&f.voxcpm_dir, cx);
        cfg.tts.fallback_to_edge = self.settings.tts_fallback;
        cfg.tts.clone_audit_threshold = clone_thr;

        cfg.mix.duck_db = duck_db;
        cfg.mix.encoder = self.settings.encoder.clone();
        cfg.mix.burn_subtitles = self.settings.burn_subs;
        cfg.mix.overlap_encode = self.settings.overlap;

        cfg.audit.strict = self.settings.strict;
        cfg.audit.max_line_chars = max_chars;
        cfg.audit.max_cps = max_cps;
        cfg.power.enabled = self.settings.power_enabled;

        cfg.sanitize();
        match cfg.save() {
            Ok(()) => {
                self.cfg = cfg;
                self.sync_settings_from_cfg(cx);
                let msg = format!("Saved to {}", AppConfig::config_path().display());
                self.settings.feedback = Some((false, msg));
                self.toast("Settings saved", false, cx);
            }
            Err(err) => {
                self.settings.feedback = Some((true, format!("Could not save config: {err:#}")));
            }
        }
        cx.notify();
    }

    pub fn run_doctor_settings(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.settings.doctor_running {
            return;
        }
        let cfg = self.cfg.clone();
        self.settings.doctor_running = true;
        cx.notify();
        self.spawn_task(
            cx,
            async move { run_doctor(&cfg, true).await },
            |this, report, cx| {
                this.settings.doctor_running = false;
                this.settings.doctor = Some(report);
                cx.notify();
            },
        );
    }

    pub fn render_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_settings_inner(cx)
    }

    fn render_settings_inner(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = self.cfg.clone();

        let header = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(24.))
                    .text_color(rgb(WHITE))
                    .child("Settings"),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(13.))
                    .text_color(rgb(MUTED))
                    .child(format!(
                        "Stored in {} · runtime in {}",
                        AppConfig::config_path().display(),
                        cfg.effective_install_dir().display()
                    )),
            );

        // --- DeepSeek ------------------------------------------------------------------------
        let mut deepseek = settings_card(
            "DeepSeek translation",
            "OpenAI-compatible chat API used for episode translation batches, glossary building and automatic speaker → character names. The key is stored in config.json on this machine only.",
        )
        .child(field_row(
            "API key",
            "Created at platform.deepseek.com — masked here.",
            self.settings.fields.ds_key.clone(),
        ))
        .child(field_row(
            "Base URL",
            "Any OpenAI-compatible endpoint works.",
            self.settings.fields.ds_base.clone(),
        ))
        .child(field_row("Model", "deepseek-chat (default) or deepseek-reasoner.", self.settings.fields.ds_model.clone()));
        if cfg.deepseek_api_key.trim().is_empty() {
            deepseek = deepseek.child(
                div()
                    .mt_1()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(BG_DEEP))
                    .border_1()
                    .border_color(rgb(0x334155))
                    .font_family("Inter")
                    .text_size(px(11.5))
                    .text_color(rgb(MUTED))
                    .child("No API key saved yet (optional — translation falls back to offline rule-based alignment if no key is provided)."),
            );
        }

        // --- Default language ---------------------------------------------------------------
        let mut lang_card = settings_card(
            "Default target language",
            "Pre-selected on every new series; you can still change it per series before pressing Start dubbing.",
        );
        let mut lang_row = div().flex().flex_row().flex_wrap().gap_2();
        for (idx, (code, label)) in KNOWN_LANGUAGES.iter().enumerate() {
            let code_s = code.to_string();
            lang_row = lang_row.child(
                chip(("set-lang", idx), *label, self.settings.language == *code).on_click(
                    cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.settings.language = code_s.clone();
                        cx.notify();
                    }),
                ),
            );
        }
        lang_card = lang_card.child(lang_row).child(
            div()
                .font_family("Inter")
                .text_size(px(11.))
                .text_color(rgb(MUTED))
                .child(if AppConfig::is_voxcpm_language(&self.settings.language) {
                    "VoxCPM2 can clone zh / en / ja / ko; other languages use edge-tts with fixed voices per speaker."
                } else {
                    "This language uses edge-tts fixed voices per speaker; VoxCPM2 cloning covers zh / en / ja / ko."
                }),
        );

        // --- Runtime & tools -----------------------------------------------------------------
        let runtime_card = settings_card(
            "Runtime & tools",
            "Install location for the venv, Node helper and models (used by Setup), plus the executables helpers call.",
        )
        .child(field_row(
            "Install folder",
            "Venv, node_modules and model weights live under this folder.",
            self.settings.fields.install_dir.clone(),
        ))
        .child(field_row(
            "Python",
            "“python” auto-switches to the venv once Setup has created it.",
            self.settings.fields.python.clone(),
        ))
        .child(field_row("Node", "Runs scripts/hongguo.mjs (openhongguo).", self.settings.fields.node.clone()))
        .child(field_row("ffmpeg", "Audio extraction, mixing, NVENC/x264 encode.", self.settings.fields.ffmpeg.clone()))
        .child(field_row("ffprobe", "Media inspection.", self.settings.fields.ffprobe.clone()))
        .child(divider())
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(section_label("RESOLVED WITH SAVED CONFIG"))
                .child(mono(format!("python     {}", cfg.effective_python()), 10.5, MUTED))
                .child(mono(
                    format!("venv       {}", cfg.venv_dir().display()),
                    10.5,
                    MUTED,
                ))
                .child(mono(
                    format!("models     {}", cfg.models_dir().display()),
                    10.5,
                    MUTED,
                ))
                .child(mono(
                    format!("voxcpm     {}", cfg.effective_voxcpm_dir()),
                    10.5,
                    MUTED,
                ))
                .child(mono(
                    format!("node_mods  {}", cfg.node_modules_dir().display()),
                    10.5,
                    MUTED,
                ))
                .child(mono(
                    format!("scripts    {}", cfg.resolve_scripts_dir().display()),
                    10.5,
                    MUTED,
                )),
        );

        // --- ASR -----------------------------------------------------------------------------
        let mut asr_dev = div().flex().flex_row().gap_2();
        for (idx, (key, label)) in [("cuda", "CUDA"), ("cpu", "CPU")].iter().enumerate() {
            let key_s = key.to_string();
            asr_dev = asr_dev.child(
                chip(("set-asr-device", idx), *label, self.settings.asr_device == *key).on_click(
                    cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.settings.asr_device = key_s.clone();
                        cx.notify();
                    }),
                ),
            );
        }
        let asr_row = asr_dev;
        let mut asr_comp = div().flex().flex_row().gap_2();
        for (idx, (key, label)) in [("int8", "int8"), ("float16", "float16"), ("float32", "float32")].iter().enumerate() {
            let key_s = key.to_string();
            asr_comp = asr_comp.child(
                chip(("set-asr-comp", idx), *label, self.settings.asr_compute == *key).on_click(
                    cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.settings.asr_compute = key_s.clone();
                        cx.notify();
                    }),
                ),
            );
        }
        let asr_card = settings_card(
            "Speech recognition (faster-whisper)",
            "Runs on the 4 GB RTX 3050 with int8; automatically falls back to the fallback model and then to CPU when CUDA runs out of memory.",
        )
        .child(field_row("Model", "large-v3 is the default quality tier.", self.settings.fields.asr_model.clone()))
        .child(field_row("Fallback model", "Used when the primary model OOMs or is missing.", self.settings.fields.asr_fallback.clone()))
        .child(field_row("Device", "cuda is strongly recommended.", asr_row))
        .child(field_row("Compute type", "int8 keeps large-v3 inside 4 GB VRAM.", asr_comp))
        .child(
            setting_toggle(
                "set-asr-vad",
                "VAD filter",
                "Skip silence and music-only stretches before transcription (recommended).",
                self.settings.asr_vad,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                this.settings.asr_vad = !this.settings.asr_vad;
                cx.notify();
            })),
        );

        // --- TTS -----------------------------------------------------------------------------
        let mut eng_row = div().flex().flex_row().gap_2();
        for (idx, (key, label)) in [("auto", "Auto"), ("voxcpm", "VoxCPM2 clone"), ("edge", "edge-tts")].iter().enumerate() {
            let key_s = key.to_string();
            eng_row = eng_row.child(
                chip(("set-tts-engine", idx), *label, self.settings.tts_engine == *key).on_click(
                    cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.settings.tts_engine = key_s.clone();
                        cx.notify();
                    }),
                ),
            );
        }
        let mut tts_dev = div().flex().flex_row().gap_2();
        for (idx, (key, label)) in [("cuda", "CUDA"), ("cpu", "CPU")].iter().enumerate() {
            let key_s = key.to_string();
            tts_dev = tts_dev.child(
                chip(("set-tts-dev", idx), *label, self.settings.tts_device == *key).on_click(
                    cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.settings.tts_device = key_s.clone();
                        cx.notify();
                    }),
                ),
            );
        }
        let tts_card = settings_card(
            "Voice cloning & TTS",
            "Default engine: auto picks VoxCPM2 zero-shot cloning for zh / en / ja / ko and edge-tts fixed voices for everything else (e.g. Khmer).",
        )
        .child(field_row("Engine", "Per-series override lives on the Series screen.", eng_row))
        .child(field_row("Device", "VoxCPM2 fp16 on CUDA, CPU fallback.", tts_dev))
        .child(field_row("VoxCPM folder", "Empty = <install>/models/voxcpm (or D:/voxcpm when present).", self.settings.fields.voxcpm_dir.clone()))
        .child(field_row(
            "Clone audit threshold",
            "cam++ cosine below this flags a cloned line as weak (amber badge).",
            self.settings.fields.clone_threshold.clone(),
        ))
        .child(
            setting_toggle(
                "set-tts-fallback",
                "edge-tts fallback",
                "When VoxCPM2 is missing or a line fails, synthesize it with a fixed edge voice instead of dropping it.",
                self.settings.tts_fallback,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                this.settings.tts_fallback = !this.settings.tts_fallback;
                cx.notify();
            })),
        );

        // --- Mix -----------------------------------------------------------------------------
        let mut enc_row = div().flex().flex_row().gap_2();
        for (idx, (key, label)) in [("auto", "Auto (NVENC → x264)"), ("nvenc", "NVENC"), ("x264", "libx264")].iter().enumerate() {
            let key_s = key.to_string();
            enc_row = enc_row.child(
                chip(("set-encoder", idx), *label, self.settings.encoder == *key).on_click(
                    cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.settings.encoder = key_s.clone();
                        cx.notify();
                    }),
                ),
            );
        }
        let mix_card = settings_card(
            "Mix & encode",
            "Original audio is ducked under the cloned dialogue (no Demucs separator), translated subtitles are burned in and exported alongside the MP4.",
        )
        .child(field_row(
            "Original ducking (dB)",
            "-15 dB ≈ 18% linear gain. Must be between -40 and 0.",
            self.settings.fields.duck_db.clone(),
        ))
        .child(field_row("Encoder", "Auto tries h264_nvenc and falls back to libx264 on failure.", enc_row))
        .child(
            setting_toggle(
                "set-burn",
                "Burn subtitles",
                "Render the translated SRT into the video (a soft copy of the SRT is always saved).",
                self.settings.burn_subs,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                this.settings.burn_subs = !this.settings.burn_subs;
                cx.notify();
            })),
        )
        .child(
            setting_toggle(
                "set-overlap",
                "Overlap encode",
                "Encode episode N in the background while episode N+1 is transcribed and dubbed.",
                self.settings.overlap,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                this.settings.overlap = !this.settings.overlap;
                cx.notify();
            })),
        );

        // --- Audit ---------------------------------------------------------------------------
        let audit_card = settings_card(
            "Subtitle audit",
            "Every dubbed episode writes audit/<ep>.<lang>.report.json. Passing this audit adds a green badge; warnings show amber; failures show red.",
        )
        .child(field_row("Max line length", "Characters per subtitle line before wrapping is suggested.", self.settings.fields.max_line_chars.clone()))
        .child(field_row("Max reading speed", "Characters per second before a cue is flagged as too fast.", self.settings.fields.max_cps.clone()))
        .child(
            setting_toggle(
                "set-strict",
                "Strict mode",
                "Treat warnings (amber) as failures of the SRT audit step instead of only flagging them.",
                self.settings.strict,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                this.settings.strict = !this.settings.strict;
                cx.notify();
            })),
        );

        // --- Power ---------------------------------------------------------------------------
        let power_card = settings_card(
            "Laptop tuning",
            "Optional Windows power-plan guard. On a plugged-in RTX 3050 laptop, high performance keeps clocks steadier during long TTS runs.",
        )
        .child(
            setting_toggle(
                "set-power",
                "High-performance power plan",
                "Switch to the high-performance plan while a run is active and restore your previous plan when the run ends.",
                self.settings.power_enabled,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                this.settings.power_enabled = !this.settings.power_enabled;
                cx.notify();
            })),
        );

        // --- actions -------------------------------------------------------------------------
        let mut action_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(
                btn_primary("settings-save")
                    .on_click(cx.listener(Self::save_settings))
                    .child("Save settings"),
            )
            .child(
                btn_secondary("settings-doctor")
                    .opacity(if self.settings.doctor_running { 0.6 } else { 1.0 })
                    .on_click(cx.listener(Self::run_doctor_settings))
                    .child(if self.settings.doctor_running { "Running checks…" } else { "Run doctor" }),
            )
            .child(div().flex_1());
        if let Some((is_err, msg)) = &self.settings.feedback {
            action_row = action_row.child(
                div()
                    .max_w(px(420.))
                    .font_family("Inter")
                    .text_size(px(12.))
                    .text_color(rgb(if *is_err { 0xFCA5A5 } else { 0x86EFAC }))
                    .child(msg.clone())
                    .line_clamp(2),
            );
        }

        // --- doctor report -------------------------------------------------------------------
        let mut doctor_view: Option<Div> = None;
        if let Some(report) = &self.settings.doctor {
            let mut dcard = card().p_5().gap_3().child(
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
                            .text_color(rgb(WHITE))
                            .child("Doctor"),
                    )
                    .child(if report.ready {
                        badge("READY", OK, OK_BG)
                    } else {
                        badge("NOT READY", WARN, WARN_BG)
                    })
                    .child(div().flex_1())
                    .child(mono(
                        format!(
                            "{} ok · {} warn · {} failed · {}",
                            report.ok, report.warnings, report.failed, report.generated_at
                        ),
                        10.5,
                        MUTED,
                    )),
            );
            for check in &report.checks {
                let (label, fg, bg) = match check.status.as_str() {
                    "ok" => ("OK", OK, OK_BG),
                    "warn" => ("WARN", WARN, WARN_BG),
                    _ => ("FAIL", ERROR, ERROR_BG),
                };
                let mut row = div().flex().flex_col().gap_1().py_1().child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .child(badge(label, fg, bg))
                        .child(
                            div()
                                .w(px(210.))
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
                                .text_size(px(10.5))
                                .text_color(rgb(MUTED))
                                .child(check.detail.clone()),
                        ),
                );
                if !check.hint.is_empty() && check.status != "ok" {
                    row = row.child(
                        div()
                            .pl(px(64.))
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(rgb(WARN))
                            .child(format!("→ {}", check.hint)),
                    );
                }
                dcard = dcard.child(row);
            }
            doctor_view = Some(dcard);
        }

        let mut inner = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(header)
            .child(deepseek)
            .child(lang_card)
            .child(runtime_card)
            .child(asr_card)
            .child(tts_card)
            .child(mix_card)
            .child(audit_card)
            .child(power_card)
            .child(action_row);
        if self.settings.doctor_running {
            inner = inner.child(
                card().p_4().child(
                    div()
                        .font_family("Inter")
                        .text_size(px(12.5))
                        .text_color(rgb(0xA5F3FC))
                        .child("Running doctor checks — probing Python imports, CUDA, Node helper, ffmpeg and model weights…"),
                ),
            );
        }
        if let Some(dv) = doctor_view {
            inner = inner.child(dv);
        }

        div()
            .id("settings-scroll")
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
                    .child(inner.max_w(px(1000.))),
            )
            .into_any_element()
    }
}
