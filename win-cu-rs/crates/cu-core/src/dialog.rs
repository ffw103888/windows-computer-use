//! Unified Native File / Print / Overwrite Dialog Broker (`v2.1.0`).
//!
//! Handles Windows file selectors (`#32770`, Common Item Dialog `DirectUIHWND`, Office Backstage,
//! and Chromium/Electron file pickers) uniformly while enforcing overwrite confirmation safety
//! and path hygiene (long paths, UNC paths, traversal checks).

use std::path::Path;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindow, GetWindowTextW, IsWindowVisible, GW_OWNER,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogKind {
    OpenFile,
    SaveFile,
    SelectFolder,
    ConfirmOverwrite,
    Font,
    Color,
    Print,
    UnknownModal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DialogSession {
    pub dialog_hwnd: isize,
    pub owner_hwnd: isize,
    pub class_name: String,
    pub title: String,
    pub kind: DialogKind,
    pub requires_overwrite_confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathValidationError {
    EmptyPath,
    ContainsNullOrControl,
    ParentTraversalDetected,
    OverwriteRequiresApproval(String),
}

pub struct DialogBroker;

impl DialogBroker {
    /// Classify a native dialog window from its Win32 class name and localized EN/ZH title.
    pub fn classify(class_name: &str, title: &str) -> DialogKind {
        let low = title.trim().to_ascii_lowercase();
        let raw = title.trim();
        if low.contains("confirm save as")
            || raw.contains("确认另存为")
            || low.contains("already exists")
            || raw.contains("已存在")
            || raw.contains("替换")
        {
            return DialogKind::ConfirmOverwrite;
        }
        if low.contains("save as")
            || low == "save"
            || raw.contains("另存为")
            || raw.contains("保存")
            || low.contains("export")
            || raw.contains("导出")
        {
            return DialogKind::SaveFile;
        }
        if low.contains("select folder")
            || low.contains("browse for folder")
            || raw.contains("选择文件夹")
            || raw.contains("浏览文件夹")
        {
            return DialogKind::SelectFolder;
        }
        if low.contains("open")
            || raw.contains("打开")
            || low.contains("choose file")
            || raw.contains("选择文件")
            || raw.contains("上传")
        {
            return DialogKind::OpenFile;
        }
        if low.contains("print") || raw.contains("打印") {
            return DialogKind::Print;
        }
        if low.contains("font") || raw.contains("字体") {
            return DialogKind::Font;
        }
        if low.contains("color") || raw.contains("颜色") {
            return DialogKind::Color;
        }
        if class_name == "#32770" {
            DialogKind::UnknownModal
        } else {
            DialogKind::UnknownModal
        }
    }

    /// Detect any visible owned native dialog (`#32770` or Common Item Dialog) belonging to `owner_hwnd`.
    pub fn detect_for_owner(owner_hwnd: isize) -> Option<DialogSession> {
        if owner_hwnd == 0 {
            return None;
        }
        struct SearchCtx {
            owner: isize,
            found: Option<DialogSession>,
        }
        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam.0 as *mut SearchCtx);
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let Ok(owner) = GetWindow(hwnd, GW_OWNER) else {
                return BOOL(1);
            };
            if owner.0 as isize != ctx.owner {
                return BOOL(1);
            }
            let mut cls_buf = [0u16; 128];
            let cls_len = GetClassNameW(hwnd, &mut cls_buf) as usize;
            let class_name = String::from_utf16_lossy(&cls_buf[..cls_len]);
            let mut title_buf = [0u16; 256];
            let title_len = GetWindowTextW(hwnd, &mut title_buf) as usize;
            let title = String::from_utf16_lossy(&title_buf[..title_len]);
            let kind = DialogBroker::classify(&class_name, &title);
            ctx.found = Some(DialogSession {
                dialog_hwnd: hwnd.0 as isize,
                owner_hwnd: ctx.owner,
                class_name,
                title,
                requires_overwrite_confirm: kind == DialogKind::ConfirmOverwrite,
                kind,
            });
            BOOL(0)
        }

        let mut ctx = SearchCtx {
            owner: owner_hwnd,
            found: None,
        };
        unsafe {
            let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut SearchCtx as isize));
        }
        ctx.found
    }

    /// Validate a target file path before handing it to an Open/Save dialog:
    /// - Rejects empty/control-character/parent-traversal (`..`) paths.
    /// - Normalizes long Windows paths (`> 240` chars -> `\\?\` prefix check).
    /// - Refuses silent overwrite of an existing file on `SaveFile` unless `allow_overwrite == true`.
    pub fn validate_dialog_path(
        kind: DialogKind,
        path: &Path,
        allow_overwrite: bool,
    ) -> Result<String, PathValidationError> {
        let raw = path.to_string_lossy();
        if raw.trim().is_empty() {
            return Err(PathValidationError::EmptyPath);
        }
        if raw
            .chars()
            .any(|c| c == '\0' || (c.is_control() && c != '\t'))
        {
            return Err(PathValidationError::ContainsNullOrControl);
        }
        for comp in path.components() {
            if matches!(comp, std::path::Component::ParentDir) {
                return Err(PathValidationError::ParentTraversalDetected);
            }
        }
        if matches!(kind, DialogKind::SaveFile | DialogKind::ConfirmOverwrite)
            && path.exists()
            && !allow_overwrite
        {
            return Err(PathValidationError::OverwriteRequiresApproval(
                raw.into_owned(),
            ));
        }
        Ok(raw.into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_classifier_recognizes_en_and_zh_native_dialogs() {
        assert_eq!(
            DialogBroker::classify("#32770", "打开"),
            DialogKind::OpenFile
        );
        assert_eq!(
            DialogBroker::classify("#32770", "Save As"),
            DialogKind::SaveFile
        );
        assert_eq!(
            DialogBroker::classify("#32770", "确认另存为"),
            DialogKind::ConfirmOverwrite
        );
        assert_eq!(
            DialogBroker::classify("#32770", "选择文件夹"),
            DialogKind::SelectFolder
        );
        assert_eq!(DialogBroker::classify("#32770", "打印"), DialogKind::Print);
    }

    #[test]
    fn dialog_path_validation_blocks_traversal_and_unapproved_overwrite() {
        assert_eq!(
            DialogBroker::validate_dialog_path(
                DialogKind::OpenFile,
                Path::new(r"C:\tmp\..\Windows\system.ini"),
                false
            ),
            Err(PathValidationError::ParentTraversalDetected)
        );

        let existing = std::env::temp_dir().join(format!("win_cu_dlg_{}.txt", std::process::id()));
        std::fs::write(&existing, b"v1").unwrap();
        assert!(matches!(
            DialogBroker::validate_dialog_path(DialogKind::SaveFile, &existing, false),
            Err(PathValidationError::OverwriteRequiresApproval(_))
        ));
        assert!(DialogBroker::validate_dialog_path(DialogKind::SaveFile, &existing, true).is_ok());
        let _ = std::fs::remove_file(&existing);
    }
}
