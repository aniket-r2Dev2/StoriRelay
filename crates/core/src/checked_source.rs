//! Best-effort detection of modifications to an already authorized file handle.
//! Metadata checks do not establish a durable revision or immutable snapshot.

use crate::provider_io::ProviderError;
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::time::SystemTime;

#[derive(PartialEq, Eq)]
struct Fingerprint {
    len: u64,
    modified: SystemTime,
    #[cfg(target_os = "linux")]
    changed: (i64, i64),
    #[cfg(target_os = "linux")]
    links: u64,
}

fn fingerprint(file: &File) -> io::Result<Fingerprint> {
    let meta: Metadata = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::MetadataExt;
    #[cfg(target_os = "linux")]
    if meta.nlink() != 1 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(Fingerprint {
        len: meta.len(),
        modified: meta.modified()?,
        #[cfg(target_os = "linux")]
        changed: (meta.ctime(), meta.ctime_nsec()),
        #[cfg(target_os = "linux")]
        links: meta.nlink(),
    })
}

pub struct CheckedSource {
    file: File,
    initial: Fingerprint,
    failed: bool,
}

impl CheckedSource {
    /// The input handle must be authorized and positioned at byte zero.
    pub(crate) fn new(file: File) -> Result<Self, ProviderError> {
        let initial = fingerprint(&file).map_err(|_| ProviderError::Changed)?;
        Ok(Self {
            file,
            initial,
            failed: false,
        })
    }

    pub fn expected_bytes(&self) -> u64 {
        self.initial.len
    }

    fn unchanged(&self) -> io::Result<()> {
        if self.failed || fingerprint(&self.file)? != self.initial {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(())
    }
}

impl Read for CheckedSource {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let result = (|| {
            self.unchanged()?;
            let count = self.file.read(output)?;
            self.unchanged()?;
            Ok(count)
        })();
        if result.is_err() {
            self.failed = true;
            output.fill(0);
        }
        result
    }
}
