// wsl.rs — the co-processor: sniffing, SVG rendering, AppImage squashfs,
// .desktop metadata, WSL registry/distro resolution, cache management.
// Knows nothing about COM, thumbnails, or icons — pure capability library.

#![allow(non_snake_case)]

use std::fs;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use resvg::tiny_skia;
use resvg::usvg;

use backhand::{FilesystemReader, InnerNode, Node, SquashfsFileReader};
use windows_registry::CURRENT_USER;

// -------------------------------------------------------------------
// diagnostics

pub(crate) fn debug_log(msg: &str) {
    #[cfg(feature = "cli")]
    // Harness build: log straight to stdout — the CLI IS the log.
    // Redirect to a file if a persisted trail is wanted.
    println!("{msg}");

    #[cfg(not(feature = "cli"))]
    // DLL build: opt-in file logging — appends only if the user
    // has created C:\WslThumbs\debug.log.
    {
        use std::io::Write as _;
        if let Ok(mut f) = fs::OpenOptions::new()
            .append(true)
            .open(r"C:\WslThumbs\debug.log")
            {
                let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
                let _ = writeln!(f, "{now} {msg}");
            }
    }
}
pub(crate) fn local_cache_dir() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default())
    .join("WslThumbCache")
}

pub(crate) fn ensure_dir(p: &Path) {
    let _ = fs::create_dir_all(p);
}

pub(crate) fn path_hash(s: &str) -> String {
    // fnv-1a
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Monotonic per-process counter — temp dir uniqueness even when two
/// threads land in the same clock tick (which previously produced a
/// colliding directory and a lost icon.ico race).
pub(crate) fn temp_seq() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

// -------------------------------------------------------------------
// sniffers

pub(crate) fn is_png(data: &[u8]) -> bool {
    data.starts_with(&[0x89, b'P', b'N', b'G'])}

pub(crate) fn is_svg(data: &[u8]) -> bool {
    if data.len() < 4 {
        return false;
    }
    let head = &data[..data.len().min(512)];
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim_start();
    trimmed.starts_with("<svg") || trimmed.starts_with("<?xml")
}

/// First 16 bytes of a file, zero-filled on short read/error — magic sniffing.
fn read_head(path: &Path) -> [u8; 16] {
    let mut head = [0u8; 16];
    if let Ok(mut f) = fs::File::open(path) {
        let _ = f.read(&mut head);
    }
    head
}

/// True if the file begins with ELF magic (\x7fELF) — AppImages.
pub(crate) fn is_elf(path: &Path) -> bool {
    let r = read_head(path).starts_with(&[0x7f, b'E', b'L', b'F']);
    debug_log(&format!("sniff: elf({}) = {}", path.display(), r));
    r
}

// -------------------------------------------------------------------
// SVG rendering (resvg)

pub(crate) fn svg_to_png(svg: &[u8], px: u32) -> Option<Vec<u8>> {
    let opts = usvg::Options::default();
    let tree = match usvg::Tree::from_data(svg, &opts) {
        Ok(t) => t,
        Err(e) => {
            debug_log(&format!("svg: usvg parse failed: {e}"));
            return None;
        }
    };

    let size = tree.size();
    let (sw, sh) = (size.width(), size.height());
    debug_log(&format!("svg: intrinsic {}x{}, target px={}", sw, sh, px));
    if sw <= 0.0 || sh <= 0.0 {
        debug_log("svg: zero intrinsic size");
        return None;
    }

    let scale = (px as f32 / sw).min(px as f32 / sh);
    let w = ((sw * scale).ceil() as u32).max(1);
    let h = ((sh * scale).ceil() as u32).max(1);

    let mut pixmap = match tiny_skia::Pixmap::new(w, h) {
        Some(p) => p,
        None => {
            debug_log(&format!("svg: pixmap alloc failed {w}x{h}"));
            return None;
        }
    };
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(w as f32 / sw, h as f32 / sh),
                  &mut pixmap.as_mut(),
    );

    match pixmap.encode_png() {
        Ok(b) => {
            debug_log(&format!("svg: rendered {w}x{h} ({} bytes)", b.len()));
            Some(b)
        }
        Err(e) => {
            debug_log(&format!("svg: png encode failed: {e}"));
            None
        }
    }
}

// -------------------------------------------------------------------
// appimage (backhand)

fn find_sqfs_offset(f: &mut fs::File) -> Option<u64> {
    const MAGIC: [u8; 4] = [0x68, 0x73, 0x71, 0x73]; // "hsqs"
    const WINDOW: usize = 1024 * 1024;

    f.seek(SeekFrom::Start(0)).ok()?;
    let mut buf = vec![0u8; WINDOW];
    let mut pos: u64 = 0;
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            debug_log("appimage: eof before any hsqs");
            return None;
        }
        for i in 0..n.saturating_sub(3) {
            if buf[i..i + 4] == MAGIC {
                if i + 32 <= n
                    && buf[i + 28] == 4
                    && buf[i + 29] == 0
                    && buf[i + 30] == 0
                    && buf[i + 31] == 0
                    {
                        let off = pos + i as u64;
                        debug_log(&format!("appimage: valid superblock at {off}"));
                        f.seek(SeekFrom::Start(0)).ok()?;
                        return Some(off);
                    }
                    debug_log(&format!(
                        "appimage: spurious hsqs at {} (bad version)",
                                       pos + i as u64
                    ));
            }
        }
        if n < WINDOW {
            debug_log("appimage: window exhausted, no valid superblock");
            return None;
        }
        pos += (n - 3) as u64;
        f.seek(SeekFrom::Current(-3)).ok()?;
    }
}

fn norm_path(p: &str) -> String {
    p.trim_start_matches('/').replace('\\', "/")
}

fn open_appimage(path: &Path) -> Option<FilesystemReader<'static>> {
    let mut file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            debug_log(&format!("appimage: open failed: {e}"));
            return None;
        }
    };
    let offset = find_sqfs_offset(&mut file)?;
    match FilesystemReader::from_reader_with_offset(BufReader::new(file), offset) {
        Ok(fs) => {
            debug_log(&format!(
                "appimage: backhand opened, {} nodes",
                fs.files().count()
            ));
            Some(fs)
        }
        Err(e) => {
            debug_log(&format!("appimage: backhand open failed: {e}"));
            None
        }
    }
}

fn find_node<'a>(
    fs: &'a FilesystemReader,
    mpath: &str,
) -> Option<&'a Node<SquashfsFileReader>> {
    let want = norm_path(mpath);
    fs.files().find(|n| norm_path(&n.fullpath.to_string_lossy()) == want)
}

fn read_member(fs: &FilesystemReader, mpath: &str) -> Option<Vec<u8>> {
    match find_node(fs, mpath) {
        None => {
            debug_log(&format!("appimage: member '{}' not found", mpath));
            None
        }
        Some(node) => match &node.inner {
            InnerNode::File(file) => {
                let mut reader = fs.file(file).reader();
                let mut bytes = Vec::new();
                match reader.read_to_end(&mut bytes) {
                    Ok(_) => {
                        debug_log(&format!("appimage: read '{}' ({} bytes)", mpath, bytes.len()));
                        if bytes.is_empty() { None } else { Some(bytes) }
                    }
                    Err(e) => {
                        debug_log(&format!("appimage: read '{}' failed: {e}", mpath));
                        None
                    }
                }
            }
            _ => {
                debug_log(&format!("appimage: member '{}' is not a file", mpath));
                None
            }
        },
    }
}

/// Read a member and require it to be a PNG or SVG. Single home for the
/// read-then-sniff pattern used by the DirIcon chain and the fallback scan.
fn read_image_member(fs: &FilesystemReader, mpath: &str) -> Option<Vec<u8>> {
    match read_member(fs, mpath) {
        Some(data) if is_png(&data) || is_svg(&data) => {
            debug_log(&format!("appimage: image member '{mpath}' ({} bytes)", data.len()));
            Some(data)
        }
        Some(_) => {
            debug_log(&format!("appimage: member '{mpath}' not an image"));
            None
        }
        None => None,
    }
}

fn member_symlink_target(fs: &FilesystemReader, mpath: &str) -> Option<String> {
    let node = find_node(fs, mpath)?;
    match &node.inner {
        InnerNode::Symlink(s) => {
            let t = s.link.to_string_lossy().trim().to_string();
            debug_log(&format!("appimage: '{}' is symlink -> '{}'", mpath, t));
            if t.is_empty() { None } else { Some(t) }
        }
        _ => None,
    }
}

pub(crate) fn extract_appimage_icon(path: &Path) -> Option<Vec<u8>> {
    let fs = open_appimage(path)?;

    if let Some(target) = member_symlink_target(&fs, ".DirIcon") {
        let mut target = target;
        let mut hops = 0;
        loop {
            hops += 1;
            if hops > 5 {
                debug_log("appimage: hop limit exceeded");
                break;
            }
            let cand = target.trim_start_matches('/').to_string();
            if let Some(next) = member_symlink_target(&fs, &cand) {
                debug_log(&format!("appimage: hop {hops}: '{cand}' -> '{next}'"));
                target = next;
                continue;
            }
            match read_image_member(&fs, &cand) {
                Some(data) => {
                    debug_log(&format!(
                        "appimage: chain resolved hop {hops} '{}'",
                        cand
                    ));
                    return Some(data);
                }
                None => {
                    debug_log(&format!("appimage: hop {hops} broken/non-image at '{cand}'"));
                    break;
                }
            }
        }
    } else if let Some(probe) = read_image_member(&fs, ".DirIcon") {
        debug_log("appimage: .DirIcon direct image");
        return Some(probe);
    }
    // Precedence rules, checked per node: hicolor scalable > 256 > 128 >
    // pixmaps > top-level. Scanning files ONCE avoids re-normalizing
    // every path for every rule.
    let rules: &[(&str, &str)] = &[
        ("usr/share/icons/hicolor/scalable/apps", ".svg"),
        ("usr/share/icons/hicolor/256x256/apps", ".png"),
        ("usr/share/icons/hicolor/128x128/apps", ".png"),
        ("usr/share/pixmaps", ".svg"),
        ("usr/share/pixmaps", ".png"),
        ("", ".svg"),
        ("", ".png"),
    ];
    // Collect (normalized path, parent) once per file node.
    let indexed: Vec<(String, String)> = fs
    .files()
    .map(|n| {
        let p = norm_path(&n.fullpath.to_string_lossy());
        let parent = p.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
        (p, parent)
    })
    .collect();
    for (dir, ext) in rules {
        for (p, parent) in &indexed {
            if !p.ends_with(ext) {
                continue;
            }
            if *dir != "" && parent != *dir {
                continue;
            }
            if *dir == "" && p.contains('/') {
                continue;
            }
            if let Some(data) = read_image_member(&fs, p) {
                debug_log(&format!("appimage: fallback hit '{p}'"));
                return Some(data);
            }
        }
    }
    debug_log("appimage: no usable icon");
    None
}

// -------------------------------------------------------------------
// WSL metadata (registry) + .desktop

fn registry_default_distro() -> Option<(String, Option<u32>)> {
    let lxss = match CURRENT_USER.open(r"Software\Microsoft\Windows\CurrentVersion\Lxss") {
        Ok(k) => k,
        Err(e) => {
            debug_log(&format!("registry: Lxss open failed: {e}"));
            return None;
        }
    };
    let guid = match lxss.get_string("DefaultDistribution") {
        Ok(g) => g,
        Err(e) => {
            debug_log(&format!("registry: DefaultDistribution read failed: {e}"));
            return None;
        }
    };
    let distro = match lxss.open(&guid) {
        Ok(k) => k,
        Err(e) => {
            debug_log(&format!("registry: distro key '{guid}' open failed: {e}"));
            return None;
        }
    };
    let name = distro.get_string("DistributionName").ok()?;
    let uid = distro.get_u32("DefaultUid").ok();
    debug_log(&format!("registry: default distro '{name}' uid={uid:?}"));
    Some((name, uid))
}

fn wsl_home_from_passwd(win_root: &str, uid: u32) -> Option<String> {
    let passwd = format!(r"{}\etc\passwd", win_root);
    let text = match fs::read_to_string(&passwd) {
        Ok(t) => t,
        Err(e) => {
            debug_log(&format!("desktop: /etc/passwd read failed: {e}"));
            return None;
        }
    };
    for line in text.lines() {
        let f: Vec<&str> = line.split(':').collect();
        if f.len() >= 6 {
            if let Ok(u) = f[2].parse::<u32>() {
                if u == uid && !f[5].is_empty() {
                    debug_log(&format!("desktop: passwd uid {uid} -> {}", f[5]));
                    return Some(f[5].trim_end_matches('/').to_string());
                }
            }
        }
    }
    debug_log(&format!("desktop: uid {uid} not in /etc/passwd"));
    None
}

/// Last-resort only.
fn whoami_fallback() -> Option<String> {
    debug_log("desktop: whoami fallback (spawning wsl.exe)");
    let child = Command::new(r"C:\Windows\System32\wsl.exe")
    .args(["-e", "whoami"])
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn();
    match child {
        Ok(mut c) => {
            let mut bytes = Vec::new();
            if let Some(mut stdout) = c.stdout.take() {
                let _ = stdout.read_to_end(&mut bytes);
            }
            let _ = c.wait();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let u = text.trim().trim_matches('\0').to_string();
            if u.is_empty() { None } else { Some(format!("/home/{u}")) }
        }
        Err(e) => {
            debug_log(&format!("desktop: wsl.exe spawn failed: {e}"));
            None
        }
    }
}

fn derive_win_root_and_uid(path: &str) -> Option<(String, Option<u32>)> {
    if path.starts_with(r"\\wsl.") {
        let parts: Vec<&str> = path.split('\\').collect();
        if parts.len() >= 4 {
            let r = format!(r"\\{}\{}", parts[2], parts[3]);
            debug_log(&format!("desktop: unc root '{r}'"));
            return Some((r, None));
        }
        debug_log("desktop: malformed unc path");
        return None;
    }
    let (name, uid) = registry_default_distro()?;
    Some((format!(r"\\wsl.localhost\{}", name), uid))
}

pub(crate) fn extract_desktop_icon(path: &Path) -> Option<Vec<u8>> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            debug_log(&format!("desktop: read failed: {e}"));
            return None;
        }
    };
    debug_log(&format!("desktop: read {} bytes", text.len()));
    let mut icon = String::new();
    let mut exec = String::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("Icon=") {
            icon = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("Exec=") {
            exec = v.trim().to_string();
        }
    }
    if icon.is_empty() {
        debug_log("desktop: no Icon=");
        return None;
    }
    debug_log(&format!("desktop: icon='{icon}' exec='{exec}'"));

    let path_str = path.to_string_lossy().to_string();
    let (win_root, uid) = derive_win_root_and_uid(&path_str)?;

    // home ladder: Exec= > registry uid/passwd > whoami
    let mut home = String::new();
    if let Some(idx) = exec.find("/home/") {
        let rest = &exec[idx + "/home/".len()..];
        let end = rest.find(|c: char| c == ' ' || c == '"' || c == '\t').unwrap_or(rest.len());
        let user = rest[..end].split('/').next().unwrap_or("").trim_matches('"');
        if !user.is_empty() {
            home = format!("/home/{user}");
            debug_log(&format!("desktop: home from Exec= '{home}'"));
        }
    }
    if home.is_empty() {
        if let Some(uid) = uid.filter(|u| *u != 0) {
            if let Some(h) = wsl_home_from_passwd(&win_root, uid) {
                home = h;
            }
        }
    }
    if home.is_empty() {
        home = whoami_fallback()?;
    }
    debug_log(&format!("desktop: home resolved '{home}'"));

    let candidates: Vec<String>;
    if icon.starts_with('/') {
        candidates = vec![icon.clone()];
    } else {
        let sizes = ["256x256", "128x128", "96x96", "512x512", "scalable"];
        let bases = [
            format!("{home}/AppImages/.icons/"),
                format!("{home}/.local/share/icons/hicolor/"),
                    "/usr/share/icons/hicolor/".to_string(),
                    "/usr/share/pixmaps/".to_string(),
        ];
        let mut list = Vec::new();
        for b in &bases {
            if b.contains("/hicolor/") {
                for s in sizes {
                    list.push(format!("{b}{s}/apps/{icon}.png"));
                    list.push(format!("{b}{s}/apps/{icon}.svg"));
                    list.push(format!("{b}{s}/apps/{icon}"));
                }
            } else {
                list.push(format!("{b}{icon}.png"));
                list.push(format!("{b}{icon}.svg"));
                list.push(format!("{b}{icon}"));
            }
        }
        candidates = list;
    }

    for cand in &candidates {
        let win = format!("{}{}", win_root, cand.replace('/', "\\"));
        let data = match fs::read(&win) {
            Ok(d) => d,
            Err(_) => continue,
        };
        if is_png(&data) {
            debug_log(&format!("desktop: FOUND png at '{cand}'"));
            return Some(data);
        }
        if is_svg(&data) {
            debug_log(&format!("desktop: FOUND svg at '{cand}'"));
            return Some(data);
        }
    }
    debug_log(&format!("desktop: all {} candidates exhausted", candidates.len()));
    None
}
