//! The child window mpv draws into on Windows (`wid`).

use std::ffi::c_void;
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, ScreenToClient, SetWindowRgn, RGN_DIFF};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn create_child(parent: isize) -> isize {
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    unsafe {
        // Keep the main window's GL output from painting over the video.
        let style = GetWindowLongPtrW(parent as *mut c_void, GWL_STYLE);
        SetWindowLongPtrW(parent as *mut c_void, GWL_STYLE, style | WS_CLIPCHILDREN as isize);
        CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            parent as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        ) as isize
    }
}

pub fn place(child: isize, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        SetWindowPos(
            child as *mut c_void,
            std::ptr::null_mut(),
            x,
            y,
            w.max(1),
            h.max(1),
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        );
    }
}

/// Cut rectangles (in the child's own pixels) out of the video window, so what the app draws shows through
/// them while the video keeps playing around. No holes gives the whole window back.
pub fn cut_holes(child: isize, size: [i32; 2], holes: &[[i32; 4]]) {
    unsafe {
        if holes.is_empty() {
            SetWindowRgn(child as *mut c_void, std::ptr::null_mut(), 1);
            return;
        }
        let whole = CreateRectRgn(0, 0, size[0].max(1), size[1].max(1));
        for &[x, y, w, h] in holes {
            let cut = CreateRectRgn(x, y, x + w, y + h);
            CombineRgn(whole, whole, cut, RGN_DIFF);
            DeleteObject(cut);
        }
        // The window owns the region from here on.
        SetWindowRgn(child as *mut c_void, whole, 1);
    }
}

/// Where the mouse pointer is on the screen. The app hears nothing of it while it is over the video window.
pub fn cursor_pos() -> [i32; 2] {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    [p.x, p.y]
}

/// Where the pointer is, from the window's top-left corner.
pub fn client_pos(window: isize) -> [i32; 2] {
    let [x, y] = cursor_pos();
    let mut p = POINT { x, y };
    unsafe { ScreenToClient(window as *mut c_void, &mut p) };
    [p.x, p.y]
}

pub fn hide(child: isize, parent: isize) {
    unsafe {
        ShowWindow(child as *mut c_void, SW_HIDE);
        SetFocus(parent as *mut c_void);
    }
}
