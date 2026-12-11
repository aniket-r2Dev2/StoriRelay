//! Linux-only confined read access to regular files under an authorized directory handle.
//! Requires Linux 5.6+ openat2 and a trusted, mounted /proc filesystem.

use crate::checked_source::CheckedSource;
use crate::provider_io::ProviderError;
use crate::relative_path::RelativeFilePath;
use rustix::fs::{FileType, Mode, OFlags, ResolveFlags, fstat, open, openat2};
use rustix::io::Errno;
use std::fs::File;
use std::os::fd::AsRawFd;

pub struct ConfinedRoot {
    directory: File,
}

fn map_error(error: Errno) -> ProviderError {
    match error {
        Errno::NOENT => ProviderError::NotFound,
        Errno::ACCESS | Errno::PERM | Errno::LOOP | Errno::XDEV => ProviderError::Unauthorized,
        Errno::NOSYS | Errno::INVAL => ProviderError::Unsupported,
        Errno::AGAIN => ProviderError::Changed,
        _ => ProviderError::Io,
    }
}

impl ConfinedRoot {
    pub(crate) fn root_handle(&self) -> &File {
        &self.directory
    }

    /// Accept an already authorized handle. The caller owns root selection.
    /// Renaming or replacing the original root pathname does not change this handle.
    pub fn from_directory(directory: File) -> Result<Self, ProviderError> {
        let stat = fstat(&directory).map_err(map_error)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(ProviderError::InvalidRequest);
        }
        Ok(Self { directory })
    }

    /// Wrap the confined file with best-effort metadata change detection.
    pub fn open_checked(&self, path: &RelativeFilePath) -> Result<CheckedSource, ProviderError> {
        CheckedSource::new(self.open_read(path)?)
    }

    /// Resolve in one kernel operation beneath the root, refusing all symlinks
    /// and mount crossings. First pin the inode with O_PATH, so special files
    /// are never opened for data. Reopen the pinned regular inode read-only.
    ///
    /// Assumes a trusted /proc mount and unprivileged competing processes.
    /// Authorization is to the resolved inode, not its future pathname.
    /// This does not freeze contents or detect every possible concurrent
    /// hardlink change. A future adapter must verify source revisions.
    pub fn open_read(&self, path: &RelativeFilePath) -> Result<File, ProviderError> {
        let pinned = openat2(
            &self.directory,
            path.as_path(),
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH
                | ResolveFlags::NO_SYMLINKS
                | ResolveFlags::NO_MAGICLINKS
                | ResolveFlags::NO_XDEV,
        )
        .map_err(map_error)?;
        let before = fstat(&pinned).map_err(map_error)?;
        if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile || before.st_nlink != 1
        {
            return Err(ProviderError::Unsupported);
        }
        // The live O_PATH descriptor prevents inode substitution by a rename.
        // This is the only deliberately followed magic link; it is not user input.
        let fd_path = format!("/proc/self/fd/{}", pinned.as_raw_fd());
        let reader = open(
            fd_path.as_str(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
        )
        .map_err(map_error)?;
        let after = fstat(&reader).map_err(map_error)?;
        if before.st_dev != after.st_dev
            || before.st_ino != after.st_ino
            || after.st_nlink != 1
            || FileType::from_raw_mode(after.st_mode) != FileType::RegularFile
        {
            return Err(ProviderError::Changed);
        }
        Ok(File::from(reader))
    }
}
