//! Uncompressed upper estimate for the largest frame in each scanner family, including the embedded pass views.
use crate::scanner::{Output, Settings};
use std::path::Path;

pub fn estimate(settings: &Settings, output: Output, medium_format: bool) -> u64 {
    let dpi = u64::from(settings.dpi);
    let (width, height) = if medium_format {
        (13600, 9400)
    } else {
        (5960, 3946)
    };
    let pixels = (width * dpi).div_ceil(4000) * (height * dpi).div_ceil(4000);
    let comparison = if settings.multi_exposure { 7 } else { 0 };
    let dng = if settings.rgb_only { 6 } else { 8 };
    let per_pixel = match output {
        Output::MasterOnly => dng + comparison,
        Output::TiffOnly => 6 + if settings.multi_exposure { 10 } else { 0 },
        Output::MasterAndTiff => dng + 6 + comparison,
    };
    pixels * per_pixel + 1024 * 1024
}

pub fn size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", bytes.div_ceil(1_000_000))
    }
}

#[cfg(unix)]
fn available(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::uninit();
    // statvfs initializes the entire buffer on success. Use unprivileged blocks.
    let stats = unsafe {
        if libc::statvfs(name.as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        stats.assume_init()
    };
    Some((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

#[cfg(windows)]
fn available(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // Null-terminated UTF-16 path and a valid output pointer for the duration of the call.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}
#[cfg(not(any(unix, windows)))]
fn available(_: &Path) -> Option<u64> {
    None
}

pub fn check(path: &Path, bytes: u64) -> anyhow::Result<()> {
    if let Some(free) = available(path)
        && free < bytes
    {
        anyhow::bail!(
            "Not enough space. Allow {} for the queue. {} available.",
            size(bytes),
            size(free)
        );
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accounts_for_both_outputs_and_the_comparison() {
        let s = Settings::default();
        assert!(estimate(&s, Output::MasterAndTiff, false) >= 5959 * 3946 * 14);
        assert!(
            estimate(
                &Settings {
                    multi_exposure: true,
                    ..s
                },
                Output::MasterOnly,
                false
            ) >= 5959 * 3946 * 15
        );
        assert!(estimate(&s, Output::MasterAndTiff, true) >= 13176 * 8964 * 14);
        assert!(available(&std::env::temp_dir()).is_some());
        assert!(check(&std::env::temp_dir(), u64::MAX).is_err());
    }
}
