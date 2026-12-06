# Windows Computer Use

<p align="center">
  <strong>English</strong> |
  <a href="README.zh-CN.md">简体中文</a> |
  <a href="README.ja.md">日本語</a> |
  <a href="README.fr.md">Français</a> |
  <a href="README.de.md">Deutsch</a>
</p>

> **Lightweight, precise, context-efficient Windows desktop automation MCP engine.**  
> Pure desktop control with zero overhead by default — and when you need tutorials or SOP manuals, opt into human-paced video capture, annotated screenshots, voiceover, and Word export on demand.

[![Python 3.11+](https://img.shields.io/badge/Python-3.11%2B-3776AB?logo=python&logoColor=white)](pyproject.toml)
[![Platform Windows](https://img.shields.io/badge/Platform-Windows%2010%2F11-0078D6?logo=windows&logoColor=white)](src/win_cu)
[![MCP Ready](https://img.shields.io/badge/Protocol-MCP-10B981)](src/win_cu/mcp_server.py)
[![Tests](https://img.shields.io/badge/Unit%20Tests-23%20Passed-22C55E)](tests/test_core.py)
[![Release](https://img.shields.io/badge/Release-v0.5.0-6366F1)](pyproject.toml)

---

## Real-World Showcase (GeoScene Pro 6.1 + VS Code + Chrome, Zero Script Shortcuts)

All screenshots below come from a **100% pure-GUI desktop automation run** across three native Windows applications (no hidden backend shortcut scripts — the agent directly drew road pipelines & snapped valves over satellite imagery, executed 9 Geoprocessing tools in the GUI pane, enabled public sharing, switched to VS Code to live-code the ArcGIS JS 4.30 client, and verified the live `9 elements / 4 pipes` trace highlight in Chrome):

| 1. Tracing Pipes & Snapping Valves in GeoScene Pro | 2. Pure-GUI Geoprocessing Topology QC & Trace Network |
| :---: | :---: |
| ![GeoScene Pro Road Tracing](docs/assets/01_pro_road_tracing.jpg) | ![GeoScene Pro Pure GUI Geoprocessing](docs/assets/02_pro_pure_gui_gp.jpg) |
| **3. Live-Coding ArcGIS JS 4.30 in VS Code** | **4. Live Browser Trace Highlight (9 Elements / 155 ms)** |
| ![VS Code Live Coding](docs/assets/03_vscode_live_coding.jpg) | ![Chrome Live Trace Highlight](docs/assets/04_web_trace_result.jpg) |

> Sanitized frontend demo, interactive HTML slides, and pure-GUI orchestration example 👉 [`examples/geoscene-trace-demo/`](examples/geoscene-trace-demo/)

---

## Why This Engine? Key Engineering Advantages

Typical computer-use agents send a full-resolution screenshot to an LLM on every click and guess raw pixel coordinates. On heavyweight Windows desktop apps (**GeoScene Pro / ArcGIS Pro, CAD, Office, video editors**), that blows out context within 10 steps, drifts under 125%/150% DPI scaling, garbles CJK text, and crawls.

**`windows-computer-use` solves these pain points at the Windows OS layer:**

1. **Hybrid Semantic + Visual Grounding (No Blind Pixel Guessing)**
   - **Per-Monitor DPI Aware V2 + DWM Extended Frame Bounds + Tooltip-Safe Coordinate Spaces (`v0.4.0`)**: eliminates 125%/150% scaling drift, Windows 7px shadow offsets, and hover-tooltip popup drift; supports explicit stateless `space="window"|"desktop"|"px"` plus `click_px`/`drag_px` helpers and dual `screen_center` / `window_norm_center` on every `TextMatch`.
   - **Cache-Backed & Adaptive UI Automation (`UIAutomationCore.dll`)**: prunes noisy WPF/Electron subtrees, captures same-PID popups/context menus, and **adaptively skips zero-UIA custom GPU windows** after 2 probes (saving 100–300 ms/step on engines like UE/Blender/Unity without hardcoding app names) while preserving native file dialogs.
   - **Native WinRT OCR + Dark-UI Tiled Upscale Fallback (`v0.4.0`) + Zero-OpenCV Icon Matching (`v0.5.0`)**: `desktop_find_text`, `desktop_click_text`, and `desktop_wait_text` run locally with **zero vision token cost** (with 2.5×–3.0× high-contrast / 2×2 tiled retry on miss); for textless toolbar icons (▶/■/`+`), `cua.find_icon` / `cua.click_icon` / `cua.crop_template` run ZNCC template matching with auto `cv2 → numpy → pure Pillow` fallback (~28 ms on 400×100 ROI with zero extra dependencies).
2. **DeepSeek-Style Persistent Code Execution (`desktop_run_code`) + `v0.5.0` Reliability & Speed Primitives**
   - Injects a persistent `cua` Python runtime supporting loops, conditionals, state waits, and multi-app switching — **compressing 20 LLM round-trips into 1 call** while projecting only selected text or ROI crops back via `inspect()`.
   - **Strict Focus, Safe Close & Zero-OCR Modal Guard (`v0.5.0`)**: `cua.focus(..., strict=True)` verifies real `GetForegroundWindow() == hwnd` (auto-retries via `AttachThreadInput`, reports `covered_by_title`), `cua.close_window()` sends safe `WM_CLOSE` with `IsWindow` polling, and `cua.handle_modal()` probes dialogs via pure Win32 in **~1.4 ms (0 OCR / 0 screenshots when no modal exists)**.
   - **~20 ms Fast Capture, Local Region Waits & Relative Mouse (`v0.5.0`)**: `cua.observe(include_uia=False, include_ocr="never")` captures 1920×1040 in **~20.6 ms** (~30 ms with `.jpg` export); `cua.wait_region_change()` / `cua.wait_region_settle()` replace blind `sleep()` without taskbar interference; `cua.mouse_move_rel(dx, dy)` unlocks mouse-locked 3D viewports, CAD orbit, games, and RDP via pure Win32 `MOUSEEVENTF_MOVE`.
   - Automatically releases all held mouse buttons and modifier keys in reverse order on error, plus a hardware kill-switch (top-left corner / `Pause` / `Ctrl+Alt+Shift+Q`) for instant human takeover.
3. **Rock-Solid CJK & Unicode Input**: `SendInput(KEYEVENTF_UNICODE)` plus lossless clipboard-snapshot paste handles long file paths and Chinese/Japanese/accented parameters cleanly.
4. **Strict Separation: Pure Control by Default, Recording Strictly Opt-In**
   - Normal calls (`desktop_click`, `desktop_type`, `desktop_run_code`) run at full speed with **zero video recording, zero TTS, and zero slowdown**.
   - Only when you explicitly start `desktop_demo(action="start", ...)` does it enable cubic-Bezier human cursor motion, StackShot red-box numbered PNGs, ffmpeg `1920×1040@30fps` capture, Word SOP manuals (`manual.docx`), crisp single-line ≤24-char ASS/SRT subtitles, and optional TTS/vocal EQ — with every output controlled by an independent boolean switch (`record_video`, `tts_voice`, `build_docx`, `mux_audio`, `burn_subtitles`).

---

## Real-World Speed Benchmarks

Measured on a full 3-act workflow across **GeoScene Pro 6.1** (complex WPF UI) + **Chrome** + **VS Code** (drawing 4 road pipes & 5 snapped valves, running 5 topology QC GP tools, 4 Trace Network & Branch Versioning GP tools, public web layer publishing, live-coding 30+ lines in VS Code, and live browser trace verification):

| Stage / Operation | Pure-GUI Time | Notes |
|---|---:|---|
| Fast `observe()` (`include_uia=False, include_ocr="never"`) | **~20.6 ms** (mem) / **~30.1 ms** (`.jpg`) | Persistent `mss` + lazy encode (`1920×1040`); `handle_modal()` **~1.4 ms** (0 OCR) |
| Pure-Pillow icon match (`400×100` ROI, `28×28` icon) | **~28.0 ms** | Zero OpenCV/NumPy dependency; `compute_frame_mad` **~0.32 ms** |
| Single UIA lookup / WinRT OCR localization | **~50 – 350 ms** | Local ROI crop, zero full-screen image tokens |
| Act 1: Drawing 4 pipes & snapping 5 valves over imagery | **80.5 s** | Includes snapping pauses & human-paced cursor |
| Act 2: 9 Geoprocessing tools + public Web Layer publish | **~4 – 6 min** | 3× faster using single-step `clear_first=True` input |
| Act 3: VS Code live coding + Chrome refresh & trace verify | **63.0 s** | Seamless multi-window focus switching |
| **Total 3-Act Pure Desktop Operation** | **9 min 12 s** (with demo pauses)<br>**~6 – 7 min** (standard automation) | **On par with an experienced GIS engineer clicking manually**, 100% reproducible |

> **Zero-UIA GPU Stress Test (Unreal Engine 5.5)**: Also verified end-to-end on UE 5.5's dark GPU-rendered Slate UI (`UIA = 0`) — built a playable 3D Sci-Fi FPS arena purely through GUI (4 compiled Blueprints with dragged node pins, 14 physics actors, PIE playtest), including **batch-configuring 14 actors (~100 numeric fields) in 69 seconds** via persistent `desktop_run_code`.

---

## MCP Tool Suite (16 Tools)

- **Windows & Perception**: `desktop_windows`, `desktop_observe` (Set-of-Marks / 1:1 ROI zoom / 0..1000 grid / frame-diff dedup)
- **Zero-Image Semantic Grounding**: `desktop_find_text`, `desktop_click_text`, `desktop_wait_text`
- **Precision Input & Control**: `desktop_click`, `desktop_type`, `desktop_hotkey`, `desktop_drag`, `desktop_scroll`, `desktop_batch`, `desktop_wait`, `desktop_clipboard`
- **Stateful Orchestration**: `desktop_run_code`, `desktop_reset`
- **Opt-In Demo / SOP Recorder (Off by Default)**: `desktop_demo` (`start` / `step` / `narrate` / `stop` / `status`)

---

## Quick Start

### 1. Install (Windows 10/11 + Python 3.11+)

```powershell
git clone https://github.com/gongzhang9396-ui/windows-computer-use.git
cd windows-computer-use

python -m venv .venv
.\.venv\Scripts\Activate.ps1

# Core desktop automation engine (recommended for everyday use)
pip install -e .

# Optional: Word SOP manual export (.docx)
pip install -e ".[demo]"
```

> If you plan to use optional video recording or audio muxing, make sure `ffmpeg` is on your `PATH` (e.g. `winget install Gyan.FFmpeg`).

### 2. Register as an MCP Server

See [`plugin/mcp_config.json`](plugin/mcp_config.json) to register in your MCP client (Antigravity, Claude Desktop, Cursor, etc.):

```json
{
  "mcpServers": {
    "windows-computer-use": {
      "command": "C:\\path\\to\\windows-computer-use\\.venv\\Scripts\\python.exe",
      "args": ["-m", "win_cu.mcp_server"],
      "env": {
        "PYTHONIOENCODING": "utf-8",
        "PYTHONUTF8": "1"
      }
    }
  }
}
```

### 3. (Optional) Local TTS Credentials (Never Committed)

Only needed if you opt into TTS narration / voice cloning inside `desktop_demo`:

- Option A: set the `MIMO_API_KEY` environment variable
- Option B: create `%USERPROFILE%\.win_cu_secrets.json`:
  ```json
  {
    "mimo_api_key": "YOUR_API_KEY_HERE",
    "default_voice_ref": "C:\\path\\to\\your_reference_voice.wav"
  }
  ```

### 4. Run Unit Tests

```powershell
python -m unittest discover -s tests -v
```

---

## Repository Structure

```text
windows-computer-use/
├── src/win_cu/               # Core engine (Win32 DPI / UIA / WinRT OCR / persistent REPL / opt-in demo recorder)
├── plugin/                   # Antigravity / MCP plugin manifest, rules, and skill definition
├── tests/                    # 23 core unit tests
├── benchmarks/               # GeoScene Pro 3D white-model benchmark & callout preview images
├── docs/assets/              # Sanitized showcase screenshots
├── examples/
│   └── geoscene-trace-demo/  # Sanitized 3-app pure-GUI Trace Network example
└── pyproject.toml
```

---

## Security & Scope

- **No Privilege Escalation**: elevated/UAC windows surface `ADMIN_UIPI_BLOCKED` cleanly — Windows UIPI boundaries are never bypassed.
- **Zero Secrets in Git**: contains no API keys, `.sde` database connections, personal voice recordings, or private hostnames.
- **Best-Fit Scope**: excels at enterprise desktop forms, menus, tool chains, cross-app workflows, and snap-assisted drawing; not intended for freehand pixel-level illustration.

---

## Acknowledgements & References

Special thanks to the **[LINUX DO](https://linux.do)** community for inspiring discussions and open-source AI/Computer Use sharing, as well as the following projects and ecosystems that inspired parts of this engine:

- **[deepseek-ai/deepseek-harness (`cua-mcp`)](https://github.com/deepseek-ai/deepseek-harness)** — Core inspiration for `desktop_run_code` (persistent Python REPL orchestration, selective `inspect()` context projection, and reverse-order held-input auto-release).
- **[orakulzero/agy-computer-use](https://github.com/orakulzero/agy-computer-use)** & **[CursorTouch/Windows-MCP](https://github.com/CursorTouch/Windows-MCP)** — Inspiration for native Windows UIA + Set-of-Marks grounding and lightweight MCP server integration.
- **[microsoft/UFO](https://github.com/microsoft/UFO)** & **[microsoft/OmniParser](https://github.com/microsoft/OmniParser)** — Inspiration for Windows GUI agent architecture, UIA pruning, and visual grounding on non-UIA canvases.
- **[rubenitx/stackshot](https://github.com/rubenitx/stackshot)** — Visual inspiration for the opt-in tutorial recorder's red-box numbered callout screenshots.
- **Core Open-Source Ecosystem**: [Model Context Protocol (`mcp`)](https://github.com/modelcontextprotocol/python-sdk), [`mss`](https://github.com/BoboTiG/python-mss), [Pillow](https://github.com/python-pillow/Pillow), [`comtypes`](https://github.com/enthought/comtypes), [`pywinrt`](https://github.com/pywinrt/pywinrt), [`python-docx`](https://github.com/python-openxml/python-docx), and [FFmpeg](https://ffmpeg.org/).
