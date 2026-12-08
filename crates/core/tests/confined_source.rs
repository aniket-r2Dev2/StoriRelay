use storirelay_core::provider_io::ProviderError;
use storirelay_core::relative_path::RelativeFilePath;

#[test]
fn rejects_paths_that_are_not_portable_relative_components() {
    for parts in [
        vec![],
        vec![""],
        vec!["..", "outside"],
        vec!["."],
        vec!["/absolute"],
        vec!["C:drive"],
        vec!["a/b"],
        vec!["a\\b"],
        vec!["NUL"],
        vec!["bad."],
    ] {
        assert_eq!(
            RelativeFilePath::new(&parts),
            Err(ProviderError::InvalidRequest)
        );
    }
    let long = "a".repeat(256);
    assert!(RelativeFilePath::new(&[&long]).is_err());
    assert!(RelativeFilePath::new(&vec!["a"; 129]).is_err());
    let segment = "a".repeat(255);
    assert!(RelativeFilePath::new(&vec![segment.as_str(); 17]).is_err());
}

#[test]
fn preserves_portable_components_without_logging_names() {
    let path = RelativeFilePath::new(&["private", "résumé.pdf"]).unwrap();
    assert_eq!(
        path.as_path(),
        std::path::Path::new("private").join("résumé.pdf")
    );
    assert_eq!(format!("{path:?}"), "RelativeFilePath([redacted])");
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::fs::{self, File};
    use std::io::{Read, Write};
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use storirelay_core::confined_linux::ConfinedRoot;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            loop {
                let path = std::env::temp_dir().join(format!(
                    "storirelay-confined-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("fixture creation failed: {e}"),
                }
            }
        }

        fn root(&self) -> ConfinedRoot {
            ConfinedRoot::from_directory(File::open(&self.0).unwrap()).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn path(parts: &[&str]) -> RelativeFilePath {
        RelativeFilePath::new(parts).unwrap()
    }

    #[test]
    fn opens_nested_regular_files_read_only() {
        let fixture = Fixture::new();
        fs::create_dir(fixture.0.join("nested")).unwrap();
        let name = fixture.0.join("nested").join("file");
        fs::write(&name, b"original").unwrap();
        let root = fixture.root();
        let mut reader = root.open_read(&path(&["nested", "file"])).unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"original");
        assert!(reader.write_all(b"modified").is_err());
        assert_eq!(fs::read(name).unwrap(), b"original");
    }

    #[test]
    fn rejects_final_and_intermediate_symlinks_even_within_root() {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        fs::write(outside.0.join("secret"), b"outside").unwrap();
        fs::write(fixture.0.join("real"), b"inside").unwrap();
        symlink(outside.0.join("secret"), fixture.0.join("link")).unwrap();
        symlink(&outside.0, fixture.0.join("directory")).unwrap();
        symlink("real", fixture.0.join("internal")).unwrap();
        let root = fixture.root();
        for parts in [vec!["link"], vec!["directory", "secret"], vec!["internal"]] {
            assert_eq!(
                root.open_read(&path(&parts)).unwrap_err(),
                ProviderError::Unauthorized
            );
        }
    }

    #[test]
    fn root_and_open_file_handles_survive_path_replacement() {
        let fixture = Fixture::new();
        let original = fixture.0.join("root");
        let moved = fixture.0.join("moved");
        fs::create_dir(&original).unwrap();
        fs::write(original.join("file"), b"original").unwrap();
        let root = ConfinedRoot::from_directory(File::open(&original).unwrap()).unwrap();
        fs::rename(&original, &moved).unwrap();
        fs::create_dir(&original).unwrap();
        fs::write(original.join("file"), b"replacement").unwrap();
        let mut reader = root.open_read(&path(&["file"])).unwrap();
        fs::rename(moved.join("file"), moved.join("old")).unwrap();
        fs::write(moved.join("file"), b"new").unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"original");
    }

    #[test]
    fn rejects_hardlinks_directories_sockets_and_invalid_root_handles() {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        let secret = outside.0.join("secret");
        fs::write(&secret, b"outside").unwrap();
        fs::hard_link(&secret, fixture.0.join("hardlink")).unwrap();
        fs::create_dir(fixture.0.join("directory")).unwrap();
        let _socket = UnixListener::bind(fixture.0.join("socket")).unwrap();
        let root = fixture.root();
        for name in ["hardlink", "directory", "socket"] {
            assert_eq!(
                root.open_read(&path(&[name])).unwrap_err(),
                ProviderError::Unsupported
            );
        }
        assert!(matches!(
            ConfinedRoot::from_directory(File::open(secret).unwrap()),
            Err(ProviderError::InvalidRequest)
        ));
        assert_eq!(
            root.open_read(&path(&["missing"])).unwrap_err(),
            ProviderError::NotFound
        );
    }

    #[test]
    fn rejects_symlink_swapped_in_after_discovery() {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        let folder = fixture.0.join("folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("file"), b"original").unwrap();
        fs::write(outside.0.join("file"), b"outside").unwrap();
        let root = fixture.root();
        fs::rename(&folder, fixture.0.join("old")).unwrap();
        symlink(&outside.0, &folder).unwrap();
        assert_eq!(
            root.open_read(&path(&["folder", "file"])).unwrap_err(),
            ProviderError::Unauthorized
        );
    }
}
