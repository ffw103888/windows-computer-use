# GeoScene Pro 6.1 管线追踪网络全栈演示示例

本目录存放了使用 **`windows-computer-use`** 完成端到端纯 GUI 实战演示的精简前端与代码参考（已脱敏，不含任何密钥、内部服务器地址、本地数据库凭据或大体积音视频文件）。

## 包含内容

- [web/live_demo.html](web/live_demo.html)：基于 ArcGIS Maps SDK for JavaScript 4.30 的管线追踪前端页面（含点要素不传 `percentAlong`、线要素传 `0.5` 的 `TraceNetworkServer/trace` 完整调用示例；使用前请把 `SERVICE_BASE` 替换为你自己的 GeoScene / ArcGIS Enterprise 服务地址）。
- [docs/trace_network_explainer.html](docs/trace_network_explainer.html)：3 页交互式 HTML 原理速览页（支持方向键翻页）。
- [scripts/pure_gui_example.py](scripts/pure_gui_example.py)：在 `desktop_run_code` 中以纯 GUI 方式操控 GeoScene Pro 地理处理面板的最小示例，演示如何默认全速操作、按需开启 `cua.demo` 录屏与文档导出。

## 实测耗时参考（纯桌面 GUI 操作）

在 1920×1040 分辨率下，跨 **GeoScene Pro 6.1 ↔ Chrome ↔ VS Code** 三款桌面软件完成全部 3 幕零脚本绕行实操：
- **带拟人减速与讲解停顿**：合计 **9 分 12 秒**（`552 秒`）
- **常规自动填参节奏（`clear_first=True`）**：约 **6 – 7 分钟**，基本持平熟练 GIS 工程师手工点完同一套流程的耗时。
