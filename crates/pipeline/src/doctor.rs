//! Environment diagnostics for the dashboard's first-run/setup screen and `ai-dub doctor`.
//! Every check returns an actionable hint so the UI can show exactly what to install.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use ai_dub_core::helper::HelperSpec;
use ai_dub_core::AppConfig;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CheckItem {
    pub id: String,
    pub label: String,
    /// "ok" | "warn" | "fail"
    pub status: String,
    pub detail: String,
    pub hint: String,
}

impl CheckItem {
    pub fn ok(id: &str, label: &str, detail: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), status: "ok".into(), detail: detail.into(), hint: String::new() }
    }
    pub fn warn(id: &str, label: &str, detail: impl Into<String>, hint: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), status: "warn".into(), detail: detail.into(), hint: hint.into() }
    }
    pub fn fail(id: &str, label: &str, detail: impl Into<String>, hint: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), status: "fail".into(), detail: detail.into(), hint: hint.into() }
    }
    pub fn is_ok(&self) -> bool {
        self.status == "ok"
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DoctorReport {
    pub checks: Vec<CheckItem>,
    pub ok: u32,
    pub warnings: u32,
    pub failed: u32,
    /// True when the Python venv, Node helper, VoxCPM2 weights and ffmpeg are all in place.
    pub ready: bool,
    pub generated_at: String,
}

impl DoctorReport {
    pub fn render(&self) -> String {
        let mut out = String::new();
        for c in &self.checks {
            let mark = match c.status.as_str() {
                "ok" => "[ok]  ",
                "warn" => "[warn]",
                _ => "[FAIL]",
            };
            out.push_str(&format!("{mark} {} — {}\n", c.label, c.detail));
            if !c.hint.is_empty() && c.status != "ok" {
                out.push_str(&format!("       hint: {}\n", c.hint));
            }
        }
        out.push_str(&format!(
            "\n{} ok, {} warning(s), {} failed — {}\n",
            self.ok,
            self.warnings,
            self.failed,
            if self.ready { "ready to dub" } else { "setup needed" }
        ));
        out
    }
}

async fn run_version(program: &str, args: &[&str], envs: &[(String, String)]) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let fut = cmd.output();
    match tokio::time::timeout(Duration::from_secs(12), fut).await {
        Err(_) => Err(format!("`{program}` timed out after 12s")),
        Ok(Err(e)) => Err(format!("`{program}` could not be started: {e}")),
        Ok(Ok(out)) => {
            if out.status.success() {
                let text = if out.stdout.is_empty() { &out.stderr } else { &out.stdout };
                Ok(String::from_utf8_lossy(text).lines().next().unwrap_or("").trim().to_string())
            } else {
                Err(String::from_utf8_lossy(&out.stderr).lines().take(2).collect::<Vec<_>>().join(" ").trim().to_string())
            }
        }
    }
}

/// Locate `config.json` for a local VoxCPM2 model directory.
pub fn find_voxcpm_model(cfg: &AppConfig) -> Option<std::path::PathBuf> {
    let explicit = cfg.tts.model_path.trim();
    if !explicit.is_empty() {
        let p = std::path::PathBuf::from(explicit);
        return if p.join("config.json").is_file() { Some(p) } else { None };
    }
    let base = cfg.effective_voxcpm_dir();
    let base = Path::new(&base);
    if base.join("config.json").is_file() {
        return Some(base.to_path_buf());
    }
    let pm = base.join("pretrained_models");
    if let Ok(entries) = std::fs::read_dir(&pm) {
        let mut dirs: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.join("config.json").is_file()).collect();
        dirs.sort();
        if let Some(p) = dirs.pop() {
            return Some(p);
        }
    }
    None
}

/// Scan `root` up to `depth` levels for a directory whose name contains `needle`.
fn dir_contains(root: &Path, needle: &str, depth: usize) -> Option<std::path::PathBuf> {
    fn walk(dir: &Path, needle: &str, depth: usize) -> Option<std::path::PathBuf> {
        let entries = std::fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.contains(needle) {
                return Some(path);
            }
            if depth > 0 {
                if let Some(found) = walk(&path, needle, depth - 1) {
                    return Some(found);
                }
            }
        }
        None
    }
    if !root.is_dir() {
        return None;
    }
    walk(root, needle, depth)
}

const PY_CHECK: &str = r#"
import importlib, json, sys
mods = ['faster_whisper','funasr','edge_tts','voxcpm','torch','numpy','huggingface_hub','modelscope']
res = {}
for m in mods:
    try:
        importlib.import_module(m)
        res[m] = True
    except Exception:
        res[m] = False
cuda = False
gpu = ''
try:
    import torch
    cuda = bool(torch.cuda.is_available())
    if cuda:
        gpu = torch.cuda.get_device_name(0)
except Exception:
    pass
print('AI_DUB_DOCTOR ' + json.dumps({'python': sys.version.split()[0], 'mods': res, 'cuda': cuda, 'gpu': gpu}))
"#;

/// Run the full diagnostic. `deep = false` skips the slow Python import check and the
/// network probe (used for quick UI refreshes); `deep = true` is what `ai-dub doctor` and
/// the setup screen's "Verify" button use.
pub async fn run_doctor(cfg: &AppConfig, deep: bool) -> DoctorReport {
    let mut checks: Vec<CheckItem> = Vec::new();
    let install_dir = cfg.effective_install_dir();
    let install_s = install_dir.to_string_lossy().to_string();

    // --- scripts ---
    let scripts_dir = cfg.resolve_scripts_dir();
    let required = ["setup.py", "hongguo.mjs", "asr.py", "diarize.py", "tts_voxcpm.py", "tts_edge.py", "srt_tool.py"];
    let missing: Vec<&str> = required.iter().copied().filter(|n| !scripts_dir.join(n).is_file()).collect();
    if missing.is_empty() {
        checks.push(CheckItem::ok("scripts", "Helper scripts", scripts_dir.to_string_lossy().to_string()));
    } else {
        checks.push(CheckItem::fail(
            "scripts",
            "Helper scripts",
            format!("missing in {}: {}", scripts_dir.display(), missing.join(", ")),
            "Run ai-dub from the project folder (or set AI_DUB_SCRIPTS to its scripts/ directory).",
        ));
    }

    // --- tools ---
    for (id, label, program, args) in [
        ("ffmpeg", "ffmpeg", cfg.ffmpeg.as_str(), vec!["-version"]),
        ("ffprobe", "ffprobe", cfg.ffprobe.as_str(), vec!["-version"]),
        ("node", "Node.js", cfg.node.as_str(), vec!["--version"]),
    ] {
        match run_version(program, &args, &[]).await {
            Ok(v) => checks.push(CheckItem::ok(id, label, v)),
            Err(e) => checks.push(CheckItem::fail(
                id,
                label,
                e,
                format!("Install {label} or set its path in Settings."),
            )),
        }
    }

    // --- install location / venv / manifest ---
    let venv_python = cfg.venv_python();
    let has_venv = venv_python.is_file();
    if has_venv {
        checks.push(CheckItem::ok("venv", "Python environment (custom location)", venv_python.to_string_lossy().to_string()));
    } else {
        checks.push(CheckItem::fail(
            "venv",
            "Python environment (custom location)",
            format!("not created yet at {}", cfg.venv_dir().display()),
            "Open the Setup screen and press Install, or run `ai-dub setup`.",
        ));
    }
    let manifest = install_dir.join("install.json");
    if manifest.is_file() {
        if let Ok(v) = ai_dub_core::util::read_json::<Value>(&manifest) {
            let success = v.get("success").and_then(|x| x.as_bool()).unwrap_or(false);
            let total = v.get("components").and_then(|c| c.as_object()).map(|o| o.len()).unwrap_or(0);
            let ok_count = v
                .get("components")
                .and_then(|c| c.as_object())
                .map(|o| o.values().filter(|c| c.get("ok").and_then(|x| x.as_bool()) == Some(true)).count())
                .unwrap_or(0);
            let failed: Vec<String> = v
                .get("components")
                .and_then(|c| c.as_object())
                .map(|o| {
                    o.iter()
                        .filter(|(_, c)| c.get("ok").and_then(|x| x.as_bool()) != Some(true))
                        .map(|(k, _)| k.clone())
                        .collect()
                })
                .unwrap_or_default();
            if success {
                checks.push(CheckItem::ok("manifest", "Install manifest", format!("{ok_count}/{total} components installed at {install_s}")));
            } else {
                checks.push(CheckItem::warn(
                    "manifest",
                    "Install manifest",
                    format!("{ok_count}/{total} components ok; failed: {}", failed.join(", ")),
                    "Re-run the Setup installer to retry the failed components.",
                ));
            }
        }
    } else {
        checks.push(CheckItem::warn(
            "manifest",
            "Install manifest",
            format!("no install.json under {install_s}"),
            "Run the Setup installer to create the runtime in your chosen folder.",
        ));
    }

    // --- Python interpreter + packages ---
    let py = cfg.effective_python();
    let py_version = run_version(&py, &["--version"], &cfg.helper_env()).await;
    match &py_version {
        Ok(v) => checks.push(CheckItem::ok("python", "Python", format!("{v} ({py})"))),
        Err(e) => checks.push(CheckItem::fail("python", "Python", e.clone(), "Install Python 3.10+ or run Setup to create the venv.")),
    }
    if deep && py_version.is_ok() {
        let spec = HelperSpec::new(py.clone(), vec!["-c".into(), PY_CHECK.into()])
            .with_envs(&cfg.helper_env())
            .timeout(Duration::from_secs(60));
        // HelperSpec runs `program args...`; it is reused here to capture one output line.
        let result = ai_dub_core::helper::run_helper_capture(&spec).await;
        match result {
            Ok(stdout) => {
                let mut info: Option<Value> = None;
                for line in stdout.lines() {
                    if let Some(rest) = line.strip_prefix("AI_DUB_DOCTOR ") {
                        info = serde_json::from_str(rest).ok();
                    }
                }
                match info {
                    Some(v) => {
                        let mods = v.get("mods").and_then(|m| m.as_object()).cloned().unwrap_or_default();
                        let missing: Vec<String> = mods
                            .iter()
                            .filter(|(_, ok)| ok.as_bool() != Some(true))
                            .map(|(k, _)| k.clone())
                            .collect();
                        if missing.is_empty() {
                            checks.push(CheckItem::ok("python_packages", "Python packages", "faster-whisper, funasr, edge-tts, voxcpm, torch, numpy, huggingface_hub, modelscope"));
                        } else {
                            checks.push(CheckItem::fail(
                                "python_packages",
                                "Python packages",
                                format!("missing: {}", missing.join(", ")),
                                "Run Setup (or `ai-dub setup --components python`) to install them into the venv.",
                            ));
                        }
                        let cuda = v.get("cuda").and_then(|c| c.as_bool()).unwrap_or(false);
                        let gpu = v.get("gpu").and_then(|g| g.as_str()).unwrap_or("");
                        if cuda {
                            checks.push(CheckItem::ok("cuda", "CUDA (PyTorch)", if gpu.is_empty() { "available".into() } else { format!("available — {gpu}") }));
                        } else {
                            checks.push(CheckItem::warn(
                                "cuda",
                                "CUDA (PyTorch)",
                                "not available — ASR/TTS will fall back to CPU (much slower)",
                                "Install the CUDA build of PyTorch inside the venv, or keep CPU mode.",
                            ));
                        }
                    }
                    None => checks.push(CheckItem::warn(
                        "python_packages",
                        "Python packages",
                        "could not parse the package probe output",
                        "Run `ai-dub doctor` from a terminal for details.",
                    )),
                }
            }
            Err(e) => checks.push(CheckItem::warn(
                "python_packages",
                "Python packages",
                format!("probe failed: {}", e.to_string().chars().take(300).collect::<String>()),
                "Run Setup to (re)install the Python packages into the venv.",
            )),
        }
    }

    // --- GPU / encoders ---
    if let Some(gpu) = ai_dub_audio::gpu_status().await {
        let encoders = ai_dub_audio::has_encoder(&ai_dub_audio::Tools::from_config(cfg), "h264_nvenc").await;
        if encoders {
            checks.push(CheckItem::ok(
                "gpu",
                "NVIDIA GPU",
                format!("{} ({} / {} MB VRAM), h264_nvenc available", gpu.name, gpu.memory_used_mb, gpu.memory_total_mb),
            ));
        } else {
            checks.push(CheckItem::warn(
                "gpu",
                "NVIDIA GPU",
                format!("{} detected, but this ffmpeg build has no h264_nvenc — encoding uses libx264", gpu.name),
                "Install an ffmpeg build with NVENC, or leave the encoder on auto.",
            ));
        }
    } else if !deep {
        // skip in quick mode
    } else {
        checks.push(CheckItem::warn(
            "gpu",
            "NVIDIA GPU",
            "nvidia-smi not found",
            "Without an NVIDIA GPU, ASR/TTS/encoding run on CPU and will be slow.",
        ));
    }

    // --- Node helper package ---
    let node_modules = cfg.node_modules_dir();
    if node_modules.join("openhongguo").is_dir() {
        checks.push(CheckItem::ok("openhongguo", "Node helper (openhongguo)", node_modules.join("openhongguo").to_string_lossy().to_string()));
    } else if cfg.resolve_scripts_dir().join("node_modules").join("openhongguo").is_dir() {
        checks.push(CheckItem::ok("openhongguo", "Node helper (openhongguo)", cfg.resolve_scripts_dir().join("node_modules").join("openhongguo").to_string_lossy().to_string()));
    } else {
        checks.push(CheckItem::fail(
            "openhongguo",
            "Node helper (openhongguo)",
            format!("not found under {}", node_modules.display()),
            "Run Setup (or `ai-dub setup --components node`) to install it into the custom folder.",
        ));
    }

    // --- Models ---
    let voxcpm = find_voxcpm_model(cfg);
    let voxcpm_ok = voxcpm.is_some();
    match &voxcpm {
        Some(p) => checks.push(CheckItem::ok("model_voxcpm", "VoxCPM2 voice-clone model", p.to_string_lossy().to_string())),
        None => checks.push(CheckItem::warn(
            "model_voxcpm",
            "VoxCPM2 voice-clone model",
            format!("not found under {}", cfg.voxcpm_home().display()),
            "Install the model_voxcpm component in Setup; until then zh/en/ja/ko dubbing falls back to edge-tts stock voices.",
        )),
    }
    let hf_home = cfg.huggingface_home();
    let whisper = dir_contains(&hf_home, "faster-whisper-large-v3", 4).or_else(|| dir_contains(&hf_home, "faster-whisper-medium", 4));
    match &whisper {
        Some(p) => checks.push(CheckItem::ok("model_whisper", "Whisper weights (faster-whisper)", p.to_string_lossy().to_string())),
        None => checks.push(CheckItem::warn(
            "model_whisper",
            "Whisper weights (faster-whisper)",
            format!("not downloaded under {}", hf_home.display()),
            "Install the model_whisper component in Setup (or let faster-whisper download on first use).",
        )),
    }
    let campp = dir_contains(&cfg.modelscope_cache(), "campplus", 5);
    match &campp {
        Some(p) => checks.push(CheckItem::ok("model_campplus", "cam++ speaker model", p.to_string_lossy().to_string())),
        None => checks.push(CheckItem::warn(
            "model_campplus",
            "cam++ speaker model",
            format!("not downloaded under {}", cfg.modelscope_cache().display()),
            "Install the model_campplus component in Setup.",
        )),
    }

    // --- DeepSeek key ---
    if cfg.deepseek_api_key.trim().is_empty() {
        checks.push(CheckItem::warn(
            "deepseek",
            "DeepSeek API key",
            "not set",
            "Add your DeepSeek key in Settings — translation and character naming need it.",
        ));
    } else {
        let masked = {
            let k = cfg.deepseek_api_key.trim();
            if k.len() <= 8 {
                "***".to_string()
            } else {
                format!("{}…{}", &k[..3], &k[k.len() - 3..])
            }
        };
        checks.push(CheckItem::ok("deepseek", "DeepSeek API key", format!("{masked} ({})", cfg.deepseek_model)));
    }

    // --- Site reachability (deep only) ---
    if deep {
        let http = ai_dub_downloader::site::browser_http_client();
        match tokio::time::timeout(Duration::from_secs(15), ai_dub_downloader::browse(&http, "0", 1)).await {
            Ok(Ok(page)) => checks.push(CheckItem::ok("site", "hongguoduanju.com", format!("reachable — {} series in the feed", page.total))),
            Ok(Err(e)) => checks.push(CheckItem::warn(
                "site",
                "hongguoduanju.com",
                format!("feed request failed: {}", e.to_string().chars().take(160).collect::<String>()),
                "Check your internet connection / region; browsing uses the public website API.",
            )),
            Err(_) => checks.push(CheckItem::warn("site", "hongguoduanju.com", "timed out", "Check your internet connection.")),
        }
    }

    let ok = checks.iter().filter(|c| c.status == "ok").count() as u32;
    let warnings = checks.iter().filter(|c| c.status == "warn").count() as u32;
    let failed = checks.iter().filter(|c| c.status == "fail").count() as u32;
    let node_ok = node_modules.join("openhongguo").is_dir()
        || cfg.resolve_scripts_dir().join("node_modules").join("openhongguo").is_dir();
    let core_tools_ok = checks
        .iter()
        .all(|c| !(c.status == "fail" && matches!(c.id.as_str(), "ffmpeg" | "ffprobe" | "scripts" | "python")));
    let ready = has_venv && voxcpm_ok && node_ok && core_tools_ok;
    DoctorReport {
        checks,
        ok,
        warnings,
        failed,
        ready,
        generated_at: ai_dub_core::util::now_iso(),
    }
}

/// Lightweight check used by the app on startup to decide whether the first-run Setup
/// screen should open. No subprocesses.
pub fn needs_setup(cfg: &AppConfig) -> bool {
    let venv = cfg.venv_python().is_file();
    let node = cfg.node_modules_dir().join("openhongguo").is_dir()
        || cfg.resolve_scripts_dir().join("node_modules").join("openhongguo").is_dir();
    let voxcpm = find_voxcpm_model(cfg).is_some();
    !(venv && node && voxcpm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_report_is_serializable() {
        let r = DoctorReport {
            checks: vec![CheckItem::ok("a", "A", "b")],
            ok: 1,
            ..Default::default()
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"ok\":1"));
        assert!(r.render().contains("[ok]"));
    }
}
