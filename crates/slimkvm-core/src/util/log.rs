use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU8, Ordering};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;

use crate::sys::sync::SrwLock;
use crate::sys::{fs, win, wstr};

#[repr(u8)]
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
}

impl LogLevel {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Error,
            1 => Self::Warn,
            2 => Self::Info,
            _ => Self::Debug,
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Error => "ERR",
            Self::Warn => "WRN",
            Self::Info => "INF",
            Self::Debug => "DBG",
        }
    }
}

const RING_CAP: usize = 32 * 1024;

struct RingBuf {
    buf: [u8; RING_CAP],
    head: usize,
    len: usize,
}

impl RingBuf {
    const fn new() -> Self {
        Self {
            buf: [0; RING_CAP],
            head: 0,
            len: 0,
        }
    }

    fn push_bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.buf[self.head] = b;
            self.head = (self.head + 1) % RING_CAP;
            if self.len < RING_CAP {
                self.len += 1;
            }
        }
    }

    fn dump(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len);
        let start = if self.len < RING_CAP { 0 } else { self.head };
        for i in 0..self.len {
            out.push(self.buf[(start + i) % RING_CAP]);
        }
        out
    }
}

struct LineWriter {
    buf: [u8; 512],
    pos: usize,
}

impl LineWriter {
    fn new() -> Self {
        Self {
            buf: [0; 512],
            pos: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.pos]
    }
}

impl Write for LineWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let avail = self.buf.len().saturating_sub(self.pos);
        let take = s.len().min(avail);
        self.buf[self.pos..self.pos + take].copy_from_slice(&s.as_bytes()[..take]);
        self.pos += take;
        Ok(())
    }
}

static LOG_LEVEL: AtomicU8 = AtomicU8::new(LogLevel::Info as u8);
static LOG_RING: SrwLock<RingBuf> = SrwLock::new(RingBuf::new());
static LOG_PATH: SrwLock<Option<String>> = SrwLock::new(None);

pub fn set_level(level: LogLevel) {
    LOG_LEVEL.store(level as u8, Ordering::Relaxed);
}

pub fn get_level() -> LogLevel {
    LogLevel::from_u8(LOG_LEVEL.load(Ordering::Relaxed))
}

pub fn set_log_path(path: String) {
    *LOG_PATH.lock() = Some(path);
}

pub fn log_path() -> String {
    if let Some(ref p) = *LOG_PATH.lock() {
        return p.clone();
    }
    let mut base = win::local_appdata_dir();
    if !base.is_empty() {
        base.push_str("\\SlimKVM");
        fs::ensure_dir_all(&base);
        base.push_str("\\slimkvm.log");
        base
    } else {
        String::from("slimkvm.log")
    }
}

/// Centralized formatted logging entry point (keeps core::fmt monomorphization small).
#[inline(never)]
pub fn log_fmt(level: LogLevel, args: fmt::Arguments<'_>) {
    if (level as u8) > LOG_LEVEL.load(Ordering::Relaxed) {
        return;
    }
    let tick = win::tick_ms();
    let mut w = LineWriter::new();
    let _ = write!(w, "[{:>10} {}] ", tick, level.tag());
    let _ = w.write_fmt(args);
    let _ = w.write_str("\r\n");

    let line = w.as_bytes();
    {
        let mut ring = LOG_RING.lock();
        ring.push_bytes(line);
    }

    if let Ok(s) = core::str::from_utf8(line) {
        let wide = wstr::to_wide(s);
        unsafe { OutputDebugStringW(wide.as_ptr()) };
    }

    if level == LogLevel::Error {
        let _ = flush_to_file();
    }
}

pub fn flush_to_file() -> Option<String> {
    let data = {
        let ring = LOG_RING.lock();
        ring.dump()
    };
    let path = log_path();
    if fs::write_file_all(&path, &data) {
        Some(path)
    } else {
        None
    }
}

pub fn log_panic(info: &PanicInfo) {
    let mut w = LineWriter::new();
    let _ = write!(w, "[PANIC] ");
    if let Some(loc) = info.location() {
        let _ = write!(w, "{}:{}", loc.file(), loc.line());
    }
    let _ = w.write_str("\r\n");
    {
        let mut ring = LOG_RING.lock();
        ring.push_bytes(w.as_bytes());
    }
    let _ = flush_to_file();
}

#[macro_export]
macro_rules! log_err {
    ($($arg:tt)*) => {
        $crate::util::log::log_fmt($crate::util::log::LogLevel::Error, format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {
        $crate::util::log::log_fmt($crate::util::log::LogLevel::Warn, format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => {
        $crate::util::log::log_fmt($crate::util::log::LogLevel::Info, format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_dbg {
    ($($arg:tt)*) => {
        $crate::util::log::log_fmt($crate::util::log::LogLevel::Debug, format_args!($($arg)*))
    };
}
