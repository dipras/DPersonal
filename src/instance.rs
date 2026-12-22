//! Single instance. A second `dpersonal` asks the running one to show its window (or quit with --stop).

use std::ffi::c_void;

use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForMultipleObjects, EVENT_MODIFY_STATE, INFINITE,
};

const MUTEX: &str = "Local\\DPersonal-instance";
const SHOW: &str = "Local\\DPersonal-show";
const STOP: &str = "Local\\DPersonal-stop";

pub enum Signal {
    Show,
    Stop,
}

/// Owned by the first instance for the life of the process.
pub struct Instance {
    show: usize,
    stop: usize,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Some if this is the first instance.
pub fn acquire() -> Option<Instance> {
    unsafe {
        let m = CreateMutexW(std::ptr::null(), 0, wide(MUTEX).as_ptr());
        if m.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
            return None;
        }
        // The mutex handle is kept open (leaked) until the process exits.
        let show = CreateEventW(std::ptr::null(), 0, 0, wide(SHOW).as_ptr());
        let stop = CreateEventW(std::ptr::null(), 0, 0, wide(STOP).as_ptr());
        Some(Instance { show: show as usize, stop: stop as usize })
    }
}

/// Event names of the app before the rename (DPersonel ≤ 0.1).
const LEGACY_SHOW: &str = "Local\\DPersonel-show";
const LEGACY_STOP: &str = "Local\\DPersonel-stop";

/// The old DPersonel is running.
pub fn legacy_running() -> bool {
    event_exists(LEGACY_SHOW)
}

/// Ask the old DPersonel to quit.
pub fn legacy_stop() {
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide(LEGACY_STOP).as_ptr());
        if !h.is_null() {
            SetEvent(h);
            windows_sys::Win32::Foundation::CloseHandle(h);
        }
    }
}

/// Another DPersonal is running (its events exist only while it lives).
pub fn is_running() -> bool {
    event_exists(SHOW)
}

fn event_exists(name: &str) -> bool {
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide(name).as_ptr());
        if h.is_null() {
            return false;
        }
        windows_sys::Win32::Foundation::CloseHandle(h);
        true
    }
}

/// Tell the running instance to show its window (or quit). False if none is running.
pub fn signal(stop: bool) -> bool {
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide(if stop { STOP } else { SHOW }).as_ptr());
        if h.is_null() {
            return false;
        }
        SetEvent(h) != 0
    }
}

impl Instance {
    /// Calls `f` on its own thread for every signal.
    pub fn listen(self, f: impl Fn(Signal) + Send + 'static) {
        std::thread::spawn(move || loop {
            let handles = [self.show as *mut c_void, self.stop as *mut c_void];
            let r = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            match r {
                x if x == WAIT_OBJECT_0 => f(Signal::Show),
                x if x == WAIT_OBJECT_0 + 1 => f(Signal::Stop),
                _ => return,
            }
        });
    }
}
