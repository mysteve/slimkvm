use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

const CAP: usize = 512;
const MASK: u32 = (CAP as u32) - 1;

#[derive(Copy, Clone, Default)]
pub enum InputEvent {
    #[default]
    None,
    MouseMove {
        dx: i16,
        dy: i16,
    },
    MouseButton {
        button: u8,
        down: bool,
    },
    MouseWheel {
        horizontal: bool,
        delta: i16,
    },
    Key {
        scancode: u16,
        extended: bool,
        up: bool,
    },
}

/// Lock-free Single-Producer Single-Consumer ring buffer for low-level hook callbacks.
/// Zero allocations, zero locks, zero syscalls in `push`.
pub struct SpscRing {
    head: AtomicU32,
    tail: AtomicU32,
    buf: [UnsafeCell<InputEvent>; CAP],
}

unsafe impl Sync for SpscRing {}
unsafe impl Send for SpscRing {}

impl SpscRing {
    pub const fn new() -> Self {
        const EMPTY: UnsafeCell<InputEvent> = UnsafeCell::new(InputEvent::None);
        Self {
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            buf: [EMPTY; CAP],
        }
    }

    #[inline]
    pub fn push(&self, ev: InputEvent) -> bool {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= CAP as u32 {
            return false;
        }
        unsafe {
            *self.buf[(tail & MASK) as usize].get() = ev;
        }
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        true
    }

    #[inline]
    pub fn pop(&self) -> Option<InputEvent> {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let ev = unsafe { *self.buf[(head & MASK) as usize].get() };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(ev)
    }

    pub fn clear(&self) {
        let tail = self.tail.load(Ordering::Acquire);
        self.head.store(tail, Ordering::Release);
    }
}
