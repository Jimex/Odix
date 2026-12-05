//! Process counters (page faults, working set) and the counting allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub struct Counting;

pub static ALLOCS: AtomicU64 = AtomicU64::new(0);
pub static LIVE: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        LIVE.fetch_add(l.size() as u64, Relaxed);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size() as u64, Relaxed);
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        LIVE.fetch_add(n as u64, Relaxed);
        LIVE.fetch_sub(l.size() as u64, Relaxed);
        System.realloc(p, l, n)
    }
}

pub fn allocs() -> u64 {
    ALLOCS.load(Relaxed)
}

/// Bytes currently allocated on the heap.
pub fn live_heap() -> u64 {
    LIVE.load(Relaxed)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Proc {
    /// Page faults so far (Windows: all faults; Linux/Android: minor + major).
    pub faults: u64,
    pub major_faults: u64,
    pub working_set: u64,
    pub peak_working_set: u64,
}

#[cfg(windows)]
pub fn proc() -> Proc {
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
    Proc {
        faults: p.page_fault_count as u64,
        major_faults: 0,
        working_set: p.working_set_size as u64,
        peak_working_set: p.peak_working_set_size as u64,
    }
}

#[cfg(unix)]
pub fn proc() -> Proc {
    let mut out = Proc::default();
    if let Ok(s) = std::fs::read_to_string("/proc/self/stat") {
        // Fields after the ")" that ends the command name; minflt is field 10, majflt 12.
        if let Some(rest) = s.rsplit_once(')').map(|x| x.1) {
            let f: Vec<&str> = rest.split_whitespace().collect();
            let minflt: u64 = f.get(7).and_then(|v| v.parse().ok()).unwrap_or(0);
            let majflt: u64 = f.get(9).and_then(|v| v.parse().ok()).unwrap_or(0);
            out.faults = minflt + majflt;
            out.major_faults = majflt;
        }
    }
    if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
        for l in s.lines() {
            let kb = |l: &str| l.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) * 1024;
            if l.starts_with("VmRSS:") {
                out.working_set = kb(l);
            } else if l.starts_with("VmHWM:") {
                out.peak_working_set = kb(l);
            }
        }
    }
    out
}

/// Drops the file's pages from the OS page cache, so the next read comes from
/// storage. Works without root on Linux and Android; other systems have no
/// unprivileged equivalent, so there it returns false.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn evict(path: &std::path::Path) -> bool {
    use std::os::unix::io::AsRawFd;
    match std::fs::File::open(path) {
        Ok(f) => unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) == 0 },
        Err(_) => false,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn evict(_path: &std::path::Path) -> bool {
    false
}

/// Major page faults (reads from storage) taken by the calling thread only
/// (Linux and Android; 0 elsewhere).
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn thread_major_faults() -> u64 {
    let mut r: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(1 /* RUSAGE_THREAD */, &mut r) };
    r.ru_majflt as u64
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn thread_major_faults() -> u64 {
    0
}

/// Bytes this process has caused to be read from storage (/proc/self/io).
pub fn storage_read_bytes() -> u64 {
    std::fs::read_to_string("/proc/self/io")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("read_bytes:")).and_then(|l| l[11..].trim().parse().ok()))
        .unwrap_or(0)
}
