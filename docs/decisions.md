# ai-dub Technical Decisions & Design Notes

## 1. Architecture & Modular Rust Crates
`ai-dub` is structured as a Cargo workspace with 11 specialized crates:
- **`ai-dub-core`**: Configuration (`AppConfig`), filesystem paths (`SeriesPaths`), step definitions (`StepId`), episode state machines, and pipeline events (`PipelineEvent`).
- **`ai-dub-downloader`**: HTTP scraping of hongguoduanju.com category feeds (`BrowsePage`), cover image caching, and invocation of the `openhongguo` Node SDK.
- **`ai-dub-subs`**: Subtitle manipulation, SRT parsing, and audit rule validation (max line length, max characters per second).
- **`ai-dub-audio`**: FFmpeg media extraction, CENC decryption (`-decryption_key`), and audio mixing (ducking original audio ~-15 dB under TTS).
- **`ai-dub-asr`**: faster-whisper speech recognition runner.
- **`ai-dub-diarize`**: cam++ speaker embedding extraction and clustering (`voices/spkN_ref.wav`).
- **`ai-dub-translate`**: DeepSeek API client for translation batches, glossary building, and character name mapping.
- **`ai-dub-tts`**: VoxCPM2 zero-shot voice cloning runner with `edge-tts` fallback.
- **`ai-dub-pipeline`**: Orchestration engine implementing the 9-stage pipeline, `spawn_run` thread with async control message handling (`Pause`, `Resume`, `Cancel`, `Retry`, `Skip`), and system doctor diagnostics.
- **`ai-dub-cli`**: Headless CLI tool exposing all workspace capabilities.
- **`ai-dub-app`**: GPUI 0.3 hardware-accelerated desktop application.

---

## 2. Helper Contract & IPC
Python and Node helpers communicate with the Rust backend via stateless JSON input/output files and stdout progress reporting:
- Args are written to a temp JSON file; paths are passed via `--args <path> --out <path>`.
- Helpers print `PROGRESS {"progress": 0.5, "message": "..."}` lines to stdout, captured by `run_helper` and surfaced live to the UI and CLI.
- On completion, helpers write a structured JSON result `{ok: true, ...}` or `{ok: false, error: {...}}`.

---

## 3. First-Run Setup & Custom Runtime Location
To ensure clean portability and avoid polluting project source trees:
- The user picks an **install directory** (default `%LOCALAPPDATA%\ai-dub\runtime`).
- `scripts/setup.py` creates a private Python venv, installs required packages (`torch`, `faster-whisper`, `voxcpm`, `edge-tts`, `funasr`), installs the `openhongguo` npm package, and downloads required model weights (`faster-whisper large-v3`, `VoxCPM2`, `cam++`).
- The desktop app's **Setup screen** provides a live progress bar, component-level success/failure badges, and a **Verify installation** doctor check.

---

## 4. GPUI 0.3 Desktop UI
- **Hardware-accelerated rendering**: Uses GPUI 0.3 for crisp UI rendering with zero browser overhead.
- **Patched toolchain**: Vendored `gpui` and `gpui-macros` with local fixes for Rust 1.99.1 compatibility (`trim_prefix_suffix`, `DropGuard`).
- **Bundled Fonts**: Inter (Regular, Medium, SemiBold, Bold) and JetBrains Mono (Regular, Medium, Bold) embedded directly into the binary via `include_bytes!` and registered on startup.
- **State management**: Entity-driven screens (Setup, Dashboard, Series detail, Run dashboard with 9-stage episode grid and activity log tail, Settings) communicating through Tokio channels and GPUI reactive hooks.
