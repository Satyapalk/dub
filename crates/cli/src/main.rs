//! `ai-dub` command-line front end: browse/search the catalog, load series bundles,
//! resolve/download episodes, run the dubbing pipeline, inspect status, run first-time
//! setup and diagnostics. The desktop app uses the same library crates.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use ai_dub_core::config::{language_label, KNOWN_LANGUAGES};
use ai_dub_core::helper::{run_helper, script_spec, HelperSpec};
use ai_dub_core::{AppConfig, PipelineEvent, SeriesBundle, SeriesPaths, StepId, StepStatus};
use ai_dub_downloader::{browse, fetch_series_bundle, BrowseItem, CONTENT_TABS};
use ai_dub_pipeline::runner::{spawn_run, ControlMsg, RunRequest};
use ai_dub_pipeline::{run_doctor, DoctorReport};
use ai_dub_pipeline::steps;

const HELP: &str = r#"ai-dub — AI short-drama dubber (hongguoduanju.com)

USAGE
  ai-dub <command> [options]

CATALOG
  browse [--tab recommended|ai-drama|real-drama|comic-drama|comic] [--page N] [--json]
  search <query> [--limit N] [--json]
  series <series_id> [--json]          load a series bundle (all episodes + covers + public tokens)
  episodes <series_id> [--json]        list episodes with public / locked status
  resolve <series_id> <episode>        show how an episode's playback is resolved

DUBBING
  download <series_id> [--episodes 1-5,8] [--yes]
  run <series_id> [--episodes 1-5] [--lang en] [--step tts] [--force]
                  [--step-mode] [--no-overlap] [--yes]
  status <series_id> [--episodes 1-20]

SETUP / CONFIG
  setup [--dir <folder>] [--components venv,python,node,model_voxcpm,model_whisper,model_campplus]
        [--no-cuda] [--torch-index <url>]
  doctor [--deep] [--json]
  config [--show] [--set key=value ...] [--languages]

GLOBAL
  --home <dir>     override the app data folder (default: ~/.ai-dub)
  -h, --help       show this help
"#;

// ---------------------------------------------------------------------------------------
// Small argument helpers
// ---------------------------------------------------------------------------------------

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    if let Some(pos) = args.iter().position(|a| a == name) {
        args.remove(pos);
        true
    } else {
        false
    }
}

fn take_opt(args: &mut Vec<String>, name: &str) -> Option<String> {
    let pos = args.iter().position(|a| a == name)?;
    args.remove(pos);
    if pos < args.len() {
        Some(args.remove(pos))
    } else {
        None
    }
}

fn parse_episodes(spec: &str, all: &[u32]) -> Vec<u32> {
    let spec = spec.trim();
    if spec.is_empty() || spec.eq_ignore_ascii_case("all") {
        return all.to_vec();
    }
    let mut out = Vec::new();
    for part in spec.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((a, b)) = p.split_once('-') {
            if let (Ok(a), Ok(b)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
                let b = b.min(a.saturating_add(5000));
                for n in a..=b {
                    out.push(n);
                }
            }
        } else if let Ok(n) = p.parse::<u32>() {
            out.push(n);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn print_items(items: &[BrowseItem]) {
    for it in items {
        let locked = if it.accessible_episode_cnt > 0 {
            format!("{} public", it.accessible_episode_cnt.min(it.episode_cnt))
        } else {
            "-".into()
        };
        println!(
            "{}  {:<36}  {:>4} eps  {:>10}  {:>4.1}★  {}",
            it.series_id,
            truncate(&it.series_name, 36),
            it.episode_cnt,
            locked,
            it.rating,
            truncate(&it.tags.join(", "), 40)
        );
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn agent_dirs(_cfg: &AppConfig) -> (PathBuf, PathBuf) {
    let args_dir = AppConfig::home().join("state").join("args");
    let profile = AppConfig::home().join("state").join("openhongguo.json");
    let _ = std::fs::create_dir_all(&args_dir);
    (args_dir, profile)
}

async fn load_or_fetch_bundle(cfg: &AppConfig, series_id: &str, refresh: bool) -> anyhow::Result<SeriesBundle> {
    let paths = SeriesPaths::new(series_id);
    if !refresh && paths.series_json().is_file() {
        if let Ok(b) = paths.load_series() {
            if !b.episodes.is_empty() {
                return Ok(b);
            }
        }
    }
    eprintln!("loading series {series_id} (openhongguo + public player page)…");
    let mut last = String::new();
    let mut bundle = fetch_series_bundle(cfg, series_id, &mut |p, m| {
        let line = format!("  {:>3.0}%  {}", p * 100.0, m);
        if line != last {
            eprintln!("{line}");
            last = line;
        }
    })
    .await?;
    // Repair a few fields in case the player page was unavailable.
    if bundle.meta.title.is_empty() {
        bundle.meta.title = format!("Series {series_id}");
    }
    Ok(bundle)
}

// ---------------------------------------------------------------------------------------
// Event printing
// ---------------------------------------------------------------------------------------

struct EventPrinter {
    progress: HashMap<(u32, StepId), (i32, String)>,
    json: bool,
}

impl EventPrinter {
    fn new(json: bool) -> Self {
        Self { progress: HashMap::new(), json }
    }

    fn print(&mut self, ev: &PipelineEvent) {
        if self.json {
            println!("{}", serde_json::to_string(ev).unwrap_or_default());
            return;
        }
        match ev {
            PipelineEvent::SeriesLoaded { title, episodes, .. } => {
                println!("\n▶ {title} — {episodes} episode(s)");
            }
            PipelineEvent::EpisodeQueued { episode } => {
                println!("\n── episode {episode} ──");
            }
            PipelineEvent::StepStarted { episode, step, attempt } => {
                let a = if *attempt > 1 { format!(" (attempt {attempt})") } else { String::new() };
                println!("  ▸ ep{episode:03} {} {}{a}", step.short(), step.label());
            }
            PipelineEvent::StepProgress { episode, step, progress, message } => {
                let pct = (progress * 100.0).round() as i32;
                let key = (*episode, *step);
                let entry = self.progress.entry(key).or_insert((-1, String::new()));
                let changed_pct = pct >= entry.0 + 5 || pct == 100;
                let changed_msg = *message != entry.1 && !message.is_empty() && step != &StepId::Tts;
                if changed_pct || changed_msg {
                    entry.0 = pct;
                    if !message.is_empty() {
                        entry.1 = message.clone();
                    }
                    let bar_len = 16usize;
                    let filled = ((progress.clamp(0.0, 1.0)) * bar_len as f32).round() as usize;
                    let bar = format!("{}{}", "#".repeat(filled), "-".repeat(bar_len - filled));
                    print!("\r    [{bar}] {pct:>3}%  {:<44}", truncate(message, 44));
                    let _ = std::io::stdout().flush();
                }
            }
            PipelineEvent::StepFinished { episode, step, message, .. } => {
                if !self.json {
                    println!("\r    [done] ep{episode:03} {}: {}", step.short(), truncate(message, 110));
                }
                self.progress.remove(&(*episode, *step));
            }
            PipelineEvent::StepFailed { episode, step, error, retryable } => {
                println!(
                    "\r    [FAILED] ep{episode:03} {}: {}{}",
                    step.short(),
                    truncate(error, 400),
                    if *retryable { "" } else { " (not retryable)" }
                );
            }
            PipelineEvent::StepSkipped { episode, step, reason } => {
                println!("    [skipped] ep{episode:03} {}: {reason}", step.short());
            }
            PipelineEvent::AuditBadge { episode, audit, severity, summary } => {
                println!("    [audit:{audit}] ep{episode:03} {severity}: {}", truncate(summary, 160));
            }
            PipelineEvent::Paused { episode, after_step } => {
                let ep = episode.map(|e| format!("ep{e:03}")).unwrap_or_else(|| "run".into());
                let st = after_step.map(|s| format!(" after {}", s.short())).unwrap_or_default();
                println!("    [paused] {ep}{st}");
            }
            PipelineEvent::Resumed => {
                println!("    [resumed]");
            }
            PipelineEvent::Log { level, message, .. } => {
                if level != "info" || message.starts_with("run finished") || message.contains("already complete") {
                    println!("    [{level}] {}", truncate(message, 200));
                }
            }
            PipelineEvent::EpisodeFinished { episode, ok, out_mp4, error } => {
                if *ok {
                    match out_mp4 {
                        Some(p) => println!("  ✓ ep{episode:03} done → {p}"),
                        None => println!("  ✓ ep{episode:03} ok"),
                    }
                } else {
                    println!("  ✗ ep{episode:03} failed: {}", truncate(error.as_deref().unwrap_or("unknown error"), 300));
                }
            }
            PipelineEvent::RunFinished { ok, failed, skipped, cancelled, .. } => {
                println!(
                    "\n■ run finished: {ok} ok, {failed} failed, {skipped} skipped{}",
                    if *cancelled { " (cancelled)" } else { "" }
                );
            }
        }
    }
}

async fn read_prompt(question: &str) -> Option<String> {
    print!("{question}");
    let _ = std::io::stdout().flush();
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        match std::io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim().to_string()),
        }
    })
    .await
    .ok()
    .flatten()
}

/// Run a request through the pipeline, printing events and (unless `auto`) asking the
/// user how to proceed at pauses / failures.
async fn drive_run(cfg: AppConfig, req: RunRequest, auto: bool, json: bool) {
    let ai_dub_pipeline::runner::RunHandle { control, mut events, join } = spawn_run(cfg, req);
    let mut printer = EventPrinter::new(json);
    let mut last_failed: Option<(u32, StepId)> = None;
    while let Some(ev) = events.recv().await {
        printer.print(&ev);
        match &ev {
            PipelineEvent::StepFailed { episode, step, .. } => last_failed = Some((*episode, *step)),
            PipelineEvent::StepStarted { .. } | PipelineEvent::StepFinished { .. } | PipelineEvent::Resumed => last_failed = None,
            PipelineEvent::Paused { episode, after_step } => {
                if auto {
                    let _ = control.send(ControlMsg::Resume);
                    continue;
                }
                let failed = matches!((episode, after_step), (Some(e), Some(s)) if last_failed == Some((*e, *s)));
                if failed {
                    match read_prompt("    failed step — [r]etry (Enter), [s]kip step, [c]ancel: ").await {
                        Some(ans) if ans.eq_ignore_ascii_case("s") => {
                            let _ = control.send(ControlMsg::Skip);
                        }
                        Some(ans) if ans.eq_ignore_ascii_case("c") || ans.eq_ignore_ascii_case("q") => {
                            let _ = control.send(ControlMsg::Cancel);
                        }
                        _ => {
                            let _ = control.send(ControlMsg::Retry);
                            last_failed = None;
                        }
                    }
                } else {
                    match read_prompt("    paused — [Enter] continue, [s]kip rest of episode, [c]ancel: ").await {
                        Some(ans) if ans.eq_ignore_ascii_case("s") => {
                            let _ = control.send(ControlMsg::Skip);
                        }
                        Some(ans) if ans.eq_ignore_ascii_case("c") || ans.eq_ignore_ascii_case("q") => {
                            let _ = control.send(ControlMsg::Cancel);
                        }
                        None => {
                            let _ = control.send(ControlMsg::Cancel);
                        }
                        _ => {
                            let _ = control.send(ControlMsg::Resume);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let summary = join.await.unwrap_or_default();
    if json {
        println!("{}", serde_json::to_string(&summary).unwrap_or_default());
    } else if let Some(err) = &summary.error {
        eprintln!("\nerror: {err}");
    }
}

// ---------------------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------------------

async fn cmd_browse(mut args: Vec<String>) -> anyhow::Result<()> {
    let json = take_flag(&mut args, "--json");
    let tab = take_opt(&mut args, "--tab").unwrap_or_else(|| "recommended".into());
    let page: u32 = take_opt(&mut args, "--page").and_then(|p| p.parse().ok()).unwrap_or(1);
    let content_type = CONTENT_TABS
        .iter()
        .find(|t| t.key == tab.to_ascii_lowercase() || t.content_type == tab)
        .map(|t| t.content_type)
        .ok_or_else(|| anyhow!("unknown tab `{tab}` — use one of: {}", CONTENT_TABS.iter().map(|t| t.key).collect::<Vec<_>>().join(", ")))?;
    let http = ai_dub_downloader::site::browser_http_client();
    let page_data = browse(&http, content_type, page).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&page_data)?);
    } else {
        println!("tab={} page={} total={} has_more={}", tab, page_data.page_num, page_data.total, page_data.has_more);
        print_items(&page_data.items);
    }
    Ok(())
}

async fn cmd_search(cfg: &AppConfig, mut args: Vec<String>) -> anyhow::Result<()> {
    let json = take_flag(&mut args, "--json");
    let limit: u32 = take_opt(&mut args, "--limit").and_then(|v| v.parse().ok()).unwrap_or(20);
    let query = args.join(" ");
    if query.trim().is_empty() {
        bail!("usage: ai-dub search <query>");
    }
    let (args_dir, profile) = agent_dirs(cfg);
    let items = ai_dub_downloader::helper::search(cfg, &args_dir, &profile, &query, limit, |_, _| {}).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else if items.is_empty() {
        println!("no results for `{query}`");
    } else {
        for it in &items {
            println!("{}  {:<36}  {:>4} eps  {}", it.id, truncate(&it.title, 36), it.episode_count, truncate(&it.description, 60));
        }
    }
    Ok(())
}

async fn cmd_series(cfg: &AppConfig, mut args: Vec<String>) -> anyhow::Result<()> {
    let json = take_flag(&mut args, "--json");
    let refresh = take_flag(&mut args, "--refresh");
    let series_id = args.first().cloned().ok_or_else(|| anyhow!("usage: ai-dub series <series_id>"))?;
    let bundle = load_or_fetch_bundle(cfg, &series_id, refresh).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&bundle)?);
    } else {
        let public = bundle.episodes.iter().filter(|e| e.public_access).count();
        println!("{} — {}", bundle.meta.title, bundle.meta.series_id);
        println!("  episodes: {} ({} public, {} locked)  source: {}", bundle.episodes.len(), public, bundle.episodes.len() - public, bundle.meta.source);
        if !bundle.meta.labels.is_empty() {
            println!("  labels: {}", bundle.meta.labels.join(", "));
        }
        if !bundle.meta.description.is_empty() {
            println!("  intro: {}", truncate(&bundle.meta.description, 220));
        }
        println!("  cached at {}", SeriesPaths::new(&series_id).series_json().display());
    }
    Ok(())
}

async fn cmd_episodes(cfg: &AppConfig, mut args: Vec<String>) -> anyhow::Result<()> {
    let json = take_flag(&mut args, "--json");
    let refresh = take_flag(&mut args, "--refresh");
    let series_id = args.first().cloned().ok_or_else(|| anyhow!("usage: ai-dub episodes <series_id>"))?;
    let bundle = load_or_fetch_bundle(cfg, &series_id, refresh).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&bundle.episodes)?);
    } else {
        println!("{} — {} episodes", bundle.meta.title, bundle.episodes.len());
        for ep in &bundle.episodes {
            let access = if ep.public_access {
                if ep.token.is_some() { "public (token)" } else { "public" }
            } else {
                "locked (outside public window)"
            };
            let cover = if ep.cover_url.is_empty() { "no cover" } else { "cover" };
            println!("  ep{:03}  id={:<12}  {:<9}  {:<28}  {}", ep.number, truncate(&ep.id, 12), cover, access, truncate(&ep.title, 40));
        }
    }
    Ok(())
}

async fn cmd_resolve(cfg: &AppConfig, args: Vec<String>) -> anyhow::Result<()> {
    if args.len() < 2 {
        bail!("usage: ai-dub resolve <series_id> <episode>");
    }
    let series_id = &args[0];
    let episode: u32 = args[1].parse().context("episode must be a number")?;
    let bundle = load_or_fetch_bundle(cfg, series_id, false).await?;
    if bundle.episode(episode).is_none() {
        bail!("episode {episode} is not in this series (1..={})", bundle.episodes.len());
    }
    match steps::probe_resolve(cfg, series_id, episode).await {
        Ok(res) => {
            let mut v = serde_json::to_value(&res)?;
            if let Some(obj) = v.as_object_mut() {
                if let Some(url) = obj.get_mut("url").and_then(|u| u.as_str()).map(|u| truncate(u, 110)) {
                    obj.insert("url".into(), Value::String(url));
                }
            }
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Err(e) => {
            println!("{}", e);
            std::process::exit(2);
        }
    }
    Ok(())
}

async fn cmd_download(cfg: &AppConfig, mut args: Vec<String>) -> anyhow::Result<()> {
    let auto = take_flag(&mut args, "--yes") || take_flag(&mut args, "-y");
    let force = take_flag(&mut args, "--refresh");
    let spec = take_opt(&mut args, "--episodes").unwrap_or_else(|| "1-3".into());
    let series_id = args.first().cloned().ok_or_else(|| anyhow!("usage: ai-dub download <series_id> [--episodes 1-5]"))?;
    let bundle = load_or_fetch_bundle(cfg, &series_id, force).await?;
    let all: Vec<u32> = bundle.episodes.iter().map(|e| e.number).collect();
    let episodes = parse_episodes(&spec, &all);
    let req = RunRequest {
        series_id: series_id.clone(),
        episodes,
        language: cfg.target_language.clone(),
        force: false,
        step_mode: false,
        overlap_encode: false,
        only_step: Some(StepId::Download),
        auto_skip_failures: true,
    };
    let _ = auto;
    if req.episodes.is_empty() {
        bail!("no episodes selected");
    }
    println!("downloading {} episode(s) of {}", req.episodes.len(), bundle.meta.title);
    drive_run(cfg.clone(), req, true, false).await;
    Ok(())
}

async fn cmd_run(cfg: &AppConfig, mut args: Vec<String>) -> anyhow::Result<()> {
    let auto_flag = take_flag(&mut args, "--yes") || take_flag(&mut args, "-y");
    let force = take_flag(&mut args, "--force");
    let no_overlap = take_flag(&mut args, "--no-overlap");
    let step_mode_flag = take_flag(&mut args, "--step-mode");
    let run_all = take_flag(&mut args, "--run-all");
    let json = take_flag(&mut args, "--json");
    let lang = take_opt(&mut args, "--lang");
    let spec = take_opt(&mut args, "--episodes").unwrap_or_else(|| "1-3".into());
    let step_key = take_opt(&mut args, "--step");
    let series_id = args.first().cloned().ok_or_else(|| anyhow!("usage: ai-dub run <series_id> [--episodes 1-5] [--lang en]"))?;
    let bundle = load_or_fetch_bundle(cfg, &series_id, false).await?;
    let all: Vec<u32> = bundle.episodes.iter().map(|e| e.number).collect();
    let episodes = parse_episodes(&spec, &all);
    if episodes.is_empty() {
        bail!("no episodes selected (use --episodes 1-5 or --episodes all)");
    }
    let language = match lang {
        Some(l) => {
            let l = l.trim().to_lowercase();
            if language_label(&l) == "Unknown" {
                eprintln!("warning: `{l}` is not in the known language list; translation / edge-tts voices may be unreliable");
            }
            l
        }
        None => cfg.target_language.clone(),
    };
    let only_step = match step_key {
        Some(k) => Some(StepId::from_key(&k).ok_or_else(|| anyhow!("unknown step `{k}` — use download|audio|transcript|diarize|translate|tts|audit|mix"))?),
        None => None,
    };
    let step_mode = if run_all || auto_flag { false } else { step_mode_flag || (cfg.step_mode && !auto_flag && std::env::var("AI_DUB_NONINTERACTIVE").is_err()) };
    let req = RunRequest {
        series_id: series_id.clone(),
        episodes,
        language: language.clone(),
        force,
        step_mode,
        overlap_encode: !no_overlap && cfg.mix.overlap_encode && only_step.is_none(),
        only_step,
        auto_skip_failures: auto_flag,
    };
    println!(
        "running {} episode(s) of {} → {} ({}{}{})",
        req.episodes.len(),
        bundle.meta.title,
        language,
        if step_mode { "step-by-step" } else { "run-all" },
        if req.overlap_encode { ", overlap encode" } else { "" },
        match only_step {
            Some(s) => format!(", only step: {}", s.label()),
            None => String::new(),
        }
    );
    drive_run(cfg.clone(), req, auto_flag, json).await;
    Ok(())
}

fn status_symbol(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Pending => " .",
        StepStatus::Running => " ~",
        StepStatus::Done => "OK",
        StepStatus::Failed => "XX",
        StepStatus::Skipped => "--",
        StepStatus::Stale => "!!",
    }
}

async fn cmd_status(cfg: &AppConfig, mut args: Vec<String>) -> anyhow::Result<()> {
    let json = take_flag(&mut args, "--json");
    let spec = take_opt(&mut args, "--episodes").unwrap_or_else(|| "all".into());
    let series_id = args.first().cloned().ok_or_else(|| anyhow!("usage: ai-dub status <series_id>"))?;
    let paths = SeriesPaths::new(&series_id);
    let bundle = paths.load_series().ok();
    let all: Vec<u32> = match &bundle {
        Some(b) => b.episodes.iter().map(|e| e.number).collect(),
        None => Vec::new(),
    };
    let episodes = parse_episodes(&spec, &all);
    let mut rows = Vec::new();
    for ep in &episodes {
        let state = ai_dub_core::EpisodeState::load_or_new(&paths.state_json(*ep), *ep, &cfg.target_language);
        rows.push(serde_json::json!({
            "episode": ep,
            "state": state,
            "out_mp4": paths.out_mp4(*ep).to_string_lossy(),
            "out_exists": paths.out_mp4(*ep).is_file(),
        }));
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "series_id": series_id, "episodes": rows }))?);
        return Ok(());
    }
    if let Some(b) = &bundle {
        println!("{} — {}", b.meta.title, series_id);
    }
    println!(" ep   dl  au  asr di  tr  tts aud mix done   status");
    for (ep, row) in episodes.iter().zip(rows.iter()) {
        let state: ai_dub_core::EpisodeState = serde_json::from_value(row["state"].clone())?;
        let mut line = format!("{ep:>3} ");
        for step in StepId::ALL {
            line.push(' ');
            line.push_str(status_symbol(state.status(step)));
        }
        let mut status = if state.done { "done".to_string() } else { "open".to_string() };
        if let Some(err) = &state.last_error {
            let e = err.lines().next().unwrap_or("").chars().take(70).collect::<String>();
            if err.starts_with("LOCKED:") {
                status = format!("locked — {e}");
            } else {
                status = format!("failed — {e}");
            }
        }
        println!("{line}   {status}");
    }
    if episodes.is_empty() {
        println!("  (no episodes — run `ai-dub series {series_id}` first)");
    }
    Ok(())
}

async fn cmd_setup(cfg: &mut AppConfig, mut args: Vec<String>) -> anyhow::Result<()> {
    let json = take_flag(&mut args, "--json");
    let no_cuda = take_flag(&mut args, "--no-cuda");
    let dir = take_opt(&mut args, "--dir");
    let components = take_opt(&mut args, "--components");
    let torch_index = take_opt(&mut args, "--torch-index");
    if let Some(d) = &dir {
        cfg.install_dir = d.trim().to_string();
        cfg.sanitize();
        cfg.save()?;
    }
    let install_dir = cfg.effective_install_dir();
    let script = cfg.script("setup.py");
    if !script.is_file() {
        bail!("setup.py not found at {}", script.display());
    }
    let out_dir = AppConfig::home().join("state");
    std::fs::create_dir_all(&out_dir)?;
    let args_file = out_dir.join("setup.args.json");
    let out_file = out_dir.join("setup.out.json");
    let args_value = serde_json::json!({
        "install_dir": install_dir.to_string_lossy(),
        "components": components.map(|c| c.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>()),
        "cuda": !no_cuda,
        "torch_index": torch_index,
        "node": cfg.node,
        "npm": if cfg!(windows) { "npm.cmd" } else { "npm" },
        "out": out_file.to_string_lossy(),
    });
    ai_dub_core::util::write_json(&args_file, &args_value)?;
    let _ = std::fs::remove_file(&out_file);
    // Setup uses the system Python (the venv is created by the script itself).
    let program = if cfg.python.trim().is_empty() { "python" } else { cfg.python.trim() };
    let spec = script_spec(program, &script, &args_file, &out_file)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .timeout(Duration::from_secs(60 * 60 * 6));
    println!("installing ai-dub runtime into {}", install_dir.display());
    println!("  (venv, Python packages, openhongguo, VoxCPM2 / Whisper / cam++ models)\n");
    let mut last_pct = -1i32;
    let res = run_helper(&spec, |p, m| {
        let pct = (p * 100.0).round() as i32;
        if json {
            return;
        }
        if pct != last_pct || !m.is_empty() {
            last_pct = pct;
            println!("  [{pct:>3}%] {m}");
        }
    })
    .await;
    let _ = std::fs::remove_file(&args_file);
    let value: Option<Value> = ai_dub_core::util::read_json(&out_file).ok();
    match value {
        Some(v) if json => {
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Some(v) => {
            let success = v.get("success").and_then(|x| x.as_bool()).unwrap_or(false);
            if let Some(comps) = v.get("components").and_then(|c| c.as_object()) {
                println!();
                for (name, c) in comps {
                    let ok = c.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                    println!("  [{}] {name}: {}", if ok { "ok" } else { "!!" }, c.get("message").and_then(|m| m.as_str()).unwrap_or(""));
                    if !ok {
                        if let Some(detail) = c.get("detail").and_then(|d| d.as_str()) {
                            if !detail.trim().is_empty() {
                                for line in detail.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev() {
                                    println!("         {line}");
                                }
                            }
                        }
                    }
                }
                println!("\n{}", if success { "setup complete — run `ai-dub doctor --deep` to verify." } else { "setup finished with failures — fix the components above and re-run `ai-dub setup`." });
            }
            println!("manifest: {}", v.get("manifest").and_then(|m| m.as_str()).unwrap_or(""));
        }
        None => {
            if let Err(e) = res {
                bail!("setup failed: {e}");
            }
            bail!("setup exited without writing {}", out_file.display());
        }
    }
    Ok(())
}

async fn cmd_doctor(cfg: &AppConfig, mut args: Vec<String>) -> anyhow::Result<()> {
    let json = take_flag(&mut args, "--json");
    let deep = take_flag(&mut args, "--deep");
    let report = run_doctor(cfg, deep || !json).await;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", report.render());
    }
    let _: Option<DoctorReport> = None;
    Ok(())
}

fn cmd_config(cfg: &mut AppConfig, mut args: Vec<String>) -> anyhow::Result<()> {
    let show = take_flag(&mut args, "--show");
    let json = take_flag(&mut args, "--json");
    if take_flag(&mut args, "--languages") {
        for (code, label) in KNOWN_LANGUAGES {
            let engine = if AppConfig::is_voxcpm_language(code) { "VoxCPM2 clone (or edge-tts fallback)" } else { "edge-tts fixed voice per speaker" };
            println!("  {code:<3} {label:<18} {engine}");
        }
        return Ok(());
    }
    let mut changed = false;
    while let Some(pair) = take_opt(&mut args, "--set") {
        let Some((key, value)) = pair.split_once('=') else {
            bail!("--set expects key=value, got `{pair}`");
        };
        let v = Value::String(value.to_string());
        match key.trim() {
            "deepseek_api_key" => cfg.deepseek_api_key = value.to_string(),
            "deepseek_base_url" => cfg.deepseek_base_url = value.to_string(),
            "deepseek_model" => cfg.deepseek_model = value.to_string(),
            "target_language" => cfg.target_language = value.to_string(),
            "source_language" => cfg.source_language = value.to_string(),
            "install_dir" => cfg.install_dir = value.to_string(),
            "python" => cfg.python = value.to_string(),
            "node" => cfg.node = value.to_string(),
            "ffmpeg" => cfg.ffmpeg = value.to_string(),
            "ffprobe" => cfg.ffprobe = value.to_string(),
            "scripts_dir" => cfg.scripts_dir = value.to_string(),
            "step_mode" => cfg.step_mode = value == "true" || value == "1",
            "asr.model" => cfg.asr.model = value.to_string(),
            "asr.fallback_model" => cfg.asr.fallback_model = value.to_string(),
            "asr.device" => cfg.asr.device = value.to_string(),
            "asr.compute_type" => cfg.asr.compute_type = value.to_string(),
            "tts.engine" => cfg.tts.engine = value.to_string(),
            "tts.device" => cfg.tts.device = value.to_string(),
            "tts.voxcpm_dir" => cfg.tts.voxcpm_dir = value.to_string(),
            "tts.model_path" => cfg.tts.model_path = value.to_string(),
            "tts.max_speedup" => cfg.tts.max_speedup = value.parse().context("tts.max_speedup must be a number")?,
            "tts.edge_rate" => cfg.tts.edge_rate = value.to_string(),
            "mix.encoder" => cfg.mix.encoder = value.to_string(),
            "mix.duck_db" => cfg.mix.duck_db = value.parse().context("mix.duck_db must be a number")?,
            "mix.burn_subtitles" => cfg.mix.burn_subtitles = value == "true" || value == "1",
            "mix.overlap_encode" => cfg.mix.overlap_encode = value == "true" || value == "1",
            "mix.crf" => cfg.mix.crf = value.parse().context("mix.crf must be a number")?,
            "audit.strict" => cfg.audit.strict = value == "true" || value == "1",
            "power.enabled" => cfg.power.enabled = value == "true" || value == "1",
            other => bail!("unknown config key `{other}` (try: ai-dub config --show)"),
        }
        let _ = v;
        changed = true;
        println!("set {key} = {}", if key == "deepseek_api_key" { "***" } else { value });
    }
    if changed {
        cfg.sanitize();
        cfg.save()?;
    }
    if show || json || changed {
        if json {
            println!("{}", serde_json::to_string_pretty(&cfg.redacted())?);
        } else {
            println!("config: {}", AppConfig::config_path().display());
            println!("{}", serde_json::to_string_pretty(&cfg.redacted())?);
        }
    } else {
        println!("usage: ai-dub config [--show] [--set key=value ...] [--languages]");
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    // Global --home must be handled before anything reads AppConfig::home().
    if let Some(pos) = argv.iter().position(|a| a == "--home") {
        argv.remove(pos);
        if pos < argv.len() {
            let home = argv.remove(pos);
            std::env::set_var("AI_DUB_HOME", home);
        }
    }
    if argv.is_empty() || argv[0] == "-h" || argv[0] == "--help" || argv[0] == "help" {
        println!("{HELP}");
        return;
    }
    let cmd = argv.remove(0);
    let mut cfg = AppConfig::load();
    let result: anyhow::Result<()> = match cmd.as_str() {
        "browse" | "list" => cmd_browse(argv).await,
        "search" => cmd_search(&cfg, argv).await,
        "series" | "load" => cmd_series(&cfg, argv).await,
        "episodes" => cmd_episodes(&cfg, argv).await,
        "resolve" => cmd_resolve(&cfg, argv).await,
        "download" => cmd_download(&cfg, argv).await,
        "run" => cmd_run(&cfg, argv).await,
        "status" => cmd_status(&cfg, argv).await,
        "setup" | "install" => cmd_setup(&mut cfg, argv).await,
        "doctor" => cmd_doctor(&cfg, argv).await,
        "config" => cmd_config(&mut cfg, argv),
        other => Err(anyhow!("unknown command `{other}` — run `ai-dub --help`")),
    };
    if let Err(e) = result {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}
