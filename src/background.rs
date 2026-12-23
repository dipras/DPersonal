//! Running without a window (the server stays on after the window is closed).
//!
//! winit only destroys a closed window while its event loop runs, and the loop has already ended by
//! then. Without the steps here the dead window stays on screen as "not responding".

use std::sync::mpsc::Receiver;

/// Finish closing the last window, then wait for the next message (None: the sender is gone).
#[cfg(windows)]
pub fn wait(rx: &Receiver<bool>) -> Option<bool> {
    use std::sync::mpsc::TryRecvError;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, TranslateMessage, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
    };
    loop {
        // The window's destroy request is in this queue. Keep reading it afterwards too: winit's
        // helper window lives on, and Windows expects every window to answer.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        crate::tray::refresh();
        match rx.try_recv() {
            Ok(m) => return Some(m),
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) => {}
        }
        unsafe { MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 250, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
    }
}

#[cfg(not(windows))]
pub fn wait(rx: &Receiver<bool>) -> Option<bool> {
    // X11 windows are destroyed right away.
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        flush_wayland();
    }
    rx.recv().ok()
}

/// Run eframe's event loop for one round, which destroys the closed window. The app is refused at
/// creation, so the new window never gets any content and Wayland doesn't show it.
#[cfg(not(windows))]
fn flush_wayland() {
    let options = eframe::NativeOptions { renderer: eframe::Renderer::Glow, ..Default::default() };
    let _ = eframe::run_native("DPersonal", options, Box::new(|_| Err("only closing the last window".into())));
}
