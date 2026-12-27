//! The hidden mpv behind the preview over the video seek bar. Asked "what does this video look like at t
//! seconds?", it answers with a picture from the video itself.
//!
//! One thread, one mpv (a `Prober` set up for scrubbing). A question that has not been started yet is replaced
//! by a newer one, so moving the pointer across the bar never queues work up: the picture follows the pointer
//! as fast as the video can be decoded, and skips the moments in between.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use super::prober::Prober;
use crate::shared::{Session, Shared};

/// A picture from a video, as RGB.
pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
}

/// What came of a question: the picture, or none if the video can't be pictured.
pub struct Answer {
    /// The video it is about.
    pub id: String,
    /// The second that was asked for (the tests use it to tell which question an answer is to).
    #[allow(dead_code)]
    pub at: f64,
    pub picture: Option<Picture>,
}

struct Ask {
    sess: Arc<Session>,
    id: String,
    at: f64,
}

#[derive(Default)]
struct Mail {
    /// The newest question that has not been started.
    ask: Option<Ask>,
    /// Let go of the open video (the viewer moved on).
    release: bool,
    /// The newest answer that has not been taken.
    answer: Option<Answer>,
    quit: bool,
}

struct Inner {
    mail: Mutex<Mail>,
    wake: Condvar,
    /// mpv could not be started (libmpv is missing): nothing will ever answer.
    dead: AtomicBool,
}

pub struct Scrubber {
    inner: Arc<Inner>,
}

impl Scrubber {
    /// Start the thread. `wake_ui` is called whenever an answer is ready, to have the window redrawn.
    pub fn new(shared: Arc<Shared>, wake_ui: impl Fn() + Send + 'static) -> Self {
        let inner = Arc::new(Inner { mail: Mutex::new(Mail::default()), wake: Condvar::new(), dead: AtomicBool::new(false) });
        let me = inner.clone();
        // The mpv is made on the thread and never leaves it.
        let started = std::thread::Builder::new().name("seek-preview".into()).spawn(move || match Prober::for_scrubbing(shared) {
            Ok(prober) => work(&me, prober, wake_ui),
            Err(_) => me.dead.store(true, Ordering::SeqCst),
        });
        if started.is_err() {
            inner.dead.store(true, Ordering::SeqCst);
        }
        Self { inner }
    }

    /// Whether anything can answer at all.
    pub fn alive(&self) -> bool {
        !self.inner.dead.load(Ordering::SeqCst)
    }

    /// Ask for video `id` of `sess` at `at` seconds, in place of any question not started yet.
    pub fn ask(&self, sess: Arc<Session>, id: &str, at: f64) {
        self.inner.mail.lock().unwrap().ask = Some(Ask { sess, id: id.to_string(), at });
        self.inner.wake.notify_one();
    }

    /// Let go of the open video (and the library it was read from), and drop what was asked and not yet answered.
    pub fn release(&self) {
        let mut m = self.inner.mail.lock().unwrap();
        m.release = true;
        m.ask = None;
        m.answer = None;
        drop(m);
        self.inner.wake.notify_one();
    }

    /// The newest answer, if there is one that has not been taken.
    pub fn take(&self) -> Option<Answer> {
        self.inner.mail.lock().unwrap().answer.take()
    }
}

impl Drop for Scrubber {
    fn drop(&mut self) {
        self.inner.mail.lock().unwrap().quit = true;
        self.inner.wake.notify_one();
    }
}

enum Job {
    Ask(Ask),
    Release,
}

/// The video open in the mpv: which one, in which library, and how long it is.
struct Open {
    id: String,
    sess: Arc<Session>,
    dur: f64,
}

fn work(inner: &Inner, mut prober: Prober, wake_ui: impl Fn()) {
    let mut open: Option<Open> = None;
    // A video that would not open or has no pictures: not tried again until another one is asked for.
    let mut failed: Option<String> = None;
    loop {
        let job = {
            let mut m = inner.mail.lock().unwrap();
            loop {
                if m.quit {
                    return;
                }
                if m.release {
                    m.release = false;
                    break Job::Release;
                }
                if let Some(a) = m.ask.take() {
                    break Job::Ask(a);
                }
                m = inner.wake.wait(m).unwrap();
            }
        };
        let ask = match job {
            Job::Release => {
                prober.close();
                (open, failed) = (None, None);
                continue;
            }
            Job::Ask(a) => a,
        };
        let mut picture = None;
        // A video that failed is answered the same way again, without trying it again.
        if failed.as_deref() != Some(ask.id.as_str()) {
            // Another video, or the same one in a library that was locked and opened again.
            if open.as_ref().is_none_or(|o| o.id != ask.id || !Arc::ptr_eq(&o.sess, &ask.sess)) {
                open = prober.open(&ask.sess, &ask.id).map(|dur| Open { id: ask.id.clone(), sess: ask.sess.clone(), dur });
            }
            picture = open.as_ref().and_then(|o| {
                // Not quite the end: there may be no picture there.
                let at = ask.at.clamp(0.0, (o.dur - 0.25).max(0.0));
                prober.frame_at(at).map(|(w, h, rgb)| Picture { w, h, rgb })
            });
            if picture.is_none() {
                failed = Some(ask.id.clone());
                prober.close();
                open = None;
            }
        }
        {
            let mut m = inner.mail.lock().unwrap();
            // A release that came meanwhile took back the question this answers.
            if m.release || m.quit {
                continue;
            }
            m.answer = Some(Answer { id: ask.id, at: ask.at, picture });
        }
        wake_ui();
    }
}
