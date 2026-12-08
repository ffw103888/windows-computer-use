//! Native Windows 10/11 WinRT `Windows.Media.Ocr` implementation (zero model download).

use std::sync::OnceLock;

use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine as WinRtOcrApi;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

use cu_core::capture::RawFrame;
use cu_core::geometry::Rect;

use crate::error::{PerceptionError, PerceptionResult};
use crate::ocr::collapse_cjk_spaces;
use crate::ocr::preprocess::{
    compute_upscale_factor, frame_to_rgba, preprocess_for_ocr, upscale_rgba,
};
use crate::ocr::OcrEngine;
use crate::types::{MatchSource, TextMatch};

/// Keep the process-wide Windows MTA alive for the lifetime of the process so that
/// `windows-rs`'s global WinRT `FactoryCache` (e.g. `IOcrEngineStatics`) never points
/// into an unloaded WinRT DLL when short-lived worker/test threads exit.
pub(crate) fn ensure_process_mta_anchored() {
    static MTA_ANCHOR: OnceLock<()> = OnceLock::new();
    MTA_ANCHOR.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
        let _ = std::thread::Builder::new()
            .name("win-cu-mta-anchor".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let _ = tx.send(());
                loop {
                    std::thread::park();
                }
            });
        let _ = rx.recv();
    });
}

pub struct WinRtOcr {
    engine: WinRtOcrApi,
    enhance: bool,
    requested_scale: Option<f32>,
}

// Safety: WinRT OcrEngine is agile/thread-safe and accessed via `&mut self`.
unsafe impl Send for WinRtOcr {}

impl WinRtOcr {
    pub fn new() -> PerceptionResult<Self> {
        ensure_process_mta_anchored();
        let engine = WinRtOcrApi::TryCreateFromUserProfileLanguages().map_err(|e| {
            PerceptionError::OcrUnavailable(format!(
                "WinRT OcrEngine unavailable (install Windows OCR language pack): {e}"
            ))
        })?;
        Ok(Self {
            engine,
            enhance: false,
            requested_scale: None,
        })
    }

    pub fn with_enhance(mut self, enhance: bool, scale: Option<f32>) -> Self {
        self.enhance = enhance;
        self.requested_scale = scale;
        self
    }

    /// Run OCR reusing the existing `OcrEngine` instance with explicit enhance/upscale settings
    /// (avoids re-creating `OcrEngine::TryCreateFromUserProfileLanguages()` on every retry).
    pub fn recognize_with_options(
        &self,
        frame: &RawFrame,
        enhance: bool,
        requested_scale: Option<f32>,
    ) -> PerceptionResult<Vec<TextMatch>> {
        if frame.width < 4 || frame.height < 4 {
            return Ok(Vec::new());
        }
        let rgba = frame_to_rgba(frame);
        let prepared = if enhance {
            preprocess_for_ocr(&rgba)
        } else {
            rgba
        };
        let scale = compute_upscale_factor(frame.width, frame.height, requested_scale);
        let (work, actual_scale) = upscale_rgba(&prepared, scale);
        self.recognize_rgba(&work, frame.region, frame.width, frame.height, actual_scale)
    }

    fn recognize_rgba(
        &self,
        rgba: &image::RgbaImage,
        origin_rect: Rect,
        src_w: u32,
        src_h: u32,
        scale: f32,
    ) -> PerceptionResult<Vec<TextMatch>> {
        struct BitmapGuard(SoftwareBitmap);
        impl Drop for BitmapGuard {
            fn drop(&mut self) {
                let _ = self.0.Close();
            }
        }
        struct WriterGuard(DataWriter);
        impl Drop for WriterGuard {
            fn drop(&mut self) {
                let _ = self.0.Close();
            }
        }

        let w = rgba.width() as i32;
        let h = rgba.height() as i32;
        let writer =
            WriterGuard(DataWriter::new().map_err(|e| PerceptionError::OcrFailed(e.to_string()))?);
        writer
            .0
            .WriteBytes(rgba.as_raw())
            .map_err(|e| PerceptionError::OcrFailed(e.to_string()))?;
        let ibuf = writer
            .0
            .DetachBuffer()
            .map_err(|e| PerceptionError::OcrFailed(e.to_string()))?;
        drop(writer);

        let sb = BitmapGuard(
            SoftwareBitmap::CreateCopyFromBuffer(&ibuf, BitmapPixelFormat::Rgba8, w, h)
                .map_err(|e| PerceptionError::OcrFailed(e.to_string()))?,
        );

        let result = self
            .engine
            .RecognizeAsync(&sb.0)
            .map_err(|e| PerceptionError::OcrFailed(e.to_string()))?
            .get()
            .map_err(|e| PerceptionError::OcrFailed(e.to_string()))?;
        drop(sb);

        let px_per_img_x = origin_rect.width() as f32 / (src_w.max(1) as f32);
        let px_per_img_y = origin_rect.height() as f32 / (src_h.max(1) as f32);

        let lines = result
            .Lines()
            .map_err(|e| PerceptionError::OcrFailed(e.to_string()))?;
        let mut out = Vec::new();
        let count = lines.Size().unwrap_or(0);
        for i in 0..count {
            let Ok(line) = lines.GetAt(i) else { continue };
            let raw_text = line.Text().map(|s| s.to_string()).unwrap_or_default();
            let clean = collapse_cjk_spaces(&raw_text);
            if clean.is_empty() {
                continue;
            }
            let Ok(words) = line.Words() else { continue };
            let wcount = words.Size().unwrap_or(0);
            if wcount == 0 {
                continue;
            }
            let mut min_l = i32::MAX;
            let mut min_t = i32::MAX;
            let mut max_r = i32::MIN;
            let mut max_b = i32::MIN;
            for wi in 0..wcount {
                let Ok(word) = words.GetAt(wi) else { continue };
                let Ok(br) = word.BoundingRect() else {
                    continue;
                };
                let l = origin_rect.left + ((br.X / scale) * px_per_img_x).round() as i32;
                let t = origin_rect.top + ((br.Y / scale) * px_per_img_y).round() as i32;
                let r =
                    origin_rect.left + (((br.X + br.Width) / scale) * px_per_img_x).round() as i32;
                let b =
                    origin_rect.top + (((br.Y + br.Height) / scale) * px_per_img_y).round() as i32;
                min_l = min_l.min(l);
                min_t = min_t.min(t);
                max_r = max_r.max(r);
                max_b = max_b.max(b);
            }
            if min_l >= max_r || min_t >= max_b {
                continue;
            }
            let rect = Rect::new(min_l, min_t, max_r, max_b);
            out.push(TextMatch {
                text: clean.clone(),
                line_text: clean,
                screen_center: rect.center(),
                rect,
                source: MatchSource::Ocr,
                confidence: 1.0,
            });
        }
        out.sort_by_key(|m| (m.rect.top / 16, m.rect.left));
        Ok(out)
    }
}

impl OcrEngine for WinRtOcr {
    fn name(&self) -> &'static str {
        "winrt_ocr"
    }

    fn recognize(&mut self, frame: &RawFrame) -> PerceptionResult<Vec<TextMatch>> {
        self.recognize_with_options(frame, self.enhance, self.requested_scale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winrt_ocr_30_iters_bounded_handles_with_explicit_close() {
        let ocr = match WinRtOcr::new() {
            Ok(o) => o,
            Err(_) => return,
        };
        let frame = RawFrame {
            width: 160,
            height: 80,
            stride: 160 * 4,
            data: vec![240u8; 160 * 80 * 4],
            region: Rect::new(0, 0, 160, 80),
        };
        let _ = ocr.recognize_with_options(&frame, false, None);
        let h_before = cu_core::fault_inject::current_process_handle_count().unwrap_or(0);
        for _ in 0..30 {
            let _ = ocr.recognize_with_options(&frame, false, None);
            let _ = ocr.recognize_with_options(&frame, true, Some(2.0));
        }
        let h_after = cu_core::fault_inject::current_process_handle_count().unwrap_or(0);
        let delta = h_after as i64 - h_before as i64;
        assert!(
            delta <= 24,
            "WinRT OCR 60-pass handle growth exceeded bound: {h_before} -> {h_after} (delta={delta})"
        );
    }
}
