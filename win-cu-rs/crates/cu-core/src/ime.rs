//! Chinese / CJK IME Broker & Composition-State Guard (`v2.1.0`).
//!
//! Enforces Fable 5.2's IME invariants:
//! - Never rely on live Pinyin composition for automation text entry; route text through
//!   `SemanticApi / UIA / CDP -> ClipboardTxn -> UnicodeSendInput`.
//! - Before injecting `Enter`, `Tab`, or `Esc`, probe `CompositionState` via Win32 IMM32
//!   (`ImmGetDefaultIMEWnd` / `ImmGetContext` / `ImmGetCompositionStringW`) so pressing `Enter`
//!   to confirm an IME candidate never accidentally submits a form or sends an IM message.

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmGetDefaultIMEWnd, ImmNotifyIME, ImmReleaseContext,
    CPS_CANCEL, GCS_COMPSTR, NI_COMPOSITIONSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CompositionState {
    None,
    Active {
        owner_hwnd: isize,
        composition_bytes: u32,
    },
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreferredTextChannel {
    /// Office COM Range/Text, CDP `Input.insertText`, or UIA `ValuePattern`.
    SemanticApi,
    /// Transactional clipboard snapshot -> set -> Ctrl+V -> restore.
    ClipboardTxn,
    /// Win32 `SendInput(KEYEVENTF_UNICODE)` last resort.
    UnicodeSendInput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeKeyGuardOutcome {
    Allow,
    /// Blocked because an active CJK composition string was present; caller should cancel
    /// composition or wait for the human user before sending `Enter`/`Tab`/`Esc`.
    BlockedActiveComposition {
        owner_hwnd: isize,
        composition_bytes: u32,
        key: String,
    },
}

pub struct ImeBroker;

impl ImeBroker {
    /// Query the primary Windows LANGID of the thread owning `hwnd` (e.g., `0x0804` = zh-CN,
    /// `0x0409` = en-US, `0x0411` = ja-JP).
    pub fn thread_lang_id(hwnd: isize) -> u16 {
        unsafe {
            let target = if hwnd != 0 {
                HWND(hwnd as *mut core::ffi::c_void)
            } else {
                GetForegroundWindow()
            };
            let tid = GetWindowThreadProcessId(target, None);
            let hkl = GetKeyboardLayout(tid);
            (hkl.0 as usize & 0xFFFF) as u16
        }
    }

    /// Resolve the actual focused child HWND inside `hwnd`'s GUI thread, if available.
    fn resolve_focus_hwnd(hwnd: isize) -> HWND {
        unsafe {
            let base = if hwnd != 0 {
                HWND(hwnd as *mut core::ffi::c_void)
            } else {
                GetForegroundWindow()
            };
            let tid = GetWindowThreadProcessId(base, None);
            if tid != 0 {
                let mut gti = GUITHREADINFO {
                    cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                if GetGUIThreadInfo(tid, &mut gti).is_ok() && !gti.hwndFocus.0.is_null() {
                    return gti.hwndFocus;
                }
            }
            base
        }
    }

    /// Probe whether `hwnd` (or its focused control) currently has an active IME composition string.
    pub fn probe_composition(hwnd: isize) -> CompositionState {
        unsafe {
            let focus = Self::resolve_focus_hwnd(hwnd);
            if focus.0.is_null() {
                return CompositionState::Unknown;
            }
            let himc = ImmGetContext(focus);
            let (probe_hwnd, ctx) = if !himc.0.is_null() {
                (focus, himc)
            } else {
                let ime_wnd = ImmGetDefaultIMEWnd(focus);
                if ime_wnd.0.is_null() {
                    return CompositionState::None;
                }
                let h2 = ImmGetContext(ime_wnd);
                if h2.0.is_null() {
                    return CompositionState::None;
                }
                (ime_wnd, h2)
            };
            let comp_bytes = ImmGetCompositionStringW(ctx, GCS_COMPSTR, None, 0);
            let _ = ImmReleaseContext(probe_hwnd, ctx);
            if comp_bytes > 0 {
                CompositionState::Active {
                    owner_hwnd: probe_hwnd.0 as isize,
                    composition_bytes: comp_bytes as u32,
                }
            } else {
                CompositionState::None
            }
        }
    }

    /// Cancel an active IME composition string cleanly without committing partial Pinyin.
    pub fn cancel_composition(hwnd: isize) -> bool {
        unsafe {
            let focus = Self::resolve_focus_hwnd(hwnd);
            if focus.0.is_null() {
                return false;
            }
            let himc = ImmGetContext(focus);
            if himc.0.is_null() {
                return false;
            }
            let ok = ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0).as_bool();
            let _ = ImmReleaseContext(focus, himc);
            ok
        }
    }

    /// Guard commit-sensitive keys (`Enter`, `Return`, `Tab`, `Esc`, `Escape`) against firing
    /// while a CJK IME composition window is active.
    pub fn guard_key_commit(state: &CompositionState, key: &str) -> ImeKeyGuardOutcome {
        let low = key.trim().to_ascii_lowercase();
        let is_commit_key = matches!(
            low.as_str(),
            "enter" | "return" | "tab" | "esc" | "escape" | "space"
        );
        if !is_commit_key {
            return ImeKeyGuardOutcome::Allow;
        }
        match *state {
            CompositionState::Active {
                owner_hwnd,
                composition_bytes,
            } => ImeKeyGuardOutcome::BlockedActiveComposition {
                owner_hwnd,
                composition_bytes,
                key: key.to_string(),
            },
            CompositionState::None | CompositionState::Unknown => ImeKeyGuardOutcome::Allow,
        }
    }

    /// Recommend the deterministic text-input channel for a target surface and payload.
    pub fn preferred_text_channel(has_semantic_api: bool, text: &str) -> PreferredTextChannel {
        if has_semantic_api {
            return PreferredTextChannel::SemanticApi;
        }
        let has_non_ascii_or_multiline =
            !text.is_ascii() || text.contains('\n') || text.chars().count() > 24;
        if has_non_ascii_or_multiline {
            PreferredTextChannel::ClipboardTxn
        } else {
            PreferredTextChannel::UnicodeSendInput
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ime_guard_blocks_enter_and_tab_during_active_composition() {
        let active = CompositionState::Active {
            owner_hwnd: 0x1234,
            composition_bytes: 8,
        };
        assert!(matches!(
            ImeBroker::guard_key_commit(&active, "Enter"),
            ImeKeyGuardOutcome::BlockedActiveComposition { .. }
        ));
        assert!(matches!(
            ImeBroker::guard_key_commit(&active, "Tab"),
            ImeKeyGuardOutcome::BlockedActiveComposition { .. }
        ));
        assert_eq!(
            ImeBroker::guard_key_commit(&active, "F5"),
            ImeKeyGuardOutcome::Allow
        );
        assert_eq!(
            ImeBroker::guard_key_commit(&CompositionState::None, "Enter"),
            ImeKeyGuardOutcome::Allow
        );
    }

    #[test]
    fn ime_channel_selection_never_relies_on_pinyin_for_cjk() {
        assert_eq!(
            ImeBroker::preferred_text_channel(true, "测试中文文档"),
            PreferredTextChannel::SemanticApi
        );
        assert_eq!(
            ImeBroker::preferred_text_channel(false, "测试中文文档"),
            PreferredTextChannel::ClipboardTxn
        );
        assert_eq!(
            ImeBroker::preferred_text_channel(false, "abc123"),
            PreferredTextChannel::UnicodeSendInput
        );
    }

    #[test]
    fn ime_probe_and_lang_id_never_panic() {
        let _ = ImeBroker::thread_lang_id(0);
        let _ = ImeBroker::probe_composition(0);
    }
}
