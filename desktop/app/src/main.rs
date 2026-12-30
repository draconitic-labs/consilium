//! Consilium, the desktop window: native Rust on wisp.
//!
//! `consilium` opens the window. `consilium --shots <dir>` draws every view
//! with made-up content into PNG files instead, with no display and no
//! backend. `--still` keeps the particle field still (it also stays still
//! when the desktop asks for reduced motion).

// Without this, Windows opens a console behind the window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod activity;
mod app;
mod backend;
mod demo;
mod markdown;
mod tokens;
mod util;
mod views;
mod widgets;

use std::path::PathBuf;
use wisp::prelude::*;

fn main() {
    // The Gemini sign-in re-runs this binary as a helper; that run ends here.
    consilium_backend::run_helper_if_requested();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        println!("consilium {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--shots") {
        let dir = args
            .get(i + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("shots"));
        let scale = args.get(i + 2).and_then(|s| s.parse().ok()).unwrap_or(1.0);
        if let Err(e) = demo::shots(&dir, scale) {
            eprintln!("consilium: could not write the screenshots: {e}");
            std::process::exit(1);
        }
        return;
    }
    let motion = !(args.iter().any(|a| a == "--still") || util::motion_reduced());
    // Read the configuration before the window opens: it may set
    // environment variables the providers need.
    let (tx, rx) = std::sync::mpsc::channel();
    let activity = tx.clone();
    let backend = backend::Backend::new_monitored(
        move |event| {
            let _ = tx.send(backend::WindowEvent::Reply(event));
        },
        move |id, event| {
            let _ = activity.send(backend::WindowEvent::Local(id, event));
        },
    );
    let app = app::ConsApp::new(Some(backend.clone()), Some(rx), motion, util::utc_offset());
    let mut opts = WindowOptions::new("Consilium")
        .size(1180.0, 800.0)
        .min_size(880.0, 560.0);
    // The launcher and icon carry this name, so the taskbar finds them.
    opts.app_id = "com.flintglade.consilium".into();
    let result = wisp::run(app, opts);
    // Frees the GPU if Consilium started the local engine.
    backend.shutdown();
    if let Err(e) = result {
        eprintln!("consilium: the window could not open: {e}");
        std::process::exit(1);
    }
}
