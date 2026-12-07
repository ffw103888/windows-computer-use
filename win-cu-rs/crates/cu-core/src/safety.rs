//! Physical kill-switch & safety guardrails.
//!
//! Triggers emergency abort when:
//! 1. Cursor is slammed to top-left corner `(0, 0)` (<= 1px), OR
//! 2. `Pause` key (`VK_PAUSE`) is pressed, OR
//! 3. `Ctrl + Alt + Shift + Q` is pressed simultaneously.

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use crate::error::{CuError, CuResult};

const VK_PAUSE: i32 = 0x13;
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12; // Alt
const VK_Q: i32 = 0x51;

#[inline]
fn key_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

/// Returns `Some(reason)` if any physical kill-switch is currently active.
pub fn kill_switch_reason() -> Option<&'static str> {
    if key_down(VK_PAUSE) {
        return Some("Pause key pressed");
    }
    if key_down(VK_CONTROL) && key_down(VK_MENU) && key_down(VK_SHIFT) && key_down(VK_Q) {
        return Some("Ctrl+Alt+Shift+Q pressed");
    }
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() && pt.x <= 1 && pt.y <= 1 {
        return Some("Cursor moved to top-left kill-switch corner (0,0)");
    }
    None
}

/// Check physical kill-switch and return `Err(CuError::EmergencyStop)` if triggered.
pub fn check_kill_switch() -> CuResult<()> {
    if let Some(reason) = kill_switch_reason() {
        return Err(CuError::EmergencyStop(reason.to_string()));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Server-side High-Risk Policy Guardrail (v0.5.0)
// ---------------------------------------------------------------------------

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

const TOKEN_TTL: Duration = Duration::from_secs(60);
const ROLLING_BUFFER_CAP: usize = 128;
static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct PolicyBlock {
    pub reason: String,
    pub action_hash: String,
    pub target_hwnd: isize,
    pub pending_token: String,
}

#[derive(Debug, Clone)]
struct PendingApproval {
    action_hash: String,
    target_hwnd: isize,
    expires_at: Instant,
}

#[derive(Default)]
struct PolicyState {
    rolling_text: HashMap<isize, String>,
    pending_tokens: HashMap<String, PendingApproval>,
}

/// Server-side high-risk action guardrail with:
/// - Input normalization (strips zero-width chars, folds fullwidth ASCII, strips `^` cmd escapes)
/// - Rolling per-HWND session text buffer (catches split-typing like `"rm -"` + `"rf /"`)
/// - Context-aware terminal & sensitive-process protection (by process image name, not just title)
/// - One-time confirmation tokens bound to `(action_hash, target_hwnd, expires_at)`
pub struct PolicyGuard {
    state: Mutex<PolicyState>,
}

impl Default for PolicyGuard {
    fn default() -> Self {
        Self::new()
    }
}

/// Normalize text before policy matching to defeat zero-width, fullwidth, and `^` obfuscation.
pub fn normalize_for_policy(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        // Strip zero-width & BOM obfuscation characters and cmd.exe caret escapes.
        if matches!(ch, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '^') {
            continue;
        }
        // Fold fullwidth ASCII (U+FF01..=U+FF5E) to standard ASCII.
        let code = ch as u32;
        let mapped = if (0xFF01..=0xFF5E).contains(&code) {
            char::from_u32(code - 0xFEE0).unwrap_or(ch)
        } else if ch == '\u{3000}' {
            ' '
        } else {
            ch
        };
        for lc in mapped.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

/// Stable 64-bit FNV-1a hex hash for binding confirmation tokens to exact actions.
pub fn action_fingerprint(kind: &str, payload: &str, target_hwnd: isize) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for byte in kind
        .as_bytes()
        .iter()
        .chain(b"|")
        .chain(payload.as_bytes())
        .chain(b"|")
        .chain(&target_hwnd.to_le_bytes())
    {
        h ^= *byte as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Returns `true` if a UI control label represents a destructive/financial action that must
/// never be cached in cross-session layout memory.
pub fn is_destructive_control_name(name: &str) -> bool {
    let norm = normalize_for_policy(name);
    const DESTRUCTIVE: &[&str] = &[
        "delete",
        "remove",
        "erase",
        "format",
        "send",
        "pay",
        "transfer",
        "checkout",
        "purchase",
        "confirm",
        "submit",
        "删除",
        "清空",
        "格式化",
        "发送",
        "支付",
        "付款",
        "转账",
        "确认",
        "提交",
    ];
    DESTRUCTIVE.iter().any(|kw| norm.contains(kw))
}

fn is_terminal_process(proc_name: &str) -> bool {
    let p = proc_name.to_lowercase();
    matches!(
        p.as_str(),
        "cmd.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "wt.exe"
            | "windowsterminal.exe"
            | "conhost.exe"
            | "mintty.exe"
            | "bash.exe"
    )
}

fn is_sensitive_process(proc_name: &str) -> bool {
    let p = proc_name.to_lowercase();
    matches!(
        p.as_str(),
        "1password.exe"
            | "keepass.exe"
            | "keepassxc.exe"
            | "bitwarden.exe"
            | "dashlane.exe"
            | "consent.exe"
            | "credentialuibroker.exe"
    )
}

fn detect_dangerous_text(norm: &str, in_terminal: bool) -> Option<&'static str> {
    const ALWAYS_HIGH_RISK: &[(&str, &str)] = &[
        ("rm -rf", "destructive recursive delete (rm -rf)"),
        (
            "remove-item -recurse -force",
            "destructive PowerShell recursive delete",
        ),
        ("del /f /s /q", "destructive Windows recursive delete"),
        ("rd /s /q", "destructive directory wipe"),
        ("format c:", "disk format command"),
        ("diskpart", "disk partition utility"),
        ("powershell -e ", "encoded PowerShell payload"),
        ("powershell -ec ", "encoded PowerShell payload"),
        ("powershell -enc", "encoded PowerShell payload"),
        ("iex(", "PowerShell Invoke-Expression"),
        ("invoke-expression", "PowerShell Invoke-Expression"),
        ("curl | sh", "remote shell pipe execution"),
    ];
    for (pat, reason) in ALWAYS_HIGH_RISK {
        if norm.contains(pat) {
            return Some(reason);
        }
    }
    if in_terminal {
        const TERMINAL_HIGH_RISK: &[(&str, &str)] = &[
            ("shutdown ", "system shutdown/reboot command in terminal"),
            ("reg delete", "registry deletion in terminal"),
            ("net user", "account modification in terminal"),
            ("bcdedit", "boot configuration edit in terminal"),
        ];
        for (pat, reason) in TERMINAL_HIGH_RISK {
            if norm.contains(pat) {
                return Some(reason);
            }
        }
    }
    None
}

fn detect_dangerous_hotkey(keys: &str) -> Option<&'static str> {
    let mut parts: Vec<String> = keys
        .split('+')
        .map(|s| normalize_for_policy(s.trim()))
        .filter(|s| !s.is_empty())
        .collect();
    parts.sort();
    let joined = parts.join("+");
    match joined.as_str() {
        "alt+f4" => Some("Alt+F4 closes the active application"),
        "r+win" | "lwin+r" | "r+rwin" => Some("Win+R opens the Windows Run execution dialog"),
        "win+x" | "lwin+x" | "rwin+x" => Some("Win+X opens the privileged power-user menu"),
        "delete+shift" | "del+shift" => {
            Some("Shift+Delete permanently deletes without Recycle Bin")
        }
        "ctrl+esc+shift" => Some("Ctrl+Shift+Esc launches Task Manager"),
        "alt+ctrl+del" | "alt+ctrl+delete" => {
            Some("Ctrl+Alt+Del triggers secure attention sequence")
        }
        _ => None,
    }
}

impl PolicyGuard {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(PolicyState::default()),
        }
    }

    /// Verify and consume a one-time approval token bound to `(action_hash, target_hwnd)`.
    pub fn consume_token(&self, token: &str, action_hash: &str, target_hwnd: isize) -> bool {
        let now = Instant::now();
        let mut st = self.state.lock();
        st.pending_tokens.retain(|_, v| v.expires_at > now);
        if let Some(entry) = st.pending_tokens.get(token) {
            if entry.action_hash == action_hash
                && entry.target_hwnd == target_hwnd
                && entry.expires_at > now
            {
                st.pending_tokens.remove(token);
                return true;
            }
        }
        false
    }

    fn issue_block(&self, reason: String, action_hash: String, target_hwnd: isize) -> PolicyBlock {
        let seq = TOKEN_SEQ.fetch_add(1, Ordering::SeqCst);
        let token = format!("cu_ok_{}_{}", &action_hash[..8], seq);
        let now = Instant::now();
        let mut st = self.state.lock();
        st.pending_tokens.retain(|_, v| v.expires_at > now);
        st.pending_tokens.insert(
            token.clone(),
            PendingApproval {
                action_hash: action_hash.clone(),
                target_hwnd,
                expires_at: now + TOKEN_TTL,
            },
        );
        tracing::warn!(
            target: "win_cu_audit",
            %reason,
            %action_hash,
            target_hwnd,
            "POLICY_BLOCKED high-risk desktop action"
        );
        PolicyBlock {
            reason,
            action_hash,
            target_hwnd,
            pending_token: token,
        }
    }

    /// Evaluate a hotkey chord against policy before sending OS input.
    pub fn check_hotkey(
        &self,
        keys: &str,
        target_hwnd: isize,
        proc_name: &str,
        approval_token: Option<&str>,
    ) -> Result<(), PolicyBlock> {
        let reason = if is_sensitive_process(proc_name) {
            Some(format!("hotkey blocked in sensitive process {proc_name:?}"))
        } else {
            detect_dangerous_hotkey(keys).map(|r| r.to_string())
        };
        let Some(reason) = reason else {
            return Ok(());
        };
        let fp = action_fingerprint("hotkey", keys, target_hwnd);
        if let Some(tok) = approval_token {
            if self.consume_token(tok, &fp, target_hwnd) {
                return Ok(());
            }
        }
        Err(self.issue_block(reason, fp, target_hwnd))
    }

    /// Evaluate typed text (including rolling per-HWND session buffer to catch split-typing).
    pub fn check_type_text(
        &self,
        text: &str,
        target_hwnd: isize,
        proc_name: &str,
        approval_token: Option<&str>,
    ) -> Result<(), PolicyBlock> {
        let norm = normalize_for_policy(text);
        let combined = {
            let mut st = self.state.lock();
            let buf = st.rolling_text.entry(target_hwnd).or_default();
            buf.push_str(&norm);
            if buf.len() > ROLLING_BUFFER_CAP {
                let drop_n = buf.len() - ROLLING_BUFFER_CAP;
                let drain_idx = buf
                    .char_indices()
                    .find(|(idx, _)| *idx >= drop_n)
                    .map(|(idx, _)| idx)
                    .unwrap_or(0);
                buf.drain(..drain_idx);
            }
            buf.clone()
        };

        let reason = if is_sensitive_process(proc_name) {
            Some(format!("typing blocked in sensitive process {proc_name:?}"))
        } else {
            detect_dangerous_text(&combined, is_terminal_process(proc_name)).map(|r| r.to_string())
        };
        let Some(reason) = reason else {
            return Ok(());
        };
        let fp = action_fingerprint("type", &combined, target_hwnd);
        if let Some(tok) = approval_token {
            if self.consume_token(tok, &fp, target_hwnd) {
                // Clear rolling buffer after explicit one-time approval.
                self.state.lock().rolling_text.remove(&target_hwnd);
                return Ok(());
            }
        }
        Err(self.issue_block(reason, fp, target_hwnd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_guard_catches_split_typing_and_obfuscation_and_enforces_one_time_token() {
        let guard = PolicyGuard::new();
        // Split-typing across two requests with caret & zero-width obfuscation.
        assert!(guard
            .check_type_text("r^m\u{200B} -", 99, "pwsh.exe", None)
            .is_ok());
        let block = guard
            .check_type_text("ｒｆ /", 99, "pwsh.exe", None)
            .unwrap_err();
        assert!(block.reason.contains("rm -rf"));

        // Wrong HWND cannot reuse the token.
        assert!(!guard.consume_token(&block.pending_token, &block.action_hash, 100));

        // Exact (token, action_hash, hwnd) succeeds once, then is consumed.
        assert!(guard
            .check_type_text("", 99, "pwsh.exe", Some(&block.pending_token))
            .is_ok());
        assert!(!guard.consume_token(&block.pending_token, &block.action_hash, 99));
    }

    #[test]
    fn policy_guard_blocks_dangerous_hotkeys_and_sensitive_processes() {
        let guard = PolicyGuard::new();
        assert!(guard
            .check_hotkey("Alt+F4", 10, "notepad.exe", None)
            .is_err());
        assert!(guard
            .check_hotkey("Win+R", 10, "explorer.exe", None)
            .is_err());
        assert!(guard
            .check_hotkey("Ctrl+S", 10, "notepad.exe", None)
            .is_ok());
        assert!(guard
            .check_hotkey("Ctrl+C", 10, "1Password.exe", None)
            .is_err());
    }

    #[test]
    fn destructive_control_names_are_flagged() {
        assert!(is_destructive_control_name("立即支付"));
        assert!(is_destructive_control_name("Delete Account"));
        assert!(!is_destructive_control_name("File Menu"));
    }
}
