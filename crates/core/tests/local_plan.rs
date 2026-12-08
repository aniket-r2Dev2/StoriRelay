use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use storirelay_core::planner::{PlanError, plan_local};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        loop {
            let path = std::env::temp_dir().join(format!(
                "storirelay-test-{}-{}",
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

    fn roots(&self) -> (PathBuf, PathBuf) {
        let source = self.0.join("source");
        let destination = self.0.join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        (source, destination)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn counts_without_writing() {
    let fixture = Fixture::new();
    let (source, destination) = fixture.roots();
    fs::create_dir(source.join("empty")).unwrap();
    fs::create_dir(source.join("nested")).unwrap();
    fs::write(source.join("nested/file.txt"), b"hello").unwrap();
    fs::write(source.join("root.txt"), b"abc").unwrap();
    let plan = plan_local(&source, &destination).unwrap();
    assert_eq!((plan.files, plan.directories, plan.bytes), (2, 2, 8));
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    assert_eq!(fs::read(source.join("root.txt")).unwrap(), b"abc");
}

#[test]
fn rejects_overlap() {
    let fixture = Fixture::new();
    let (source, _) = fixture.roots();
    let nested = source.join("nested");
    fs::create_dir(&nested).unwrap();
    for (a, b) in [(&source, &nested), (&nested, &source), (&source, &source)] {
        assert_eq!(plan_local(a, b), Err(PlanError::OverlappingRoots));
    }
}

#[test]
fn rejects_destination_conflict() {
    let fixture = Fixture::new();
    let (source, destination) = fixture.roots();
    fs::write(source.join("File.txt"), b"source").unwrap();
    fs::write(destination.join("file.txt"), b"destination").unwrap();
    assert_eq!(
        plan_local(&source, &destination),
        Err(PlanError::DestinationConflict)
    );
    assert_eq!(
        fs::read(destination.join("file.txt")).unwrap(),
        b"destination"
    );
}

#[cfg(unix)]
#[test]
fn rejects_symlink() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let (source, destination) = fixture.roots();
    symlink(&destination, source.join("escape")).unwrap();
    assert_eq!(
        plan_local(&source, &destination),
        Err(PlanError::UnsupportedEntry)
    );
}
