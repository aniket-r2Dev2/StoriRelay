use std::io::{self, Cursor, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use storirelay_core::provider_io::{CommitEvidence, ProviderError, StagedWrite};
use storirelay_core::transfer::{
    BUFFER_SIZE, Failure, Sha256Digest, TransferError, TransferLimits, TransferReceipt,
    transfer_staged,
};

#[derive(Default, Debug)]
struct State {
    bytes: Vec<u8>,
    commits: usize,
    aborts: usize,
}

#[derive(Default)]
struct Faults {
    fail_write: bool,
    zero_write: bool,
    fail_flush: bool,
    fail_abort: bool,
    fail_commit: bool,
    remote: bool,
    corrupt_stage: bool,
    truncate_stage: bool,
    extend_stage: bool,
    verification_unavailable: bool,
    verification_read_error: bool,
}

struct Stage {
    state: Arc<Mutex<State>>,
    faults: Faults,
}

impl Write for Stage {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.faults.fail_write {
            return Err(io::Error::other("synthetic private write error"));
        }
        if self.faults.zero_write {
            return Ok(0);
        }
        let count = data.len().min(17);
        self.state
            .lock()
            .unwrap()
            .bytes
            .extend_from_slice(&data[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.faults.fail_flush {
            Err(io::Error::other("synthetic private flush error"))
        } else {
            let mut state = self.state.lock().unwrap();
            if self.faults.corrupt_stage {
                state.bytes[0] ^= 1;
            }
            if self.faults.truncate_stage {
                state.bytes.pop();
            }
            if self.faults.extend_stage {
                state.bytes.push(0);
            }
            Ok(())
        }
    }
}

impl StagedWrite for Stage {
    fn open_verification_read(&mut self) -> Result<Box<dyn Read + Send + '_>, ProviderError> {
        if self.faults.verification_unavailable {
            return Err(ProviderError::Unsupported);
        }
        if self.faults.verification_read_error {
            return Ok(Box::new(FailingReader(true)));
        }
        // Read the actual synthetic stage, not the source buffer.
        Ok(Box::new(Cursor::new(
            self.state.lock().unwrap().bytes.clone(),
        )))
    }

    fn commit(self: Box<Self>) -> Result<CommitEvidence, ProviderError> {
        self.state.lock().unwrap().commits += 1;
        if self.faults.fail_commit {
            return Err(ProviderError::Unavailable);
        }
        Ok(if self.faults.remote {
            CommitEvidence::RemoteConfirmed
        } else {
            CommitEvidence::LocalOnly
        })
    }

    fn abort(self: Box<Self>) -> Result<(), ProviderError> {
        let mut state = self.state.lock().unwrap();
        state.aborts += 1;
        if self.faults.fail_abort {
            return Err(ProviderError::Io);
        }
        state.bytes.clear();
        Ok(())
    }
}

fn stage(faults: Faults) -> (Box<dyn StagedWrite>, Arc<Mutex<State>>) {
    let state = Arc::new(Mutex::new(State::default()));
    (
        Box::new(Stage {
            state: state.clone(),
            faults,
        }),
        state,
    )
}

fn limits(expected_bytes: Option<u64>, max_bytes: u64) -> TransferLimits {
    TransferLimits {
        expected_bytes,
        max_bytes,
        expected_sha256: None,
    }
}

fn aborted(state: &Arc<Mutex<State>>) {
    let state = state.lock().unwrap();
    assert_eq!(state.commits, 0);
    assert_eq!(state.aborts, 1);
    assert!(state.bytes.is_empty());
}

fn failure(failure: Failure) -> TransferError {
    TransferError::BeforeCommit {
        failure,
        abort_error: None,
    }
}

struct BoundedSource {
    remaining: usize,
    largest_request: usize,
}

impl Read for BoundedSource {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.largest_request = self.largest_request.max(buffer.len());
        let count = self.remaining.min(buffer.len());
        buffer[..count].fill(42);
        self.remaining -= count;
        Ok(count)
    }
}

#[test]
fn streams_multiple_buffers_and_short_writes() {
    let size = BUFFER_SIZE * 3 + 13;
    let mut input = BoundedSource {
        remaining: size,
        largest_request: 0,
    };
    let (stage, state) = stage(Faults::default());
    let receipt = transfer_staged(
        &mut input,
        stage,
        limits(Some(size as u64), size as u64),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        receipt,
        TransferReceipt {
            bytes: size as u64,
            expected_size_matched: true,
            sha256: digest("da78b81b44b5d61d0dce67c6469330ef220fcef954991c56cc31524317f0a9ce"),
            expected_checksum_matched: false,
            evidence: CommitEvidence::LocalOnly,
        }
    );
    assert_eq!(input.largest_request, BUFFER_SIZE);
    let state = state.lock().unwrap();
    assert_eq!(state.bytes, vec![42; size]);
    assert_eq!((state.commits, state.aborts), (1, 0));
}

#[test]
fn empty_and_unknown_size_are_distinct() {
    for expected in [None, Some(0)] {
        let (stage, state) = stage(Faults {
            remote: true,
            ..Faults::default()
        });
        let receipt = transfer_staged(
            &mut Cursor::new([]),
            stage,
            limits(expected, 0),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(receipt.bytes, 0);
        assert_eq!(
            receipt.sha256,
            digest("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert!(!receipt.expected_checksum_matched);
        assert_eq!(receipt.expected_size_matched, expected.is_some());
        assert_eq!(receipt.evidence, CommitEvidence::RemoteConfirmed);
        assert_eq!(state.lock().unwrap().commits, 1);
    }
}

#[test]
fn rejects_invalid_limits_truncation_and_excess() {
    for (policy, expected_error) in [
        (limits(Some(5), 2), Failure::InvalidLimits),
        (limits(Some(5), 5), Failure::SizeMismatch),
        (limits(Some(2), 5), Failure::SizeMismatch),
        (limits(None, 2), Failure::LimitExceeded),
    ] {
        let (stage, state) = stage(Faults::default());
        let result = transfer_staged(
            &mut Cursor::new(b"abc"),
            stage,
            policy,
            &AtomicBool::new(false),
        );
        assert_eq!(result, Err(failure(expected_error)));
        aborted(&state);
    }
}

#[test]
fn aborts_on_write_zero_write_and_flush_errors() {
    for (faults, expected) in [
        (
            Faults {
                fail_write: true,
                ..Faults::default()
            },
            Failure::Write,
        ),
        (
            Faults {
                zero_write: true,
                ..Faults::default()
            },
            Failure::Write,
        ),
        (
            Faults {
                fail_flush: true,
                ..Faults::default()
            },
            Failure::Flush,
        ),
    ] {
        let (stage, state) = stage(faults);
        assert_eq!(
            transfer_staged(
                &mut Cursor::new(b"abc"),
                stage,
                limits(Some(3), 3),
                &AtomicBool::new(false),
            ),
            Err(failure(expected))
        );
        aborted(&state);
    }
}

struct FailingReader(bool);

impl Read for FailingReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.0 {
            return Err(io::Error::other("synthetic private read error"));
        }
        self.0 = true;
        buffer[0] = 42;
        Ok(1)
    }
}

#[test]
fn aborts_partial_data_on_read_error_and_surfaces_cleanup_failure() {
    for fail_abort in [false, true] {
        let (stage, state) = stage(Faults {
            fail_abort,
            ..Faults::default()
        });
        let result = transfer_staged(
            &mut FailingReader(false),
            stage,
            limits(None, 5),
            &AtomicBool::new(false),
        );
        assert_eq!(
            result,
            Err(TransferError::BeforeCommit {
                failure: Failure::Read,
                abort_error: fail_abort.then_some(ProviderError::Io),
            })
        );
        if fail_abort {
            let state = state.lock().unwrap();
            assert_eq!((state.commits, state.aborts), (0, 1));
            assert_eq!(state.bytes, vec![42]);
        } else {
            aborted(&state);
        }
    }
}

struct CancellingReader<'a>(&'a AtomicBool);

impl Read for CancellingReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        buffer[0] = 1;
        self.0.store(true, Ordering::Release);
        Ok(1)
    }
}

#[test]
fn cancellation_before_or_during_read_prevents_commit() {
    for initially_cancelled in [false, true] {
        let cancel = AtomicBool::new(initially_cancelled);
        let (stage, state) = stage(Faults::default());
        assert_eq!(
            transfer_staged(
                &mut CancellingReader(&cancel),
                stage,
                limits(None, 8),
                &cancel,
            ),
            Err(failure(Failure::Cancelled))
        );
        aborted(&state);
    }
}

#[test]
fn commit_errors_are_indeterminate_and_not_retried() {
    let (stage, state) = stage(Faults {
        fail_commit: true,
        ..Faults::default()
    });
    assert_eq!(
        transfer_staged(
            &mut Cursor::new(b"abc"),
            stage,
            limits(Some(3), 3),
            &AtomicBool::new(false),
        ),
        Err(TransferError::CommitUncertain(ProviderError::Unavailable))
    );
    let state = state.lock().unwrap();
    assert_eq!((state.commits, state.aborts), (1, 0));
}

struct InvalidCountReader;

impl Read for InvalidCountReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        Ok(buffer.len() + 1)
    }
}

#[test]
fn rejects_invalid_adapter_io_counts() {
    let (stage, state) = stage(Faults::default());
    assert_eq!(
        transfer_staged(
            &mut InvalidCountReader,
            stage,
            limits(None, 1),
            &AtomicBool::new(false),
        ),
        Err(failure(Failure::InvalidIoCount))
    );
    aborted(&state);
}

fn digest(hex: &str) -> Sha256Digest {
    assert_eq!(hex.len(), 64);
    let mut bytes = [0u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
    }
    Sha256Digest::from_bytes(bytes)
}

#[test]
fn validates_trusted_source_checksum_and_redacts_digest() {
    let expected = digest("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let (output, state) = stage(Faults::default());
    let receipt = transfer_staged(
        &mut Cursor::new(b"abc"),
        output,
        TransferLimits {
            expected_sha256: Some(expected),
            ..limits(Some(3), 3)
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(receipt.sha256, expected);
    assert_eq!(receipt.sha256.as_bytes(), expected.as_bytes());
    assert!(receipt.expected_checksum_matched);
    assert!(format!("{receipt:?}").contains("Sha256Digest([redacted])"));
    assert_eq!(state.lock().unwrap().commits, 1);
}

#[test]
fn rejects_same_length_source_corruption_before_publication() {
    let expected = digest("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let (output, state) = stage(Faults::default());
    assert_eq!(
        transfer_staged(
            &mut Cursor::new(b"abd"),
            output,
            TransferLimits {
                expected_sha256: Some(expected),
                ..limits(Some(3), 3)
            },
            &AtomicBool::new(false),
        ),
        Err(failure(Failure::SourceChecksumMismatch))
    );
    aborted(&state);
}

#[test]
fn rejects_stage_corruption_and_length_mismatch() {
    for (faults, expected) in [
        (
            Faults {
                corrupt_stage: true,
                ..Faults::default()
            },
            Failure::StagedChecksumMismatch,
        ),
        (
            Faults {
                truncate_stage: true,
                ..Faults::default()
            },
            Failure::StagedSizeMismatch,
        ),
        (
            Faults {
                extend_stage: true,
                ..Faults::default()
            },
            Failure::StagedSizeMismatch,
        ),
    ] {
        let (output, state) = stage(faults);
        assert_eq!(
            transfer_staged(
                &mut Cursor::new(b"abc"),
                output,
                limits(Some(3), 3),
                &AtomicBool::new(false),
            ),
            Err(failure(expected))
        );
        aborted(&state);
    }
}

#[test]
fn fails_closed_when_stage_cannot_be_verified() {
    for (faults, expected) in [
        (
            Faults {
                verification_unavailable: true,
                ..Faults::default()
            },
            Failure::VerificationUnavailable(ProviderError::Unsupported),
        ),
        (
            Faults {
                verification_read_error: true,
                ..Faults::default()
            },
            Failure::VerificationRead,
        ),
    ] {
        let (output, state) = stage(faults);
        assert_eq!(
            transfer_staged(
                &mut Cursor::new(b"abc"),
                output,
                limits(Some(3), 3),
                &AtomicBool::new(false),
            ),
            Err(failure(expected))
        );
        aborted(&state);
    }
}
