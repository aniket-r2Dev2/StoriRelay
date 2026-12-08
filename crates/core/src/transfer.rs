//! Bounded byte streaming into a provider-owned private stage.
//! This is not a filesystem confinement or cryptographic integrity guarantee.

use crate::provider_io::{CommitEvidence, ProviderError, StagedWrite};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

pub const BUFFER_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferLimits {
    /// Exact expected output length, if known (not the original document size).
    pub expected_bytes: Option<u64>,
    /// Hard upper bound on bytes written to the stage.
    pub max_bytes: u64,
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
    /// Adapter-reported publication evidence, not independent hash verification.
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
) -> Result<u64, Failure> {
    if limits
        .expected_bytes
        .is_some_and(|expected| expected > limits.max_bytes)
    {
        return Err(Failure::InvalidLimits);
    }
    let ceiling = limits.expected_bytes.unwrap_or(limits.max_bytes);
    let mut bytes = 0u64;
    let mut buffer = [0u8; BUFFER_SIZE];
    loop {
        check_cancel(cancel)?;
        // Request at most one byte beyond the permitted length to detect overflow.
        let wanted = (ceiling - bytes)
            .saturating_add(1)
            .min(BUFFER_SIZE as u64) as usize;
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
        bytes += count as u64;
    }
    if limits
        .expected_bytes
        .is_some_and(|expected| expected != bytes)
    {
        return Err(Failure::SizeMismatch);
    }
    check_cancel(cancel)?;
    stage.flush().map_err(|_| Failure::Flush)?;
    check_cancel(cancel)?;
    Ok(bytes)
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
    let bytes = match pump(input, stage.as_mut(), limits, cancel) {
        Ok(bytes) => bytes,
        Err(failure) => {
            return Err(TransferError::BeforeCommit {
                failure,
                abort_error: stage.abort().err(),
            });
        }
    };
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
        evidence,
    })
}
