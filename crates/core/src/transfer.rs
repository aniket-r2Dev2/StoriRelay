//! Bounded byte streaming into a provider-owned private stage.
//! Verifies source bytes and independently reads back the private stage before publication.
//! This is not filesystem confinement or post-publication remote verification.

use crate::provider_io::{CommitEvidence, ProviderError, StagedWrite};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

pub const BUFFER_SIZE: usize = 64 * 1024;

/// SHA-256 of file contents. Avoid exposing file fingerprints in diagnostics.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Sha256Digest([u8; 32]);

impl Sha256Digest {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sha256Digest([redacted])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferLimits {
    /// Exact expected output length, if known (not the original document size).
    pub expected_bytes: Option<u64>,
    /// Hard upper bound on bytes written to the stage.
    pub max_bytes: u64,
    /// Trusted checksum of the exact source representation being transferred.
    pub expected_sha256: Option<Sha256Digest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    InvalidLimits,
    Cancelled,
    Read,
    Write,
    Flush,
    SizeMismatch,
    LimitExceeded,
    InvalidIoCount,
    SourceChecksumMismatch,
    VerificationUnavailable(ProviderError),
    VerificationRead,
    StagedSizeMismatch,
    StagedChecksumMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferError {
    BeforeCommit {
        failure: Failure,
        abort_error: Option<ProviderError>,
    },
    /// Publication might have succeeded despite the reported error.
    /// Reconcile destination state before attempting any retry.
    CommitUncertain(ProviderError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferReceipt {
    pub bytes: u64,
    pub expected_size_matched: bool,
    pub sha256: Sha256Digest,
    pub expected_checksum_matched: bool,
    /// The private stage was read back and matched before publication.
    /// This is not verification of the published remote object.
    pub evidence: CommitEvidence,
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), Failure> {
    if cancel.load(Ordering::Acquire) {
        Err(Failure::Cancelled)
    } else {
        Ok(())
    }
}

fn pump(
    input: &mut dyn Read,
    stage: &mut dyn StagedWrite,
    limits: TransferLimits,
    cancel: &AtomicBool,
) -> Result<(u64, Sha256Digest), Failure> {
    if limits
        .expected_bytes
        .is_some_and(|expected| expected > limits.max_bytes)
    {
        return Err(Failure::InvalidLimits);
    }
    let ceiling = limits.expected_bytes.unwrap_or(limits.max_bytes);
    let mut bytes = 0u64;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; BUFFER_SIZE];
    loop {
        check_cancel(cancel)?;
        // Request at most one byte beyond the permitted length to detect overflow.
        let wanted = (ceiling - bytes).saturating_add(1).min(BUFFER_SIZE as u64) as usize;
        let count = input
            .read(&mut buffer[..wanted])
            .map_err(|_| Failure::Read)?;
        if count > wanted {
            return Err(Failure::InvalidIoCount);
        }
        if count == 0 {
            break;
        }
        check_cancel(cancel)?;
        if count as u64 > ceiling - bytes {
            return Err(if limits.expected_bytes.is_some() {
                Failure::SizeMismatch
            } else {
                Failure::LimitExceeded
            });
        }
        let mut remaining = &buffer[..count];
        while !remaining.is_empty() {
            check_cancel(cancel)?;
            let written = stage.write(remaining).map_err(|_| Failure::Write)?;
            if written == 0 {
                return Err(Failure::Write);
            }
            if written > remaining.len() {
                return Err(Failure::InvalidIoCount);
            }
            remaining = &remaining[written..];
        }
        hasher.update(&buffer[..count]);
        bytes += count as u64;
    }
    if limits
        .expected_bytes
        .is_some_and(|expected| expected != bytes)
    {
        return Err(Failure::SizeMismatch);
    }
    let digest = Sha256Digest::from_bytes(hasher.finalize().into());
    if limits
        .expected_sha256
        .is_some_and(|expected| expected != digest)
    {
        return Err(Failure::SourceChecksumMismatch);
    }
    check_cancel(cancel)?;
    stage.flush().map_err(|_| Failure::Flush)?;
    check_cancel(cancel)?;
    Ok((bytes, digest))
}

fn verify_stage(
    stage: &mut dyn StagedWrite,
    bytes: u64,
    expected: Sha256Digest,
    cancel: &AtomicBool,
) -> Result<(), Failure> {
    check_cancel(cancel)?;
    let mut reader = stage
        .open_verification_read()
        .map_err(Failure::VerificationUnavailable)?;
    let mut hasher = Sha256::new();
    let mut remaining = bytes;
    let mut buffer = [0u8; BUFFER_SIZE];
    loop {
        check_cancel(cancel)?;
        let wanted = remaining.saturating_add(1).min(BUFFER_SIZE as u64) as usize;
        let count = reader
            .read(&mut buffer[..wanted])
            .map_err(|_| Failure::VerificationRead)?;
        if count > wanted {
            return Err(Failure::InvalidIoCount);
        }
        if count == 0 {
            break;
        }
        if count as u64 > remaining {
            return Err(Failure::StagedSizeMismatch);
        }
        hasher.update(&buffer[..count]);
        remaining -= count as u64;
    }
    if remaining != 0 {
        return Err(Failure::StagedSizeMismatch);
    }
    if Sha256Digest::from_bytes(hasher.finalize().into()) != expected {
        return Err(Failure::StagedChecksumMismatch);
    }
    check_cancel(cancel)
}

/// The stage and source must have been authorized by their adapters.
/// Cancellation is cooperative between blocking I/O calls. Once commit
/// begins, cancellation cannot revoke publication. No implicit retries.
pub fn transfer_staged(
    input: &mut dyn Read,
    mut stage: Box<dyn StagedWrite>,
    limits: TransferLimits,
    cancel: &AtomicBool,
) -> Result<TransferReceipt, TransferError> {
    let (bytes, sha256) = match pump(input, stage.as_mut(), limits, cancel) {
        Ok(result) => result,
        Err(failure) => {
            return Err(TransferError::BeforeCommit {
                failure,
                abort_error: stage.abort().err(),
            });
        }
    };
    if let Err(failure) = verify_stage(stage.as_mut(), bytes, sha256, cancel) {
        return Err(TransferError::BeforeCommit {
            failure,
            abort_error: stage.abort().err(),
        });
    }
    if let Err(failure) = check_cancel(cancel) {
        return Err(TransferError::BeforeCommit {
            failure,
            abort_error: stage.abort().err(),
        });
    }
    let evidence = stage.commit().map_err(TransferError::CommitUncertain)?;
    Ok(TransferReceipt {
        bytes,
        expected_size_matched: limits.expected_bytes.is_some(),
        sha256,
        expected_checksum_matched: limits.expected_sha256.is_some(),
        evidence,
    })
}
