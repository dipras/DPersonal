#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod ca;
mod archive;
mod background;
mod config;
mod crypto;
mod export;
mod fonts;
#[cfg_attr(not(windows), path = "games_linux.rs")]
mod games;
#[cfg(not(windows))]
mod gl_video;
mod importer;
mod index;
#[cfg_attr(not(windows), path = "install_linux.rs")]
mod install;
#[cfg_attr(not(windows), path = "instance_linux.rs")]
mod instance;
mod library;
mod loader;
mod mdns;
mod media;
mod object;
mod player;
mod probe;
mod server;
mod shared;
mod subs;
mod thumbs;
mod transcode;
mod transfer;
#[cfg_attr(not(windows), path = "tray_linux.rs")]
mod tray;
mod update;
mod upload;
mod vault;

#[cfg(test)]
mod tests;

use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};

use eframe::egui;

use crate::shared::Shared;

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.iter().any(|a| a == "--uninstall") {
            install::uninstall_interactive();
            return Ok(());
        }
        if args.iter().any(|a| a == "--update") && install::is_setup_exe() {
            install::run_update(); // the installer an update downloaded: no window
            return Ok(());
        }
        if install::is_setup_exe() || args.iter().any(|a| a == "--install") {
            return install::run_setup();
        }
    }
    #[cfg(not(windows))]
    {
        let has = |f: &str| std::env::args().skip(1).any(|a| a == f);
        let res = if has("--uninstall") {
            Some(install::uninstall())
        } else {
            has("--install").then(install::install)
        };
        if let Some(res) = res {
            if let Err(e) = res {
                eprintln!("{e:#}");
                std::process::exit(1);
            }
            return Ok(());
        }
    }
    let stop = std::env::args().skip(1).any(|a| a == "--stop");

    // One instance. Another `dpersonal` shows the running window (or stops it with --stop).
    let Some(instance) = instance::acquire() else {
        instance::signal(stop);
        return Ok(());
    };
    if stop {
        return Ok(()); // nothing running
    }

    config::Config::migrate_legacy();
    let shared = Arc::new(Shared::new());
    let _ = shared.open_public(); // a broken index shows as the setup screen
    shared::spawn_autolock(shared.clone());
    probe::spawn(shared.clone());
    transcode::spawn_sweeper(shared.clone());
    update::spawn(shared.clone());
    let (tx, rx) = mpsc::channel::<bool>(); // true = show, false = stop
    // What a second `dpersonal` or the tray icon asks for.
    let handle: Arc<dyn Fn(instance::Signal) + Send + Sync> = {
        let st = shared.clone();
        Arc::new(move |sig| match sig {
            instance::Signal::Show if st.window_open.load(Ordering::SeqCst) => st.focus_window(),
            instance::Signal::Show => {
                let _ = tx.send(true);
            }
            instance::Signal::Stop => {
                st.quit.store(true, Ordering::SeqCst);
                if st.window_open.load(Ordering::SeqCst) {
                    st.close_window();
                }
                let _ = tx.send(false);
            }
        })
    };
    {
        let h = handle.clone();
        instance.listen(move |sig| h(sig));
    }
    tray::start(shared.clone(), handle);
    if shared.config.lock().unwrap().server_enabled {
        let _ = server::start(&shared); // the error shows in Settings
    }

    // The window can be closed and reopened while the server keeps running.
    loop {
        shared.window_open.store(true, Ordering::SeqCst);
        run_window(shared.clone())?;
        shared.window_open.store(false, Ordering::SeqCst);
        if shared.quit.load(Ordering::SeqCst) || !server::is_running() {
            break;
        }
        // Background: wait for `dpersonal` (show) or `dpersonal --stop`.
        match background::wait(&rx) {
            Some(true) if !shared.quit.load(Ordering::SeqCst) => continue,
            _ => break,
        }
    }
    server::stop();
    tray::stop();
    shared.lock();
    Ok(())
}

fn run_window(shared: Arc<Shared>) -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("DPersonal")
        .with_app_id("dpersonal") // Linux: matches dpersonal.desktop
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([720.0, 500.0])
        .with_drag_and_drop(true);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../icons/icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native("DPersonal", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, shared)))))
}
