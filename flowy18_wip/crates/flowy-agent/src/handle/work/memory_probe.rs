//! Native OS physical-memory pressure probes (zero subprocesses, zero extra crates).
//!
//! - Windows: `kernel32::GlobalMemoryStatusEx`
//! - macOS: `mach_host_self()` + `host_statistics64(HOST_VM_INFO64)` + `sysctlbyname("hw.memsize")` + `getpagesize()`
//! - Linux: `/proc/meminfo` (`MemAvailable` / `MemTotal`)

/// Read-only probe returning available physical memory percentage (`0..=100`).
pub(in crate::handle) trait MemoryPressureProbe:
    Send + Sync
{
    fn available_memory_percent(&self) -> Option<u8>;
}

/// Default live OS host memory probe (zero subprocesses).
#[derive(Debug, Default)]
pub(super) struct HostMemoryPressureProbe;

/// Deterministic healthy memory probe (`50%` available) used by default in
/// unit and integration tests so transient CI runner RAM spikes never throttle
/// 4-slot / 2-slot concurrency assertions behind the test's back.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default)]
pub(super) struct StaticHealthyMemoryProbe;

#[cfg(any(test, feature = "test-support"))]
impl MemoryPressureProbe for StaticHealthyMemoryProbe {
    fn available_memory_percent(&self) -> Option<u8> {
        Some(50)
    }
}

impl MemoryPressureProbe for HostMemoryPressureProbe {
    fn available_memory_percent(&self) -> Option<u8> {
        #[cfg(target_os = "linux")]
        {
            let content =
                flowy_core::fs::read_to_string("/proc/meminfo").ok()?;
            parse_linux_meminfo_available_percent(&content)
        }
        #[cfg(windows)]
        {
            query_windows_available_memory_percent()
        }
        #[cfg(target_os = "macos")]
        {
            query_macos_available_memory_percent()
        }
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        {
            None
        }
    }
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_linux_meminfo_available_percent(
    content: &str,
) -> Option<u8> {
    let (mut total_kb, mut avail_kb) = (None, None);
    for line in content.lines() {
        let parse_kb =
            |rest: &str| rest.split_whitespace().next()?.parse::<u64>().ok();
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = parse_kb(rest);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = parse_kb(rest);
        }
        if total_kb.is_some() && avail_kb.is_some() {
            break;
        }
    }
    let total = total_kb.filter(|&v| v > 0)?;
    let pct = avail_kb?.saturating_mul(100) / total;
    Some(u8::try_from(pct.min(100)).unwrap_or(100))
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 GlobalMemoryStatusEx FFI has no safe stdlib wrapper"
)]
fn query_windows_available_memory_percent() -> Option<u8> {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }

    let mut status = MemoryStatusEx {
        dw_length: u32::try_from(std::mem::size_of::<MemoryStatusEx>()).ok()?,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };
    // SAFETY: `status` is a valid, stack-allocated `MEMORYSTATUSEX` whose
    // `dw_length` equals `size_of::<MemoryStatusEx>()` as required by Win32.
    let ok = unsafe { GlobalMemoryStatusEx(&raw mut status) };
    if ok == 0 || status.ull_total_phys == 0 {
        return None;
    }
    let pct = (u128::from(status.ull_avail_phys) * 100)
        / u128::from(status.ull_total_phys);
    Some(u8::try_from(pct.min(100)).unwrap_or(100))
}

#[cfg(target_os = "macos")]
#[expect(
    unsafe_code,
    reason = "macOS sysctlbyname and Mach host_statistics64 FFI have no safe stdlib wrapper"
)]
fn query_macos_available_memory_percent() -> Option<u8> {
    use std::ffi::{c_char, c_int, c_void};

    const HOST_VM_INFO64: i32 = 4;

    #[repr(C)]
    #[derive(Default)]
    struct VmStatistics64 {
        free_count: u32,
        active_count: u32,
        inactive_count: u32,
        wire_count: u32,
        zero_fill_count: u64,
        reactivations: u64,
        pageins: u64,
        pageouts: u64,
        faults: u64,
        cow_faults: u64,
        lookups: u64,
        hits: u64,
        purges: u64,
        purgeable_count: u32,
        speculative_count: u32,
        decompressions: u64,
        compressions: u64,
        swapins: u64,
        swapouts: u64,
        compressor_page_count: u32,
        throttled_count: u32,
        external_page_count: u32,
        internal_page_count: u32,
        total_uncompressed_pages_in_compressor: u64,
    }

    unsafe extern "C" {
        static mach_task_self_: u32;
        fn mach_host_self() -> u32;
        fn mach_port_deallocate(task: u32, name: u32) -> i32;
        fn host_page_size(host: u32, out_page_size: *mut usize) -> i32;
        fn host_statistics64(
            host_priv: u32,
            flavor: i32,
            host_info_out: *mut i32,
            host_info_out_cnt: *mut u32,
        ) -> i32;
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *const c_void,
            newlen: usize,
        ) -> c_int;
    }

    let mut total_bytes: u64 = 0;
    let mut total_len = std::mem::size_of::<u64>();
    // SAFETY: `c"hw.memsize"` is NUL-terminated; `total_bytes` is a valid
    // writable `u64` of size `total_len`; `newp` is null for read-only sysctl.
    let sysctl_ok = unsafe {
        sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut total_bytes).cast::<c_void>(),
            &raw mut total_len,
            std::ptr::null(),
            0,
        )
    };
    if sysctl_ok != 0
        || total_len != std::mem::size_of::<u64>()
        || total_bytes == 0
    {
        return None;
    }

    let mut raw_page_size: usize = 0;
    let mut stats = VmStatistics64::default();
    let mut count = u32::try_from(
        std::mem::size_of::<VmStatistics64>() / std::mem::size_of::<i32>(),
    )
    .ok()?;
    // SAFETY: `mach_host_self()` returns a host port send right; `raw_page_size`
    // is a valid writable `vm_size_t` (`usize`) and `stats` is a properly
    // aligned `vm_statistics64` buffer of `count` 32-bit integers; we always
    // release the host port send right via `mach_port_deallocate`.
    let (ps_kr, vm_kr) = unsafe {
        let host = mach_host_self();
        let ps = host_page_size(host, &raw mut raw_page_size);
        let vm = host_statistics64(
            host,
            HOST_VM_INFO64,
            (&raw mut stats).cast::<i32>(),
            &raw mut count,
        );
        let _ = mach_port_deallocate(mach_task_self_, host);
        (ps, vm)
    };
    if ps_kr != 0 || vm_kr != 0 {
        return None;
    }
    let page_size = u64::try_from(raw_page_size).ok().filter(|&v| v > 0)?;

    // In Mach, `free_count` already includes `speculative_count`; adding
    // `inactive_count` reflects immediately reclaimable file-cache pages.
    let avail_pages =
        u128::from(stats.free_count) + u128::from(stats.inactive_count);
    let avail_bytes = avail_pages
        .saturating_mul(u128::from(page_size))
        .min(u128::from(total_bytes));
    let pct = (avail_bytes * 100) / u128::from(total_bytes);
    Some(u8::try_from(pct.min(100)).unwrap_or(100))
}
