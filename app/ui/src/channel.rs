//! Lightweight thread-to-GTK-main-loop channel backed by `std::sync::Mutex<VecDeque<T>>`
//! and `glib::MainContext::default().invoke`.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use gtk::glib;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

type DrainFn = Box<dyn FnMut() -> bool>;

thread_local! {
    static HANDLERS: RefCell<HashMap<u64, DrainFn>> = RefCell::new(HashMap::new());
}

struct Inner<T> {
    id: u64,
    queue: Mutex<VecDeque<T>>,
    scheduled: AtomicBool,
    closed: AtomicBool,
}

impl<T> Drop for Inner<T> {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        let id = self.id;
        glib::MainContext::default().invoke(move || {
            HANDLERS.with(|h| {
                h.borrow_mut().remove(&id);
            });
        });
    }
}

/// Cloneable, `Send + Sync` sender that delivers values to a closure running on the
/// default GTK main context without polling or timers.
pub struct UiSender<T> {
    inner: Arc<Inner<T>>,
}

impl<T> Clone for UiSender<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: Send + 'static> UiSender<T> {
    /// Queues `value` for delivery on the GTK main loop. Returns `Err(value)` once the
    /// receiver has stopped.
    pub fn send(&self, value: T) -> Result<(), T> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(value);
        }
        {
            let mut q = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            if self.inner.closed.load(Ordering::Acquire) {
                return Err(value);
            }
            q.push_back(value);
        }
        if !self.inner.scheduled.swap(true, Ordering::AcqRel) {
            let id = self.inner.id;
            glib::MainContext::default().invoke(move || drain_handler(id));
        }
        Ok(())
    }
}

fn drain_handler(id: u64) {
    // Take the handler out while invoking so re-entrant sends or recursive main loops never
    // trigger a RefCell double-borrow panic.
    let mut handler = HANDLERS.with(|h| h.borrow_mut().remove(&id));
    if let Some(ref mut f) = handler
        && f()
    {
        HANDLERS.with(|h| {
            h.borrow_mut().insert(id, handler.unwrap());
        });
    }
}

/// Registers `on_msg` on the GTK main thread and returns a [`UiSender`] for worker threads.
/// Returning [`glib::ControlFlow::Break`] unregisters the receiver and rejects further sends.
pub fn ui_channel<T: Send + 'static>(mut on_msg: impl FnMut(T) -> glib::ControlFlow + 'static) -> UiSender<T> {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let inner = Arc::new(Inner {
        id,
        queue: Mutex::new(VecDeque::new()),
        scheduled: AtomicBool::new(false),
        closed: AtomicBool::new(false),
    });
    let weak = Arc::downgrade(&inner);
    let drain: DrainFn = Box::new(move || {
        let Some(inner) = weak.upgrade() else {
            return false;
        };
        loop {
            inner.scheduled.store(false, Ordering::Release);
            let batch: Vec<T> = {
                let mut q = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
                q.drain(..).collect()
            };
            if batch.is_empty() {
                return !inner.closed.load(Ordering::Acquire);
            }
            for item in batch {
                if on_msg(item).is_break() {
                    inner.closed.store(true, Ordering::Release);
                    inner.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
                    return false;
                }
            }
            // Re-check once in case another item arrived right before `scheduled` cleared.
            if inner.queue.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                return true;
            }
        }
    });
    HANDLERS.with(|h| {
        h.borrow_mut().insert(id, drain);
    });
    UiSender { inner }
}
