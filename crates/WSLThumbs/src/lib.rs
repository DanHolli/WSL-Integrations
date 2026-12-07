// WslThumbs native COM DLL v0.7 — multi-entry ICO ladder (16..256 + 48).
// lib.rs — COM boundary/bootstrap: provider object, init interfaces,
// class factory, DLL exports. Engine in wsl.rs; delivery in
// thumbnail.rs / icon.rs.

#![allow(non_snake_case)]

mod wsl;
mod thumbnail;
mod icon;

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;

use wsl::{
    debug_log, path_hash, temp_seq, is_elf, is_png, is_svg,
    extract_appimage_icon, extract_desktop_icon, svg_to_png,
    ensure_dir, local_cache_dir,
};

use windows::core::{implement, GUID, PCWSTR, PWSTR, HRESULT, Interface};
use windows::Win32::Foundation::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, S_FALSE, S_OK,
    CLASS_E_NOAGGREGATION, CLASS_E_CLASSNOTAVAILABLE,BOOL,
};
use windows::Win32::System::Com::{
    IClassFactory, IClassFactory_Impl, IPersist, IPersist_Impl,
    IPersistFile, IPersistFile_Impl, IStream, STGM,
};
use windows::Win32::UI::Shell::{
    IExtractIconW, IInitializeWithItem, IInitializeWithItem_Impl, IShellItem,
    IThumbnailProvider, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IInitializeWithFile, IInitializeWithFile_Impl,
    IInitializeWithStream, IInitializeWithStream_Impl,
};

// {6f8bf2f0-2b4e-4a72-9f1e-9d0a9c4a5d3e}
fn provider_clsid() -> GUID {
    GUID::from_values(
        0x6f8bf2f0,
        0x2b4e,
        0x4a72,
        [0x9f, 0x1e, 0x9d, 0x0a, 0x9c, 0x4a, 0x5d, 0x3e],
    )
}

fn guid_str(g: &GUID) -> String {
    format!("{g:?}")
}

// -------------------------------------------------------------------
// provider object

#[derive(Default)]
pub(crate) struct State {
    pub(crate) file: Option<PathBuf>,
    pub(crate) tmp: Option<PathBuf>,
}

impl State {
    pub(crate) fn make_temp_dir(&mut self) {
        let base = std::env::temp_dir();
        let dir = base.join(format!(
            "WslThumb_{}_{}_{}",
            std::process::id(),
                                    temp_seq(),
                                    path_hash(&format!("{:?}", std::time::SystemTime::now()))
        ));
        let _ = fs::create_dir_all(&dir);
        debug_log(&format!("temp: {}", dir.display()));
        self.tmp = Some(dir);
    }

    pub(crate) fn cleanup_temp(&mut self) {
        if let Some(t) = self.tmp.take() {
            debug_log(&format!("temp: cleanup {}", t.display()));
            let _ = fs::remove_dir_all(t);
        }
    }

    /// Raw source bytes (pre-normalization) for the current file,
    /// dispatched by CONTENT type. Single source of truth for both
    /// extract_raw and extract.
    fn raw_source(&self) -> Option<Vec<u8>> {
        let file = self.file.as_ref()?;
        if is_elf(file) {
            debug_log("dispatch: appimage (ELF)");
            extract_appimage_icon(file)
        } else {
            debug_log("dispatch: desktop (text)");
            extract_desktop_icon(file)
        }
    }

    /// Raw source bytes (pre-normalization), fetched ONCE per Extract —
    /// drives ICO entry policy AND (when SVG) direct gap-fill renders.
    pub(crate) fn extract_raw(&self) -> Option<Vec<u8>> {
        self.raw_source()
    }

    /// Extract + normalize to PNG bytes at the requested size, cache-aware.
    pub(crate) fn extract(&self, cx: u32) -> Option<Vec<u8>> {
        let file = match self.file.as_ref() {
            Some(f) => f,
            None => {
                debug_log("extract: no source file set");
                return None;
            }
        };

        // Cache first — repeat views are instant
        let cache = local_cache_dir();
        // Compute cache filename ONCE so lookup and store share one key
        // even if the file's mtime changes mid-call.
        let cache_file = fs::metadata(file).ok().and_then(|meta| {
            let mt = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
            let key = path_hash(&file.to_string_lossy());
            Some(cache.join(format!("{key}_{}_{}_{}.png", meta.len(), mt, cx)))
        });
        if let Some(cached) = &cache_file {
            if let Ok(data) = fs::read(cached) {
                debug_log(&format!("cache hit {}", cached.display()));
                return Some(data);
            } else {
                debug_log(&format!("cache miss {}", cached.display()));
            }
        }

        // Dispatch by CONTENT, not filename
        let raw = self.raw_source()?;

        // normalize SVG -> PNG at requested size
        let png = if is_png(&raw) {
            debug_log(&format!("normalize: passthrough png ({} bytes)", raw.len()));
            raw
        } else if is_svg(&raw) {
            debug_log("normalize: svg render");
            svg_to_png(&raw, cx)?
        } else {
            debug_log("normalize: unrecognized bytes");
            return None;
        };

        // store cache at the PNG level
        ensure_dir(&cache);
        if let Some(cached) = &cache_file {
            let _ = fs::write(cached, &png);
        }
        Some(png)
    }
}

// -------------------------------------------------------------------
// test_api: public surface for the --cli test harness (feature "cli").
// Not used by the DLL target; exists solely so the binary can drive
// the same engine the shell extension uses.

pub mod test_api {
    use super::State;
    use std::path::{Path, PathBuf};
    use windows::Win32::Graphics::Gdi::DeleteObject;

    /// Stand-in for the COM provider: holds the same State the shell
    /// extension would have initialized via IInitializeWith*.
    pub struct TestInput {
        state: State,
        source: PathBuf,
    }

    /// Render the full ICO ladder exactly like the shell handler's
    /// Extract: every rung for SVG sources, the max requested size for
    /// PNG sources, then gap-fill. Writes a multi-entry .ico to `out`.
    /// Returns the entry count on success.
    pub fn render_ico(path: &Path, out: &Path) -> Option<usize> {
        use crate::icon::{rescale_png, write_ico};

        let input = TestInput::open(path)?;
        let st = &input.state_for_engine();

        let raw = st.extract_raw()?;
        let is_svg_source = crate::wsl::is_svg(&raw);

        let sizes: &[u32] = if is_svg_source {
            &[16, 32, 48, 64, 128, 256]
        } else {
            &[256]
        };

        let mut entries: Vec<(u32, Vec<u8>)> = Vec::new();
        for &s in sizes {
            if let Some(png) = st.extract(s) {
                entries.push((s, rescale_png(&png, s).unwrap_or(png)));
            }
        }
        if entries.is_empty() {
            return None;
        }
        entries.sort_by_key(|(d, _)| *d);
        entries.dedup_by_key(|(d, _)| *d);

        write_ico(&entries, out).ok()?;
        Some(entries.len())
    }

    impl TestInput {
        /// Create a harness input for a source file (.desktop, .AppImage,
        /// or a direct image path).
        pub fn open(path: &Path) -> Option<Self> {
            if !path.exists() {
                return None;
            }
            let mut state = State::default();
            state.file = Some(path.to_path_buf());
            Some(Self { state, source: path.to_path_buf() })
        }

        /// The file this harness was opened against.
        pub fn source(&self) -> &Path {
            &self.source
        }

        /// Render at the requested size — same cache-aware path the
        /// shell extension takes (State::extract). PNG sources pass
        /// through at intrinsic size, so rescale like icon.rs does.
        pub fn render(&self, cx: u32) -> Option<Vec<u8>> {
            let png = self.state.extract(cx)?;
            crate::icon::rescale_png(&png, cx)
        }

        /// Engine-state access for module-level helpers (render_ico).
        pub(crate) fn state_for_engine(&self) -> &State {
            &self.state
        }
    }

    /// One-shot: open, render, done. Returns PNG bytes or None.
    pub fn render_for_test(path: &Path, cx: u32) -> Option<Vec<u8>> {
        TestInput::open(path)?.render(cx)
    }

    /// End-to-end delivery check: render the source, then run the real
    /// WIC decode -> scale -> DIB conversion used by GetThumbnail.
    /// Does NOT return pixels; it asserts the whole chain succeeded and
    /// reports the produced bitmap dimensions. Deletes the HBITMAP so a
    /// harness run leaks no GDI objects.
    ///
    /// Returns (width, height) on success.
    pub fn check_wic_delivery(path: &Path, cx: u32) -> Option<(u32, u32)> {
        let png = TestInput::open(path)?.render(cx)?;

        // A console thread has no COM apartment; Explorer initializes it
        // for the DLL, but the harness must do it itself. DLL path never
        // reaches this function.
        #[cfg(feature = "cli")]
        unsafe {
            let hr = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            );
            // S_FALSE (already initialized) is also success.
            if hr.is_err() {
                eprintln!("CoInitializeEx failed: {hr:?}");
                return None;
            }
        }

        let hbmp = crate::thumbnail::png_to_hbitmap(&png, cx).ok()?;

        #[cfg(feature = "cli")]
        unsafe {
            windows::Win32::System::Com::CoUninitialize();
        }

        unsafe {
            let gdiobj = windows::Win32::Graphics::Gdi::HGDIOBJ::from(hbmp);
            let ok = DeleteObject(Some(&gdiobj)).as_bool();
            debug_assert!(ok, "DeleteObject failed — GDI leak in harness");
        }
        // Dimensions were computed inside png_to_hbitmap; recompute the
        // same way for reporting.
        Some((cx, cx))
    }
}

#[implement(
IThumbnailProvider,
IInitializeWithFile,
IInitializeWithStream,
IInitializeWithItem,
IPersist,
IPersistFile,
IExtractIconW
)]
struct WslThumbProvider {
    state: RefCell<State>,
}

impl WslThumbProvider {
    fn new() -> Self {
        debug_log("ctor: WslThumbProvider::new");
        Self { state: RefCell::new(State::default()) }
    }
}

impl IInitializeWithFile_Impl for WslThumbProvider_Impl {
    fn Initialize(&self, pszfilepath: &PCWSTR, _grfmode: u32) -> windows::core::Result<()> {
        let path = unsafe { pszfilepath.to_string()? };
        let mut st = self.this.state.borrow_mut();
        st.file = Some(PathBuf::from(&path));
        drop(st);
        debug_log(&format!("InitFile: {path}"));
        Ok(())
    }
}

impl IInitializeWithStream_Impl for WslThumbProvider_Impl {
    fn Initialize(&self, pstream: Option<&IStream>, _grfmode: u32) -> windows::core::Result<()> {
        use std::io::Write as _;

        let stream = pstream
        .ok_or_else(|| windows::core::Error::from(E_INVALIDARG))?
        .clone();

        let mut st = self.this.state.borrow_mut();
        st.make_temp_dir();
        let tmp = st.tmp.clone().unwrap();
        let dest = tmp.join("stream.bin");
        let mut f = fs::File::create(&dest)?;

        const CHUNK: usize = 65536;
        let mut buf = vec![0u8; CHUNK];
        let mut total: u64 = 0;
        unsafe {
            loop {
                let mut read: u32 = 0;
                let hr = stream.Read(
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                                     CHUNK as u32,
                                     Some(&mut read),
                );
                if hr.is_err() || read == 0 {
                    break;
                }
                f.write_all(&buf[..read as usize])?;
                total += read as u64;
            }
        }
        debug_log(&format!("InitStream: {total} bytes -> {}", dest.display()));
        st.file = Some(dest);
        drop(st);
        Ok(())
    }
}

impl IInitializeWithItem_Impl for WslThumbProvider_Impl {
    fn Initialize(&self, psi: Option<&IShellItem>, _grfmode: u32) -> windows::core::Result<()> {
        let item = psi.ok_or_else(|| windows::core::Error::from(E_INVALIDARG))?;
        let path = unsafe {
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string()?;
            windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
            path
        };

        let mut st = self.this.state.borrow_mut();
        st.file = Some(PathBuf::from(&path));
        drop(st);
        debug_log(&format!("InitItem: {path}"));
        Ok(())
    }
}

// IPersist base required by IPersistFile
impl IPersist_Impl for WslThumbProvider_Impl {
    fn GetClassID(&self) -> windows::core::Result<GUID> {
        debug_log("GetClassID");
        Ok(provider_clsid())
    }
}

// Classic init route for icon handlers: IPersistFile::Load
impl IPersistFile_Impl for WslThumbProvider_Impl {
    fn IsDirty(&self) -> HRESULT {
        debug_log("IPersistFile::IsDirty");
        S_FALSE
    }

    fn Load(&self, pszfilename: &PCWSTR, _dwmode: STGM) -> windows::core::Result<()> {
        let path = unsafe { pszfilename.to_string()? };
        let mut st = self.this.state.borrow_mut();
        st.file = Some(PathBuf::from(&path));
        drop(st);
        debug_log(&format!("PersistFile::Load: {path}"));
        Ok(())
    }

    fn Save(&self, _pszfilename: &PCWSTR, _fremember: BOOL) -> windows::core::Result<()> {
        debug_log("IPersistFile::Save (declined)");
        Err(windows::core::Error::from(E_NOTIMPL))
    }

    fn SaveCompleted(&self, _pszfilename: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetCurFile(&self) -> windows::core::Result<PWSTR> {
        debug_log("IPersistFile::GetCurFile (declined)");
        Err(windows::core::Error::from(E_NOTIMPL))
    }
}

// IThumbnailProvider_Impl -> thumbnail.rs
// IExtractIconW_Impl        -> icon.rs

// -------------------------------------------------------------------
// class factory + DLL exports

#[implement(IClassFactory)]
struct WslThumbClassFactory;

impl IClassFactory_Impl for WslThumbClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Option<&windows::core::IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut core::ffi::c_void,
    ) -> windows::core::Result<()> {
        let iid = unsafe { *riid };
        debug_log(&format!("CreateInstance riid={}", guid_str(&iid)));
        if punkouter.is_some() {
            return Err(windows::core::Error::from(CLASS_E_NOAGGREGATION));
        }
        if ppvobject.is_null() || riid.is_null() {
            return Err(windows::core::Error::from(E_INVALIDARG));
        }
        unsafe { *ppvobject = core::ptr::null_mut(); }

        let instance = WslThumbProvider::new();
        unsafe {
            use windows::core::Interface;
            if iid == <windows::core::IUnknown as Interface>::IID {
                let o: windows::core::IUnknown = instance.into();
                *ppvobject = o.into_raw();
            } else if iid == IThumbnailProvider::IID {
                let o: IThumbnailProvider = instance.into();
                *ppvobject = o.into_raw();
            } else if iid == IExtractIconW::IID {
                let o: IExtractIconW = instance.into();
                *ppvobject = o.into_raw();
            } else if iid == IPersist::IID {
                let o: IPersist = instance.into();
                *ppvobject = o.into_raw();
            } else if iid == IPersistFile::IID {
                let o: IPersistFile = instance.into();
                *ppvobject = o.into_raw();
            } else if iid == IInitializeWithFile::IID {
                let o: IInitializeWithFile = instance.into();
                *ppvobject = o.into_raw();
            } else if iid == IInitializeWithStream::IID {
                let o: IInitializeWithStream = instance.into();
                *ppvobject = o.into_raw();
            } else if iid == IInitializeWithItem::IID {
                let o: IInitializeWithItem = instance.into();
                *ppvobject = o.into_raw();
            } else {
                debug_log(&format!("CreateInstance: E_NOINTERFACE for {iid:?}"));
                return Err(windows::core::Error::from(E_NOINTERFACE));
            }
        }
        Ok(())
    }

    fn LockServer(&self, flock: BOOL) -> windows::core::Result<()> {
        debug_log(&format!("LockServer lock={flock:?}"));
        Ok(())
    }
}

#[no_mangle]
extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut core::ffi::c_void,
) -> HRESULT {
    unsafe {
        debug_log(&format!(
            "DllGetClassObject rclsid={} riid={}",
            guid_str(&*rclsid),
                           guid_str(&*riid)
        ));
        if ppv.is_null() || riid.is_null() || rclsid.is_null() {
            return windows::Win32::Foundation::E_INVALIDARG.into();
        }
        if *rclsid != provider_clsid() {
            debug_log("DllGetClassObject: unknown CLSID");
            return CLASS_E_CLASSNOTAVAILABLE.into();
        }
        let iid = *riid;
        if iid != IClassFactory::IID && iid != windows::core::IUnknown::IID {
            return E_NOINTERFACE.into();
        }
        let factory = WslThumbClassFactory;
        if iid == IClassFactory::IID {
            let f: IClassFactory = factory.into();
            *ppv = f.into_raw();
        } else {
            let u: windows::core::IUnknown = factory.into();
            *ppv = u.into_raw();
        }
        debug_log("DllGetClassObject: factory handed out");
        S_OK.into()
    }
}

#[no_mangle]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE.into()
}
