//! Process memory at named points, printed to stderr when `ODIX_MEM_TRACE` is
//! set. The converter calls [`mark`] after each phase, so a rise in the peak
//! shows which phase caused it.

/// (resident bytes now, peak resident bytes so far).
#[cfg(windows)]
pub fn resident() -> (u64, u64) {
    #[repr(C)]
    #[derive(Default)]
    struct Pmc {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(h: isize, p: *mut Pmc, cb: u32) -> i32;
    }
    let mut p = Pmc { cb: std::mem::size_of::<Pmc>() as u32, ..Default::default() };
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut p, p.cb) };
    (p.working_set_size as u64, p.peak_working_set_size as u64)
}

#[cfg(unix)]
pub fn resident() -> (u64, u64) {
    let (mut now, mut peak) = (0, 0);
    if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
        for l in s.lines() {
            let kb = |l: &str| l.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) * 1024;
            if l.starts_with("VmRSS:") {
                now = kb(l);
            } else if l.starts_with("VmHWM:") {
                peak = kb(l);
            }
        }
    }
    (now, peak)
}

#[cfg(not(any(windows, unix)))]
pub fn resident() -> (u64, u64) {
    (0, 0)
}

pub fn mark(name: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("ODIX_MEM_TRACE").is_some()) {
        let (now, peak) = resident();
        eprintln!("mem {:>6} MB now {:>6} MB peak  after {name}", now >> 20, peak >> 20);
    }
}
