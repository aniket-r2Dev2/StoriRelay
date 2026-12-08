//! Validated relative source paths. Lexical validation alone is not confinement.

use crate::provider_io::ProviderError;
use std::fmt;
use std::path::{Path, PathBuf};

const MAX_SEGMENTS: usize = 128;
const MAX_PATH_BYTES: usize = 4095;

/// Construct only from individual portable components, never an arbitrary path.
#[derive(Clone, PartialEq, Eq)]
pub struct RelativeFilePath(PathBuf);

impl RelativeFilePath {
    pub fn new(segments: &[&str]) -> Result<Self, ProviderError> {
        if segments.is_empty() || segments.len() > MAX_SEGMENTS {
            return Err(ProviderError::InvalidRequest);
        }
        let mut path = PathBuf::new();
        let mut length = 0;
        for segment in segments {
            if !crate::portable_segment(segment) || segment.len() > 255 {
                return Err(ProviderError::InvalidRequest);
            }
            length += segment.len() + 1;
            if length > MAX_PATH_BYTES {
                return Err(ProviderError::InvalidRequest);
            }
            path.push(segment);
        }
        Ok(Self(path))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

impl fmt::Debug for RelativeFilePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RelativeFilePath([redacted])")
    }
}
