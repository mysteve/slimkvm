use core::mem::size_of;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetSystemTimes};

use crate::sys::sync::SrwLock;
use crate::sys::win;

static NET_TX_BYTES: AtomicU64 = AtomicU64::new(0);
static NET_RX_BYTES: AtomicU64 = AtomicU64::new(0);
static INPUT_EVENTS: AtomicU64 = AtomicU64::new(0);
static LAST_ENCODE_US: AtomicU32 = AtomicU32::new(0);
static START_TICK_MS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub fn record_tx_bytes(n: u64) {
    NET_TX_BYTES.fetch_add(n, Ordering::Relaxed);
}

#[inline]
pub fn record_rx_bytes(n: u64) {
    NET_RX_BYTES.fetch_add(n, Ordering::Relaxed);
}

#[inline]
pub fn record_input_event() {
    INPUT_EVENTS.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn record_encode_us(us: u32) {
    LAST_ENCODE_US.store(us, Ordering::Relaxed);
}

pub fn init_perf_clock() {
    let now = win::tick_ms();
    let _ = START_TICK_MS.compare_exchange(0, now, Ordering::AcqRel, Ordering::Relaxed);
    let _ = sample_local_perf();
}

#[derive(Copy, Clone, Default, PartialEq, Eq)]
pub struct PerfSnapshot {
    pub cpu_pct_10: u16, // tenths of %, e.g. 125 = 12.5%
    pub mem_used_mb: u32,
    pub mem_total_mb: u32,
    pub mem_pct: u8,
    pub proc_mem_kb: u32,
    pub net_tx_bps: u64,
    pub net_rx_bps: u64,
    pub net_tx_total: u64,
    pub net_rx_total: u64,
    pub input_eps: u32,
    pub last_encode_us: u32,
    pub uptime_sec: u64,
}

struct PrevSample {
    inited: bool,
    tick_ms: u64,
    idle: u64,
    kernel: u64,
    user: u64,
    tx: u64,
    rx: u64,
    inputs: u64,
    last_snap: PerfSnapshot,
}

static PREV: SrwLock<PrevSample> = SrwLock::new(PrevSample {
    inited: false,
    tick_ms: 0,
    idle: 0,
    kernel: 0,
    user: 0,
    tx: 0,
    rx: 0,
    inputs: 0,
    last_snap: PerfSnapshot {
        cpu_pct_10: 0,
        mem_used_mb: 0,
        mem_total_mb: 0,
        mem_pct: 0,
        proc_mem_kb: 0,
        net_tx_bps: 0,
        net_rx_bps: 0,
        net_tx_total: 0,
        net_rx_total: 0,
        input_eps: 0,
        last_encode_us: 0,
        uptime_sec: 0,
    },
});

#[inline]
fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Sample live CPU, system RAM, SlimKVM private memory, TX/RX bandwidth, and input rate.
pub fn sample_local_perf() -> PerfSnapshot {
    let now = win::tick_ms();
    let start = START_TICK_MS.load(Ordering::Relaxed);
    let uptime_sec = if start == 0 {
        0
    } else {
        now.saturating_sub(start) / 1000
    };

    // System RAM via GlobalMemoryStatusEx
    let mut mem_ex: MEMORYSTATUSEX = unsafe { core::mem::zeroed() };
    mem_ex.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    let (mem_used_mb, mem_total_mb, mem_pct) = if unsafe { GlobalMemoryStatusEx(&mut mem_ex) } != 0 {
        let total = (mem_ex.ullTotalPhys / (1024 * 1024)) as u32;
        let avail = (mem_ex.ullAvailPhys / (1024 * 1024)) as u32;
        (total.saturating_sub(avail), total, mem_ex.dwMemoryLoad.min(100) as u8)
    } else {
        (0, 0, 0)
    };

    // SlimKVM Process Private Memory via K32GetProcessMemoryInfo
    let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe { core::mem::zeroed() };
    pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let proc_mem_kb = unsafe {
        if K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            pmc.cb,
        ) != 0
        {
            (pmc.PrivateUsage / 1024) as u32
        } else {
            0
        }
    };

    // System CPU times
    let mut ft_idle: FILETIME = unsafe { core::mem::zeroed() };
    let mut ft_kernel: FILETIME = unsafe { core::mem::zeroed() };
    let mut ft_user: FILETIME = unsafe { core::mem::zeroed() };
    let got_cpu = unsafe { GetSystemTimes(&mut ft_idle, &mut ft_kernel, &mut ft_user) } != 0;
    let idle = ft_to_u64(ft_idle);
    let kernel = ft_to_u64(ft_kernel);
    let user = ft_to_u64(ft_user);

    let tx = NET_TX_BYTES.load(Ordering::Relaxed);
    let rx = NET_RX_BYTES.load(Ordering::Relaxed);
    let inputs = INPUT_EVENTS.load(Ordering::Relaxed);
    let last_encode_us = LAST_ENCODE_US.load(Ordering::Relaxed);

    let mut prev = PREV.lock();
    if !prev.inited {
        prev.inited = true;
        prev.tick_ms = now;
        prev.idle = idle;
        prev.kernel = kernel;
        prev.user = user;
        prev.tx = tx;
        prev.rx = rx;
        prev.inputs = inputs;
        let snap = PerfSnapshot {
            cpu_pct_10: 0,
            mem_used_mb,
            mem_total_mb,
            mem_pct,
            proc_mem_kb,
            net_tx_bps: 0,
            net_rx_bps: 0,
            net_tx_total: tx,
            net_rx_total: rx,
            input_eps: 0,
            last_encode_us,
            uptime_sec,
        };
        prev.last_snap = snap;
        return snap;
    }

    let dt_ms = now.saturating_sub(prev.tick_ms);
    if dt_ms < 250 {
        // Avoid noisy sub-250ms CPU spikes; update live instant fields
        let mut s = prev.last_snap;
        s.mem_used_mb = mem_used_mb;
        s.mem_total_mb = mem_total_mb;
        s.mem_pct = mem_pct;
        s.proc_mem_kb = proc_mem_kb;
        s.net_tx_total = tx;
        s.net_rx_total = rx;
        s.last_encode_us = last_encode_us;
        s.uptime_sec = uptime_sec;
        return s;
    }

    let cpu_pct_10 = if got_cpu {
        let d_idle = idle.saturating_sub(prev.idle);
        let d_total = kernel
            .saturating_sub(prev.kernel)
            .saturating_add(user.saturating_sub(prev.user));
        if d_total > 0 {
            let busy = d_total.saturating_sub(d_idle);
            win::mul_div_u64(busy, 1000, d_total).min(1000) as u16
        } else {
            prev.last_snap.cpu_pct_10
        }
    } else {
        0
    };

    let d_tx = tx.saturating_sub(prev.tx);
    let d_rx = rx.saturating_sub(prev.rx);
    let d_in = inputs.saturating_sub(prev.inputs);

    let net_tx_bps = win::mul_div_u64(d_tx, 1000, dt_ms);
    let net_rx_bps = win::mul_div_u64(d_rx, 1000, dt_ms);
    let input_eps = win::mul_div_u64(d_in, 1000, dt_ms).min(u32::MAX as u64) as u32;

    prev.tick_ms = now;
    prev.idle = idle;
    prev.kernel = kernel;
    prev.user = user;
    prev.tx = tx;
    prev.rx = rx;
    prev.inputs = inputs;

    let snap = PerfSnapshot {
        cpu_pct_10,
        mem_used_mb,
        mem_total_mb,
        mem_pct,
        proc_mem_kb,
        net_tx_bps,
        net_rx_bps,
        net_tx_total: tx,
        net_rx_total: rx,
        input_eps,
        last_encode_us,
        uptime_sec,
    };
    prev.last_snap = snap;
    snap
}
