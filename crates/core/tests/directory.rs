#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use storirelay_core::directory::{DirectoryError, DirectoryParent};
use storirelay_core::provider_io::DestinationName;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        loop {
            let path = std::env::temp_dir().join(format!(
                "storirelay-directory-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            #[cfg(unix)]
            let result = {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&path)
            };
            #[cfg(windows)]
            let result = fs::create_dir(&path);
            match result {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("fixture: {e}"),
            }
        }
    }

    fn parent(&self) -> DirectoryParent {
        DirectoryParent::from_directory(open_directory(&self.0)).unwrap()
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

fn name(value: &str) -> DestinationName {
    DestinationName::new(value).unwrap()
}

#[test]
fn creates_nested_and_empty_directories_through_handles() {
    let fixture = Fixture::new();
    let root = fixture.parent();
    let nested = root.create_child(&name("nested")).unwrap();
    let empty = nested.create_child(&name("empty")).unwrap();
    let duplicate = empty.try_clone_handle().unwrap();
    assert!(duplicate.metadata().unwrap().is_dir());
    assert!(fixture.0.join("nested").join("empty").is_dir());
    assert_eq!(
        fs::read_dir(fixture.0.join("nested/empty"))
            .unwrap()
            .count(),
        0
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(fixture.0.join("nested"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}

#[test]
fn refuses_existing_files_and_directories_without_reusing_them() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("file"), b"keep").unwrap();
    fs::create_dir(fixture.0.join("folder")).unwrap();
    let root = fixture.parent();
    assert!(root.create_child(&name("file")).is_err());
    assert!(root.create_child(&name("folder")).is_err());
    assert_eq!(fs::read(fixture.0.join("file")).unwrap(), b"keep");
    assert!(fixture.0.join("folder").is_dir());
    assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 2);
}

#[test]
fn rejects_unsafe_names_and_regular_file_parent() {
    let fixture = Fixture::new();
    let root = fixture.parent();
    for value in ["ＣＯＮ.txt", "FILE~1", &"a".repeat(256)] {
        assert!(matches!(
            root.create_child(&name(value)),
            Err(DirectoryError::InvalidName)
        ));
    }
    for value in ["..", ".", "a/b", "a\\b", "NUL"] {
        assert!(DestinationName::new(value).is_err());
    }
    assert!(fs::read_dir(&fixture.0).unwrap().next().is_none());
    let file = fixture.0.join("file");
    fs::write(&file, b"data").unwrap();
    assert!(matches!(
        DirectoryParent::from_directory(File::open(file).unwrap()),
        Err(DirectoryError::InvalidParent)
    ));
}

#[test]
fn concurrent_same_name_creates_have_one_winner() {
    let fixture = Fixture::new();
    let root = Arc::new(fixture.parent());
    let barrier = Arc::new(Barrier::new(2));
    let mut workers = Vec::new();
    for _ in 0..2 {
        let root = Arc::clone(&root);
        let barrier = Arc::clone(&barrier);
        workers.push(std::thread::spawn(move || {
            barrier.wait();
            root.create_child(&name("race")).map(|_| ())
        }));
    }
    let results: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(results.iter().filter(|r| r.is_err()).count(), 1);
    assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn rejects_symlink_conflict_and_writable_parent() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = Fixture::new();
    let outside = Fixture::new();
    symlink(&outside.0, fixture.0.join("alias")).unwrap();
    let root = fixture.parent();
    assert!(matches!(
        root.create_child(&name("alias")),
        Err(DirectoryError::Conflict)
    ));
    assert!(fixture.0.join("alias").is_symlink());
    assert!(fs::read_dir(&outside.0).unwrap().next().is_none());
    fs::set_permissions(&fixture.0, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(matches!(
        root.create_child(&name("bad")),
        Err(DirectoryError::InvalidParent)
    ));
    assert!(!fixture.0.join("bad").exists());
}

#[cfg(unix)]
#[test]
fn pinned_parent_is_not_redirected_by_path_replacement() {
    use std::os::unix::fs::DirBuilderExt;
    let fixture = Fixture::new();
    let original = fixture.0.join("parent");
    let moved = fixture.0.join("moved");
    fs::DirBuilder::new().mode(0o700).create(&original).unwrap();
    let root = DirectoryParent::from_directory(open_directory(&original)).unwrap();
    fs::rename(&original, &moved).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&original).unwrap();
    root.create_child(&name("child")).unwrap();
    assert!(moved.join("child").is_dir());
    assert!(!original.join("child").exists());
}

#[cfg(windows)]
#[test]
fn refuses_junctions_as_parent_and_existing_children() {
    let fixture = Fixture::new();
    let outside = Fixture::new();
    let junction = fixture.0.join("junction");
    let result = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&outside.0)
        .output()
        .unwrap();
    assert!(result.status.success(), "junction fixture creation failed");
    assert!(matches!(
        DirectoryParent::from_directory(open_directory(&junction)),
        Err(DirectoryError::InvalidParent)
    ));
    let root = fixture.parent();
    assert!(root.create_child(&name("junction")).is_err());
    assert!(fs::read_dir(&outside.0).unwrap().next().is_none());
    drop(root);
    fs::remove_dir(junction).unwrap();
}

#[cfg(windows)]
#[test]
fn created_directory_handle_denies_rename_while_live() {
    let fixture = Fixture::new();
    let root = fixture.parent();
    let child = root.create_child(&name("child")).unwrap();
    let original = fixture.0.join("child");
    let moved = fixture.0.join("moved");
    assert!(fs::rename(&original, &moved).is_err());
    child.create_child(&name("nested")).unwrap();
    assert!(original.join("nested").is_dir());
    drop(child);
    fs::rename(original, moved).unwrap();
}
