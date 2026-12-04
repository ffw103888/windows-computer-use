"""Example: Pure-GUI GeoScene Pro Geoprocessing workflow via `windows-computer-use`.

Designed to run inside `desktop_run_code` (where `cua` is pre-loaded) or standalone via DesktopEngine.
By default this executes pure desktop automation with ZERO recording overhead.
Set `ENABLE_DEMO_RECORDING = True` to opt into human-paced cursor, red-box PNGs, MP4, and Word SOP export.
"""

from __future__ import annotations

import time

ENABLE_DEMO_RECORDING = False
DEMO_OUTPUT_DIR = "./demo_out"

# Replace with your own local Enterprise Geodatabase (.sde) dataset paths
SDE_FD = r"C:\GISData\your_connection.sde\RoadPipe_FD"
SDE_LINE = rf"{SDE_FD}\RoadPipeLine"
SDE_NODE = rf"{SDE_FD}\RoadPipeNode"
SDE_TOPO = rf"{SDE_FD}\RoadPipe_QC_Topo"


def px2n(px: int, py: int, w: int = 1920, h: int = 1040) -> tuple[int, int]:
    return int(round(px / w * 1000)), int(round(py / h * 1000))


def gp_open_tool(cua, query: str, exact_name: str | None = None, occurrence: int = 0) -> None:
    """Search and open a Geoprocessing tool purely through GeoScene Pro's GUI."""
    obs1 = cua.observe(scope="window", include_uia=True, include_ocr="never", region=[780, 190, 1000, 300])
    back = [e for e in obs1.elements if e.name == "后退"]
    if back:
        cua.click(element_id=back[0].id)
        time.sleep(0.3)

    obs2 = cua.observe(scope="window", include_uia=True, include_ocr="never", region=[780, 190, 1000, 300])
    search_box = [e for e in obs2.elements if getattr(e, "control_type", "") == "Edit" and "搜索" in e.name]
    if search_box:
        cua.type(query, element_id=search_box[0].id, clear_first=True, press_enter=True, method="clipboard")
    else:
        cua.observe(scope="window", include_uia=False, include_ocr="never")
        cua.type(query, x=850, y=210, clear_first=True, press_enter=True, method="clipboard")

    time.sleep(0.9)
    obs_res = cua.observe(scope="window", include_uia=True, include_ocr="never", region=[780, 190, 1000, 620])
    items = [e for e in obs_res.elements if getattr(e, "control_type", "") == "ListItem"]
    target = exact_name or query
    matches = [e for e in items if e.name == target] or [e for e in items if target in e.name]
    if not matches:
        raise RuntimeError(f"Tool '{target}' not found in Geoprocessing search results.")
    cua.click(element_id=matches[min(occurrence, len(matches) - 1)].id)
    time.sleep(0.75)


def gp_fill_by_browse(cua, btn_name: str, value: str, fallback_px=(1720, 297)) -> None:
    """Locate a parameter input box via its UIA browse button and paste the value."""
    obs = cua.observe(scope="window", include_uia=True, include_ocr="never", region=[780, 240, 1000, 820])
    btns = [e for e in obs.elements if getattr(e, "control_type", "") == "Button" and btn_name in e.name]
    if btns:
        b = btns[0]
        nx, ny = px2n(b.rect.left - 130, (b.rect.top + b.rect.bottom) // 2)
    else:
        nx, ny = px2n(*fallback_px)
    cua.observe(scope="window", include_uia=False, include_ocr="never")
    cua.type(value, x=nx, y=ny, clear_first=True, method="clipboard")
    cua.hotkey(["tab"])
    time.sleep(0.5)


def gp_run_and_wait(cua, timeout_s: float = 45.0) -> bool:
    """Click the UIA '运行' SplitButton and wait for completion via OCR."""
    obs_r = cua.observe(scope="window", include_uia=True, include_ocr="never", region=[880, 860, 1000, 995])
    runs = [e for e in obs_r.elements if e.name == "运行"]
    nx, ny = px2n(runs[0].rect.left + 32, (runs[0].rect.top + runs[0].rect.bottom) // 2) if runs else (963, 959)
    cua.observe(scope="window", include_uia=False, include_ocr="never")
    cua.click(x=nx, y=ny)
    t0 = time.time()
    time.sleep(2.2)
    while time.time() - t0 < timeout_s:
        obs_b = cua.observe(scope="window", include_uia=False, include_ocr="always", region=[775, 845, 1000, 998])
        joined = " ".join(o.text for o in obs_b.ocr_lines)
        if "正在运行" in joined:
            time.sleep(0.7)
            continue
        if "已完成" in joined or "完成" in joined:
            return True
        if "失败" in joined or "ERROR" in joined:
            return False
        time.sleep(0.7)
    return False


def run_demo(cua) -> None:
    wins = cua.windows()
    pro_hwnd = [w.hwnd for w in wins if "GeoScenePro" in w.process_name][0]
    cua.focus(hwnd=pro_hwnd)

    if ENABLE_DEMO_RECORDING:
        cua.demo.start(
            output_dir=DEMO_OUTPUT_DIR,
            title="GeoScene Pro Pure-GUI Topology QC",
            capture_scope="screen",
            record_video=True,
            humanize=True,
        )

    try:
        cua.click_text("分析", region=[0, 20, 400, 75])
        time.sleep(0.3)
        cua.click_text("工具", region=[0, 70, 500, 175])
        time.sleep(0.6)

        gp_open_tool(cua, "创建拓扑", exact_name="创建拓扑")
        gp_fill_by_browse(cua, "输入要素数据集", SDE_FD, fallback_px=(1720, 297))
        nx, ny = px2n(1720, 344)
        cua.observe(scope="window", include_uia=False, include_ocr="never")
        cua.type("RoadPipe_QC_Topo", x=nx, y=ny, clear_first=True, method="clipboard")
        cua.hotkey(["tab"])
        assert gp_run_and_wait(cua), "CreateTopology failed"
    finally:
        if ENABLE_DEMO_RECORDING:
            cua.demo.stop(build_docx=True, mux_audio=False, burn_subtitles=False)
