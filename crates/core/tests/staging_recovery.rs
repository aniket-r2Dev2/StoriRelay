#![cfg(any(target_os = "macos", windows))]

use std::fs::{self, File};
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use storirelay_core::directory::DirectoryParent;
use storirelay_core::local_manifest::LocalManifest;
use storirelay_core::manifest::ManifestLimits;
use storirelay_core::private_staging::{PrivateStaging, provision};
use storirelay_core::provider::{OpaqueId, ProviderInstanceId};
use storirelay_core::staging_recovery::{RecoveryError, SessionState, inventory};

static NEXT: AtomicU64 = AtomicU64::new(0);
const LEASE: &str = ".storirelay-lease-v1";
const REMNANT: &str = ".storirelay-123-0000000000000001";

struct Fixture {
    root: PathBuf,
    source: PathBuf,
    target: PathBuf,
    parent: PathBuf,
}

#[cfg(target_os = "macos")]
fn mkdir_private(path: &Path) {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path).unwrap();
}

#[cfg(windows)]
fn mkdir_private(path: &Path) {
    drop(
        storirelay_windows_fs::create_private_directory(
            &open_directory(path.parent().unwrap()),
            path.file_name().unwrap().to_str().unwrap(),
        )
        .unwrap(),
    );
}

#[cfg(target_os = "macos")]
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

fn parent(path: &Path) -> DirectoryParent {
    DirectoryParent::from_directory(open_directory(path)).unwrap()
}

fn remnant(path: &Path, name: &str, data: &[u8]) {
    #[cfg(target_os = "macos")]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path.join(name))
            .unwrap()
    };
    #[cfg(windows)]
    let mut file = storirelay_windows_fs::create_stage(&open_directory(path), name).unwrap();
    file.write_all(data).unwrap();
    file.sync_all().unwrap();
}

impl Fixture {
    fn new() -> Self {
        loop {
            let root = std::env::temp_dir().join(format!(
                "storirelay-recovery-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&root) {
                Ok(()) => {
                    let source = root.join("source");
                    let target = root.join("target");
                    let parent = root.join("private");
                    mkdir_private(&source);
                    mkdir_private(&target);
                    mkdir_private(&parent);
                    return Self {
                        root,
                        source,
                        target,
                        parent,
                    };
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("fixture: {e}"),
            }
        }
    }

    fn session(&self) -> PrivateStaging {
        let manifest = LocalManifest::snapshot(
            &self.source,
            ProviderInstanceId(OpaqueId::new("source").unwrap()),
            NonZeroUsize::new(10).unwrap(),
            ManifestLimits {
                entries: 10,
                pages: 10,
                page_size: NonZeroUsize::new(10).unwrap(),
                bytes: 1000,
            },
        )
        .unwrap();
        provision(
            &parent(&self.parent),
            &self.parent,
            &manifest,
            &parent(&self.target),
            &self.target,
        )
        .unwrap()
    }

    fn scan(
        &self,
        max: usize,
    ) -> Result<storirelay_core::staging_recovery::RecoveryReport, RecoveryError> {
        inventory(&parent(&self.parent), &self.parent, max)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn active_lease_is_busy_then_unlocked_session_is_only_candidate() {
    let fixture = Fixture::new();
    let session = fixture.session();
    let path = session.path().to_owned();
    remnant(&path, REMNANT, b"partial");
    let report = fixture.scan(20).unwrap();
    assert_eq!(report.sessions.len(), 1);
    assert_eq!(report.sessions[0].state, SessionState::Busy);
    assert_eq!(report.sessions[0].private_files, 0);
    drop(session);
    let report = fixture.scan(20).unwrap();
    assert_eq!(report.sessions[0].state, SessionState::Candidate);
    assert_eq!(report.sessions[0].private_files, 1);
    assert_eq!(report.sessions[0].private_bytes, 7);
    assert_eq!(report.sessions[0].unclassified_entries, 0);
    assert_eq!(fs::read(path.join(REMNANT)).unwrap(), b"partial");
    assert_eq!(fs::metadata(path.join(LEASE)).unwrap().len(), 0);
    assert!(!fixture.target.join(REMNANT).exists());
}

#[test]
fn legacy_missing_marker_and_unknown_contents_remain_unclassified() {
    let fixture = Fixture::new();
    let legacy = fixture
        .parent
        .join(".storirelay-session-123-0000000000000001");
    mkdir_private(&legacy);
    remnant(&legacy, REMNANT, b"old");
    fs::write(fixture.parent.join("unrelated"), b"keep").unwrap();
    let session = fixture.session();
    let path = session.path().to_owned();
    drop(session);
    fs::write(path.join("unknown"), b"keep").unwrap();
    let report = fixture.scan(20).unwrap();
    assert_eq!(report.unrelated_entries, 1);
    assert_eq!(report.sessions.len(), 2);
    assert!(
        report
            .sessions
            .iter()
            .all(|s| s.state == SessionState::Unclassified)
    );
    assert_eq!(
        report
            .sessions
            .iter()
            .map(|s| s.unclassified_entries)
            .sum::<usize>(),
        1
    );
    assert_eq!(fs::read(legacy.join(REMNANT)).unwrap(), b"old");
    assert_eq!(fs::read(path.join("unknown")).unwrap(), b"keep");
}

#[test]
fn invalid_marker_and_nonregular_stage_are_never_candidates() {
    let fixture = Fixture::new();
    let bad = fixture
        .parent
        .join(".storirelay-session-123-0000000000000002");
    mkdir_private(&bad);
    remnant(&bad, LEASE, b"not a valid marker");
    let session = fixture.session();
    let path = session.path().to_owned();
    drop(session);
    mkdir_private(&path.join(REMNANT));
    let report = fixture.scan(20).unwrap();
    assert_eq!(report.sessions.len(), 2);
    assert!(
        report
            .sessions
            .iter()
            .all(|s| s.state == SessionState::Unclassified)
    );
    assert!(path.join(REMNANT).is_dir());
    assert_eq!(fs::read(bad.join(LEASE)).unwrap(), b"not a valid marker");
}

#[test]
fn entry_budget_bounds_parent_and_session_inventory() {
    let fixture = Fixture::new();
    let session = fixture.session();
    let path = session.path().to_owned();
    drop(session);
    remnant(&path, REMNANT, b"data");
    assert_eq!(fixture.scan(0), Err(RecoveryError::InvalidLimit));
    assert_eq!(fixture.scan(2), Err(RecoveryError::LimitExceeded));
    assert_eq!(fixture.scan(3).unwrap().sessions[0].private_bytes, 4);
    fs::write(fixture.parent.join("unrelated"), b"keep").unwrap();
    assert_eq!(fixture.scan(3), Err(RecoveryError::LimitExceeded));
    assert_eq!(fixture.scan(4).unwrap().unrelated_entries, 1);
    assert_eq!(fs::read(path.join(REMNANT)).unwrap(), b"data");
}

#[test]
fn wrong_parent_witness_and_nonprivate_parent_fail_closed() {
    let fixture = Fixture::new();
    assert!(matches!(
        inventory(&parent(&fixture.parent), &fixture.target, 20),
        Err(RecoveryError::Root(_))
    ));
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fixture.parent, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    assert!(
        std::process::Command::new("icacls.exe")
            .arg(&fixture.parent)
            .args(["/grant", "*S-1-1-0:(RX)"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fixture.scan(20), Err(RecoveryError::Unauthorized));
}

#[cfg(target_os = "macos")]
#[test]
fn link_substitution_and_hardlinked_remnant_are_unclassified() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let session = fixture.session();
    let path = session.path().to_owned();
    drop(session);
    let outside = fixture.source.join("data");
    remnant(&fixture.source, "data", b"keep");
    symlink(&outside, path.join(REMNANT)).unwrap();
    assert_eq!(
        fixture.scan(20).unwrap().sessions[0].state,
        SessionState::Unclassified
    );
    fs::remove_file(path.join(REMNANT)).unwrap();
    fs::hard_link(&outside, path.join(REMNANT)).unwrap();
    assert_eq!(
        fixture.scan(20).unwrap().sessions[0].state,
        SessionState::Unclassified
    );
    assert_eq!(fs::read(outside).unwrap(), b"keep");
}

#[cfg(windows)]
#[test]
fn junction_session_is_never_traversed() {
    let fixture = Fixture::new();
    let link = fixture
        .parent
        .join(".storirelay-session-123-0000000000000003");
    assert!(
        std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&fixture.source)
            .output()
            .unwrap()
            .status
            .success()
    );
    remnant(&fixture.source, LEASE, b"");
    assert_eq!(
        fixture.scan(20).unwrap().sessions[0].state,
        SessionState::Unclassified
    );
    assert!(fixture.source.join(LEASE).is_file());
    fs::remove_dir(link).unwrap();
}
