#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::fs::{self, File};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use storirelay_core::directory::{DirectoryError, DirectoryParent};
use storirelay_core::local_copy::{CopyFailure, LocalSource};
use storirelay_core::local_discovery::LocalDiscovery;
use storirelay_core::manifest::{Manifest, ManifestLimits, build_manifest};
use storirelay_core::provider::{OpaqueId, ProviderInstanceId};
use storirelay_core::provider_io::{CommitEvidence, DestinationName};
use storirelay_core::recursive_copy::{
    Completion, TreeFailure, TreeReport, TreeStartError, TreeTarget, execute_tree,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    source: PathBuf,
    target: PathBuf,
    #[cfg(any(target_os = "macos", windows))]
    staging: PathBuf,
}

fn mkdir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(windows)]
    {
        fs::create_dir(path)
    }
}

impl Fixture {
    fn new() -> Self {
        loop {
            let root = std::env::temp_dir().join(format!(
                "storirelay-recursive-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match mkdir(&root) {
                Ok(()) => {
                    let source = root.join("source");
                    let target = root.join("target");
                    mkdir(&source).unwrap();
                    mkdir(&target).unwrap();
                    #[cfg(any(target_os = "macos", windows))]
                    let staging = {
                        let path = root.join("private");
                        mkdir(&path).unwrap();
                        path
                    };
                    return Self {
                        root,
                        source,
                        target,
                        #[cfg(any(target_os = "macos", windows))]
                        staging,
                    };
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("fixture: {e}"),
            }
        }
    }

    fn manifest(&self) -> Manifest {
        let discovery = LocalDiscovery::snapshot(
            &self.source,
            namespace("source"),
            NonZeroUsize::new(100).unwrap(),
        )
        .unwrap();
        build_manifest(
            &discovery,
            discovery.root(),
            ManifestLimits {
                entries: 100,
                pages: 200,
                page_size: NonZeroUsize::new(2).unwrap(),
                bytes: 1_000_000,
            },
        )
        .unwrap()
    }

    fn execute(&self, manifest: &Manifest, cancel: bool) -> Result<TreeReport, TreeStartError> {
        let source = LocalSource::from_directory(open_directory(&self.source)).unwrap();
        let parent = DirectoryParent::from_directory(open_directory(&self.target)).unwrap();
        #[cfg(any(target_os = "macos", windows))]
        let staging = open_directory(&self.staging);
        let target = TreeTarget {
            parent: &parent,
            instance: namespace("destination"),
            #[cfg(any(target_os = "macos", windows))]
            staging: &staging,
        };
        execute_tree(
            &source,
            &target,
            &DestinationName::new("copy").unwrap(),
            manifest,
            &AtomicBool::new(cancel),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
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

fn namespace(name: &str) -> ProviderInstanceId {
    ProviderInstanceId(OpaqueId::new(name).unwrap())
}

#[test]
fn copies_nested_siblings_empty_directories_and_files() {
    let fixture = Fixture::new();
    for path in ["a", "a/deep", "a/deep/empty", "b", "b/empty"] {
        mkdir(&fixture.source.join(path)).unwrap();
    }
    let bytes = vec![37; 150_001];
    fs::write(fixture.source.join("a/deep/file"), &bytes).unwrap();
    fs::write(fixture.source.join("b/file"), b"other").unwrap();
    fs::write(fixture.source.join("zero"), []).unwrap();
    let manifest = fixture.manifest();
    let report = fixture.execute(&manifest, false).unwrap();
    assert_eq!(report.stopped, None);
    assert_eq!(report.completed.len(), manifest.entries().len());
    assert_eq!(report.completed_bytes, manifest.total_bytes());
    assert_eq!(
        report
            .completed
            .iter()
            .filter(|c| matches!(c, Completion::Directory))
            .count(),
        5
    );
    assert_eq!(
        report
            .completed
            .iter()
            .filter(|c| matches!(c, Completion::File(r) if r.evidence == CommitEvidence::LocalOnly))
            .count(),
        3
    );
    let copy = fixture.target.join("copy");
    assert_eq!(fs::read(copy.join("a/deep/file")).unwrap(), bytes);
    assert_eq!(fs::read(copy.join("b/file")).unwrap(), b"other");
    assert_eq!(fs::metadata(copy.join("zero")).unwrap().len(), 0);
    assert!(copy.join("a/deep/empty").is_dir());
    assert!(copy.join("b/empty").is_dir());
    assert_eq!(fs::read(fixture.source.join("a/deep/file")).unwrap(), bytes);
    #[cfg(any(target_os = "macos", windows))]
    assert!(fs::read_dir(&fixture.staging).unwrap().next().is_none());
}

#[test]
fn refuses_existing_tree_without_reusing_or_overwriting() {
    let fixture = Fixture::new();
    fs::write(fixture.source.join("file"), b"new").unwrap();
    let copy = fixture.target.join("copy");
    mkdir(&copy).unwrap();
    fs::write(copy.join("file"), b"existing").unwrap();
    let manifest = fixture.manifest();
    assert!(matches!(
        fixture.execute(&manifest, false),
        Err(TreeStartError::Target(TreeFailure::Directory(_)))
    ));
    assert_eq!(fs::read(copy.join("file")).unwrap(), b"existing");
    assert_eq!(fs::read_dir(copy).unwrap().count(), 1);
}

#[test]
fn stale_size_fails_before_any_destination_mutation() {
    let fixture = Fixture::new();
    fs::write(fixture.source.join("a"), b"valid").unwrap();
    fs::write(fixture.source.join("z"), b"old").unwrap();
    let manifest = fixture.manifest();
    fs::write(fixture.source.join("z"), b"changed").unwrap();
    assert_eq!(
        fixture.execute(&manifest, false),
        Err(TreeStartError::Preflight {
            index: 1,
            failure: TreeFailure::Copy(CopyFailure::SourceSizeChanged),
        })
    );
    assert!(fs::read_dir(&fixture.target).unwrap().next().is_none());
}

#[test]
fn missing_source_fails_before_any_destination_mutation() {
    let fixture = Fixture::new();
    fs::write(fixture.source.join("file"), b"data").unwrap();
    let manifest = fixture.manifest();
    fs::remove_file(fixture.source.join("file")).unwrap();
    assert!(matches!(
        fixture.execute(&manifest, false),
        Err(TreeStartError::Preflight {
            index: 0,
            failure: TreeFailure::Copy(CopyFailure::Source(_)),
        })
    ));
    assert!(fs::read_dir(&fixture.target).unwrap().next().is_none());
}

#[test]
fn cancellation_before_start_creates_nothing_even_for_empty_manifest() {
    let fixture = Fixture::new();
    let manifest = fixture.manifest();
    assert_eq!(
        fixture.execute(&manifest, true),
        Err(TreeStartError::Target(TreeFailure::Cancelled))
    );
    fs::write(fixture.source.join("file"), b"data").unwrap();
    let manifest = fixture.manifest();
    assert_eq!(
        fixture.execute(&manifest, true),
        Err(TreeStartError::Preflight {
            index: 0,
            failure: TreeFailure::Cancelled,
        })
    );
    assert!(fs::read_dir(&fixture.target).unwrap().next().is_none());
}

#[test]
fn empty_manifest_creates_one_empty_root_and_repeat_conflicts() {
    let fixture = Fixture::new();
    let manifest = fixture.manifest();
    let report = fixture.execute(&manifest, false).unwrap();
    assert_eq!(report.stopped, None);
    assert!(report.completed.is_empty());
    assert_eq!(report.completed_bytes, 0);
    assert!(
        fs::read_dir(fixture.target.join("copy"))
            .unwrap()
            .next()
            .is_none()
    );
    assert!(matches!(
        fixture.execute(&manifest, false),
        Err(TreeStartError::Target(TreeFailure::Directory(
            DirectoryError::Conflict | DirectoryError::OutcomeUncertain(_)
        )))
    ));
}
