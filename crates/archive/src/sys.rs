use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeSpace {
    pub device_id: u64,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub free_bytes: u64,
}

#[cfg(unix)]
pub fn volume_space(path: &Path) -> Option<VolumeSpace> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    let metadata = std::fs::metadata(path).ok()?;
    let device_id = metadata.dev();
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let block = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    let total_bytes = (stat.f_blocks as u64).saturating_mul(block);
    let available_bytes = (stat.f_bavail as u64).saturating_mul(block);
    let free_bytes = (stat.f_bfree as u64).saturating_mul(block);
    Some(VolumeSpace {
        device_id,
        total_bytes,
        available_bytes,
        free_bytes,
    })
}

#[cfg(not(unix))]
pub fn volume_space(_path: &Path) -> Option<VolumeSpace> {
    None
}

#[cfg(target_os = "linux")]
pub fn process_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kib = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    Some(kib.saturating_mul(1024))
}

#[cfg(target_os = "macos")]
pub fn process_rss_bytes() -> Option<u64> {
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::proc_pid_rusage(
            std::process::id() as libc::c_int,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast(),
        )
    };
    if rc == 0 && info.ri_resident_size > 0 {
        return Some(info.ri_resident_size);
    }
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    if rc == 0 && usage.ru_maxrss > 0 {
        return Some(usage.ru_maxrss as u64);
    }
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn process_rss_bytes() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_space_and_rss_work_or_return_none_gracefully() {
        let root = volume_space(Path::new("/")).expect("root volume should be readable");
        assert!(root.total_bytes > 0);
        assert!(root.available_bytes <= root.total_bytes);
        assert!(volume_space(Path::new("/nonexistent-g2a-volume-path")).is_none());

        let rss = process_rss_bytes().expect("rss should be available on macos/linux");
        assert!(rss > 0);
    }
}
