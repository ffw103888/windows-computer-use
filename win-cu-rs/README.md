# win-cu-rs — Native Rust Windows Computer Use & UI/Design QA MCP Engine

[![Rust Native](https://img.shields.io/badge/Rust-Native%20Single%20Binary-DEA584?logo=rust&logoColor=white)](Cargo.toml)
[![Binary Size](https://img.shields.io/badge/Binary-2.70%20MB-22C55E)](https://github.com/ffw103888/windows-computer-use/releases/tag/v0.2.0)
[![Unit Tests](https://img.shields.io/badge/Cargo%20Tests-54%20Passed-22C55E)](crates)
[![MCP Tools](https://img.shields.io/badge/MCP%20Tools-18-10B981)](crates/cu-mcp-server/src/tools.rs)
[![Release](https://img.shields.io/badge/Release-v0.2.0-6366F1)](https://github.com/ffw103888/windows-computer-use/releases/tag/v0.2.0)
[![License](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-F59E0B)](Cargo.toml)

> **零 Python 依赖、零 tokio、单文件 2.70 MB 的 Windows 原生桌面控制与 UI/设计走查 MCP 引擎（Antigravity / MCP 客户端开箱即用）。**  
> **Zero-Python, zero-tokio, 2.70 MB single-binary native Rust Windows desktop automation & UI/Design QA MCP engine.**

---

## 核心亮点 / Key Highlights

- **极致轻量单文件**：Release 版 `win-cu-mcp.exe` 仅 **2.70 MB（2,834,944 bytes）**，无需 Python、虚拟环境或额外运行时，直接下载即用。
- **确定性 RAII 防卡键（`InputGuard` + `KeyHold`）**：所有按住的键盘修饰键与鼠标按键绑定到 Rust RAII 句柄，保留 `panic = "unwind"` + `catch_unwind`，无论报错、超时还是 panic，均按严格 LIFO 逆序自动抬起，配合鼠标甩左上角 `(0,0)` / `Pause` / `Ctrl+Alt+Shift+Q` 物理 Kill-Switch。
- **四坐标空间 + DPI V2 + DWM 去阴影**：显式 `Last` / `Window` / `Desktop` / `Px` 四坐标空间，`DWMWA_EXTENDED_FRAME_BOUNDS` 消除 7px 透明阴影，实测在 `3440×1392` 超宽屏 Electron 设计软件中 0px 偏移。
- **混合感知与设计师 QA 原语**：
  - 手写 `windows 0.58` `IUIAutomationCacheRequest` 缓存扫描 + 3×3 区域探测 + 线程安全 `AdaptiveUiaCache`；
  - 原生 WinRT `Windows.Media.Ocr`（暗色反相增强 / 2×2 分块重试 / CJK 空格折叠 / `|` 或查询与模糊匹配）；
  - `rayon` 多核 ZNCC 图标模板匹配 + NMS、纯 Rust 无外部字体依赖的 SoM 编号红框与 0..1000 网格渲染；
  - **设计师专属**：精确吸管 `desktop_pick_color`（RGB / `#RRGGBB`）、设计稿 vs 网页 `desktop_pixel_diff`（支持差异热力图 PNG 落盘与内联回传）、以及 32-bit BGRA `CF_DIB`（保留 Alpha 透明通道）+ `PNG` 双格式剪贴板写入。
- **高风险输入预览与感知-执行-验证闭环**：`desktop_click` / `desktop_type` / `desktop_hotkey` / `desktop_drag` 支持 `dry_run=true` 返回解析后的目标、按键与 `win32_input_sent=false` 预览；`desktop_click` / `desktop_type` 支持 `verify=true` + `max_retries`，通过局部 ROI 前后抓帧与 MAD 帧差自动确认 `visual_change_detected`。
- **应用语义适配层（v0.2.0 PoC）**：新增 `cu-adapters` crate 与 `desktop_app_script`，Photoshop COM `DoJavaScript` 优先复用 ROT 中已运行实例并优雅处理未安装/不可用状态；`dry_run=true` 绝不触碰 COM。
- **持久化 Rhai 脚本引擎（`desktop_run_code`）**：跨轮变量持久存活 + `inspect()` 选择性投影，内置操作数上限（`500,000` ops）与 30s 墙钟看门狗双保险；预留 `monty` feature gate。

---

## 快速开始 / Quick Start

### 方式一：直接下载预编译单文件（推荐）
1. 前往 [Release v0.2.0](https://github.com/ffw103888/windows-computer-use/releases/tag/v0.2.0) 下载 `win-cu-mcp.exe`（2.70 MB）。
2. 复制 [`plugin/`](plugin/) 目录到 Antigravity 插件目录（`%USERPROFILE%\.gemini\config\plugins\win-cu-rs\`），并将 `mcp_config.json` 中的 `command` 改为你本地的 `win-cu-mcp.exe` 绝对路径：
```json
{
  "mcpServers": {
    "win-cu-rs": {
      "command": "C:\\path\\to\\win-cu-mcp.exe",
      "args": [],
      "env": {
        "RUST_LOG": "info"
      }
    }
  }
}
```
3. 重启或新开 Antigravity 会话，即可挂载全部 **18 个 MCP 工具**。

### 方式二：从源码编译（Windows 10/11 + Rust 1.78+）
```powershell
cd win-cu-rs
cargo test --workspace
cargo build --release --bin win-cu-mcp
# 产物位于 target\release\win-cu-mcp.exe
```

---

## 18 个 MCP 工具一览

| 分类 | 工具 | 说明 |
| :--- | :--- | :--- |
| **窗口治理** | `desktop_windows` | `list` / `focus` / `close`（`WM_CLOSE`）/ `detect_modal`（`<1ms` 零 OCR 弹窗探测），支持 `hwnd` 或 `process_name`/`title_contains` 自动解析 |
| **视觉感知** | `desktop_observe` | 抓屏（DXGI → WGC → GDI 兜底）+ 缓存 UIA + 可选 WinRT OCR + SoM 编号红框（`draw_som`）+ 0..1000 网格（`draw_grid`）+ 帧差去重 |
| **零图语义** | `desktop_find_text` / `desktop_click_text` / `desktop_wait_text` | 混合 UIA + WinRT OCR 找字/点击/等待，支持 `|` 或查询与模糊匹配，零截图 Token 消耗 |
| **精准交互** | `desktop_click` / `desktop_type` / `desktop_hotkey` / `desktop_drag` / `desktop_scroll` / `desktop_batch` / `desktop_wait` | 支持 `element_id` 与四坐标空间、中文 Unicode/剪贴板粘贴、自动关 IME、修饰键原子拖拽（如 `Space+Drag`） |
| **持久化代码** | `desktop_run_code` / `desktop_reset` | 持久化 Rhai 运行时 + `inspect()` 投影 + 操作上限/墙钟看门狗双保险 + 异常 LIFO 自动释键 |
| **设计师 QA** | `desktop_clipboard` / `desktop_pick_color` / `desktop_pixel_diff` | `formats` / `set_image`（`CF_DIB`+`PNG` 双格式保留 Alpha）、RGB/`#RRGGBB` 吸管、差异热力图 PNG 落盘与内联回传 |
| **应用语义适配** | `desktop_app_script` | Photoshop COM `DoJavaScript` JSX PoC；支持 `dry_run` 预览、运行中实例 ROT 复用、未安装时干净返回 `Unavailable` |

---

## v0.2.0 新增验证

- `cargo test --workspace`：**49 个单元测试 + 5 个 Windows 集成测试（合计 54）全部通过**。
- 集成测试覆盖：MCP `initialize`（`0.2.0`）+ 18 工具 schema、`WINDOW_NOT_FOUND`、四类高风险输入 `dry_run`、50 轮 Rhai 稳定性、ops-cap/墙钟看门狗拦截、`cua_release_held()==0`、`CF_DIB+PNG` 剪贴板 round-trip 与原文字恢复。
- Windows CI：`.github/workflows/ci-win-cu-rs.yml` 在 `windows-latest` 执行 fmt、workspace 测试与 release 单文件构建。

## 真机实测基准（v0.1.0，历史数据）

完整压测日志与热力图见 [`docs/benchmarks/v0.1.0-stress-test.md`](docs/benchmarks/v0.1.0-stress-test.md)：

| 压测项目 | 核心实测数据 | 结果 |
| :--- | :--- | :---: |
| **A. MasterGo 莫高设计全流程（3440×1392）** | 精确绘制 `320×200` 卡片（0px 误差）+ `#2D6CDF` 填充（吸管实测 `rgb(45,108,223)` 0 误差）+ `Space+Drag` 平移 300px 零卡键 + `pixel_diff` 热力图 PNG 落盘回传 | **PASS** |
| **B. 跨软件双格式剪贴板 + Rhai 串联** | `CF_DIB + PNG` 双格式写入验证；单轮 Rhai 串联记事本仅 `237 ms`（`detect_modal` 仅 **`0.495 ms`**） | **PASS** |
| **C. 50 轮长链路稳定性 + 看门狗** | 50 轮总耗时 **`844 ms`（16.9 ms/轮）**；句柄增量 `+13`、内存 `-14.53 MB` 零泄漏；`while true {}` `17 ms` 拦截，慢循环 `30017 ms` 精准命中 30s 墙钟看门狗，`cua_release_held() == 0` | **PASS** |

---

## Workspace 结构

- `crates/cu-core`：四坐标几何、DPI V2、DWM 窗口治理、RAII `InputGuard`、DXGI/WGC/GDI 抓屏、物理 Kill-Switch、双格式剪贴板。
- `crates/cu-perception`：缓存 UIA 扫描与 3×3 区域探测、`AdaptiveUiaCache`、WinRT OCR、MAD 帧差、`rayon` ZNCC 模板匹配、SoM 渲染、`pixel_diff`。
- `crates/cu-sandbox`：`ScriptRuntime` 双轨抽象、持久化 `RhaiRuntime`（默认）与 `monty` feature gate。
- `crates/cu-adapters`：应用语义适配层；v0.2.0 包含 Photoshop COM `DoJavaScript` PoC。
- `crates/cu-engine`：`DesktopEngine` 核心调度器（实现 `CuaApi`）。
- `crates/cu-mcp-server`：零 `tokio` 同步 stdio JSON-RPC 2.0 MCP Server（`win-cu-mcp.exe`）。
- `plugin/`：Antigravity 插件清单、规则与 Skill。

详见 [`CHANGELOG.md`](CHANGELOG.md)。
