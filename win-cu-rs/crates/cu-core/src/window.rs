//! Win32 window governance: discovery, DWM clean bounds, strict focus, safe close,
//! zero-OCR modal detection, and UIPI elevation checks.

use std::ffi::c_void;
use std::path::Path;
use std::time::{Duration, Instant};

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetLastActivePopup, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindow, WindowFromPoint, GA_ROOT,
    GWL_EXSTYLE, GW_OWNER, HWND_TOP, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_RESTORE, WM_CLOSE,
    WS_EX_DLGMODALFRAME, WS_EX_TOOLWINDOW,
};

use crate::dpi::init_dpi_awareness;
use crate::error::{win32_err, CuError, CuResult};
use crate::geometry::{Point, Rect};

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub process_name: String,
    pub title: String,
    pub class_name: String,
    /// DWM extended frame bounds clipped to visible monitor (7px shadow removed).
    pub rect: Rect,
    pub is_minimized: bool,
    pub is_maximized: bool,
    pub is_foreground: bool,
    pub is_elevated: bool,
    pub uipi_blocked: bool,
}

#[inline]
fn to_hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

#[inline]
fn from_hwnd(h: HWND) -> isize {
    h.0 as isize
}

fn read_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let written = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..written as usize])
    }
}

fn read_class_name(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let written = GetClassNameW(hwnd, &mut buf);
        if written <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..written as usize])
    }
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    unsafe {
        let mut cloaked: u32 = 0;
        let res = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        );
        res.is_ok() && cloaked != 0
    }
}

fn process_name_from_pid(pid: u32) -> String {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = vec![0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || size == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        Path::new(&full)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&full)
            .to_string()
    }
}

fn is_token_elevated(proc_handle: HANDLE) -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut TOKEN_ELEVATION as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

fn current_process_elevated() -> bool {
    unsafe { is_token_elevated(GetCurrentProcess()) }
}

fn pid_is_elevated(pid: u32) -> bool {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            // Access denied on OpenProcess for another process often indicates higher integrity/PPL.
            return false;
        };
        let elev = is_token_elevated(handle);
        let _ = CloseHandle(handle);
        elev
    }
}

pub struct WindowManager {
    self_elevated: bool,
}

impl WindowManager {
    pub fn new() -> CuResult<Self> {
        init_dpi_awareness()?;
        Ok(Self {
            self_elevated: current_process_elevated(),
        })
    }

    /// List visible, non-cloaked top-level windows matching optional process/title substring filters.
    pub fn find(&self, process: Option<&str>, title: Option<&str>) -> CuResult<Vec<WindowInfo>> {
        let proc_filter = process.map(|s| s.to_lowercase());
        let title_filter = title.map(|s| s.to_lowercase());
        let fg = unsafe { GetForegroundWindow() };

        struct EnumCtx {
            hwnds: Vec<HWND>,
        }
        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam.0 as *mut EnumCtx);
            if IsWindowVisible(hwnd).as_bool() && !is_window_cloaked(hwnd) {
                ctx.hwnds.push(hwnd);
            }
            BOOL(1)
        }

        let mut ctx = EnumCtx { hwnds: Vec::new() };
        unsafe {
            let _ = EnumWindows(Some(enum_cb), LPARAM(&mut ctx as *mut EnumCtx as isize));
        }

        let mut results = Vec::new();
        for hwnd in ctx.hwnds {
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
            if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
                continue;
            }
            let win_title = read_window_title(hwnd);
            if win_title.trim().is_empty() {
                continue;
            }
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            let proc_name = process_name_from_pid(pid);
            if let Some(ref pf) = proc_filter {
                if !proc_name.to_lowercase().contains(pf) {
                    continue;
                }
            }
            if let Some(ref tf) = title_filter {
                if !win_title.to_lowercase().contains(tf) {
                    continue;
                }
            }
            let raw_hwnd = from_hwnd(hwnd);
            let rect = self.clean_rect(raw_hwnd).unwrap_or(Rect::new(0, 0, 0, 0));
            if !rect.is_valid() {
                continue;
            }
            let is_elev = pid_is_elevated(pid);
            results.push(WindowInfo {
                hwnd: raw_hwnd,
                pid,
                process_name: proc_name,
                title: win_title,
                class_name: read_class_name(hwnd),
                rect,
                is_minimized: unsafe { IsIconic(hwnd).as_bool() },
                is_maximized: unsafe { IsZoomed(hwnd).as_bool() },
                is_foreground: hwnd == fg,
                is_elevated: is_elev,
                uipi_blocked: is_elev && !self.self_elevated,
            });
        }
        Ok(results)
    }

    /// Compute DWM extended frame bounds (removing 7px shadow) clipped to the nearest monitor.
    pub fn clean_rect(&self, hwnd: isize) -> CuResult<Rect> {
        let h = to_hwnd(hwnd);
        if !unsafe { IsWindow(h).as_bool() } {
            return Err(CuError::WindowNotFound(format!("invalid hwnd {hwnd}")));
        }

        let mut rc = RECT::default();
        let dwm_ok = unsafe {
            DwmGetWindowAttribute(
                h,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut rc as *mut RECT as *mut c_void,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok()
        };
        if !dwm_ok {
            unsafe { GetWindowRect(h, &mut rc) }.map_err(|_| win32_err("GetWindowRect"))?;
        }
        let mut rect = Rect::new(rc.left, rc.top, rc.right, rc.bottom);

        // Clip maximized -8px border overflow to the monitor bounds.
        let hmon = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) };
        if !hmon.is_invalid() {
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
                let mon_rect = Rect::new(
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcMonitor.right,
                    mi.rcMonitor.bottom,
                );
                let clipped = rect.clip(mon_rect);
                if clipped.is_valid() {
                    rect = clipped;
                }
            }
        }
        Ok(rect)
    }

    /// Bring `hwnd` to foreground with `AttachThreadInput` fallback.
    /// When `strict = true`, returns `CuError::WindowCovered` if another window remains foreground.
    pub fn focus(&self, hwnd: isize, strict: bool) -> CuResult<()> {
        let h = to_hwnd(hwnd);
        if !unsafe { IsWindow(h).as_bool() } {
            return Err(CuError::WindowNotFound(format!("invalid hwnd {hwnd}")));
        }
        if self.is_elevated(hwnd)? && !self.self_elevated {
            return Err(CuError::AdminUipiBlocked(read_window_title(h)));
        }

        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
            if GetForegroundWindow() != h {
                let fg = GetForegroundWindow();
                let fg_tid = GetWindowThreadProcessId(fg, None);
                let cur_tid = GetCurrentThreadId();
                let tgt_tid = GetWindowThreadProcessId(h, None);
                let a1 = fg_tid != 0
                    && fg_tid != cur_tid
                    && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
                let a2 = tgt_tid != 0
                    && tgt_tid != cur_tid
                    && AttachThreadInput(cur_tid, tgt_tid, true).as_bool();
                let _ = BringWindowToTop(h);
                let _ = SetWindowPos(
                    h,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                let _ = SetForegroundWindow(h);
                if a2 {
                    let _ = AttachThreadInput(cur_tid, tgt_tid, false);
                }
                if a1 {
                    let _ = AttachThreadInput(cur_tid, fg_tid, false);
                }
            }

            let actual_fg = GetForegroundWindow();
            if strict && actual_fg != h {
                let cov_title = read_window_title(actual_fg);
                return Err(CuError::WindowCovered(format!(
                    "{cov_title} (hwnd={})",
                    from_hwnd(actual_fg)
                )));
            }
        }
        Ok(())
    }

    /// Safely send `WM_CLOSE` and poll `IsWindow` until dismissed or timeout.
    /// Returns `Ok(true)` if closed, `Ok(false)` if still open (e.g. save dialog blocked it).
    pub fn close(&self, hwnd: isize, timeout: Duration) -> CuResult<bool> {
        let h = to_hwnd(hwnd);
        if !unsafe { IsWindow(h).as_bool() } {
            return Ok(true);
        }
        unsafe { PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0)) }
            .map_err(|_| win32_err("PostMessageW(WM_CLOSE)"))?;

        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !unsafe { IsWindow(h).as_bool() } {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(!unsafe { IsWindow(h).as_bool() })
    }

    /// Zero-OCR pure Win32 modal probe (`< 2ms`): checks `GetLastActivePopup`, disabled owner,
    /// and owned `#32770` / `WS_EX_DLGMODALFRAME` dialogs.
    pub fn detect_modal(&self, hwnd: isize) -> CuResult<Option<isize>> {
        let h = to_hwnd(hwnd);
        if !unsafe { IsWindow(h).as_bool() } {
            return Ok(None);
        }

        // Fast path 1: GetLastActivePopup
        let popup = unsafe { GetLastActivePopup(h) };
        if !popup.is_invalid()
            && popup != h
            && unsafe { IsWindowVisible(popup).as_bool() }
            && !is_window_cloaked(popup)
        {
            return Ok(Some(from_hwnd(popup)));
        }

        // Fast path 2: If owner is enabled and has no active popup, check owned #32770 / modal dialogs.
        let owner_disabled = !unsafe { IsWindowEnabled(h).as_bool() };
        let mut target_pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut target_pid));
        }

        struct ModalCtx {
            owner: HWND,
            pid: u32,
            owner_disabled: bool,
            found: Option<HWND>,
        }
        unsafe extern "system" fn modal_cb(cand: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam.0 as *mut ModalCtx);
            if cand == ctx.owner || !IsWindowVisible(cand).as_bool() || is_window_cloaked(cand) {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(cand, Some(&mut pid));
            if pid != ctx.pid {
                return BOOL(1);
            }
            let owner = GetWindow(cand, GW_OWNER).unwrap_or(HWND::default());
            let ex = GetWindowLongW(cand, GWL_EXSTYLE) as u32;
            let cls = read_class_name(cand);
            let is_dialog = cls == "#32770" || (ex & WS_EX_DLGMODALFRAME.0) != 0;
            if owner == ctx.owner && (is_dialog || ctx.owner_disabled) {
                ctx.found = Some(cand);
                return BOOL(0); // stop enumeration
            }
            BOOL(1)
        }

        let mut ctx = ModalCtx {
            owner: h,
            pid: target_pid,
            owner_disabled,
            found: None,
        };
        unsafe {
            let _ = EnumWindows(Some(modal_cb), LPARAM(&mut ctx as *mut ModalCtx as isize));
        }
        Ok(ctx.found.map(from_hwnd))
    }

    /// Check whether the process owning `hwnd` is elevated (Administrator).
    pub fn is_elevated(&self, hwnd: isize) -> CuResult<bool> {
        let h = to_hwnd(hwnd);
        if !unsafe { IsWindow(h).as_bool() } {
            return Err(CuError::WindowNotFound(format!("invalid hwnd {hwnd}")));
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
        }
        Ok(pid_is_elevated(pid))
    }

    /// Resolve the top-level root HWND currently under physical screen coordinate `px`
    /// (`WindowFromPoint` + `GetAncestor(GA_ROOT)`) for pre-click TOCTOU verification.
    pub fn root_window_at_point(&self, px: Point) -> Option<isize> {
        unsafe {
            let h = WindowFromPoint(POINT { x: px.x, y: px.y });
            if h.0.is_null() {
                return None;
            }
            let root = GetAncestor(h, GA_ROOT);
            let final_h = if root.0.is_null() { h } else { root };
            Some(from_hwnd(final_h))
        }
    }

    /// Returns `true` if `candidate_hwnd` is an owned modal / popup window belonging to
    /// `owner_hwnd` (direct or chained `GW_OWNER`, `GetLastActivePopup`, or same-PID modal dialog
    /// spawned while `owner_hwnd` is disabled). Used by pre-click TOCTOU verification so clicking
    /// an app's own dialog (e.g. CorelDRAW's font substitution or Import dialog) is not falsely
    /// blocked as `TOCTOU_WINDOW_CHANGED`.
    pub fn is_owned_modal_of(&self, candidate_hwnd: isize, owner_hwnd: isize) -> bool {
        if candidate_hwnd == 0 || owner_hwnd == 0 {
            return false;
        }
        if candidate_hwnd == owner_hwnd {
            return true;
        }
        let cand = to_hwnd(candidate_hwnd);
        let owner = to_hwnd(owner_hwnd);
        if !unsafe { IsWindow(cand).as_bool() && IsWindow(owner).as_bool() } {
            return false;
        }

        // 1. Walk up the GW_OWNER chain (handles nested dialogs, e.g. Import -> Font Warning).
        let mut cur = cand;
        for _ in 0..8 {
            match unsafe { GetWindow(cur, GW_OWNER) } {
                Ok(parent) if !parent.is_invalid() => {
                    if parent == owner {
                        return true;
                    }
                    cur = parent;
                }
                _ => break,
            }
        }

        // 2. Active popup of owner.
        let popup = unsafe { GetLastActivePopup(owner) };
        if !popup.is_invalid() && popup == cand {
            return true;
        }

        // 3. Same-PID modal dialog while owner is disabled (e.g. MFC/Qt dialogs without explicit GW_OWNER).
        let mut cand_pid = 0u32;
        let mut owner_pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(cand, Some(&mut cand_pid));
            GetWindowThreadProcessId(owner, Some(&mut owner_pid));
        }
        if cand_pid != 0 && cand_pid == owner_pid {
            let owner_disabled = !unsafe { IsWindowEnabled(owner).as_bool() };
            let ex = unsafe { GetWindowLongW(cand, GWL_EXSTYLE) as u32 };
            let cls = read_class_name(cand);
            let is_dialog = cls == "#32770" || (ex & WS_EX_DLGMODALFRAME.0) != 0;
            if owner_disabled || is_dialog {
                return true;
            }
        }

        false
    }
}

fn desktop_name(hdesk: windows::Win32::System::StationsAndDesktops::HDESK) -> Option<String> {
    use windows::Win32::System::StationsAndDesktops::{GetUserObjectInformationW, UOI_NAME};
    let mut buf = [0u16; 256];
    let mut needed = 0u32;
    let ok = unsafe {
        GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(hdesk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut c_void),
            (buf.len() * std::mem::size_of::<u16>()) as u32,
            Some(&mut needed),
        )
    };
    if ok.is_err() || needed < 2 {
        return None;
    }
    let u16_len = ((needed as usize) / 2).min(buf.len());
    let trimmed = buf[..u16_len]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(u16_len);
    Some(String::from_utf16_lossy(&buf[..trimmed]))
}

/// Explicit Win32 `OpenInputDesktop` interactive session liveness probe (`v3.1.2`).
/// Returns `false` when the workstation is locked, a UAC Secure Desktop is active, an RDP session
/// is disconnected, or the process runs in a non-interactive WindowStation.
pub fn is_input_desktop_accessible() -> bool {
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, OpenInputDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS,
    };
    unsafe {
        match OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(0x0001), // DESKTOP_READOBJECTS
        ) {
            Ok(hdesk) => {
                let _ = CloseDesktop(hdesk);
                true
            }
            Err(_) => false,
        }
    }
}

/// Returns `true` only when `OpenInputDesktop` is accessible AND the calling thread's desktop
/// matches the active DWM-composited input desktop (e.g. both are `"Default"`). Returns `false`
/// inside secondary/sandboxed desktops (such as `exebox-*`) where DWM does not composite newly
/// created windows.
pub fn is_thread_on_input_desktop() -> bool {
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetThreadDesktop, OpenInputDesktop, DESKTOP_ACCESS_FLAGS,
        DESKTOP_CONTROL_FLAGS,
    };
    unsafe {
        let Ok(input_desk) = OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(0x0001),
        ) else {
            return false;
        };
        let input_name = desktop_name(input_desk);
        let _ = CloseDesktop(input_desk);
        let Ok(thread_desk) = GetThreadDesktop(GetCurrentThreadId()) else {
            return false;
        };
        let thread_name = desktop_name(thread_desk);
        matches!((input_name, thread_name), (Some(a), Some(b)) if a.eq_ignore_ascii_case(&b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_visible_windows_smoke() {
        let wm = WindowManager::new().unwrap();
        let wins = wm.find(None, None).unwrap();
        // On any interactive Windows desktop, at least one window or valid empty list should return cleanly.
        for w in wins.iter().take(5) {
            assert!(w.rect.is_valid());
            assert_ne!(w.hwnd, 0);
        }
    }

    #[test]
    fn detect_modal_zero_cost_invalid_hwnd() {
        let wm = WindowManager::new().unwrap();
        assert_eq!(wm.detect_modal(0).unwrap(), None);
    }

    #[test]
    fn input_desktop_probe_never_panics() {
        let _accessible = is_input_desktop_accessible();
    }
}
