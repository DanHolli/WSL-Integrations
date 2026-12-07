// thumbnail.rs — IThumbnailProvider: PNG bytes -> WIC decode -> HBITMAP.

use crate::WslThumbProvider_Impl;
use crate::wsl::debug_log;

use windows::core::Result;
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
use windows::Win32::Graphics::Gdi::{
    CreateDIBSection, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    HBITMAP, HDC,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapScaler,
    IWICFormatConverter, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapInterpolationModeHighQualityCubic, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    IThumbnailProvider_Impl, SHCreateMemStream, WTS_ALPHATYPE, WTSAT_ARGB,
};

// pub(crate): the CLI test harness (test_api::check_wic_delivery) drives
// this same WIC chain in-process; the shell path is unchanged.
pub(crate) fn png_to_hbitmap(png: &[u8], cx: u32) -> Result<HBITMAP> {
    unsafe {
        let factory: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        // Decode straight from memory: SHCreateMemStream hands WIC an
        // IStream over our buffer, no temp-file round trip.
        let stm = SHCreateMemStream(Some(png))
        .ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let decoder = factory.CreateDecoderFromStream(
            &stm,
            std::ptr::null(),
                                                      WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;

        let converter: IWICFormatConverter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;

        let mut sw: u32 = 0;
        let mut sh: u32 = 0;
        converter.GetSize(&mut sw, &mut sh)?;
        debug_log(&format!("wic: source {sw}x{sh}, target cx={cx}"));
        if sw == 0 || sh == 0 {
            return Err(windows::core::Error::from(E_FAIL));
        }

        let (tw, th) = if sw >= sh {
            let th = ((sh as u64 * cx as u64) / sw as u64).max(1) as u32;
            (cx, th)
        } else {
            let tw = ((sw as u64 * cx as u64) / sh as u64).max(1) as u32;
            (tw, cx)
        };

        let scaler: IWICBitmapScaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(
            &converter,
            tw,
            th,
            WICBitmapInterpolationModeHighQualityCubic,
        )?;

        let stride = (tw * 4) as usize;
        let mut buf = vec![0u8; stride * th as usize];
        scaler.CopyPixels(core::ptr::null(), stride as u32, &mut buf)?;

        // Top-down DIB (negative height) — matches WIC row order
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: tw as i32,
                biHeight: -(th as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0 as u32,
                biSizeImage: (stride * th as usize) as u32,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
        let hbmp = CreateDIBSection(
            HDC::default(),
                                    &bmi,
                                    DIB_RGB_COLORS,
                                    &mut bits,
                                    windows::Win32::Foundation::HANDLE::default(),
                                    0,
        )?;

        if bits.is_null() {
            return Err(windows::core::Error::from(E_FAIL));
        }
        std::ptr::copy_nonoverlapping(buf.as_ptr(), bits as *mut u8, buf.len());
        Ok(hbmp)
    }
}

impl IThumbnailProvider_Impl for WslThumbProvider_Impl {
    fn GetThumbnail(
        &self,
        cx: u32,
        phbmp: *mut HBITMAP,
        pdwalpha: *mut WTS_ALPHATYPE,
    ) -> Result<()> {
        debug_log(&format!("GetThumbnail cx={cx}"));
        unsafe {
            if phbmp.is_null() || pdwalpha.is_null() {
                return Err(windows::core::Error::from(E_INVALIDARG));
            }
            *phbmp = HBITMAP::default();
            *pdwalpha = WTSAT_ARGB;
        }

        let outcome = (|| -> Result<()> {
            // Read-only borrow: extract takes &self; no temp dir needed
            // anymore since decoding is in-memory.
            let st = self.this.state.borrow();
            let png = match st.extract(cx) {
                Some(p) => p,
                       None => return Err(windows::core::Error::from(E_FAIL)),
            };
            let hbmp = png_to_hbitmap(&png, cx)?;
            unsafe { *phbmp = hbmp; }
            Ok(())
        })();
        debug_log(if outcome.is_ok() { "thumbnail delivered" } else { "thumbnail failed" });
        outcome
    }
}
