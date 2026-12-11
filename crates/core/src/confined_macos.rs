//! macOS source access using native beneath-root and no-symlink resolution.
//! Requires macOS 15.4+ and an already authorized local directory handle.

use crate::checked_source::CheckedSource;
use crate::provider_io::ProviderError;
use crate::relative_path::RelativeFilePath;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
use rustix::io::Errno;
use std::fs::File;

// Public Darwin fcntl.h flags not yet named by Rustix 1.1.
// https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/fcntl.h
const BENEATH: OFlags = OFlags::from_bits_retain(0x0000_1000);
const NO_SYMLINKS: OFlags = OFlags::from_bits_retain(0x2000_0000);
const STAT_NO_SYMLINKS: AtFlags = AtFlags::from_bits_retain(0x0800);

pub struct ConfinedRoot {
    directory: File,
}

fn supports_kernel(release: &str) -> bool {
    let mut fields = release.split('.');
    match (
        fields.next().and_then(|v| v.parse::<u32>().ok()),
        fields.next().and_then(|v| v.parse::<u32>().ok()),
    ) {
        (Some(major), Some(minor)) => major > 24 || (major == 24 && minor >= 4),
        _ => false,
    }
}

fn map_error(error: Errno) -> ProviderError {
    match error {
        Errno::NOENT => ProviderError::NotFound,
        Errno::ACCESS | Errno::PERM | Errno::LOOP | Errno::XDEV => ProviderError::Unauthorized,
        Errno::NOSYS | Errno::INVAL | Errno::NOTSUP => ProviderError::Unsupported,
        Errno::AGAIN => ProviderError::Changed,
        _ => ProviderError::Io,
    }
}

impl ConfinedRoot {
    pub(crate) fn root_handle(&self) -> &File {
        &self.directory
    }

    /// The caller owns root acquisition and authorization. Reject old kernels
    /// instead of assuming unknown open flags will be enforced.
    pub fn from_directory(directory: File) -> Result<Self, ProviderError> {
        let kernel = rustix::system::uname();
        if !kernel.release().to_str().is_ok_and(supports_kernel) {
            return Err(ProviderError::Unsupported);
        }
        let stat = fstat(&directory).map_err(map_error)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(ProviderError::InvalidRequest);
        }
        Ok(Self { directory })
    }

    /// Read from a handle opened beneath the authorized root. The pre-open
    /// metadata check rejects observed special files and hardlinks; the
    /// post-open check rejects substitutions. Darwin cannot atomically require
    /// a regular inode at open, so hostile special-file swaps are outside this
    /// primitive's guarantees. It does not enable a production transfer route.
    pub fn open_checked(&self, path: &RelativeFilePath) -> Result<CheckedSource, ProviderError> {
        let root = fstat(&self.directory).map_err(map_error)?;
        // Darwin 24.x supports beneath-root on openat, but not fstatat.
        // This metadata precheck is advisory; the actual open enforces both flags.
        let before = statat(
            &self.directory,
            path.as_path(),
            AtFlags::SYMLINK_NOFOLLOW | STAT_NO_SYMLINKS,
        )
        .map_err(map_error)?;
        if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile
            || before.st_nlink != 1
            || before.st_dev != root.st_dev
        {
            return Err(ProviderError::Unsupported);
        }
        // Darwin rejects O_NOFOLLOW together with O_NOFOLLOW_ANY.
        // The latter already rejects symlinks in every component.
        let fd = openat(
            &self.directory,
            path.as_path(),
            OFlags::RDONLY
                | OFlags::CLOEXEC
                | OFlags::NONBLOCK
                | OFlags::NOCTTY
                | BENEATH
                | NO_SYMLINKS,
            Mode::empty(),
        )
        .map_err(map_error)?;
        let after = fstat(&fd).map_err(map_error)?;
        if FileType::from_raw_mode(after.st_mode) != FileType::RegularFile
            || before.st_ino != after.st_ino
            || before.st_dev != after.st_dev
            || after.st_nlink != 1
        {
            return Err(ProviderError::Changed);
        }
        CheckedSource::new(File::from(fd))
    }
}

#[cfg(test)]
mod tests {
    use super::supports_kernel;

    #[test]
    fn requires_known_darwin_kernel_support() {
        for release in ["23.6.0", "24.0.0", "24.3.0", "invalid", "25"] {
            assert!(!supports_kernel(release));
        }
        for release in ["24.4.0", "24.6.0", "25.0.0"] {
            assert!(supports_kernel(release));
        }
    }
}
