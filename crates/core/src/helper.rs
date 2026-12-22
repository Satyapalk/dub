use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::util::tail_chars;

/// Helper-process contract used by every Python/Node script:
///  * arguments are passed through JSON files (`--args <args.json> --out <out.json>`),
///  * stdout lines of the form `PROGRESS {"progress":0.0..1.0,"message":"..."}` are
///    forwarded to `on_progress`,
///  * a non-zero exit code is an error; stderr tail is included for diagnostics.
#[derive(Clone, Debug)]
pub struct HelperSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub timeout: Option<Duration>,
}

impl HelperSpec {
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
            cwd: None,
            env: Vec::new(),
            timeout: None,
        }
    }

    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Append a list of environment variables (e.g. `AppConfig::helper_env`).
    pub fn with_envs(mut self, envs: &[(String, String)]) -> Self {
        for (k, v) in envs {
            self.env.push((k.clone(), v.clone()));
        }
        self
    }
}

#[derive(Debug, Error)]
pub enum HelperError {
    #[error("failed to start helper `{program}`: {message}")]
    Spawn { program: String, message: String },
    #[error("helper exited with {detail}: {stderr}")]
    Exit {
        program: String,
        detail: String,
        stderr: String,
    },
    #[error("helper `{program}` timed out after {secs}s: {stderr}")]
    Timeout {
        program: String,
        secs: u64,
        stderr: String,
    },
    #[error("helper io error: {0}")]
    Io(String),
}

#[derive(Deserialize)]
struct ProgressLine {
    #[serde(default)]
    progress: f32,
    #[serde(default)]
    message: String,
}

/// Run a helper to completion, streaming `PROGRESS` lines into `on_progress`.
pub async fn run_helper<F>(spec: &HelperSpec, mut on_progress: F) -> Result<(), HelperError>
where
    F: FnMut(f32, String),
{
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| HelperError::Spawn {
        program: spec.program.clone(),
        message: e.to_string(),
    })?;

    let stdout = child.stdout.take().ok_or_else(|| HelperError::Io("no stdout".into()))?;
    let stderr = child.stderr.take().ok_or_else(|| HelperError::Io("no stderr".into()))?;

    // Collect the tail of stderr in the background.
    let stderr_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        let mut tail: VecDeque<String> = VecDeque::new();
        while let Ok(Some(line)) = reader.next_line().await {
            if tail.len() >= 40 {
                tail.pop_front();
            }
            tail.push_back(line);
        }
        tail.into_iter().collect::<Vec<_>>().join("\n")
    });

    let deadline = spec.timeout.map(|t| tokio::time::Instant::now() + t);
    let mut reader = BufReader::new(stdout).lines();
    let mut timed_out = false;
    loop {
        let next = if let Some(dl) = deadline {
            match tokio::time::timeout_at(dl, reader.next_line()).await {
                Ok(res) => res,
                Err(_) => {
                    timed_out = true;
                    break;
                }
            }
        } else {
            reader.next_line().await
        };
        match next {
            Ok(Some(line)) => {
                if let Some(rest) = line.strip_prefix("PROGRESS ") {
                    if let Ok(p) = serde_json::from_str::<ProgressLine>(rest) {
                        on_progress(p.progress, p.message);
                    }
                }
            }
            Ok(None) => break,
            Err(e) => return Err(HelperError::Io(e.to_string())),
        }
    }

    if timed_out {
        let _ = child.kill().await;
        let stderr_text = stderr_task.await.unwrap_or_default();
        return Err(HelperError::Timeout {
            program: spec.program.clone(),
            secs: spec.timeout.map(|t| t.as_secs()).unwrap_or(0),
            stderr: tail_chars(&stderr_text, 1200),
        });
    }

    let status = child.wait().await.map_err(|e| HelperError::Io(e.to_string()))?;
    let stderr_text = stderr_task.await.unwrap_or_default();
    if !status.success() {
        let detail = match status.code() {
            Some(code) => format!("exit code {code}"),
            None => "a signal".to_string(),
        };
        return Err(HelperError::Exit {
            program: spec.program.clone(),
            detail,
            stderr: tail_chars(stderr_text.trim(), 1500),
        });
    }
    Ok(())
}

/// Run a helper to completion and return its full stdout (used by diagnostics probes
/// such as the Python package check). Stderr is only surfaced on failure.
pub async fn run_helper_capture(spec: &HelperSpec) -> Result<String, HelperError> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let child = cmd.spawn().map_err(|e| HelperError::Spawn {
        program: spec.program.clone(),
        message: e.to_string(),
    })?;
    let wait = child.wait_with_output();
    let output = match spec.timeout {
        Some(t) => match tokio::time::timeout(t, wait).await {
            Ok(res) => res.map_err(|e| HelperError::Io(e.to_string()))?,
            Err(_) => {
                return Err(HelperError::Timeout {
                    program: spec.program.clone(),
                    secs: spec.timeout.map(|d| d.as_secs()).unwrap_or(0),
                    stderr: String::new(),
                })
            }
        },
        None => wait.await.map_err(|e| HelperError::Io(e.to_string()))?,
    };
    if !output.status.success() {
        let detail = match output.status.code() {
            Some(code) => format!("exit code {code}"),
            None => "a signal".to_string(),
        };
        return Err(HelperError::Exit {
            program: spec.program.clone(),
            detail,
            stderr: tail_chars(String::from_utf8_lossy(&output.stderr).trim(), 1200),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Standard `--args <file> --out <file>` invocation for a Python/Node script.
pub fn script_spec(program: &str, script: &std::path::Path, args_file: &std::path::Path, out_file: &std::path::Path) -> HelperSpec {
    HelperSpec::new(
        program.to_string(),
        vec![
            script.to_string_lossy().to_string(),
            "--args".into(),
            args_file.to_string_lossy().to_string(),
            "--out".into(),
            out_file.to_string_lossy().to_string(),
        ],
    )
}
