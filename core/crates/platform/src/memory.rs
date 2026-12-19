//! The machine's RAM and this process's memory use on macOS, for the engine's memory budget
//! (`assembly_media::memory`).

use std::ffi::{c_char, c_int, c_void};

unsafe extern "C" {
    fn sysctlbyname(name: *const c_char, oldp: *mut c_void, oldlenp: *mut usize, newp: *mut c_void, newlen: usize) -> c_int;
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
    fn getpid() -> c_int;
}

/// `RUSAGE_INFO_V2` (sys/resource.h).
const RUSAGE_INFO_V2: c_int = 2;

/// Physical RAM in bytes (`hw.memsize`).
pub fn ram() -> Option<u64> {
    let mut bytes: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: the name is NUL-terminated; oldp points to a u64 and oldlenp to its size.
    let rc = unsafe { sysctlbyname(c"hw.memsize".as_ptr(), (&raw mut bytes).cast(), &mut len, std::ptr::null_mut(), 0) };
    (rc == 0 && len == std::mem::size_of::<u64>() && bytes > 0).then_some(bytes)
}

/// This process's footprint (what macOS counts against it, GPU buffers included) or resident
/// size, whichever is larger.
pub fn used() -> Option<u64> {
    // rusage_info_v2: a 16-byte uuid, then u64 fields; resident size is the 7th, footprint the 8th.
    // The buffer is larger than the struct.
    let mut buf = [0u64; 64];
    // SAFETY: getpid has no preconditions; proc_pid_rusage writes at most a rusage_info_v2
    // (152 bytes) into the 512-byte buffer.
    let rc = unsafe { proc_pid_rusage(getpid(), RUSAGE_INFO_V2, buf.as_mut_ptr().cast()) };
    if rc != 0 {
        return None;
    }
    let (resident, footprint) = (*buf.get(8)?, *buf.get(9)?);
    Some(resident.max(footprint))
}

#[cfg(test)]
mod tests {
    #[test]
    fn reports_ram_and_use() {
        let ram = super::ram().unwrap_or(0);
        assert!(ram >= 1 << 30, "{ram}");
        let used = super::used().unwrap_or(0);
        assert!(used > 1 << 20 && used < ram, "{used}");
    }
}
