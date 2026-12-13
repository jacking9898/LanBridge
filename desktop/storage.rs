// Leave a reserve for the OS and account for simultaneous uploads.
pub fn enough_space(bytes: u64) -> bool {
    free().is_some_and(|free| free >= bytes + (256 << 20))
}
#[cfg(target_os = "macos")]
fn free() -> Option<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(std::env::temp_dir().as_os_str().as_bytes()).ok()?;
    let mut stats = MaybeUninit::uninit();
    // statvfs initializes the whole struct on success.
    unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        let stats = stats.assume_init();
        Some(u64::from(stats.f_bavail).saturating_mul(stats.f_frsize))
    }
}
#[cfg(windows)]
fn free() -> Option<u64> {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path: Vec<u16> = std::env::temp_dir()
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut size = 0;
    // The UTF-16 path is NUL-terminated and lives through the call.
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut size, null_mut(), null_mut()) };
    (ok != 0).then_some(size)
}
