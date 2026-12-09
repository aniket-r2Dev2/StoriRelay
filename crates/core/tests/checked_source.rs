#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(target_os = "linux")]
use storirelay_core::confined_linux::ConfinedRoot;
#[cfg(target_os = "macos")]
use storirelay_core::confined_macos::ConfinedRoot;
#[cfg(windows)]
use storirelay_core::confined_windows::ConfinedRoot;
use storirelay_core::relative_path::RelativeFilePath;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        loop {
            let path = std::env::temp_dir().join(format!(
                "storirelay-checked-{}-{}",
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

    fn root(&self) -> ConfinedRoot {
        ConfinedRoot::from_directory(open_directory(&self.0)).unwrap()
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
    // BACKUP_SEMANTICS, OPEN_REPARSE_POINT. Keep the root handle read-only.
    fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x02000000 | 0x00200000)
        .open(path)
        .unwrap()
}

fn relative(parts: &[&str]) -> RelativeFilePath {
    RelativeFilePath::new(parts).unwrap()
}

#[test]
fn checked_read_returns_exact_size_and_bytes() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.0.join("nested")).unwrap();
    fs::write(fixture.0.join("nested").join("file"), b"abc").unwrap();
    let root = fixture.root();
    let mut input = root.open_checked(&relative(&["nested", "file"])).unwrap();
    assert_eq!(input.expected_bytes(), 3);
    let mut data = Vec::new();
    input.read_to_end(&mut data).unwrap();
    assert_eq!(data, b"abc");
}

#[test]
fn rejects_nonregular_files_and_hardlinks() {
    let fixture = Fixture::new();
    let outside = Fixture::new();
    fs::write(outside.0.join("file"), b"secret").unwrap();
    fs::hard_link(outside.0.join("file"), fixture.0.join("alias")).unwrap();
    fs::create_dir(fixture.0.join("directory")).unwrap();
    let root = fixture.root();
    for name in ["alias", "directory", "missing"] {
        assert!(root.open_checked(&relative(&[name])).is_err());
    }
    assert!(ConfinedRoot::from_directory(File::open(outside.0.join("file")).unwrap()).is_err());
}

#[test]
fn checks_empty_files_and_repeated_eof() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("empty"), []).unwrap();
    let root = fixture.root();
    let mut input = root.open_checked(&relative(&["empty"])).unwrap();
    assert_eq!(input.expected_bytes(), 0);
    let mut data = [0; 1];
    assert_eq!(input.read(&mut data).unwrap(), 0);
    assert_eq!(input.read(&mut data).unwrap(), 0);
}

#[cfg(unix)]
#[test]
fn detects_size_changes_and_fails_closed_after_error() {
    let fixture = Fixture::new();
    let file = fixture.0.join("file");
    fs::write(&file, b"original").unwrap();
    let root = fixture.root();
    let mut input = root.open_checked(&relative(&["file"])).unwrap();
    let mut data = [0; 3];
    input.read_exact(&mut data).unwrap();
    fs::write(&file, b"longer replacement").unwrap();
    assert!(input.read(&mut data).is_err());
    assert_eq!(data, [0; 3]);
    assert!(input.read(&mut data).is_err());
}

#[cfg(unix)]
#[test]
fn detects_new_hardlink_after_open() {
    let fixture = Fixture::new();
    let file = fixture.0.join("file");
    fs::write(&file, b"abc").unwrap();
    let root = fixture.root();
    let mut input = root.open_checked(&relative(&["file"])).unwrap();
    fs::hard_link(&file, fixture.0.join("alias")).unwrap();
    assert!(input.read(&mut [0; 1]).is_err());
}

#[cfg(windows)]
#[test]
fn windows_denies_competing_write_and_delete_while_open() {
    let fixture = Fixture::new();
    let file = fixture.0.join("file");
    fs::write(&file, b"abc").unwrap();
    let root = fixture.root();
    let mut input = root.open_checked(&relative(&["file"])).unwrap();
    assert!(fs::OpenOptions::new().write(true).open(&file).is_err());
    assert!(fs::rename(&file, fixture.0.join("renamed")).is_err());
    let mut data = Vec::new();
    input.read_to_end(&mut data).unwrap();
    assert_eq!(data, b"abc");
    drop(input);
    fs::write(&file, b"new").unwrap();
}

#[cfg(windows)]
#[test]
fn windows_rejects_junction_to_outside_root() {
    let fixture = Fixture::new();
    let outside = Fixture::new();
    fs::write(outside.0.join("secret"), b"secret").unwrap();
    let junction = fixture.0.join("junction");
    let result = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&outside.0)
        .output()
        .unwrap();
    assert!(result.status.success(), "junction fixture creation failed");
    let root = fixture.root();
    assert!(
        root.open_checked(&relative(&["junction", "secret"]))
            .is_err()
    );
    drop(root);
    fs::remove_dir(&junction).unwrap();
    assert_eq!(fs::read(outside.0.join("secret")).unwrap(), b"secret");
}

#[cfg(target_os = "macos")]
#[test]
fn macos_rejects_symlinks_in_all_components() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let outside = Fixture::new();
    fs::write(outside.0.join("secret"), b"outside").unwrap();
    fs::write(fixture.0.join("file"), b"inside").unwrap();
    symlink(&outside.0, fixture.0.join("link")).unwrap();
    symlink("file", fixture.0.join("internal")).unwrap();
    symlink(outside.0.join("secret"), fixture.0.join("external")).unwrap();
    let root = fixture.root();
    for parts in [vec!["link", "secret"], vec!["internal"], vec!["external"]] {
        assert!(root.open_checked(&relative(&parts)).is_err());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_root_handle_is_not_redirected_by_path_replacement() {
    let fixture = Fixture::new();
    let original = fixture.0.join("root");
    let moved = fixture.0.join("moved");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("file"), b"original").unwrap();
    let root = ConfinedRoot::from_directory(File::open(&original).unwrap()).unwrap();
    fs::rename(&original, &moved).unwrap();
    fs::create_dir(&original).unwrap();
    fs::write(original.join("file"), b"replacement").unwrap();
    let mut input = root.open_checked(&relative(&["file"])).unwrap();
    let mut data = Vec::new();
    input.read_to_end(&mut data).unwrap();
    assert_eq!(data, b"original");
}

#[cfg(target_os = "macos")]
#[test]
fn macos_rejects_observed_special_files() {
    use std::os::unix::net::UnixListener;
    let fixture = Fixture::new();
    let _socket = UnixListener::bind(fixture.0.join("socket")).unwrap();
    let root = fixture.root();
    assert!(root.open_checked(&relative(&["socket"])).is_err());
}
