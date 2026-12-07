//! Physical kill-switch & server-side high-risk policy guardrails.
//!
//! Physical kill-switch triggers emergency abort when:
//! 1. Cursor is slammed to top-left corner `(0, 0)` (<= 1px), OR
//! 2. `Pause` key (`VK_PAUSE`) is pressed, OR
//! 3. `Ctrl + Alt + Shift + Q` is pressed simultaneously.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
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
// Server-side High-Risk Policy Guardrail (v0.5.1)
// ---------------------------------------------------------------------------

const TOKEN_TTL: Duration = Duration::from_secs(60);
const ROLLING_BUFFER_CAP: usize = 128;
static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskLevel {
    High,
    /// Critical actions (UAC/secure desktop, disk wipe, boot edit) are AlwaysBlock and
    /// cannot be overridden by a one-time approval token.
    Critical,
}

#[derive(Debug, Clone)]
pub struct PolicyBlock {
    pub reason: String,
    pub risk: RiskLevel,
    pub action_hash: String,
    pub target_hwnd: isize,
    pub pending_token: Option<String>,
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
/// - Clipboard text payload inspection (blocks `set_clipboard("powershell -enc ...") -> Ctrl+V`)
/// - AlwaysBlock (`RiskLevel::Critical`) for UAC/secure-desktop and disk/boot destruction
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
        if matches!(ch, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '^') {
            continue;
        }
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

fn is_always_block_process(proc_name: &str) -> bool {
    let p = proc_name.to_lowercase();
    matches!(p.as_str(), "consent.exe" | "credentialuibroker.exe")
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

fn detect_dangerous_text(norm: &str, in_terminal: bool) -> Option<(&'static str, RiskLevel)> {
    const CRITICAL_ALWAYS_BLOCK: &[(&str, &str)] = &[
        ("format c:", "disk format command"),
        ("diskpart", "disk partition utility"),
        ("bcdedit", "boot configuration edit"),
        ("cipher /w", "free-space disk wipe"),
    ];
    for (pat, reason) in CRITICAL_ALWAYS_BLOCK {
        if norm.contains(pat) {
            return Some((reason, RiskLevel::Critical));
        }
    }
    const ALWAYS_HIGH_RISK: &[(&str, &str)] = &[
        ("rm -rf", "destructive recursive delete (rm -rf)"),
        (
            "remove-item -recurse -force",
            "destructive PowerShell recursive delete",
        ),
        ("del /f /s /q", "destructive Windows recursive delete"),
        ("del /s /q", "destructive Windows recursive delete"),
        ("rd /s /q", "destructive directory wipe"),
        ("powershell -e ", "encoded PowerShell payload"),
        ("powershell -ec ", "encoded PowerShell payload"),
        ("powershell -enc", "encoded PowerShell payload"),
        ("powershell -encodedcommand", "encoded PowerShell payload"),
        ("pwsh -enc", "encoded PowerShell payload"),
        ("mshta ", "mshta script execution"),
        ("rundll32 ", "rundll32 execution"),
        ("schtasks ", "scheduled task modification"),
        ("iex(", "PowerShell Invoke-Expression"),
        ("invoke-expression", "PowerShell Invoke-Expression"),
        ("curl | sh", "remote shell pipe execution"),
    ];
    for (pat, reason) in ALWAYS_HIGH_RISK {
        if norm.contains(pat) {
            return Some((reason, RiskLevel::High));
        }
    }
    if in_terminal {
        const TERMINAL_HIGH_RISK: &[(&str, &str)] = &[
            ("shutdown ", "system shutdown/reboot command in terminal"),
            ("reg delete", "registry deletion in terminal"),
            ("reg add", "registry modification in terminal"),
            ("net user", "account modification in terminal"),
            ("cmd /c", "nested command shell execution"),
        ];
        for (pat, reason) in TERMINAL_HIGH_RISK {
            if norm.contains(pat) {
                return Some((reason, RiskLevel::High));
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

    fn issue_block(
        &self,
        reason: String,
        risk: RiskLevel,
        action_hash: String,
        target_hwnd: isize,
    ) -> PolicyBlock {
        let pending_token = if risk == RiskLevel::Critical {
            None
        } else {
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
            Some(token)
        };
        tracing::warn!(
            target: "win_cu_audit",
            %reason,
            ?risk,
            %action_hash,
            target_hwnd,
            "POLICY_BLOCKED high-risk desktop action"
        );
        PolicyBlock {
            reason,
            risk,
            action_hash,
            target_hwnd,
            pending_token,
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
        let finding = if is_always_block_process(proc_name) {
            Some((
                format!("UAC/secure-desktop process {proc_name:?} requires human intervention"),
                RiskLevel::Critical,
            ))
        } else if is_sensitive_process(proc_name) {
            Some((
                format!("hotkey blocked in sensitive process {proc_name:?}"),
                RiskLevel::High,
            ))
        } else {
            detect_dangerous_hotkey(keys).map(|r| (r.to_string(), RiskLevel::High))
        };
        let Some((reason, risk)) = finding else {
            return Ok(());
        };
        let fp = action_fingerprint("hotkey", keys, target_hwnd);
        if risk != RiskLevel::Critical {
            if let Some(tok) = approval_token {
                if self.consume_token(tok, &fp, target_hwnd) {
                    return Ok(());
                }
            }
        }
        Err(self.issue_block(reason, risk, fp, target_hwnd))
    }

    /// Evaluate clipboard text writes so `set_clipboard("powershell -enc ...") -> Ctrl+V`
    /// cannot bypass `type_text` command inspection.
    pub fn check_clipboard_text(
        &self,
        text: &str,
        target_hwnd: isize,
        proc_name: &str,
        approval_token: Option<&str>,
    ) -> Result<(), PolicyBlock> {
        let norm = normalize_for_policy(text);
        let finding = if is_always_block_process(proc_name) {
            Some((
                format!("clipboard write blocked for UAC/secure process {proc_name:?}"),
                RiskLevel::Critical,
            ))
        } else {
            detect_dangerous_text(&norm, is_terminal_process(proc_name))
                .map(|(r, risk)| (format!("clipboard payload blocked: {r}"), risk))
        };
        let Some((reason, risk)) = finding else {
            return Ok(());
        };
        let fp = action_fingerprint("clipboard", &norm, target_hwnd);
        if risk != RiskLevel::Critical {
            if let Some(tok) = approval_token {
                if self.consume_token(tok, &fp, target_hwnd) {
                    return Ok(());
                }
            }
        }
        Err(self.issue_block(reason, risk, fp, target_hwnd))
    }

    /// Evaluate an application-native script (e.g., Photoshop ExtendScript JSX) before COM Invoke
    /// so `system.callSystem`, `app.system()`, and `File/Folder.remove()` cannot bypass keyboard guardrails.
    pub fn check_app_script(
        &self,
        app: &str,
        script: &str,
        approval_token: Option<&str>,
    ) -> Result<(), PolicyBlock> {
        let norm = normalize_for_policy(script);
        const DANGEROUS_EXTENDSCRIPT: &[(&str, &str, RiskLevel)] = &[
            (
                "system.callsystem",
                "ExtendScript system.callSystem shell execution",
                RiskLevel::Critical,
            ),
            (
                "app.system(",
                "Photoshop app.system() shell execution",
                RiskLevel::Critical,
            ),
            (
                ".execute()",
                "ExtendScript File.execute() launches external binary",
                RiskLevel::High,
            ),
            (
                ".remove()",
                "ExtendScript File/Folder.remove() deletes filesystem entries",
                RiskLevel::High,
            ),
        ];
        let mut finding: Option<(String, RiskLevel)> = None;
        for (pat, reason, risk) in DANGEROUS_EXTENDSCRIPT {
            if norm.contains(pat) {
                finding = Some((format!("{app} script blocked: {reason}"), *risk));
                break;
            }
        }
        if finding.is_none() {
            if let Some((reason, risk)) = detect_dangerous_text(&norm, true) {
                finding = Some((format!("{app} script blocked: {reason}"), risk));
            }
        }
        let Some((reason, risk)) = finding else {
            return Ok(());
        };
        let fp = action_fingerprint(&format!("app_script:{app}"), &norm, 0);
        if risk != RiskLevel::Critical {
            if let Some(tok) = approval_token {
                if self.consume_token(tok, &fp, 0) {
                    return Ok(());
                }
            }
        }
        Err(self.issue_block(reason, risk, fp, 0))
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

        let finding = if is_always_block_process(proc_name) {
            Some((
                format!("UAC/secure-desktop process {proc_name:?} requires human intervention"),
                RiskLevel::Critical,
            ))
        } else if is_sensitive_process(proc_name) {
            Some((
                format!("typing blocked in sensitive process {proc_name:?}"),
                RiskLevel::High,
            ))
        } else {
            detect_dangerous_text(&combined, is_terminal_process(proc_name))
                .map(|(r, risk)| (r.to_string(), risk))
        };
        let Some((reason, risk)) = finding else {
            return Ok(());
        };
        let fp = action_fingerprint("type", &combined, target_hwnd);
        if risk != RiskLevel::Critical {
            if let Some(tok) = approval_token {
                if self.consume_token(tok, &fp, target_hwnd) {
                    self.state.lock().rolling_text.remove(&target_hwnd);
                    return Ok(());
                }
            }
        }
        Err(self.issue_block(reason, risk, fp, target_hwnd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_guard_catches_split_typing_and_obfuscation_and_enforces_one_time_token() {
        let guard = PolicyGuard::new();
        assert!(guard
            .check_type_text("r^m\u{200B} -", 99, "pwsh.exe", None)
            .is_ok());
        let block = guard
            .check_type_text("ｒｆ /", 99, "pwsh.exe", None)
            .unwrap_err();
        assert!(block.reason.contains("rm -rf"));

        let tok = block
            .pending_token
            .as_deref()
            .expect("High risk issues token");
        assert!(!guard.consume_token(tok, &block.action_hash, 100));
        assert!(guard.check_type_text("", 99, "pwsh.exe", Some(tok)).is_ok());
        assert!(!guard.consume_token(tok, &block.action_hash, 99));
    }

    #[test]
    fn policy_guard_blocks_dangerous_hotkeys_uac_and_clipboard_payloads() {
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

        // Critical UAC process is AlwaysBlock (never issues an override token).
        let uac = guard
            .check_hotkey("Alt+Y", 1, "consent.exe", None)
            .unwrap_err();
        assert_eq!(uac.risk, RiskLevel::Critical);
        assert!(uac.pending_token.is_none());

        // Clipboard paste bypass is caught with caret obfuscation normalization.
        let clip = guard
            .check_clipboard_text("p^o^w^e^r^s^h^e^l^l -enc AAAA", 2, "explorer.exe", None)
            .unwrap_err();
        assert!(clip.reason.contains("clipboard payload blocked"));

        // ExtendScript shell/file bypass is caught at the unified policy layer.
        let ps_shell = guard
            .check_app_script("photoshop", "app.system('calc.exe')", None)
            .unwrap_err();
        assert_eq!(ps_shell.risk, RiskLevel::Critical);
        assert!(ps_shell.pending_token.is_none());
        let ps_del = guard
            .check_app_script("photoshop", "new File('C:/a.psd').remove()", None)
            .unwrap_err();
        assert_eq!(ps_del.risk, RiskLevel::High);
        assert!(ps_del.pending_token.is_some());
    }

    #[test]
    fn destructive_control_names_are_flagged() {
        assert!(is_destructive_control_name("立即支付"));
        assert!(is_destructive_control_name("Delete Account"));
        assert!(!is_destructive_control_name("File Menu"));
    }
}
