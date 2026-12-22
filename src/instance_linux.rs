//! Single instance on Linux: a lock file plus a Unix socket in the user's runtime folder.
//! A second `dpersonal` asks the running one to show its window (or quit with --stop).

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub enum Signal {
    Show,
    Stop,
}

/// Owned by the first instance for the life of the process.
pub struct Instance {
    /// Holds the lock; the kernel releases it when the process ends, even after a crash.
    _lock: Option<File>,
    listener: Option<UnixListener>,
}

/// $XDG_RUNTIME_DIR (private to the user), or the settings folder.
fn dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_dir()).unwrap_or_else(crate::config::Config::dir)
}

/// Some if this is the first instance.
pub fn acquire() -> Option<Instance> {
    acquire_in(&dir())
}

fn acquire_in(dir: &Path) -> Option<Instance> {
    let _ = fs::create_dir_all(dir);
    let Ok(lock) = File::create(dir.join("dpersonal.lock")) else {
        return Some(Instance { _lock: None, listener: None }); // can't tell: run anyway
    };
    if let Err(fs::TryLockError::WouldBlock) = lock.try_lock() {
        return None;
    }
    // We hold the lock, so a leftover socket is from a dead process.
    let sock = dir.join("dpersonal.sock");
    let _ = fs::remove_file(&sock);
    Some(Instance { _lock: Some(lock), listener: UnixListener::bind(&sock).ok() })
}

/// Another DPersonal is running.
pub fn is_running() -> bool {
    File::open(dir().join("dpersonal.lock")).is_ok_and(|f| matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
}

/// Tell the running instance to show its window (or quit). False if it can't be reached.
pub fn signal(stop: bool) -> bool {
    signal_in(&dir(), stop)
}

fn signal_in(dir: &Path, stop: bool) -> bool {
    // It may have only just started and not be listening yet.
    for _ in 0..20 {
        if let Ok(mut s) = UnixStream::connect(dir.join("dpersonal.sock")) {
            return s.write_all(if stop { b"stop" } else { b"show" }).is_ok();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

impl Instance {
    /// Calls `f` on its own thread for every signal.
    pub fn listen(self, f: impl Fn(Signal) + Send + 'static) {
        std::thread::spawn(move || {
            let me = self; // keeps the lock
            let Some(l) = &me.listener else {
                loop {
                    std::thread::park();
                }
            };
            loop {
                let Ok((mut s, _)) = l.accept() else {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                };
                let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
                let mut msg = [0u8; 4];
                match s.read_exact(&mut msg).map(|_| &msg) {
                    Ok(b"show") => f(Signal::Show),
                    Ok(b"stop") => f(Signal::Stop),
                    _ => {}
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn second_instance_signals_the_first() {
        let dir = std::env::temp_dir().join(format!("dpv-inst-{}", crate::crypto::random_id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("dpersonal.sock"), b"stale").unwrap(); // left by a crash
        let first = acquire_in(&dir).expect("first instance");
        assert!(acquire_in(&dir).is_none(), "second instance must be refused");
        let (tx, rx) = mpsc::channel();
        first.listen(move |s| tx.send(matches!(s, Signal::Stop)).unwrap());
        assert!(signal_in(&dir, false));
        assert!(!rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert!(signal_in(&dir, true));
        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }
}
