// main.rs — CLI test harness for the wslthumbs engine.
// Built via: build.bat --cli  (cargo build --bin wslthumbs --features cli)
//
// Exercises the same code the shell extension uses — extraction,
// normalization, cache, rescale, ICO packing, and WIC delivery —
// with all diagnostics streaming to stdout (feature "cli").
//
// Usage:
//   wslthumbs <file> [size_px]           render -> output.png
//   wslthumbs --ico <file>               full ICO ladder -> output.ico
//   wslthumbs --check <file> [size_px]   render + WIC/DIB delivery check
//   wslthumbs --help

use std::path::PathBuf;
use std::process::exit;

fn usage() -> ! {
    println!("wslthumbs CLI test harness");
    println!();
    println!("Usage:");
    println!("  wslthumbs <file> [size_px]      render to output.png (default 256)");
    println!("  wslthumbs --ico <file>           pack full icon ladder to output.ico");
    println!("  wslthumbs --check <file> [size]  render, then verify WIC decode/DIB");
    println!("  wslthumbs --help                 show this help");
    println!();
    println!("Diagnostics print to stdout; redirect to a file to persist.");
    exit(0);
}

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    if args[0] == "--help" || args[0] == "-h" {
        usage();
    }

    // ---- mode selection ---------------------------------------------
    let (mode, rest): (&str, &[String]) = if args[0] == "--ico" {
        ("ico", &args[1..])
    } else if args[0] == "--check" {
        ("check", &args[1..])
    } else {
        ("render", &args[..])
    };

    if rest.is_empty() {
        eprintln!("error: no input file given");
        eprintln!("Run wslthumbs --help for usage.");
        exit(1);
    }
    let path = PathBuf::from(&rest[0]);
    let size: u32 = match rest.get(1) {
        Some(s) => match s.parse() {
            Ok(v) if v > 0 => v,
            _ => die(&format!("invalid size '{s}' (expected positive integer)")),
        },
        None => 256,
    };
    if !path.exists() {
        die(&format!("input file '{}' not found", path.display()));
    }

    match mode {
        // ---- render: single size -> output.png ----------------------
        "render" => {
            match wslthumbs::test_api::render_for_test(&path, size) {
                Some(png) => {
                    let out = std::fs::write("output.png", &png);
                    match out {
                        Ok(_) => println!("ok: output.png {} bytes @ {size}px", png.len()),
                        Err(e) => die(&format!("writing output.png: {e}")),
                    }
                }
                None => {
                    eprintln!("no icon produced");
                    exit(1);
                }
            }
        }

        // ---- ico: full ladder -> output.ico --------------------------
        "ico" => {
            match wslthumbs::test_api::render_ico(&path, PathBuf::from("output.ico").as_path()) {
                Some(n) => println!("ok: output.ico ({n} entries)"),
                None => {
                    eprintln!("no icon produced");
                    exit(1);
                }
            }
        }

        // ---- check: render + WIC delivery assertion ------------------
        "check" => {
            match wslthumbs::test_api::check_wic_delivery(&path, size) {
                Some((w, h)) => println!("delivery ok: hbitmap {w}x{h} @ {size}px request"),
                None => {
                    eprintln!("delivery FAILED: render or WIC/DIB chain errored");
                    exit(1);
                }
            }
        }

        _ => unreachable!(),
    }
}
