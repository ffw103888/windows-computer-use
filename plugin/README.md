# Windows Computer Use (Antigravity Plugin)

Lightweight Windows desktop GUI automation engine and Antigravity MCP plugin.

## Features
- **Per-Monitor DPI Aware V2** + DWM extended frame bounds (eliminates 125%/150% scaling drift and 7px shadow offsets)
- **Fast Cache-Backed UI Automation** (`UIAutomationCore.dll` via `comtypes` + `IUIAutomationCacheRequest`) with WPF/Electron pruning, same-PID popup/context-menu capture, icon `HelpText` tooltip extraction, and checkbox toggle states
- **Set-of-Marks (SoM) Vision + ROI 1:1 Zoom + 0..1000 Coordinate Grid**
- **Full Chinese & Unicode Input** (`SendInput(KEYEVENTF_UNICODE)` + clipboard snapshot paste)
- **Batched Actions & Frame-Diff Deduplication** to protect LLM context window
- **Physical Kill-Switch & Human-Takeover Guard** (top-left corner / `Pause` / `Ctrl+Alt+Shift+Q`)

## Source Code
See the repository root (`src/win_cu/`) and main `README.md` for installation and usage.
