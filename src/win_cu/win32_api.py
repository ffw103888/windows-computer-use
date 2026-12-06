"""Pure-ctypes Win32 helpers: DPI V2, window discovery, DWM bounds, UIPI checks, clipboard."""

from __future__ import annotations

import ctypes
from ctypes import wintypes
import os
import time

from .models import MonitorInfo, Rect, WindowInfo

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
advapi32 = ctypes.WinDLL("advapi32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)
try:
    imm32 = ctypes.WinDLL("imm32", use_last_error=True)
except Exception:
    imm32 = None

# Constants
DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = ctypes.c_void_p(-4)
DWMWA_EXTENDED_FRAME_BOUNDS = 9
DWMWA_CLOAKED = 14
MONITOR_DEFAULTTONEAREST = 2
WM_CLOSE = 0x0010
WM_IME_CONTROL = 0x0283
IMC_SETOPENSTATUS = 0x0006
SMTO_ABORTIFHUNG = 0x0002

GW_OWNER = 4
HWND_TOP = 0

SM_XVIRTUALSCREEN = 76
SM_YVIRTUALSCREEN = 77
SM_CXVIRTUALSCREEN = 78
SM_CYVIRTUALSCREEN = 79

SW_HIDE = 0
SW_SHOWNORMAL = 1
SW_SHOWMINIMIZED = 2
SW_SHOWMAXIMIZED = 3
SW_SHOW = 5
SW_MINIMIZE = 6
SW_RESTORE = 9

GWL_EXSTYLE = -20
WS_EX_DLGMODALFRAME = 0x00000001
WS_EX_TRANSPARENT = 0x00000020
WS_EX_TOOLWINDOW = 0x00000080
WS_EX_NOACTIVATE = 0x08000000

PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
TOKEN_QUERY = 0x0008
TOKEN_ELEVATION = 20

CF_UNICODETEXT = 13
GMEM_MOVEABLE = 0x0002

MONITORINFOF_PRIMARY = 0x00000001
SWP_NOSIZE = 0x0001
SWP_NOMOVE = 0x0002
SWP_NOZORDER = 0x0004
SWP_SHOWWINDOW = 0x0040


class RECT(ctypes.Structure):
    _fields_ = [
        ("left", wintypes.LONG),
        ("top", wintypes.LONG),
        ("right", wintypes.LONG),
        ("bottom", wintypes.LONG),
    ]


class POINT(ctypes.Structure):
    _fields_ = [
        ("x", wintypes.LONG),
        ("y", wintypes.LONG),
    ]


class MONITORINFO(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD),
        ("rcMonitor", RECT),
        ("rcWork", RECT),
        ("dwFlags", wintypes.DWORD),
    ]


class TOKEN_ELEVATION_STRUCT(ctypes.Structure):
    _fields_ = [("TokenIsElevated", wintypes.DWORD)]


# Signatures
user32.EnumWindows.argtypes = [
    ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM),
    wintypes.LPARAM,
]
user32.EnumWindows.restype = wintypes.BOOL
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.IsWindowVisible.restype = wintypes.BOOL
user32.IsIconic.argtypes = [wintypes.HWND]
user32.IsIconic.restype = wintypes.BOOL
user32.IsZoomed.argtypes = [wintypes.HWND]
user32.IsZoomed.restype = wintypes.BOOL
user32.IsWindow.argtypes = [wintypes.HWND]
user32.IsWindow.restype = wintypes.BOOL
user32.IsWindowEnabled.argtypes = [wintypes.HWND]
user32.IsWindowEnabled.restype = wintypes.BOOL
user32.GetWindow.argtypes = [wintypes.HWND, wintypes.UINT]
user32.GetWindow.restype = wintypes.HWND
user32.GetLastActivePopup.argtypes = [wintypes.HWND]
user32.GetLastActivePopup.restype = wintypes.HWND
user32.PostMessageW.argtypes = [
    wintypes.HWND,
    wintypes.UINT,
    wintypes.WPARAM,
    wintypes.LPARAM,
]
user32.PostMessageW.restype = wintypes.BOOL
user32.GetWindowTextLengthW.argtypes = [wintypes.HWND]
user32.GetWindowTextLengthW.restype = ctypes.c_int
user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user32.GetWindowTextW.restype = ctypes.c_int
user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user32.GetClassNameW.restype = ctypes.c_int
user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(RECT)]
user32.GetWindowRect.restype = wintypes.BOOL
user32.GetWindowThreadProcessId.argtypes = [
    wintypes.HWND,
    ctypes.POINTER(wintypes.DWORD),
]
user32.GetWindowThreadProcessId.restype = wintypes.DWORD
user32.GetForegroundWindow.argtypes = []
user32.GetForegroundWindow.restype = wintypes.HWND
user32.SetForegroundWindow.argtypes = [wintypes.HWND]
user32.SetForegroundWindow.restype = wintypes.BOOL
user32.BringWindowToTop.argtypes = [wintypes.HWND]
user32.BringWindowToTop.restype = wintypes.BOOL
user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
user32.ShowWindow.restype = wintypes.BOOL
user32.SetWindowPos.argtypes = [
    wintypes.HWND,
    wintypes.HWND,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_int,
    wintypes.UINT,
]
user32.SetWindowPos.restype = wintypes.BOOL
user32.AttachThreadInput.argtypes = [wintypes.DWORD, wintypes.DWORD, wintypes.BOOL]
user32.AttachThreadInput.restype = wintypes.BOOL
user32.GetCursorPos.argtypes = [ctypes.POINTER(POINT)]
user32.GetCursorPos.restype = wintypes.BOOL
user32.GetAsyncKeyState.argtypes = [ctypes.c_int]
user32.GetAsyncKeyState.restype = ctypes.c_short
user32.GetSystemMetrics.argtypes = [ctypes.c_int]
user32.GetSystemMetrics.restype = ctypes.c_int
user32.GetWindowLongW.argtypes = [wintypes.HWND, ctypes.c_int]
user32.GetWindowLongW.restype = wintypes.LONG
user32.OpenClipboard.argtypes = [wintypes.HWND]
user32.OpenClipboard.restype = wintypes.BOOL
user32.CloseClipboard.argtypes = []
user32.CloseClipboard.restype = wintypes.BOOL
user32.EmptyClipboard.argtypes = []
user32.EmptyClipboard.restype = wintypes.BOOL
user32.GetClipboardData.argtypes = [wintypes.UINT]
user32.GetClipboardData.restype = wintypes.HANDLE
user32.SetClipboardData.argtypes = [wintypes.UINT, wintypes.HANDLE]
user32.SetClipboardData.restype = wintypes.HANDLE
user32.IsClipboardFormatAvailable.argtypes = [wintypes.UINT]
user32.IsClipboardFormatAvailable.restype = wintypes.BOOL

kernel32.GetCurrentThreadId.argtypes = []
kernel32.GetCurrentThreadId.restype = wintypes.DWORD
kernel32.GetCurrentProcess.argtypes = []
kernel32.GetCurrentProcess.restype = wintypes.HANDLE
kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
kernel32.CloseHandle.restype = wintypes.BOOL
kernel32.QueryFullProcessImageNameW.argtypes = [
    wintypes.HANDLE,
    wintypes.DWORD,
    wintypes.LPWSTR,
    ctypes.POINTER(wintypes.DWORD),
]
kernel32.QueryFullProcessImageNameW.restype = wintypes.BOOL
kernel32.GlobalAlloc.argtypes = [wintypes.UINT, ctypes.c_size_t]
kernel32.GlobalAlloc.restype = wintypes.HGLOBAL
kernel32.GlobalLock.argtypes = [wintypes.HGLOBAL]
kernel32.GlobalLock.restype = ctypes.c_void_p
kernel32.GlobalUnlock.argtypes = [wintypes.HGLOBAL]
kernel32.GlobalUnlock.restype = wintypes.BOOL
kernel32.GlobalFree.argtypes = [wintypes.HGLOBAL]
kernel32.GlobalFree.restype = wintypes.HGLOBAL

advapi32.OpenProcessToken.argtypes = [
    wintypes.HANDLE,
    wintypes.DWORD,
    ctypes.POINTER(wintypes.HANDLE),
]
advapi32.OpenProcessToken.restype = wintypes.BOOL
advapi32.GetTokenInformation.argtypes = [
    wintypes.HANDLE,
    ctypes.c_int,
    ctypes.c_void_p,
    wintypes.DWORD,
    ctypes.POINTER(wintypes.DWORD),
]
advapi32.GetTokenInformation.restype = wintypes.BOOL

dwmapi.DwmGetWindowAttribute.argtypes = [
    wintypes.HWND,
    wintypes.DWORD,
    ctypes.c_void_p,
    wintypes.DWORD,
]
dwmapi.DwmGetWindowAttribute.restype = ctypes.c_long

user32.GetProcessWindowStation.argtypes = []
user32.GetProcessWindowStation.restype = wintypes.HANDLE
user32.GetThreadDesktop.argtypes = [wintypes.DWORD]
user32.GetThreadDesktop.restype = wintypes.HANDLE
user32.GetUserObjectInformationW.argtypes = [
    wintypes.HANDLE,
    ctypes.c_int,
    ctypes.c_void_p,
    wintypes.DWORD,
    ctypes.POINTER(wintypes.DWORD),
]
user32.GetUserObjectInformationW.restype = wintypes.BOOL
user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
user32.FindWindowW.restype = wintypes.HWND
user32.FindWindowExW.argtypes = [
    wintypes.HWND,
    wintypes.HWND,
    wintypes.LPCWSTR,
    wintypes.LPCWSTR,
]
user32.FindWindowExW.restype = wintypes.HWND
user32.MonitorFromWindow.argtypes = [wintypes.HWND, wintypes.DWORD]
user32.MonitorFromWindow.restype = wintypes.HMONITOR
user32.GetMonitorInfoW.argtypes = [wintypes.HMONITOR, ctypes.POINTER(MONITORINFO)]
user32.GetMonitorInfoW.restype = wintypes.BOOL
user32.SendMessageTimeoutW.argtypes = [
    wintypes.HWND,
    wintypes.UINT,
    wintypes.WPARAM,
    wintypes.LPARAM,
    wintypes.UINT,
    wintypes.UINT,
    ctypes.POINTER(ctypes.c_size_t),
]
user32.SendMessageTimeoutW.restype = ctypes.c_size_t
if imm32 is not None:
    imm32.ImmGetDefaultIMEWnd.argtypes = [wintypes.HWND]
    imm32.ImmGetDefaultIMEWnd.restype = wintypes.HWND
kernel32.ProcessIdToSessionId.argtypes = [wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
kernel32.ProcessIdToSessionId.restype = wintypes.BOOL

_dpi_initialized = False
_self_elevated: bool | None = None


def get_desktop_diagnostics() -> dict[str, object]:
    """Return Windows session, window station, desktop name, and elevation status."""
    sid = wintypes.DWORD(0)
    kernel32.ProcessIdToSessionId(os.getpid(), ctypes.byref(sid))
    buf = ctypes.create_unicode_buffer(256)
    needed = wintypes.DWORD(0)

    winsta = ""
    hwinsta = user32.GetProcessWindowStation()
    if hwinsta and user32.GetUserObjectInformationW(hwinsta, 2, buf, 512, ctypes.byref(needed)):
        winsta = buf.value

    desktop = ""
    hdesk = user32.GetThreadDesktop(kernel32.GetCurrentThreadId())
    if hdesk and user32.GetUserObjectInformationW(hdesk, 2, buf, 512, ctypes.byref(needed)):
        desktop = buf.value

    return {
        "pid": os.getpid(),
        "session_id": int(sid.value),
        "winsta": winsta,
        "desktop": desktop,
        "is_default_desktop": desktop.lower() == "default",
        "is_elevated": is_current_process_elevated(),
    }


def find_desktop_icon_hwnd() -> int | None:
    """Locate the Windows Desktop icon ListView (FolderView inside Progman or WorkerW)."""
    progman = user32.FindWindowW("Progman", None)
    if progman:
        defview = user32.FindWindowExW(progman, 0, "SHELLDLL_DefView", None)
        if defview:
            lv = user32.FindWindowExW(defview, 0, "SysListView32", None)
            return int(lv or defview)

    found: list[int] = []
    cb_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def _cb(hwnd, _lp):
        defview = user32.FindWindowExW(hwnd, 0, "SHELLDLL_DefView", None)
        if defview:
            lv = user32.FindWindowExW(defview, 0, "SysListView32", None)
            found.append(int(lv or defview))
            return False
        return True

    user32.EnumWindows(cb_type(_cb), 0)
    return found[0] if found else None


def enable_dpi_awareness() -> None:
    """Enable Per-Monitor DPI Awareness V2 so screenshots & input share physical pixels."""
    global _dpi_initialized
    if _dpi_initialized:
        return
    _dpi_initialized = True
    try:
        user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
        user32.SetProcessDpiAwarenessContext.restype = wintypes.BOOL
        if user32.SetProcessDpiAwarenessContext(
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
        ):
            return
    except Exception:
        pass
    try:
        shcore = ctypes.WinDLL("shcore")
        shcore.SetProcessDpiAwareness(2)
    except Exception:
        try:
            user32.SetProcessDPIAware()
        except Exception:
            pass


def get_virtual_screen_rect() -> Rect:
    enable_dpi_awareness()
    left = user32.GetSystemMetrics(SM_XVIRTUALSCREEN)
    top = user32.GetSystemMetrics(SM_YVIRTUALSCREEN)
    width = user32.GetSystemMetrics(SM_CXVIRTUALSCREEN)
    height = user32.GetSystemMetrics(SM_CYVIRTUALSCREEN)
    return Rect(left, top, left + width, top + height)


def list_monitors() -> list[MonitorInfo]:
    enable_dpi_awareness()
    monitors: list[MonitorInfo] = []

    cb_type = ctypes.WINFUNCTYPE(
        wintypes.BOOL,
        wintypes.HMONITOR,
        wintypes.HDC,
        ctypes.POINTER(RECT),
        wintypes.LPARAM,
    )

    def _callback(hmon, _hdc, _lprc, _lparam):
        info = MONITORINFO()
        info.cbSize = ctypes.sizeof(MONITORINFO)
        if user32.GetMonitorInfoW(hmon, ctypes.byref(info)):
            monitors.append(
                MonitorInfo(
                    index=len(monitors),
                    rect=Rect(
                        info.rcMonitor.left,
                        info.rcMonitor.top,
                        info.rcMonitor.right,
                        info.rcMonitor.bottom,
                    ),
                    work_rect=Rect(
                        info.rcWork.left,
                        info.rcWork.top,
                        info.rcWork.right,
                        info.rcWork.bottom,
                    ),
                    is_primary=bool(info.dwFlags & MONITORINFOF_PRIMARY),
                )
            )
        return True

    user32.EnumDisplayMonitors(0, 0, cb_type(_callback), 0)
    return monitors


def get_primary_monitor_rect() -> Rect:
    for mon in list_monitors():
        if mon.is_primary:
            return mon.rect
    return get_virtual_screen_rect()


def get_primary_monitor_work_area() -> Rect:
    """Return primary monitor work area (excluding Windows taskbar) for clean multi-app recording."""
    for mon in list_monitors():
        if mon.is_primary and mon.work_rect.is_valid:
            return mon.work_rect
    return get_primary_monitor_rect()


def get_cursor_pos() -> tuple[int, int]:
    pt = POINT()
    user32.GetCursorPos(ctypes.byref(pt))
    return (pt.x, pt.y)


def is_key_pressed(vk_code: int) -> bool:
    return bool(user32.GetAsyncKeyState(vk_code) & 0x8000)


def is_window_cloaked(hwnd: int) -> bool:
    cloaked = wintypes.DWORD(0)
    hr = dwmapi.DwmGetWindowAttribute(
        hwnd, DWMWA_CLOAKED, ctypes.byref(cloaked), ctypes.sizeof(cloaked)
    )
    return hr == 0 and cloaked.value != 0


def get_window_rect(hwnd: int) -> Rect:
    """Return accurate visible window bounds via DWM, clipping maximized -8px off-screen borders."""
    rect = RECT()
    hr = dwmapi.DwmGetWindowAttribute(
        hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, ctypes.byref(rect), ctypes.sizeof(rect)
    )
    if hr == 0:
        r = Rect(rect.left, rect.top, rect.right, rect.bottom)
        if not r.is_valid:
            user32.GetWindowRect(hwnd, ctypes.byref(rect))
            r = Rect(rect.left, rect.top, rect.right, rect.bottom)
    else:
        user32.GetWindowRect(hwnd, ctypes.byref(rect))
        r = Rect(rect.left, rect.top, rect.right, rect.bottom)

    # On Windows 10/11, even DWMWA_EXTENDED_FRAME_BOUNDS extends ~8px off-screen on maximized windows.
    if r.is_valid and user32.IsZoomed(hwnd):
        hmon = user32.MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        if hmon:
            mi = MONITORINFO()
            mi.cbSize = ctypes.sizeof(MONITORINFO)
            if user32.GetMonitorInfoW(hmon, ctypes.byref(mi)):
                mon_r = Rect(
                    mi.rcMonitor.left, mi.rcMonitor.top, mi.rcMonitor.right, mi.rcMonitor.bottom
                )
                work_r = Rect(
                    mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom
                )
                # Standard maximized windows fill work_r; true fullscreen windows cover mon_r
                clip_target = work_r if r.bottom <= work_r.bottom + 16 else mon_r
                clipped = r.clip(clip_target)
                if clipped.is_valid:
                    return clipped
    return r


def disable_ime_for_foreground() -> bool:
    """Safely switch off active Chinese/CJK IME composition on the foreground window (non-blocking)."""
    if imm32 is None:
        return False
    try:
        fg = user32.GetForegroundWindow()
        if not fg:
            return False
        ime_hwnd = imm32.ImmGetDefaultIMEWnd(fg)
        if not ime_hwnd:
            return False
        out = ctypes.c_size_t(0)
        res = user32.SendMessageTimeoutW(
            ime_hwnd,
            WM_IME_CONTROL,
            IMC_SETOPENSTATUS,
            0,
            SMTO_ABORTIFHUNG,
            80,
            ctypes.byref(out),
        )
        return bool(res)
    except Exception:
        return False


def get_window_title(hwnd: int) -> str:
    length = user32.GetWindowTextLengthW(hwnd)
    if length <= 0:
        return ""
    buf = ctypes.create_unicode_buffer(length + 1)
    user32.GetWindowTextW(hwnd, buf, length + 1)
    return buf.value


def get_window_class(hwnd: int) -> str:
    buf = ctypes.create_unicode_buffer(256)
    user32.GetClassNameW(hwnd, buf, 256)
    return buf.value


def get_window_pid(hwnd: int) -> int:
    pid = wintypes.DWORD(0)
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    return int(pid.value)


def get_process_name(pid: int) -> str:
    if pid <= 0:
        return ""
    handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return ""
    try:
        size = wintypes.DWORD(512)
        buf = ctypes.create_unicode_buffer(512)
        if kernel32.QueryFullProcessImageNameW(handle, 0, buf, ctypes.byref(size)):
            return os.path.basename(buf.value)
        return ""
    finally:
        kernel32.CloseHandle(handle)


def _is_handle_elevated(proc_handle: int) -> bool:
    token = wintypes.HANDLE()
    if not advapi32.OpenProcessToken(proc_handle, TOKEN_QUERY, ctypes.byref(token)):
        return False
    try:
        elevation = TOKEN_ELEVATION_STRUCT()
        ret_len = wintypes.DWORD(0)
        ok = advapi32.GetTokenInformation(
            token,
            TOKEN_ELEVATION,
            ctypes.byref(elevation),
            ctypes.sizeof(elevation),
            ctypes.byref(ret_len),
        )
        return bool(ok and elevation.TokenIsElevated)
    finally:
        kernel32.CloseHandle(token)


def is_current_process_elevated() -> bool:
    global _self_elevated
    if _self_elevated is None:
        _self_elevated = _is_handle_elevated(kernel32.GetCurrentProcess())
    return _self_elevated


def is_process_elevated(pid: int) -> bool:
    if pid <= 0:
        return False
    handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        # Access denied when querying limited info typically implies protected/elevated system process
        return True
    try:
        return _is_handle_elevated(handle)
    finally:
        kernel32.CloseHandle(handle)


def get_window_info(hwnd: int, fg_hwnd: int | None = None) -> WindowInfo | None:
    if not hwnd or not user32.IsWindow(hwnd):
        return None
    if fg_hwnd is None:
        fg_hwnd = int(user32.GetForegroundWindow() or 0)
    pid = get_window_pid(hwnd)
    proc_name = get_process_name(pid)
    title = get_window_title(hwnd)
    cls = get_window_class(hwnd)
    rect = get_window_rect(hwnd)
    elevated = is_process_elevated(pid)
    uipi_blocked = elevated and not is_current_process_elevated()
    return WindowInfo(
        hwnd=int(hwnd),
        pid=pid,
        process_name=proc_name,
        title=title,
        class_name=cls,
        rect=rect,
        is_minimized=bool(user32.IsIconic(hwnd)),
        is_maximized=bool(user32.IsZoomed(hwnd)),
        is_foreground=(int(hwnd) == fg_hwnd),
        is_elevated=elevated,
        uipi_blocked=uipi_blocked,
    )


def list_windows(
    include_empty_title: bool = False,
    process_filter: str | None = None,
    title_filter: str | None = None,
) -> list[WindowInfo]:
    """List visible top-level windows in Z-order (topmost first)."""
    enable_dpi_awareness()
    fg_hwnd = int(user32.GetForegroundWindow() or 0)
    results: list[WindowInfo] = []
    proc_f = process_filter.lower() if process_filter else None
    title_f = title_filter.lower() if title_filter else None

    cb_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def _enum_cb(hwnd, _lparam):
        if not user32.IsWindowVisible(hwnd):
            return True
        if is_window_cloaked(hwnd):
            return True

        title = get_window_title(hwnd)
        if not include_empty_title and not title.strip():
            return True

        cls = get_window_class(hwnd)
        if cls in ("Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"):
            return True

        ex_style = user32.GetWindowLongW(hwnd, GWL_EXSTYLE)
        if (ex_style & WS_EX_TOOLWINDOW) and not include_empty_title:
            return True

        rect = get_window_rect(hwnd)
        is_min = bool(user32.IsIconic(hwnd))
        if not is_min and (rect.width < 20 or rect.height < 20):
            return True

        pid = get_window_pid(hwnd)
        proc_name = get_process_name(pid)
        if proc_f and proc_f not in proc_name.lower():
            return True
        if title_f and title_f not in title.lower():
            return True

        elevated = is_process_elevated(pid)
        results.append(
            WindowInfo(
                hwnd=int(hwnd),
                pid=pid,
                process_name=proc_name,
                title=title,
                class_name=cls,
                rect=rect,
                is_minimized=is_min,
                is_maximized=bool(user32.IsZoomed(hwnd)),
                is_foreground=(int(hwnd) == fg_hwnd),
                is_elevated=elevated,
                uipi_blocked=(elevated and not is_current_process_elevated()),
            )
        )
        return True

    user32.EnumWindows(cb_type(_enum_cb), 0)
    return results


def is_tooltip_window(hwnd: int, class_name: str = "", title: str = "") -> bool:
    """Detect non-interactive hover tooltips / click-through overlays (Win32, WPF, Qt, Slate, etc.)."""
    cls_l = class_name.lower()
    if "tooltip" in cls_l:
        return True
    try:
        ex_style = int(user32.GetWindowLongW(hwnd, GWL_EXSTYLE))
    except Exception:
        return False
    if ex_style & WS_EX_TRANSPARENT:
        return True
    if (ex_style & WS_EX_TOOLWINDOW) and (ex_style & WS_EX_NOACTIVATE) and not title.strip():
        return True
    return False


def list_pid_windows(pid: int) -> list[WindowInfo]:
    """List ALL visible top-level windows/popups/menus belonging to a PID in Z-order."""
    enable_dpi_awareness()
    if pid <= 0:
        return []
    fg_hwnd = int(user32.GetForegroundWindow() or 0)
    results: list[WindowInfo] = []
    elevated = is_process_elevated(pid)
    uipi_blocked = elevated and not is_current_process_elevated()
    proc_name = get_process_name(pid)

    cb_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def _enum_cb(hwnd, _lparam):
        if get_window_pid(hwnd) != pid:
            return True
        if not user32.IsWindowVisible(hwnd) or is_window_cloaked(hwnd):
            return True
        if user32.IsIconic(hwnd):
            return True
        rect = get_window_rect(hwnd)
        if rect.width < 12 or rect.height < 12:
            return True
        title = get_window_title(hwnd)
        cls = get_window_class(hwnd)
        results.append(
            WindowInfo(
                hwnd=int(hwnd),
                pid=pid,
                process_name=proc_name,
                title=title,
                class_name=cls,
                rect=rect,
                is_minimized=False,
                is_maximized=bool(user32.IsZoomed(hwnd)),
                is_foreground=(int(hwnd) == fg_hwnd),
                is_elevated=elevated,
                uipi_blocked=uipi_blocked,
                is_tooltip=is_tooltip_window(int(hwnd), cls, title),
            )
        )
        return True

    user32.EnumWindows(cb_type(_enum_cb), 0)
    return results


def get_foreground_hwnd() -> int:
    return int(user32.GetForegroundWindow() or 0)


def is_window(hwnd: int) -> bool:
    return bool(hwnd and user32.IsWindow(hwnd))


def is_window_enabled(hwnd: int) -> bool:
    return bool(hwnd and user32.IsWindowEnabled(hwnd))


def get_window_owner(hwnd: int) -> int:
    return int(user32.GetWindow(hwnd, GW_OWNER) or 0) if hwnd else 0


def get_last_active_popup(hwnd: int) -> int:
    return int(user32.GetLastActivePopup(hwnd) or 0) if hwnd else 0


def get_foreground_window_info() -> WindowInfo | None:
    enable_dpi_awareness()
    fg = int(user32.GetForegroundWindow() or 0)
    return get_window_info(fg, fg_hwnd=fg) if fg else None


def focus_window(hwnd: int, action: str = "focus") -> bool:
    """Bring a window to foreground reliably with strict GetForegroundWindow verification."""
    enable_dpi_awareness()
    if not hwnd or not user32.IsWindow(hwnd):
        return False

    if action == "minimize":
        user32.ShowWindow(hwnd, SW_MINIMIZE)
        return True
    if action == "maximize":
        user32.ShowWindow(hwnd, SW_SHOWMAXIMIZED)
    elif action == "restore" or user32.IsIconic(hwnd):
        user32.ShowWindow(hwnd, SW_RESTORE)

    if int(user32.GetForegroundWindow() or 0) == hwnd:
        return True

    user32.BringWindowToTop(hwnd)
    user32.SetForegroundWindow(hwnd)
    if int(user32.GetForegroundWindow() or 0) == hwnd:
        return True

    # AttachThreadInput fallback to bypass foreground lock or same-PID sibling covering the target
    fg_hwnd = int(user32.GetForegroundWindow() or 0)
    fg_tid = user32.GetWindowThreadProcessId(fg_hwnd, None) if fg_hwnd else 0
    cur_tid = kernel32.GetCurrentThreadId()
    target_tid = user32.GetWindowThreadProcessId(hwnd, None)

    attached_fg = False
    attached_target = False
    try:
        if fg_tid and fg_tid != cur_tid:
            attached_fg = bool(user32.AttachThreadInput(cur_tid, fg_tid, True))
        if target_tid and target_tid != cur_tid and target_tid != fg_tid:
            attached_target = bool(user32.AttachThreadInput(cur_tid, target_tid, True))
        user32.SetWindowPos(
            hwnd,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        )
        user32.BringWindowToTop(hwnd)
        user32.ShowWindow(hwnd, SW_SHOW)
        user32.SetForegroundWindow(hwnd)
    finally:
        if attached_target:
            user32.AttachThreadInput(cur_tid, target_tid, False)
        if attached_fg:
            user32.AttachThreadInput(cur_tid, fg_tid, False)

    time.sleep(0.05)
    return int(user32.GetForegroundWindow() or 0) == hwnd


def close_window(hwnd: int, timeout_s: float = 3.0) -> bool:
    """Safely send WM_CLOSE and poll IsWindow until dismissed or timed out."""
    enable_dpi_awareness()
    if not hwnd or not user32.IsWindow(hwnd):
        return True
    if not user32.PostMessageW(hwnd, WM_CLOSE, 0, 0):
        return False
    deadline = time.perf_counter() + max(0.0, float(timeout_s))
    while True:
        if not user32.IsWindow(hwnd):
            return True
        if time.perf_counter() >= deadline:
            return False
        time.sleep(0.05)


def find_modal_popups(
    target_hwnd: int | None = None,
    pid: int | None = None,
) -> list[WindowInfo]:
    """Zero-OCR Win32 modal/dialog probe (< 2ms). Returns visible modal popups in priority order."""
    enable_dpi_awareness()
    fg_hwnd = int(user32.GetForegroundWindow() or 0)
    target_h = int(target_hwnd) if (target_hwnd and user32.IsWindow(target_hwnd)) else 0
    if not pid and target_h:
        pid = get_window_pid(target_h)
    target_pid = int(pid or 0)

    popup_hwnd = 0
    target_disabled = False
    if target_h:
        cand = int(user32.GetLastActivePopup(target_h) or 0)
        if cand and cand != target_h:
            popup_hwnd = cand
        target_disabled = not bool(user32.IsWindowEnabled(target_h))

    if target_pid <= 0 and not popup_hwnd:
        return []

    elevated = is_process_elevated(target_pid) if target_pid > 0 else False
    uipi_blocked = elevated and not is_current_process_elevated()
    proc_name = get_process_name(target_pid) if target_pid > 0 else ""

    found: list[WindowInfo] = []
    seen: set[int] = set()

    def _inspect_candidate(h: int, force_modal: bool = False) -> WindowInfo | None:
        if not h or h == target_h or h in seen:
            return None
        if not user32.IsWindowVisible(h) or is_window_cloaked(h) or user32.IsIconic(h):
            return None
        if user32.IsZoomed(h):
            return None
        rect = get_window_rect(h)
        if rect.width < 40 or rect.height < 30:
            return None
        title = get_window_title(h)
        cls = get_window_class(h)
        if is_tooltip_window(h, cls, title):
            return None

        is_modal = force_modal or (h == popup_hwnd) or (cls == "#32770")
        if not is_modal:
            try:
                ex_style = int(user32.GetWindowLongW(h, GWL_EXSTYLE))
            except Exception:
                ex_style = 0
            if ex_style & WS_EX_DLGMODALFRAME:
                is_modal = True
        if not is_modal:
            owner = int(user32.GetWindow(h, GW_OWNER) or 0)
            if target_h and owner == target_h:
                is_modal = True
            elif owner and not user32.IsWindowEnabled(owner):
                is_modal = True
        if not is_modal and target_disabled:
            is_modal = True

        if not is_modal:
            return None

        seen.add(h)
        h_pid = target_pid or get_window_pid(h)
        return WindowInfo(
            hwnd=h,
            pid=h_pid,
            process_name=proc_name or get_process_name(h_pid),
            title=title,
            class_name=cls,
            rect=rect,
            is_minimized=False,
            is_maximized=False,
            is_foreground=(h == fg_hwnd),
            is_elevated=elevated,
            uipi_blocked=uipi_blocked,
            is_tooltip=False,
        )

    # Prioritize canonical Win32 GetLastActivePopup first
    if popup_hwnd:
        info = _inspect_candidate(popup_hwnd, force_modal=True)
        if info is not None:
            found.append(info)

    if target_pid > 0:
        cb_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

        def _enum_cb(hwnd, _lparam):
            h = int(hwnd)
            if h == target_h or h in seen:
                return True
            if get_window_pid(h) != target_pid:
                return True
            info = _inspect_candidate(h, force_modal=False)
            if info is not None:
                found.append(info)
            return True

        user32.EnumWindows(cb_type(_enum_cb), 0)

    return found


def move_resize_window(
    hwnd: int, x: int, y: int, width: int, height: int
) -> bool:
    if not hwnd or not user32.IsWindow(hwnd):
        return False
    if user32.IsIconic(hwnd) or user32.IsZoomed(hwnd):
        user32.ShowWindow(hwnd, SW_RESTORE)
    return bool(
        user32.SetWindowPos(
            hwnd, 0, int(x), int(y), int(width), int(height), SWP_NOZORDER | SWP_SHOWWINDOW
        )
    )


def get_clipboard_text() -> str | None:
    """Read UTF-16 text from Windows clipboard with brief retry."""
    for _ in range(5):
        if user32.OpenClipboard(0):
            try:
                if not user32.IsClipboardFormatAvailable(CF_UNICODETEXT):
                    return None
                handle = user32.GetClipboardData(CF_UNICODETEXT)
                if not handle:
                    return None
                ptr = kernel32.GlobalLock(handle)
                if not ptr:
                    return None
                try:
                    return ctypes.wstring_at(ptr)
                finally:
                    kernel32.GlobalUnlock(handle)
            finally:
                user32.CloseClipboard()
        time.sleep(0.02)
    return None


def set_clipboard_text(text: str) -> bool:
    """Write UTF-16 text to Windows clipboard with brief retry."""
    encoded = text.encode("utf-16-le") + b"\x00\x00"
    for _ in range(5):
        if user32.OpenClipboard(0):
            try:
                user32.EmptyClipboard()
                hmem = kernel32.GlobalAlloc(GMEM_MOVEABLE, len(encoded))
                if not hmem:
                    return False
                ptr = kernel32.GlobalLock(hmem)
                if not ptr:
                    kernel32.GlobalFree(hmem)
                    return False
                try:
                    ctypes.memmove(ptr, encoded, len(encoded))
                finally:
                    kernel32.GlobalUnlock(hmem)
                if not user32.SetClipboardData(CF_UNICODETEXT, hmem):
                    kernel32.GlobalFree(hmem)
                    return False
                return True
            finally:
                user32.CloseClipboard()
        time.sleep(0.02)
    return False
