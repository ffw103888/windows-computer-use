//! Cache-backed native `UIAutomationCore.dll` scanner using `windows 0.58`.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationTreeWalker, TreeScope_Element, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId, UIA_HelpTextPropertyId,
    UIA_IsEnabledPropertyId, UIA_IsKeyboardFocusablePropertyId, UIA_IsOffscreenPropertyId,
    UIA_NamePropertyId, UIA_ValueValuePropertyId,
};

use cu_core::geometry::Rect;

use crate::error::{PerceptionError, PerceptionResult};
use crate::types::UIElement;
use crate::uia::{seed, ScanConfig, UiaScanner};

pub(crate) fn control_type_names(id: i32) -> (&'static str, &'static str) {
    match id {
        50000 => ("Button", "Btn"),
        50001 => ("Calendar", "Cal"),
        50002 => ("CheckBox", "Chk"),
        50003 => ("ComboBox", "Cmb"),
        50004 => ("Edit", "Edit"),
        50005 => ("Hyperlink", "Link"),
        50006 => ("Image", "Img"),
        50007 => ("ListItem", "LItem"),
        50008 => ("List", "List"),
        50009 => ("Menu", "Menu"),
        50010 => ("MenuBar", "MBar"),
        50011 => ("MenuItem", "MItem"),
        50012 => ("ProgressBar", "Prog"),
        50013 => ("RadioButton", "Radio"),
        50014 => ("ScrollBar", "Scroll"),
        50015 => ("Slider", "Slide"),
        50016 => ("Spinner", "Spin"),
        50017 => ("StatusBar", "Stat"),
        50018 => ("Tab", "Tab"),
        50019 => ("TabItem", "Tab"),
        50020 => ("Text", "Txt"),
        50021 => ("ToolBar", "TBar"),
        50022 => ("ToolTip", "Tip"),
        50023 => ("Tree", "Tree"),
        50024 => ("TreeItem", "TItem"),
        50025 => ("Custom", "Cust"),
        50026 => ("Group", "Grp"),
        50027 => ("Thumb", "Thumb"),
        50028 => ("DataGrid", "Grid"),
        50029 => ("DataItem", "DItem"),
        50030 => ("Document", "Doc"),
        50031 => ("SplitButton", "SBtn"),
        50032 => ("Window", "Win"),
        50033 => ("Pane", "Pane"),
        50034 => ("Header", "Hdr"),
        50035 => ("HeaderItem", "HItem"),
        50036 => ("Table", "Tbl"),
        50037 => ("TitleBar", "Title"),
        50038 => ("Separator", "Sep"),
        _ => ("Unknown", "Unk"),
    }
}

pub(crate) fn is_skip_subtree(control_type_id: i32) -> bool {
    matches!(control_type_id, 50014 | 50022 | 50038) // ScrollBar | ToolTip | Separator
}

pub(crate) fn is_interactive(control_type_id: i32) -> bool {
    matches!(
        control_type_id,
        50000
            | 50002
            | 50003
            | 50004
            | 50005
            | 50007
            | 50011
            | 50013
            | 50015
            | 50016
            | 50019
            | 50024
            | 50029
            | 50031
            | 50035
    )
}

pub(crate) fn extract_rect(elem: &IUIAutomationElement) -> Option<Rect> {
    let br = unsafe { elem.CachedBoundingRectangle().ok()? };
    let r = Rect::new(br.left, br.top, br.right, br.bottom);
    if r.is_valid() {
        Some(r)
    } else {
        None
    }
}

pub(crate) fn extract_element(
    elem: &IUIAutomationElement,
    element_id: u32,
    depth: u32,
    is_popup: bool,
) -> Option<UIElement> {
    let rect = extract_rect(elem)?;
    let is_offscreen = unsafe {
        elem.CachedIsOffscreen()
            .map(|b| b.as_bool())
            .unwrap_or(false)
    };
    if is_offscreen {
        return None;
    }
    let ct_id = unsafe { elem.CachedControlType().map(|c| c.0).unwrap_or(0) };
    let (ct_name, short_type) = control_type_names(ct_id);
    let name = unsafe { elem.CachedName().map(|s| s.to_string()).unwrap_or_default() };
    let automation_id = unsafe {
        elem.CachedAutomationId()
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let help_text = unsafe {
        elem.CachedHelpText()
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let is_enabled = unsafe { elem.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true) };
    let is_keyboard_focusable = unsafe {
        elem.CachedIsKeyboardFocusable()
            .map(|b| b.as_bool())
            .unwrap_or(false)
    };

    let keep = is_interactive(ct_id)
        || (is_keyboard_focusable && !name.trim().is_empty())
        || (ct_id == 50020 && !name.trim().is_empty()); // Text with label
    if !keep {
        return None;
    }

    Some(UIElement {
        element_id,
        control_type: ct_name.to_string(),
        short_type: short_type.to_string(),
        name,
        automation_id,
        help_text,
        value: None,
        rect,
        is_enabled,
        is_offscreen,
        is_keyboard_focusable,
        depth,
        is_popup,
    })
}

pub struct WinUiaScanner {
    pub(crate) uia: IUIAutomation,
    pub(crate) cache_req: IUIAutomationCacheRequest,
    pub(crate) walker: IUIAutomationTreeWalker,
    pub config: ScanConfig,
}

// Safety: COM initialized as COINIT_MULTITHREADED; accessed exclusively via `&mut self`.
unsafe impl Send for WinUiaScanner {}

impl WinUiaScanner {
    pub fn new(config: ScanConfig) -> PerceptionResult<Self> {
        crate::ocr::winrt::ensure_process_mta_anchored();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| PerceptionError::Uia {
                context: "CoCreateInstance(CUIAutomation)",
                detail: e.to_string(),
            })?;
            let cache_req = uia.CreateCacheRequest().map_err(|e| PerceptionError::Uia {
                context: "CreateCacheRequest",
                detail: e.to_string(),
            })?;
            for prop in [
                UIA_BoundingRectanglePropertyId,
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_IsKeyboardFocusablePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_AutomationIdPropertyId,
                UIA_HelpTextPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_ValueValuePropertyId,
            ] {
                let _ = cache_req.AddProperty(prop);
            }
            let _ = cache_req.SetTreeScope(TreeScope_Element);
            let walker = uia.ControlViewWalker().map_err(|e| PerceptionError::Uia {
                context: "ControlViewWalker",
                detail: e.to_string(),
            })?;
            Ok(Self {
                uia,
                cache_req,
                walker,
                config,
            })
        }
    }

    pub(crate) fn bfs_from_roots(
        &self,
        roots: Vec<IUIAutomationElement>,
        capture_rect: Rect,
        is_popup: bool,
    ) -> Vec<UIElement> {
        let deadline = Instant::now() + Duration::from_millis(self.config.timeout_ms);
        let mut queue: VecDeque<(IUIAutomationElement, u32)> =
            roots.into_iter().map(|r| (r, 0u32)).collect();
        let mut out = Vec::new();
        let mut visited = 0usize;
        let mut next_id = 1u32;

        while let Some((elem, depth)) = queue.pop_front() {
            if visited >= self.config.max_visit
                || out.len() >= self.config.max_elements
                || Instant::now() >= deadline
            {
                break;
            }
            visited += 1;

            let ct_id = unsafe { elem.CachedControlType().map(|c| c.0).unwrap_or(0) };
            if is_skip_subtree(ct_id) {
                continue;
            }

            if let Some(ui) = extract_element(&elem, next_id, depth, is_popup) {
                if ui.rect.intersects(capture_rect) {
                    out.push(ui);
                    next_id += 1;
                }
            }

            if depth >= self.config.max_depth {
                continue;
            }

            let mut child = unsafe {
                self.walker
                    .GetFirstChildElementBuildCache(&elem, &self.cache_req)
                    .ok()
            };
            while let Some(c) = child {
                if visited + queue.len() >= self.config.max_visit || Instant::now() >= deadline {
                    break;
                }
                let next = unsafe {
                    self.walker
                        .GetNextSiblingElementBuildCache(&c, &self.cache_req)
                        .ok()
                };
                queue.push_back((c, depth + 1));
                child = next;
            }
        }
        out
    }
}

impl UiaScanner for WinUiaScanner {
    fn scan_window(&mut self, hwnd: isize, capture_rect: Rect) -> PerceptionResult<Vec<UIElement>> {
        let root = unsafe {
            self.uia
                .ElementFromHandleBuildCache(HWND(hwnd as *mut c_void), &self.cache_req)
                .map_err(|e| PerceptionError::Uia {
                    context: "ElementFromHandleBuildCache",
                    detail: e.to_string(),
                })?
        };
        Ok(self.bfs_from_roots(vec![root], capture_rect, false))
    }

    fn seed_roots_in_region(
        &mut self,
        hwnd: isize,
        region: Rect,
    ) -> PerceptionResult<Vec<UIElement>> {
        seed::seed_roots(self, hwnd, region)
    }
}
