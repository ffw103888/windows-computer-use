//! Win32 Unicode clipboard snapshot & lossless paste helper.

use std::ptr::copy_nonoverlapping;
use std::time::Duration;

use parking_lot::Mutex;
use windows::Win32::Foundation::{
    GetLastError, GlobalFree, SetLastError, ERROR_SUCCESS, HANDLE, HGLOBAL, HWND,
};
use windows::Win32::Graphics::Gdi::BI_RGB;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_core::PCWSTR;

use crate::error::{win32_err, CuError, CuResult};
use crate::input::guard::InputGuard;
use crate::input::keyboard::{self, vk};

const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

fn standard_format_name(format: u32) -> Option<&'static str> {
    match format {
        CF_BITMAP => Some("CF_BITMAP"),
        CF_DIB => Some("CF_DIB"),
        CF_UNICODETEXT => Some("CF_UNICODETEXT"),
        CF_HDROP => Some("CF_HDROP"),
        CF_DIBV5 => Some("CF_DIBV5"),
        _ => None,
    }
}

fn clipboard_format_name(format: u32) -> String {
    if let Some(name) = standard_format_name(format) {
        return name.to_string();
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetClipboardFormatNameW(format, &mut buf) };
    if len > 0 {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        format!("CF_FORMAT_{format}")
    }
}

fn registered_png_format() -> CuResult<u32> {
    let name: Vec<u16> = "PNG".encode_utf16().chain(std::iter::once(0)).collect();
    let format = unsafe { RegisterClipboardFormatW(PCWSTR::from_raw(name.as_ptr())) };
    if format == 0 {
        Err(win32_err("RegisterClipboardFormatW"))
    } else {
        Ok(format)
    }
}

fn invalid_input(message: impl Into<String>) -> CuError {
    CuError::InvalidInput(message.into())
}

/// Encode a 32-bit BGRA top-down pixel buffer as a bottom-up `CF_DIB` payload.
///
/// The returned bytes are exactly a 40-byte `BITMAPINFOHEADER` followed by the
/// bottom-up pixel rows. `biCompression` is `BI_RGB`, `biBitCount` is 32, and
/// the alpha byte of every input pixel is preserved verbatim.
pub fn encode_dib32_bgra_bottom_up(
    width: u32,
    height: u32,
    bgra_top_down: &[u8],
) -> CuResult<Vec<u8>> {
    if width == 0 || height == 0 {
        return Err(invalid_input(format!(
            "DIB dimensions must be non-zero (got {width}x{height})"
        )));
    }
    if width > i32::MAX as u32 || height > i32::MAX as u32 {
        return Err(invalid_input(format!(
            "DIB dimensions exceed Win32 i32 range (got {width}x{height})"
        )));
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| invalid_input("DIB row byte length overflow"))?;
    let pixel_bytes = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| invalid_input("DIB pixel byte length overflow"))?;
    if bgra_top_down.len() != pixel_bytes {
        return Err(invalid_input(format!(
            "BGRA buffer length mismatch for {width}x{height}: expected {pixel_bytes} bytes, got {}",
            bgra_top_down.len()
        )));
    }
    let pixel_bytes_u32 = u32::try_from(pixel_bytes)
        .map_err(|_| invalid_input("DIB pixel byte length exceeds u32 range"))?;

    let mut out = Vec::with_capacity(40 + pixel_bytes);
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&(height as i32).to_le_bytes()); // biHeight > 0: bottom-up rows
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&BI_RGB.0.to_le_bytes()); // biCompression
    out.extend_from_slice(&pixel_bytes_u32.to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    for row in (0..height as usize).rev() {
        let start = row * row_bytes;
        out.extend_from_slice(&bgra_top_down[start..start + row_bytes]);
    }
    Ok(out)
}

unsafe fn set_clipboard_bytes(
    format: u32,
    bytes: &[u8],
    set_error_api: &'static str,
) -> CuResult<()> {
    let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|_| win32_err("GlobalAlloc"))?;
    let dst = GlobalLock(hmem) as *mut u8;
    if dst.is_null() {
        let err = win32_err("GlobalLock");
        let _ = GlobalFree(hmem);
        return Err(err);
    }
    copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
    let _ = GlobalUnlock(hmem);
    if SetClipboardData(format, HANDLE(hmem.0)).is_err() {
        let err = win32_err(set_error_api);
        let _ = GlobalFree(hmem);
        return Err(err);
    }
    Ok(())
}

const ERROR_ACCESS_DENIED_CODE: u32 = 5;
const ERROR_CLIPBOARD_NOT_OPEN_CODE: u32 = 1418;

/// Process-wide clipboard mutex: prevents concurrent threads inside the same process from
/// interleaving `OpenClipboard(NULL)` / `CloseClipboard()`, which otherwise causes
/// `Win32 1418 (ERROR_CLIPBOARD_NOT_OPEN)`.
static CLIPBOARD_LOCK: Mutex<()> = Mutex::new(());

fn is_transient_clipboard_err(err: &CuError) -> bool {
    matches!(
        err,
        CuError::Win32 {
            code: ERROR_ACCESS_DENIED_CODE | ERROR_CLIPBOARD_NOT_OPEN_CODE,
            ..
        }
    )
}

fn open_clipboard_retry() -> CuResult<()> {
    for attempt in 0..10u64 {
        if unsafe { OpenClipboard(HWND::default()) }.is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(15 + attempt * 5));
    }
    Err(win32_err("OpenClipboard"))
}

/// Serialize in-process clipboard access and retry transient Win32 `1418` (`ERROR_CLIPBOARD_NOT_OPEN`)
/// / `5` (`ERROR_ACCESS_DENIED`) contention caused by background clipboard managers or parallel
/// test processes.
fn with_open_clipboard<T, F>(mut op: F) -> CuResult<T>
where
    F: FnMut() -> CuResult<T>,
{
    let _guard = CLIPBOARD_LOCK.lock();
    let mut last_err: Option<CuError> = None;
    for attempt in 0..8u64 {
        if let Err(e) = open_clipboard_retry() {
            last_err = Some(e);
            std::thread::sleep(Duration::from_millis(20 + attempt * 10));
            continue;
        }
        let res = op();
        unsafe {
            let _ = CloseClipboard();
        }
        match res {
            Ok(v) => return Ok(v),
            Err(e) if is_transient_clipboard_err(&e) && attempt + 1 < 8 => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(20 + attempt * 15));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| win32_err("OpenClipboard")))
}

/// Enumerate human-readable names for all formats currently on the clipboard.
///
/// Standard image/text/drop formats use their stable `CF_*` names, while
/// registered formats (for example `PNG`, `HTML Format`, or `image/svg+xml`)
/// are resolved through `GetClipboardFormatNameW`.
pub fn list_formats() -> CuResult<Vec<String>> {
    with_open_clipboard(|| {
        let mut names = Vec::new();
        let mut format = 0u32;
        loop {
            unsafe { SetLastError(ERROR_SUCCESS) };
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                let code = unsafe { GetLastError() }.0;
                if code == 0 {
                    break;
                }
                return Err(CuError::Win32 {
                    api: "EnumClipboardFormats",
                    code,
                });
            }
            names.push(clipboard_format_name(format));
        }
        Ok(names)
    })
}

/// Read raw PNG bytes from the registered `PNG` clipboard format, if present.
pub fn get_png_bytes() -> CuResult<Option<Vec<u8>>> {
    let format = registered_png_format()?;
    with_open_clipboard(|| {
        if unsafe { IsClipboardFormatAvailable(format) }.is_err() {
            return Ok(None);
        }
        let handle =
            unsafe { GetClipboardData(format) }.map_err(|_| win32_err("GetClipboardData(PNG)"))?;
        let hmem = HGLOBAL(handle.0);
        let len = unsafe { GlobalSize(hmem) };
        let ptr = unsafe { GlobalLock(hmem) } as *const u8;
        if ptr.is_null() || len == 0 {
            return Ok(None);
        }
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
        let _ = unsafe { GlobalUnlock(hmem) };
        Ok(Some(bytes))
    })
}

/// Write raw PNG bytes to the registered `PNG` clipboard format.
pub fn set_png_bytes(png: &[u8]) -> CuResult<()> {
    let format = registered_png_format()?;
    with_open_clipboard(|| unsafe {
        EmptyClipboard().map_err(|_| win32_err("EmptyClipboard"))?;
        set_clipboard_bytes(format, png, "SetClipboardData(PNG)")
    })
}

/// Write an image to the clipboard once in both `CF_DIB` and registered `PNG` formats.
///
/// `bgra_top_down` must contain exactly `width * height * 4` bytes in top-down
/// row order. It is encoded as a bottom-up 32-bit `BI_RGB` DIB so the alpha
/// channel is preserved for applications such as Photoshop, while `png_bytes`
/// is written unchanged to the registered `PNG` clipboard format.
pub fn set_image_dual_format(
    png_bytes: &[u8],
    width: u32,
    height: u32,
    bgra_top_down: &[u8],
) -> CuResult<()> {
    if png_bytes.is_empty() {
        return Err(invalid_input("PNG clipboard payload must not be empty"));
    }
    let dib = encode_dib32_bgra_bottom_up(width, height, bgra_top_down)?;
    let png_format = registered_png_format()?;

    with_open_clipboard(|| unsafe {
        EmptyClipboard().map_err(|_| win32_err("EmptyClipboard"))?;
        set_clipboard_bytes(CF_DIB, &dib, "SetClipboardData(CF_DIB)")?;
        set_clipboard_bytes(png_format, png_bytes, "SetClipboardData(PNG)")?;
        Ok(())
    })
}

/// Read plain Unicode text from the Windows clipboard.
pub fn get_text() -> CuResult<Option<String>> {
    with_open_clipboard(|| {
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
            return Ok(None);
        }
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) }
            .map_err(|_| win32_err("GetClipboardData"))?;
        let ptr = unsafe { GlobalLock(HGLOBAL(handle.0)) } as *const u16;
        if ptr.is_null() {
            return Ok(None);
        }
        let mut len = 0usize;
        unsafe {
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let text = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(HGLOBAL(handle.0));
            Ok(Some(text))
        }
    })
}

/// Write plain Unicode text to the Windows clipboard.
pub fn set_text(text: &str) -> CuResult<()> {
    let mut utf16: Vec<u16> = text.encode_utf16().collect();
    utf16.push(0);
    let byte_len = utf16.len() * std::mem::size_of::<u16>();

    with_open_clipboard(|| unsafe {
        EmptyClipboard().map_err(|_| win32_err("EmptyClipboard"))?;
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len).map_err(|_| win32_err("GlobalAlloc"))?;
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            let _ = GlobalFree(hmem);
            return Err(win32_err("GlobalLock"));
        }
        copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0)).is_err() {
            let _ = GlobalFree(hmem);
            return Err(win32_err("SetClipboardData"));
        }
        Ok(())
    })
}

/// Snapshot of clipboard Unicode text that can be restored after paste.
pub struct ClipboardSnapshot {
    original: Option<String>,
}

impl ClipboardSnapshot {
    pub fn backup() -> CuResult<Self> {
        Ok(Self {
            original: get_text().unwrap_or(None),
        })
    }

    pub fn set_text(&self, text: &str) -> CuResult<()> {
        set_text(text)
    }

    pub fn restore(self) -> CuResult<()> {
        if let Some(orig) = self.original {
            set_text(&orig)?;
        }
        Ok(())
    }
}

/// Lossless long/multiline text entry via clipboard snapshot + `Ctrl+V` + restore.
pub fn type_via_clipboard(text: &str, guard: &InputGuard) -> CuResult<()> {
    guard.check_emergency()?;
    let snap = ClipboardSnapshot::backup()?;
    snap.set_text(text)?;
    std::thread::sleep(Duration::from_millis(25));
    let paste_res = keyboard::hotkey(&[vk::CTRL, vk::KEY_V], guard);
    std::thread::sleep(Duration::from_millis(45));
    let _ = snap.restore();
    paste_res
}

#[cfg(test)]
mod tests {
    use super::*;

    // Valid 2x2 RGBA PNG: red/green on row 0, blue/white on row 1,
    // with alpha values 255/128/64/255.
    const TEST_PNG_2X2: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6,
        0, 0, 0, 114, 182, 13, 36, 0, 0, 0, 22, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240,
        31, 8, 27, 24, 128, 180, 195, 127, 32, 0, 0, 65, 23, 8, 185, 58, 26, 54, 45, 0, 0, 0, 0,
        73, 69, 78, 68, 174, 66, 96, 130,
    ];

    // Same pixels in top-down BGRA byte order.
    const TEST_BGRA_2X2: &[u8] = &[
        0, 0, 255, 255, // red
        0, 255, 0, 128, // green, alpha 128
        255, 0, 0, 64, // blue, alpha 64
        255, 255, 255, 255, // white
    ];

    fn u16_le(bytes: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
    }

    fn u32_le(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    }

    fn i32_le(bytes: &[u8], offset: usize) -> i32 {
        i32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    }

    #[test]
    fn dib32_encoder_is_bottom_up_and_preserves_alpha() {
        let dib = encode_dib32_bgra_bottom_up(2, 2, TEST_BGRA_2X2).unwrap();
        assert_eq!(dib.len(), 40 + TEST_BGRA_2X2.len());
        assert_eq!(u32_le(&dib, 0), 40, "biSize");
        assert_eq!(i32_le(&dib, 4), 2, "biWidth");
        assert_eq!(i32_le(&dib, 8), 2, "positive bottom-up biHeight");
        assert_eq!(u16_le(&dib, 12), 1, "biPlanes");
        assert_eq!(u16_le(&dib, 14), 32, "biBitCount");
        assert_eq!(u32_le(&dib, 16), 0, "BI_RGB compression");
        assert_eq!(u32_le(&dib, 20), TEST_BGRA_2X2.len() as u32);

        // Bottom row (blue, white) is serialized first for positive-height DIBs.
        assert_eq!(&dib[40..48], &TEST_BGRA_2X2[8..16]);
        assert_eq!(&dib[48..56], &TEST_BGRA_2X2[0..8]);
        assert_eq!(dib[43], 64, "bottom-left alpha byte is preserved");
        assert_eq!(dib[55], 128, "top-right alpha byte is preserved");
    }

    #[test]
    fn dib32_encoder_rejects_bad_dimensions_or_length() {
        assert!(encode_dib32_bgra_bottom_up(0, 2, TEST_BGRA_2X2).is_err());
        assert!(encode_dib32_bgra_bottom_up(2, 0, TEST_BGRA_2X2).is_err());
        assert!(encode_dib32_bgra_bottom_up(2, 2, &TEST_BGRA_2X2[..15]).is_err());
    }

    #[test]
    fn live_clipboard_writes_cf_dib_and_png_then_restores_text() {
        let original_text = get_text().unwrap_or(None);

        let outcome = (|| -> CuResult<(Vec<String>, Vec<u8>)> {
            set_image_dual_format(TEST_PNG_2X2, 2, 2, TEST_BGRA_2X2)?;
            let formats = list_formats()?;
            let png_roundtrip = get_png_bytes()?.unwrap_or_default();
            Ok((formats, png_roundtrip))
        })();

        let restore_result = set_text(original_text.as_deref().unwrap_or(""));
        let (formats, png_roundtrip) = outcome.unwrap();
        restore_result.unwrap();

        assert!(
            formats.iter().any(|name| name == "CF_DIB"),
            "clipboard formats missing CF_DIB: {formats:?}"
        );
        assert!(
            formats.iter().any(|name| name == "PNG"),
            "clipboard formats missing registered PNG format: {formats:?}"
        );
        assert_eq!(png_roundtrip, TEST_PNG_2X2);
    }
}
