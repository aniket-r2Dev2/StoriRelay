//! Exclusive child-directory creation over already authorized handles.
//! Unix mkdir/open is not an atomic create-and-return-handle operation.
//! Only trusted local namespaces with no hostile concurrent mutations are supported.

use crate::provider_io::{DestinationName, ProviderError};
use std::fs::File;
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryError {
    InvalidName,
    InvalidParent,
    Conflict,
    /// No successful creation was observed. Native failure may still be ambiguous.
    Native(ProviderError),
    /// Creation succeeded or might have succeeded; reconcile without deleting.
    OutcomeUncertain(ProviderError),
}

pub struct DirectoryParent {
    directory: File,
}

fn valid_name(name: &DestinationName) -> bool {
    let name = name.as_str();
    name.is_ascii() && name.len() <= 255 && !name.contains('~')
}

fn map_io(error: io::Error) -> ProviderError {
    match error.kind() {
        io::ErrorKind::NotFound => ProviderError::NotFound,
        io::ErrorKind::PermissionDenied => ProviderError::Unauthorized,
        io::ErrorKind::AlreadyExists | io::ErrorKind::WouldBlock => ProviderError::Conflict,
        io::ErrorKind::InvalidInput => ProviderError::InvalidRequest,
        io::ErrorKind::Unsupported => ProviderError::Unsupported,
        _ => ProviderError::Io,
    }
}

impl DirectoryParent {
    /// The caller must authorize the handle and guarantee trusted local
    /// filesystem semantics, including ACLs and namespace ownership.
    pub fn from_directory(directory: File) -> Result<Self, DirectoryError> {
        native::validate(&directory)?;
        Ok(Self { directory })
    }

    /// Explicitly create one child. Existing entries are never opened or reused.
    /// Authorization follows the parent inode/handle, not a future pathname.
    /// On any ambiguous outcome, stop and reconcile; no implicit rollback.
    pub fn create_child(&self, name: &DestinationName) -> Result<Self, DirectoryError> {
        if !valid_name(name) {
            return Err(DirectoryError::InvalidName);
        }
        native::validate(&self.directory)?;
        let directory = native::create(&self.directory, name.as_str())?;
        Ok(Self { directory })
    }

    /// Return a duplicate of this already authorized handle for a file adapter.
    pub fn try_clone_handle(&self) -> Result<File, DirectoryError> {
        self.directory
            .try_clone()
            .map_err(|e| DirectoryError::Native(map_io(e)))
    }
}

#[cfg(unix)]
mod native {
    use super::{DirectoryError, File, ProviderError, map_io};
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, mkdirat, openat, statat};
    use rustix::io::Errno;

    fn map(error: Errno) -> ProviderError {
        match error {
            Errno::EXIST => ProviderError::Conflict,
            Errno::NOENT => ProviderError::NotFound,
            Errno::ACCESS | Errno::PERM | Errno::LOOP | Errno::XDEV => ProviderError::Unauthorized,
            Errno::NOSYS | Errno::INVAL | Errno::NOTSUP => ProviderError::Unsupported,
            _ => ProviderError::Io,
        }
    }

    fn trusted_directory(stat: &Stat) -> bool {
        FileType::from_raw_mode(stat.st_mode) == FileType::Directory
            && stat.st_uid == rustix::process::geteuid().as_raw()
            && stat.st_mode & 0o022 == 0
    }

    pub(super) fn validate(file: &File) -> Result<(), DirectoryError> {
        let stat = fstat(file).map_err(|e| DirectoryError::Native(map(e)))?;
        if !trusted_directory(&stat) {
            return Err(DirectoryError::InvalidParent);
        }
        Ok(())
    }

    pub(super) fn create(parent: &File, name: &str) -> Result<File, DirectoryError> {
        let root = fstat(parent).map_err(|e| DirectoryError::Native(map(e)))?;
        // mkdirat is exclusive. Never open an existing entry after EEXIST.
        mkdirat(parent, name, Mode::RUSR | Mode::WUSR | Mode::XUSR).map_err(|e| {
            if e == Errno::EXIST {
                DirectoryError::Conflict
            } else {
                DirectoryError::OutcomeUncertain(map(e))
            }
        })?;
        let uncertain = |e| DirectoryError::OutcomeUncertain(map(e));
        // This check/open pair is not atomic with mkdirat. The caller must
        // exclude hostile parent mutations, including same-user processes.
        let named = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(uncertain)?;
        if !trusted_directory(&named)
            || named.st_dev != root.st_dev
            || named.st_mode & 0o777 != 0o700
        {
            return Err(DirectoryError::OutcomeUncertain(ProviderError::Changed));
        }
        let fd = openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(uncertain)?;
        let opened = fstat(&fd).map_err(uncertain)?;
        if !trusted_directory(&opened)
            || opened.st_dev != named.st_dev
            || opened.st_ino != named.st_ino
            || opened.st_mode & 0o777 != 0o700
        {
            return Err(DirectoryError::OutcomeUncertain(ProviderError::Changed));
        }
        // Never delete the created name on failure: it may have changed.
        let child = File::from(fd);
        child
            .sync_all()
            .map_err(|e| DirectoryError::OutcomeUncertain(map_io(e)))?;
        parent
            .sync_all()
            .map_err(|e| DirectoryError::OutcomeUncertain(map_io(e)))?;
        Ok(child)
    }
}

#[cfg(windows)]
mod native {
    use super::{DirectoryError, File, io, map_io};

    pub(super) fn validate(file: &File) -> Result<(), DirectoryError> {
        storirelay_windows_fs::validate_directory(file).map_err(|_| DirectoryError::InvalidParent)
    }

    pub(super) fn create(parent: &File, name: &str) -> Result<File, DirectoryError> {
        storirelay_windows_fs::create_directory(parent, name).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                DirectoryError::Conflict
            } else {
                DirectoryError::OutcomeUncertain(map_io(e))
            }
        })
    }
}
