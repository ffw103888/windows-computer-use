"""Pure-GUI examples for `windows-computer-use` v0.5.0.

Demonstrates two patterns that run directly inside `desktop_run_code` (where `cua`
is pre-injected into the persistent Python REPL):

1. Cross-app UIA automation + zero-OCR OS modal guard (Calculator -> Notepad).
2. Zero-UIA dark GPU automation (Unreal Engine 5.5: Transform, Blueprint compile,
   pure-Pillow icon Play, and Win32 relative-mouse PIE movement).
"""


def everyday_apps_modal_guard_demo(cua) -> dict:
    """Chain Calculator -> Notepad -> safe close + automatic Save modal guard."""
    # 1. Ground Calculator via native UIA Set-of-Marks (no full-screen pixel guessing)
    cua.focus(title_contains="计算器", strict=True)
    for key in ("2", "0", "2", "6", "乘以", "5", "等于"):
        cua.click_text(key)

    # 2. Strict foreground focus switch to Notepad + lossless Unicode CJK typing
    cua.focus(process_name="notepad.exe", strict=True)
    cua.type("windows-computer-use v0.5 实测\n")
    cua.type("1. UIA 计算器自动运算: 2026 × 5 = 10,130\n")
    cua.type("2. 零 OpenCV · 20ms 抓屏 · 纯 Win32 相对鼠标\n")

    # 3. Safe WM_CLOSE triggers the native Windows Save prompt -> auto-dismissed
    closed = cua.close_window(process_name="notepad.exe", timeout_s=1.0)
    modal = None
    if not closed:
        modal = cua.handle_modal(prefer_buttons=("不保存", "Don't Save", "否"))
    return {"closed_immediately": closed, "modal_handled": modal}


def ue5_zero_uia_live_workflow_demo(cua, play_icon_path: str) -> dict:
    """Control Unreal Engine 5.5 (UIA = 0) with WinRT OCR, pure-Pillow ZNCC, and relative mouse."""
    # 1. Focus UE 5.5 editor & capture ultra-fast (< 30 ms) frame
    cua.focus(process_name="UnrealEditor.exe", strict=True)
    obs = cua.observe(include_uia=False, include_ocr="never", draw_grid=False)

    # 2. Click the green Play toolbar button using pure-Pillow ZNCC icon matching (no OpenCV)
    hit = cua.click_icon(play_icon_path, region=[180, 40, 340, 110], threshold=0.82)

    # 3. Wait locally for viewport transition instead of blind sleep()
    cua.wait_region_change(region=[100, 150, 700, 620], timeout_s=6.0)

    # 4. Move & aim inside mouse-locked 3D PIE viewport via pure Win32 MOUSEEVENTF_MOVE
    cua.click(x=420, y=380, space="window")
    cua.toggle_key("w", down=True)
    cua.mouse_move_rel(75, -8, steps=12, duration_ms=180)
    cua.toggle_key("w", down=False)
    cua.hotkey("esc")
    return {"capture_ms": obs.capture_ms, "play_icon_score": hit.score}
