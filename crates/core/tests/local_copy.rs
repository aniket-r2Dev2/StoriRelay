#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use storirelay_core::local_copy::{
    CopyBatch, CopyFailure, CopyItem, LocalDestination, LocalSource, MAX_BATCH_FILES, PlanError,
    Stopped, execute_batch,
};
use storirelay_core::provider::{ObjectKey, OpaqueId, ProviderInstanceId};
use storirelay_core::provider_io::{CommitEvidence, DestinationName, ProviderError};
use storirelay_core::published::{PublicationError, verify_published};
use storirelay_core::relative_path::RelativeFilePath;
use storirelay_core::transfer::{Failure, Sha256Digest, TransferError};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        loop {
            let path = std::env::temp_dir().join(format!(
                "storirelay-batch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("fixture: {e}"),
            }
        }
    }

    fn adapters(&self) -> (LocalSource, LocalDestination) {
        let source = self.0.join("source");
        let target = self.0.join("target");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        let input = LocalSource::from_directory(open_directory(&source)).unwrap();
        #[cfg(target_os = "linux")]
        let output = LocalDestination::from_directory(open_directory(&target), key("a")).unwrap();
        #[cfg(any(target_os = "macos", windows))]
        let output = {
            let staging = self.0.join("private");
            #[cfg(target_os = "macos")]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&staging).unwrap();
            }
            #[cfg(windows)]
            drop(
                storirelay_windows_fs::create_private_directory(
                    &open_directory(&self.0),
                    "private",
                )
                .unwrap(),
            );
            LocalDestination::from_directories(
                open_directory(&target),
                open_directory(&staging),
                key("a"),
            )
            .unwrap()
        };
        (input, output)
    }

    fn source(&self, name: &str, bytes: &[u8]) {
        fs::write(self.0.join("source").join(name), bytes).unwrap();
    }

    fn target(&self, name: &str) -> PathBuf {
        self.0.join("target").join(name)
    }

    fn assert_no_stage(&self) {
        #[cfg(any(target_os = "macos", windows))]
        assert!(
            fs::read_dir(self.0.join("private"))
                .unwrap()
                .next()
                .is_none()
        );
        #[cfg(target_os = "linux")]
        assert!(self.0.is_dir());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn open_directory(path: &Path) -> File {
    File::open(path).unwrap()
}

#[cfg(windows)]
fn open_directory(path: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(3)
        .custom_flags(0x02000000 | 0x00200000)
        .open(path)
        .unwrap()
}

fn key(account: &str) -> ObjectKey {
    ObjectKey {
        provider: ProviderInstanceId(OpaqueId::new(account).unwrap()),
        object: OpaqueId::new("root").unwrap(),
    }
}

fn item(source: &[&str], target: &str, bytes: u64) -> CopyItem {
    CopyItem {
        source: RelativeFilePath::new(source).unwrap(),
        destination: DestinationName::new(target).unwrap(),
        expected_bytes: bytes,
        expected_sha256: None,
    }
}

#[test]
fn preflight_rejects_aliases_collisions_and_budget_overflow() {
    for target in ["ＣＯＮ.txt", "FILE~1.TXT", &"a".repeat(256)] {
        assert_eq!(
            CopyBatch::new(vec![item(&["file"], target, 1)], 1).unwrap_err(),
            PlanError::UnsafeDestinationName { index: 0 }
        );
    }
    assert_eq!(
        CopyBatch::new(vec![item(&["a"], "A.txt", 1), item(&["b"], "a.TXT", 1)], 2).unwrap_err(),
        PlanError::DestinationCollision { index: 1 }
    );
    assert_eq!(
        CopyBatch::new(vec![item(&["a"], "a", 2)], 1).unwrap_err(),
        PlanError::ByteBudgetExceeded { index: 0 }
    );
    assert_eq!(
        CopyBatch::new(
            vec![item(&["a"], "a", u64::MAX), item(&["b"], "b", 1)],
            u64::MAX
        )
        .unwrap_err(),
        PlanError::ByteBudgetExceeded { index: 1 }
    );
    assert_eq!(
        CopyBatch::new(vec![item(&["a"], "a", 0); MAX_BATCH_FILES + 1], 0).unwrap_err(),
        PlanError::TooManyFiles
    );
}

#[test]
fn copies_nested_and_empty_files_with_verified_receipts() {
    let fixture = Fixture::new();
    let (source, destination) = fixture.adapters();
    fs::create_dir(fixture.0.join("source").join("nested")).unwrap();
    let data = vec![19; 130_001];
    fixture.source("nested/file", &data);
    fixture.source("empty", b"");
    let batch = CopyBatch::new(
        vec![
            item(&["nested", "file"], "copy", data.len() as u64),
            item(&["empty"], "empty", 0),
        ],
        data.len() as u64,
    )
    .unwrap();
    assert_eq!(batch.total_bytes(), data.len() as u64);
    assert_eq!(batch.len(), 2);
    let report = execute_batch(
        &source,
        &destination,
        &key("a"),
        &batch,
        &AtomicBool::new(false),
    );
    assert_eq!(report.stopped, None);
    assert_eq!(report.completed.len(), 2);
    assert_eq!(report.completed_bytes, data.len() as u64);
    assert!(
        report
            .completed
            .iter()
            .all(|r| r.transfer().evidence == CommitEvidence::LocalOnly)
    );
    assert_eq!(fs::read(fixture.target("copy")).unwrap(), data);
    assert_eq!(
        fs::read(fixture.0.join("source").join("nested/file")).unwrap(),
        data
    );
    assert_eq!(fs::metadata(fixture.target("empty")).unwrap().len(), 0);
    fixture.assert_no_stage();
}

#[test]
fn stops_after_conflict_without_rollback_or_retry() {
    let fixture = Fixture::new();
    let (source, destination) = fixture.adapters();
    for n in ["a", "b", "c"] {
        fixture.source(n, b"abc");
    }
    fs::write(fixture.target("b"), b"existing").unwrap();
    let batch = CopyBatch::new(
        ["a", "b", "c"].iter().map(|n| item(&[n], n, 3)).collect(),
        9,
    )
    .unwrap();
    let report = execute_batch(
        &source,
        &destination,
        &key("a"),
        &batch,
        &AtomicBool::new(false),
    );
    assert_eq!(report.completed.len(), 1);
    assert_eq!(report.completed_bytes, 3);
    assert_eq!(
        report.stopped,
        Some(Stopped {
            index: 1,
            failure: CopyFailure::Transfer(TransferError::CommitUncertain(ProviderError::Conflict)),
        })
    );
    assert_eq!(fs::read(fixture.target("a")).unwrap(), b"abc");
    assert_eq!(fs::read(fixture.target("b")).unwrap(), b"existing");
    assert!(!fixture.target("c").exists());
    fixture.assert_no_stage();
}

#[test]
fn refuses_changed_size_or_checksum_before_publication() {
    let fixture = Fixture::new();
    let (source, destination) = fixture.adapters();
    fixture.source("file", b"abc");
    let cancel = AtomicBool::new(false);
    let batch = CopyBatch::new(vec![item(&["file"], "size", 4)], 4).unwrap();
    let report = execute_batch(&source, &destination, &key("a"), &batch, &cancel);
    assert_eq!(
        report.stopped,
        Some(Stopped {
            index: 0,
            failure: CopyFailure::SourceSizeChanged
        })
    );
    let mut mapping = item(&["file"], "digest", 3);
    mapping.expected_sha256 = Some(Sha256Digest::from_bytes([0; 32]));
    let batch = CopyBatch::new(vec![mapping], 3).unwrap();
    let report = execute_batch(&source, &destination, &key("a"), &batch, &cancel);
    assert_eq!(
        report.stopped,
        Some(Stopped {
            index: 0,
            failure: CopyFailure::Transfer(TransferError::BeforeCommit {
                failure: Failure::SourceChecksumMismatch,
                abort_error: None,
            }),
        })
    );
    assert!(report.completed.is_empty());
    assert!(
        fs::read_dir(fixture.0.join("target"))
            .unwrap()
            .next()
            .is_none()
    );
    fixture.assert_no_stage();
}

#[test]
fn cancellation_wrong_scope_and_missing_source_do_not_publish() {
    let fixture = Fixture::new();
    let (source, destination) = fixture.adapters();
    fixture.source("file", b"abc");
    let batch = CopyBatch::new(vec![item(&["file"], "copy", 3)], 3).unwrap();
    let report = execute_batch(
        &source,
        &destination,
        &key("a"),
        &batch,
        &AtomicBool::new(true),
    );
    assert_eq!(
        report.stopped,
        Some(Stopped {
            index: 0,
            failure: CopyFailure::Cancelled
        })
    );
    let report = execute_batch(
        &source,
        &destination,
        &key("b"),
        &batch,
        &AtomicBool::new(false),
    );
    assert_eq!(
        report.stopped,
        Some(Stopped {
            index: 0,
            failure: CopyFailure::Destination(ProviderError::Unauthorized)
        })
    );
    let batch = CopyBatch::new(vec![item(&["missing"], "copy", 0)], 0).unwrap();
    let report = execute_batch(
        &source,
        &destination,
        &key("a"),
        &batch,
        &AtomicBool::new(false),
    );
    assert_eq!(
        report.stopped,
        Some(Stopped {
            index: 0,
            failure: CopyFailure::Source(ProviderError::NotFound)
        })
    );
    assert!(!fixture.target("copy").exists());
    fixture.assert_no_stage();
}

#[test]
fn empty_batch_is_a_noop() {
    let fixture = Fixture::new();
    let (source, destination) = fixture.adapters();
    let batch = CopyBatch::new(vec![], 0).unwrap();
    assert!(batch.is_empty());
    let report = execute_batch(
        &source,
        &destination,
        &key("a"),
        &batch,
        &AtomicBool::new(false),
    );
    assert_eq!(report.stopped, None);
    assert!(report.completed.is_empty());
    assert_eq!(report.completed_bytes, 0);
}

#[test]
fn batch_rejects_unicode_collisions_before_transfer() {
    for (a, b) in [
        ("Straße.txt", "STRASSE.txt"),
        ("résumé.txt", "re\u{301}sume\u{301}.txt"),
        ("Ｆｉｌｅ", "file"),
    ] {
        assert_eq!(
            CopyBatch::new(vec![item(&["a"], a, 1), item(&["b"], b, 1)], 2).unwrap_err(),
            PlanError::DestinationCollision { index: 1 }
        );
    }
}

#[test]
fn independently_rechecks_published_bytes_and_detects_corruption() {
    let fixture = Fixture::new();
    let (source, destination) = fixture.adapters();
    fixture.source("file", b"abc");
    let batch = CopyBatch::new(vec![item(&["file"], "copy", 3)], 3).unwrap();
    let cancel = AtomicBool::new(false);
    let report = execute_batch(&source, &destination, &key("a"), &batch, &cancel);
    assert_eq!(report.stopped, None);
    let verified = report.completed[0];
    let receipt = *verified.transfer();
    let name = DestinationName::new("copy").unwrap();
    assert_eq!(
        verify_published(&destination, &key("a"), &name, receipt, &cancel),
        Ok(verified)
    );
    for (bytes, failure) in [
        (b"xyz".as_slice(), PublicationError::ChecksumMismatch),
        (b"ab".as_slice(), PublicationError::SizeMismatch),
        (b"abcd".as_slice(), PublicationError::SizeMismatch),
    ] {
        fs::write(fixture.target("copy"), bytes).unwrap();
        assert_eq!(
            verify_published(&destination, &key("a"), &name, receipt, &cancel),
            Err(failure)
        );
        assert_eq!(fs::read(fixture.target("copy")).unwrap(), bytes);
    }
    fs::remove_file(fixture.target("copy")).unwrap();
    assert!(matches!(
        verify_published(&destination, &key("a"), &name, receipt, &cancel),
        Err(PublicationError::Open(_))
    ));
    fs::create_dir(fixture.target("copy")).unwrap();
    assert!(matches!(
        verify_published(&destination, &key("a"), &name, receipt, &cancel),
        Err(PublicationError::Open(_))
    ));
    assert!(fixture.target("copy").is_dir());
    fixture.assert_no_stage();
}

#[test]
fn readback_rejects_wrong_scope_remote_evidence_and_cancellation() {
    let fixture = Fixture::new();
    let (source, destination) = fixture.adapters();
    fixture.source("empty", b"");
    let batch = CopyBatch::new(vec![item(&["empty"], "copy", 0)], 0).unwrap();
    let cancel = AtomicBool::new(false);
    let report = execute_batch(&source, &destination, &key("a"), &batch, &cancel);
    assert_eq!(report.stopped, None);
    let receipt = *report.completed[0].transfer();
    let name = DestinationName::new("copy").unwrap();
    assert_eq!(
        verify_published(&destination, &key("wrong"), &name, receipt, &cancel),
        Err(PublicationError::Open(ProviderError::Unauthorized))
    );
    let mut remote = receipt;
    remote.evidence = CommitEvidence::RemoteConfirmed;
    assert_eq!(
        verify_published(&destination, &key("a"), &name, remote, &cancel),
        Err(PublicationError::UnsupportedEvidence)
    );
    cancel.store(true, Ordering::Release);
    assert_eq!(
        verify_published(&destination, &key("a"), &name, receipt, &cancel),
        Err(PublicationError::Cancelled)
    );
    assert!(fixture.target("copy").is_file());
    assert_eq!(fs::metadata(fixture.target("copy")).unwrap().len(), 0);
}

#[cfg(unix)]
#[test]
fn readback_uses_pinned_destination_and_refuses_link_substitution() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let (source, destination) = fixture.adapters();
    fixture.source("file", b"abc");
    let batch = CopyBatch::new(vec![item(&["file"], "copy", 3)], 3).unwrap();
    let cancel = AtomicBool::new(false);
    let report = execute_batch(&source, &destination, &key("a"), &batch, &cancel);
    assert_eq!(report.stopped, None);
    let receipt = *report.completed[0].transfer();
    let name = DestinationName::new("copy").unwrap();
    let moved = fixture.0.join("moved");
    fs::rename(fixture.0.join("target"), &moved).unwrap();
    fs::create_dir(fixture.0.join("target")).unwrap();
    fs::write(fixture.target("copy"), b"xyz").unwrap();
    assert_eq!(
        verify_published(&destination, &key("a"), &name, receipt, &cancel),
        Ok(report.completed[0])
    );
    fs::remove_file(moved.join("copy")).unwrap();
    symlink(fixture.target("copy"), moved.join("copy")).unwrap();
    assert!(matches!(
        verify_published(&destination, &key("a"), &name, receipt, &cancel),
        Err(PublicationError::Open(_))
    ));
    assert_eq!(fs::read(fixture.target("copy")).unwrap(), b"xyz");
    assert!(moved.join("copy").is_symlink());
}

#[test]
fn journal_records_actual_published_readback_receipt() {
    use std::num::NonZeroUsize;
    use storirelay_core::journal::{CheckpointState, Journal};
    use storirelay_core::local_discovery::LocalDiscovery;
    use storirelay_core::manifest::{ManifestLimits, build_manifest};
    let fixture = Fixture::new();
    let (source, destination) = fixture.adapters();
    fixture.source("file", b"abc");
    let discovery = LocalDiscovery::snapshot(
        &fixture.0.join("source"),
        key("source").provider,
        NonZeroUsize::new(5).unwrap(),
    )
    .unwrap();
    let manifest = build_manifest(
        &discovery,
        discovery.root(),
        ManifestLimits {
            entries: 5,
            pages: 5,
            page_size: NonZeroUsize::new(5).unwrap(),
            bytes: 3,
        },
    )
    .unwrap();
    let path = fixture.0.join("job.sqlite");
    let mut journal =
        Journal::create(&path, &manifest, &DestinationName::new("target").unwrap()).unwrap();
    journal.begin_root().unwrap();
    journal.record_root().unwrap();
    journal.begin(0).unwrap();
    let batch = CopyBatch::new(vec![item(&["file"], "file", 3)], 3).unwrap();
    let report = execute_batch(
        &source,
        &destination,
        &key("a"),
        &batch,
        &AtomicBool::new(false),
    );
    assert_eq!(report.stopped, None);
    journal.record_verified(0, &report.completed[0]).unwrap();
    drop(journal);
    let rows = Journal::open(&path).unwrap().checkpoints().unwrap();
    assert_eq!(rows[0].state, CheckpointState::LocalVerified);
    assert_eq!(
        rows[0].checksum,
        Some(report.completed[0].transfer().sha256)
    );
    assert_eq!(fs::read(fixture.target("file")).unwrap(), b"abc");
}
