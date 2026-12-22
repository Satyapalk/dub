# ai-dub — AI Short Drama Translator & Dubber

A Rust + GPUI desktop application and robust backend pipeline for browsing AI short dramas from [hongguoduanju.com](https://hongguoduanju.com), downloading episodes, auto-translating dialogue, and dubbing each original actor's voice via speaker diarization + voice cloning.

---

## Architecture & Features

1. **Dashboard & Browse Catalog**: Live feed from hongguoduanju.com with category tabs, cover art caching, series metadata, episode grids with public/locked window detection, and title search.
2. **First-Run Setup & Custom Runtime Location**:
   - Everything installs into a user-customizable runtime folder (default `%LOCALAPPDATA%\ai-dub\runtime` or custom directory).
   - Manages its own Python virtual environment, Node helper (`openhongguo`), model weights (`faster-whisper large-v3`, `VoxCPM2` voice cloning, `cam++` speaker embeddings), and tool dependencies without polluting the project tree.
3. **End-to-End Dubbing Pipeline (9 Stages)**:
   - `download` (SDK + public web fallback + CENC decryption)
   - `audio` (extract 48 kHz mono wav)
   - `transcript` (faster-whisper ASR yielding original `.srt`)
   - `diarize` (cam++ embeddings + speaker clustering)
   - `translate` (DeepSeek batch translation + glossary + character naming)
   - `tts` (VoxCPM2 zero-shot voice cloning per speaker + edge-tts fallback)
   - `audit` (SRT line length & reading speed checks → report JSON with amber/red badges)
   - `mix` (duck original audio ~-15 dB under TTS, burn translated subtitles)
   - `encode` (NVENC / libx264 encoding with background overlap encode)
4. **Desktop UI (Rust + GPUI)**:
   - Built with GPUI 0.3 (hardware-accelerated immediate-mode UI).
   - 5 screens: **Setup**, **Browse Dashboard**, **Series Detail**, **Run Dashboard** (live 9-stage episode board, pause/resume/retry/skip gates, activity log tail), and **Settings**.
   - Fully bundled Inter and JetBrains Mono typography.
5. **CLI & Python/Node Helpers**:
   - Comprehensive CLI (`ai-dub-cli`) for headless runs, status checks, and first-run diagnostics (`ai-dub doctor`).
   - Plain Python and Node helper scripts following strict JSON contracts.

---

## Workspace Layout

```
ai-dub/
├── Cargo.toml                  # Workspace root
├── crates/
│   ├── core/                   # Config, paths, state models, step definitions, events
│   ├── downloader/             # Hongguoduanju site scraper, openhongguo SDK helper, cover cache
│   ├── subs/                   # SRT subtitle parser, audit checks, formatting
│   ├── audio/                  # FFmpeg audio extraction, CENC decryption, ducking & mixing
│   ├── asr/                    # faster-whisper speech recognition runner
│   ├── diarize/                # cam++ speaker diarization & embedding clustering
│   ├── translate/              # DeepSeek translation batcher & character mapping
│   ├── tts/                    # VoxCPM2 zero-shot clone & edge-tts synthesis runner
│   ├── pipeline/               # 9-stage orchestrator, runner thread, doctor diagnostics
│   ├── cli/                    # Headless CLI (`ai-dub-cli`)
│   └── app/                    # GPUI desktop app (`ai-dub-desktop`)
├── scripts/                    # Python & Node helper scripts (setup.py, asr.py, hongguo.mjs, etc.)
└── vendor/                     # Patched GPUI & gpui-macros for Rust 1.99.1 compatibility
```

---

## Getting Started

### 1. Build the Desktop App
```bash
cargo build -p ai-dub-app
```
The compiled binary is at `target/debug/ai-dub-desktop.exe` (or release via `--release`).

### 2. Launch the Desktop App
```bash
cargo run -p ai-dub-app
```
On first launch (or when runtime dependencies are missing), `ai-dub` opens the **Setup screen**, allowing you to pick your custom install directory and choose whether to install CUDA wheels, the Node helper, and model weights.

### 3. Run Headless via CLI
```bash
cargo run -p ai-dub-cli -- doctor
cargo run -p ai-dub-cli -- browse --tab recommended
```
