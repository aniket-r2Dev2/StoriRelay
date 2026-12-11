//! Narrow Darwin native ACL boundary.
#![cfg(target_os = "macos")]
#![deny(unsafe_op_in_unsafe_fn)]

use std::ffi::{c_int, c_uint, c_void};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;

// Darwin sys/acl.h: ACL_TYPE_EXTENDED = 0x100.
const ACL_TYPE_EXTENDED: c_uint = 0x100;

unsafe extern "C" {
    fn acl_get_fd_np(fd: c_int, kind: c_uint) -> *mut c_void;
    fn acl_free(acl: *mut c_void) -> c_int;
}

/// Require a live regular file or directory with no extended ACL.
/// Darwin reports ENOENT for an absent ACL on a valid descriptor. Every
/// other error and every returned ACL object (even empty) is rejected.
/// This is a point-in-time check, not a lock against permission changes.
pub fn require_no_acl(file: &File) -> io::Result<()> {
    let before = file.metadata()?;
    if !(before.is_dir() || before.is_file()) || before.nlink() == 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    // SAFETY: File owns a valid descriptor throughout the synchronous call.
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if !acl.is_null() {
        // SAFETY: non-null is an owned ACL allocation from acl_get_fd_np.
        let _ = unsafe { acl_free(acl) };
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(libc::ENOENT) {
        return Err(error);
    }
    let after = file.metadata()?;
    if before.dev() != after.dev()
        || before.ino() != after.ino()
        || before.mode() != after.mode()
        || before.uid() != after.uid()
        || before.ctime() != after.ctime()
        || before.ctime_nsec() != after.ctime_nsec()
        || after.nlink() == 0
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(())
}
