//! Hand-written DXGI Desktop Duplication backend using `windows` 0.58 Direct3D11 + DXGI.

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};

use crate::dpi::init_dpi_awareness;
use crate::error::{com_err, CuError, CuResult};
use crate::geometry::Rect;

use super::{CaptureBackend, RawFrame};

pub struct DxgiBackend {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    output_rect: Rect,
    staging: Option<ID3D11Texture2D>,
    last_full_frame: Option<Vec<u8>>,
}

// Safety: COM pointers are only accessed via `&mut self` (exclusive ownership).
unsafe impl Send for DxgiBackend {}

impl DxgiBackend {
    pub fn new() -> CuResult<Self> {
        init_dpi_awareness()?;
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| com_err("D3D11CreateDevice", e))?;

            let device = device
                .ok_or_else(|| CuError::Capture("D3D11CreateDevice returned null device".into()))?;
            let context = context.ok_or_else(|| {
                CuError::Capture("D3D11CreateDevice returned null context".into())
            })?;

            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|e| com_err("ID3D11Device::cast<IDXGIDevice>", e))?;
            let adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| com_err("IDXGIDevice::GetAdapter", e))?;
            let output = adapter
                .EnumOutputs(0)
                .map_err(|e| com_err("IDXGIAdapter::EnumOutputs(0)", e))?;
            let desc = output
                .GetDesc()
                .map_err(|e| com_err("IDXGIOutput::GetDesc", e))?;
            let output_rect = Rect::new(
                desc.DesktopCoordinates.left,
                desc.DesktopCoordinates.top,
                desc.DesktopCoordinates.right,
                desc.DesktopCoordinates.bottom,
            );
            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| com_err("IDXGIOutput::cast<IDXGIOutput1>", e))?;
            let duplication = output1
                .DuplicateOutput(&device)
                .map_err(|e| com_err("IDXGIOutput1::DuplicateOutput", e))?;

            Ok(Self {
                device,
                context,
                duplication,
                output_rect,
                staging: None,
                last_full_frame: None,
            })
        }
    }

    fn ensure_staging(&mut self, src_desc: &D3D11_TEXTURE2D_DESC) -> CuResult<ID3D11Texture2D> {
        if let Some(ref st) = self.staging {
            let mut cur = D3D11_TEXTURE2D_DESC::default();
            unsafe { st.GetDesc(&mut cur) };
            if cur.Width == src_desc.Width && cur.Height == src_desc.Height {
                return Ok(st.clone());
            }
        }
        let mut staging_desc = *src_desc;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.BindFlags = 0;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        staging_desc.MiscFlags = 0;
        let mut tex: Option<ID3D11Texture2D> = None;
        unsafe {
            self.device
                .CreateTexture2D(&staging_desc, None, Some(&mut tex))
                .map_err(|e| com_err("CreateTexture2D(staging)", e))?;
        }
        let tex = tex.ok_or_else(|| CuError::Capture("CreateTexture2D returned null".into()))?;
        self.staging = Some(tex.clone());
        Ok(tex)
    }

    fn crop_from_full(&self, full: &[u8], region: Rect) -> RawFrame {
        let full_w = self.output_rect.width() as usize;
        let full_stride = full_w * 4;
        let crop_w = region.width() as usize;
        let crop_h = region.height() as usize;
        let crop_stride = crop_w * 4;
        let start_x = (region.left - self.output_rect.left) as usize;
        let start_y = (region.top - self.output_rect.top) as usize;

        let mut out = vec![0u8; crop_stride * crop_h];
        for row in 0..crop_h {
            let src_off = (start_y + row) * full_stride + start_x * 4;
            let dst_off = row * crop_stride;
            out[dst_off..dst_off + crop_stride]
                .copy_from_slice(&full[src_off..src_off + crop_stride]);
        }
        RawFrame {
            width: crop_w as u32,
            height: crop_h as u32,
            stride: crop_stride as u32,
            data: out,
            region,
        }
    }
}

impl CaptureBackend for DxgiBackend {
    fn name(&self) -> &'static str {
        "dxgi"
    }

    fn capture(&mut self, region: Rect) -> CuResult<RawFrame> {
        // Only handle regions fully inside primary duplicated output; otherwise let GDI handle virtual desktop.
        if region.left < self.output_rect.left
            || region.top < self.output_rect.top
            || region.right > self.output_rect.right
            || region.bottom > self.output_rect.bottom
        {
            return Err(CuError::Capture(
                "region outside primary DXGI output bounds".into(),
            ));
        }

        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        let timeout_ms = if self.last_full_frame.is_some() {
            16
        } else {
            250
        };
        let acquire_res = unsafe {
            self.duplication
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource)
        };

        match acquire_res {
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                if let Some(ref cached) = self.last_full_frame {
                    return Ok(self.crop_from_full(cached, region));
                }
                return Err(CuError::Capture(
                    "DXGI initial AcquireNextFrame timed out (desktop static)".into(),
                ));
            }
            Err(e) => return Err(com_err("IDXGIOutputDuplication::AcquireNextFrame", e)),
            Ok(()) => {}
        }

        let copy_res = (|| -> CuResult<Vec<u8>> {
            let res = resource.ok_or_else(|| {
                CuError::Capture("AcquireNextFrame returned null resource".into())
            })?;
            let desktop_tex: ID3D11Texture2D = res
                .cast()
                .map_err(|e| com_err("IDXGIResource::cast<ID3D11Texture2D>", e))?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { desktop_tex.GetDesc(&mut desc) };
            let staging = self.ensure_staging(&desc)?;

            unsafe {
                self.context.CopyResource(&staging, &desktop_tex);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| com_err("ID3D11DeviceContext::Map", e))?;

                let w = desc.Width as usize;
                let h = desc.Height as usize;
                let dst_stride = w * 4;
                let src_stride = mapped.RowPitch as usize;
                let src_ptr = mapped.pData as *const u8;
                let mut full = vec![0u8; dst_stride * h];
                for row in 0..h {
                    let src_slice =
                        std::slice::from_raw_parts(src_ptr.add(row * src_stride), dst_stride);
                    full[row * dst_stride..(row + 1) * dst_stride].copy_from_slice(src_slice);
                }
                self.context.Unmap(&staging, 0);
                Ok(full)
            }
        })();

        unsafe {
            let _ = self.duplication.ReleaseFrame();
        }

        let full = copy_res?;
        let frame = self.crop_from_full(&full, region);
        self.last_full_frame = Some(full);
        Ok(frame)
    }
}
