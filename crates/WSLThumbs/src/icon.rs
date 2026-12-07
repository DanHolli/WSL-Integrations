// icon.rs — IExtractIconW: multi-entry ICO ladder, gap-fill,
// raster rescale fallback.

use std::fs;
use std::path::Path;

use crate::WslThumbProvider_Impl;
use crate::wsl::{debug_log, is_svg, svg_to_png};

use windows::core::{HSTRING, PCWSTR, PWSTR, Result};
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
use windows::Win32::UI::Shell::IExtractIconW_Impl;
use windows::Win32::UI::WindowsAndMessaging::{LoadImageW, IMAGE_ICON, LR_LOADFROMFILE, HICON};

use resvg::tiny_skia;

const GIL_DONTCACHE: u32 = 0x0001;
const GIL_NOTFILENAME: u32 = 0x0008;

/// Pack PNG renders into a multi-entry ICO (PNG-compressed entries,
/// valid Vista+). Entries must be sorted ascending by size.
pub(crate) fn write_ico(
entries: &[(u32, Vec<u8>)],
path: &Path,
) -> windows::core::Result<()> {
if entries.is_empty() {
        return Err(windows::core::Error::from(E_FAIL));
    }
    let header_len = 6 + 16 * entries.len();
    let payload: usize = entries.iter().map(|(_, p)| p.len()).sum();
    let mut ico: Vec<u8> = Vec::with_capacity(header_len + payload);
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&(entries.len() as u16).to_le_bytes());

    let mut offset = header_len as u32;
    for &(dim, ref png) in entries {
        let db = if dim >= 256 { 0 } else { dim as u8 };
        ico.extend_from_slice(&[db, db, 0, 0]);      // w, h, colors, reserved
        ico.extend_from_slice(&1u16.to_le_bytes());  // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bpp (nominal for PNG entries)
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in entries {
        ico.extend_from_slice(png);
    }
    fs::write(path, &ico)?;
    debug_log(&format!("hicon: wrote ico {} entries {} bytes", entries.len(), ico.len()));
    Ok(())
}

/// Load one size out of an ICO file.
fn load_ico_hicon(path: &Path, cx: u32) -> Result<HICON> {
    let wpath = HSTRING::from(path.as_os_str().to_str().unwrap_or_default());
    unsafe {
        let h = LoadImageW(None, &wpath, IMAGE_ICON, cx as i32, cx as i32, LR_LOADFROMFILE)?;
        let hicon = HICON(h.0);
        debug_log(&format!("hicon: LoadImageW {cx}px ok ({hicon:?})"));
        Ok(hicon)
    }
}

/// Rescale a PNG render to a different size (raster gap-fill fallback).
/// Pure tiny_skia: decode -> bilinear resample -> encode. Only reached
/// when the source is a PNG (or an SVG re-render failed) and the
/// requested slot is uncovered.
pub(crate) fn rescale_png(png: &[u8], cx: u32) -> Option<Vec<u8>> {
    let src = tiny_skia::Pixmap::decode_png(png).ok()?;
    let (sw, sh) = (src.width() as f64, src.height() as f64);

    // larger dimension exactly cx, aspect preserved
    let (tw, th) = if sw >= sh {
        (cx, ((sh * cx as f64 / sw).round() as u32).max(1))
    } else {
        (((sw * cx as f64 / sh).round() as u32).max(1), cx)
    };

    let mut dst = tiny_skia::Pixmap::new(tw, th)?;

    // bilinear, sampling in premultiplied space (safe: linear ops commute
    // with premultiplication)
    let px = |p: &tiny_skia::Pixmap, x: u32, y: u32| -> [f64; 4] {
        let c = p.pixel(x, y).unwrap_or_else(|| {
            tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, 0).unwrap()
        });
        [c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64]
    };

    for dy in 0..th {
        for dx in 0..tw {
            let fx = ((dx as f64 + 0.5) * sw / tw as f64 - 0.5).clamp(0.0, sw - 1.0);
            let fy = ((dy as f64 + 0.5) * sh / th as f64 - 0.5).clamp(0.0, sh - 1.0);
            let (x0, y0) = (fx.floor() as u32, fy.floor() as u32);
            let mut x1 = x0 + 1;
            let mut y1 = y0 + 1;
            x1 = x1.min(src.width() - 1);
            y1 = y1.min(src.height() - 1);
            let (tx, ty) = (fx - x0 as f64, fy - y0 as f64);

            let mut acc = [0.0f64; 4];
            for (ox, oy, wgt) in [
                (x0, y0, (1.0 - tx) * (1.0 - ty)),
                (x1, y0, tx * (1.0 - ty)),
                (x0, y1, (1.0 - tx) * ty),
                (x1, y1, tx * ty),
            ] {
                let c = px(&src, ox, oy);
                for i in 0..4 {
                    acc[i] += c[i] * wgt;
                }
            }

            let r = acc[0].round().clamp(0.0, 255.0) as u8;
            let g = acc[1].round().clamp(0.0, 255.0) as u8;
            let b = acc[2].round().clamp(0.0, 255.0) as u8;
            let a = acc[3].round().clamp(0.0, 255.0) as u8;
            // PremultipliedColorU8::from_rgba clamps channels to ≤ alpha,
            // safe for premultiplied interpolation output.
            let idx = ((dy * tw + dx) * 4) as usize;
            dst.data_mut()[idx..idx + 4].copy_from_slice(&[r, g, b, a]);
        }
    }

    let out = dst.encode_png().ok()?;
    debug_log(&format!("rescale: {sw}x{sh} -> {tw}x{th} ({} bytes)", out.len()));
    Some(out)
}

impl IExtractIconW_Impl for WslThumbProvider_Impl {
    fn GetIconLocation(
        &self,
        uflags: u32,
        psziconfile: PWSTR,
        cwchmax: u32,
        pniindex: *mut i32,
        pwflags: *mut u32,
    ) -> Result<()> {
        debug_log(&format!("GetIconLocation flags={uflags:#x} cap={cwchmax}"));
        unsafe {
            if pniindex.is_null() || pwflags.is_null() {
                return Err(windows::core::Error::from(E_INVALIDARG));
            }
            let path = match self.this.state.borrow().file.clone() {
                Some(f) => f.to_string_lossy().to_string(),
                None => {
                    debug_log("GetIconLocation: no file set (init route missing?)");
                    return Err(windows::core::Error::from(E_FAIL));
                }
            };
            let wide: Vec<u16> = path.encode_utf16().collect();
            let cap = cwchmax as usize;
            if wide.len() + 1 > cap {
                return Err(windows::core::Error::from(E_FAIL));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), psziconfile.as_ptr(), wide.len());
            *psziconfile.as_ptr().add(wide.len()) = 0;
            *pniindex = 0;
            *pwflags |= GIL_NOTFILENAME | GIL_DONTCACHE;
        }
        debug_log("GetIconLocation: ok (NOTFILENAME|DONTCACHE)");
        Ok(())
    }

    fn Extract(
        &self,
        pszfile: &PCWSTR,
        niconindex: u32,
        phiconlarge: *mut HICON,
        phiconsmall: *mut HICON,
        niconsize: u32,
    ) -> Result<()> {
        debug_log(&format!(
            "Extract idx={niconindex} size={niconsize:#x} large_ptr={} small_ptr={}",
            !phiconlarge.is_null(),
                           !phiconsmall.is_null()
        ));
        let _ = pszfile;
        if niconindex != 0 {
            return Err(windows::core::Error::from(E_FAIL));
        }
        // niconsize = MAKELONG(large, small): LOWORD is the LARGE size,
        // HIWORD the small.
        let large = niconsize & 0xFFFF;
        let small = (niconsize >> 16) & 0xFFFF;
        let large = if large == 0 { 32 } else { large };
        let small = if small == 0 { 16 } else { small };
        debug_log(&format!("Extract: small={small} large={large}"));

        let outcome = (|| -> Result<()> {
            let mut st = self.this.state.borrow_mut();
            st.make_temp_dir();

            // Raw source fetched ONCE: drives entry policy AND (when SVG)
            // serves gap-fill renders directly from the vector source.
            let raw = st.extract_raw();
            let raw_is_svg = raw.as_deref().map(is_svg);
            let sizes: Vec<u32> = match raw_is_svg {
                // 48 included: medium-icons view requests it exactly, and a
                // native rung beats GDI downscaling from 64.
                Some(true) => vec![16, 32, 48, 64, 128, 256],
                       Some(false) => vec![large.max(small)],
                       None => return Err(windows::core::Error::from(E_FAIL)),
            };

            let mut entries: Vec<(u32, Vec<u8>)> = Vec::new();
            for s in &sizes {
                if let Some(png) = st.extract(*s) {
                    entries.push((*s, png));
                }
            }

            // Gap coverage: a failed rung must not leave a requested slot
            // uncovered (LoadImageW would then upscale → blur).
            let needed: Vec<u32> = [large, small].to_vec();
            for need in needed {
                let covered = entries.iter().any(|(d, _)| *d >= need);
                if !covered && !entries.is_empty() {
                    let mut filled = false;

                    // BEST: render straight from the vector source at the
                    // needed size — no resampling artifacts at all.
                    if raw_is_svg == Some(true) {
                        if let Some(svg) = raw.as_deref() {
                            if let Some(png) = svg_to_png(svg, need) {
                                debug_log(&format!("hicon: gap {need}px rendered from SVG"));
                                entries.push((need, png));
                                filled = true;
                            }
                        }
                    }

                    // FALLBACK: rescale from the largest surviving entry.
                    // Note: in this branch covered == false, so no entry
                    // is >= need; the largest entry is the best source.
                    // Applies when the source is a PNG, or the SVG
                    // re-render itself failed.
                    if !filled {
                        let source = entries
                        .iter()
                        .max_by_key(|(d, _)| *d)
                        .expect("entries non-empty (checked above)");
                        if let Some(png) = rescale_png(&source.1, need) {
                            debug_log(&format!("hicon: gap {need}px filled from {}px", source.0));
                            entries.push((need, png));
                            filled = true;
                        }
                    }

                    if !filled {
                        debug_log(&format!("hicon: gap {need}px fallback failed"));
                    }
                }
            }

            if entries.is_empty() {
                return Err(windows::core::Error::from(E_FAIL));
            }
            entries.sort_by_key(|(d, _)| *d);

            let tmp = st.tmp.clone().unwrap();
            let ico_path = tmp.join("icon.ico");
            write_ico(&entries, &ico_path)?;

            unsafe {
                if !phiconlarge.is_null() {
                    *phiconlarge = load_ico_hicon(&ico_path, large)?;
                }
                if !phiconsmall.is_null() && small != large {
                    *phiconsmall = load_ico_hicon(&ico_path, small)?;
                } else if !phiconsmall.is_null() {
                    *phiconsmall = *phiconlarge;
                }
            }
            Ok(())
        })();
        self.this.state.borrow_mut().cleanup_temp();
        debug_log(if outcome.is_ok() { "icon extracted" } else { "icon failed" });
        outcome
    }
}
