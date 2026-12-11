//! Windows confined source opens via an isolated native API boundary.

use crate::checked_source::CheckedSource;
use crate::provider_io::ProviderError;
use crate::relative_path::RelativeFilePath;
use std::fs::File;
use std::io;

pub struct ConfinedRoot {
    directory: File,
}

fn map_error(error: io::Error) -> ProviderError {
    match error.kind() {
        io::ErrorKind::NotFound => ProviderError::NotFound,
        io::ErrorKind::PermissionDenied => ProviderError::Unauthorized,
        io::ErrorKind::InvalidInput => ProviderError::InvalidRequest,
        io::ErrorKind::WouldBlock => ProviderError::Conflict,
        _ => ProviderError::Io,
    }
}

impl ConfinedRoot {
    pub(crate) fn root_handle(&self) -> &File {
        &self.directory
    }

    /// The caller must authorize the directory handle, not a pathname.
    pub fn from_directory(directory: File) -> Result<Self, ProviderError> {
        storirelay_windows_fs::validate_directory(&directory).map_err(map_error)?;
        Ok(Self { directory })
    }

    pub fn open_checked(&self, path: &RelativeFilePath) -> Result<CheckedSource, ProviderError> {
        let parts: Vec<&str> = path
            .as_path()
            .iter()
            .map(|part| part.to_str().ok_or(ProviderError::InvalidRequest))
            .collect::<Result<_, _>>()?;
        let file = storirelay_windows_fs::open_read(&self.directory, &parts).map_err(map_error)?;
        CheckedSource::new(file)
    }
}
