use std::io::{self, Cursor, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use storirelay_core::provider_io::{CommitEvidence, ProviderError, StagedWrite};
use storirelay_core::transfer::{
    BUFFER_SIZE, Failure, TransferError, TransferLimits, TransferReceipt, transfer_staged,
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
            Ok(())
        }
    }
}

impl StagedWrite for Stage {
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
