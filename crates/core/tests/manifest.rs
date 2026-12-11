use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use storirelay_core::local_discovery::LocalDiscovery;
use storirelay_core::manifest::{
    MAX_MANIFEST_ENTRIES, ManifestError, ManifestKind, ManifestLimits, build_manifest,
};
use storirelay_core::provider::{
    Capabilities, ObjectKey, ObjectRevision, OpaqueId, Provider, ProviderInstanceId,
};
use storirelay_core::provider_io::{
    Cursor, Discovery, DisplayName, Entry, EntryKind, ListRequest, Page, ProviderError,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        loop {
            let path = std::env::temp_dir().join(format!(
                "storirelay-manifest-{}-{}",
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
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn id(value: &str) -> OpaqueId {
    OpaqueId::new(value).unwrap()
}

fn namespace() -> ProviderInstanceId {
    ProviderInstanceId(id("private-account"))
}

fn key(value: &str) -> ObjectKey {
    ObjectKey {
        provider: namespace(),
        object: id(value),
    }
}

fn limits() -> ManifestLimits {
    ManifestLimits {
        entries: 100,
        pages: 100,
        page_size: NonZeroUsize::new(1).unwrap(),
        bytes: 1000,
    }
}

#[test]
fn maps_real_nested_and_empty_directories_across_pages_without_writes() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.0.join("empty")).unwrap();
    fs::create_dir(fixture.0.join("nested")).unwrap();
    fs::create_dir(fixture.0.join("nested").join("empty")).unwrap();
    fs::write(fixture.0.join("nested").join("private-file"), b"abc").unwrap();
    fs::write(fixture.0.join("zero"), []).unwrap();
    let adapter =
        LocalDiscovery::snapshot(&fixture.0, namespace(), NonZeroUsize::new(5).unwrap()).unwrap();
    let manifest = build_manifest(&adapter, adapter.root(), limits()).unwrap();
    assert_eq!(manifest.root(), adapter.root());
    assert_eq!(manifest.files(), 2);
    assert_eq!(manifest.directories(), 3);
    assert_eq!(manifest.total_bytes(), 3);
    let expected = [
        (PathBuf::from("empty"), ManifestKind::Directory),
        (PathBuf::from("nested"), ManifestKind::Directory),
        (Path::new("nested").join("empty"), ManifestKind::Directory),
        (
            Path::new("nested").join("private-file"),
            ManifestKind::File { bytes: 3 },
        ),
        (PathBuf::from("zero"), ManifestKind::File { bytes: 0 }),
    ];
    for (entry, (path, kind)) in manifest.entries().iter().zip(expected) {
        assert_eq!(entry.path.as_path(), path);
        assert_eq!(entry.kind, kind);
        assert_eq!(entry.revision.version, None);
    }
    assert_eq!(manifest.entries().len(), 5);
    assert!(!format!("{manifest:?}").contains("private-file"));
    assert!(!format!("{manifest:?}").contains("private-account"));
    assert_eq!(
        fs::read(fixture.0.join("nested/private-file")).unwrap(),
        b"abc"
    );
    assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 3);
}

#[test]
fn empty_root_needs_one_page_and_no_entries() {
    let fixture = Fixture::new();
    let adapter =
        LocalDiscovery::snapshot(&fixture.0, namespace(), NonZeroUsize::new(1).unwrap()).unwrap();
    let manifest = build_manifest(
        &adapter,
        adapter.root(),
        ManifestLimits {
            entries: 0,
            pages: 1,
            bytes: 0,
            ..limits()
        },
    )
    .unwrap();
    assert!(manifest.entries().is_empty());
    assert_eq!(manifest.total_bytes(), 0);
}

fn entry(object: &str, name: &str, kind: EntryKind, size: Option<u64>) -> Entry {
    Entry {
        revision: ObjectRevision {
            key: key(object),
            version: Some(id("private-revision")),
        },
        name: DisplayName::new(name),
        kind,
        size,
    }
}

struct Fake {
    instance: ProviderInstanceId,
    mode: &'static str,
}

impl Provider for Fake {
    fn instance_id(&self) -> &ProviderInstanceId {
        &self.instance
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            discover: self.mode != "disabled",
            ..Capabilities::default()
        }
    }
}

impl Discovery for Fake {
    fn list_children(&self, req: &ListRequest) -> Result<Page, ProviderError> {
        let token = req.cursor().map(|c| c.token().as_str());
        let next = |value| Some(Cursor::new(req.parent().clone(), id(value)));
        let binary = |object, name, bytes| entry(object, name, EntryKind::Binary, Some(bytes));
        let (entries, cursor) = match self.mode {
            "cycle" => match token {
                None => (vec![], next("1")),
                Some("1") => (vec![], next("2")),
                _ => (vec![], next("1")),
            },
            "forever" => (vec![], next(if token.is_none() { "1" } else { "2" })),
            "duplicate" => (
                vec![binary("same", "file", 1)],
                if token.is_none() { next("1") } else { None },
            ),
            "ancestor" => {
                if req.parent() == &key("root") {
                    (
                        vec![entry("child", "dir", EntryKind::Directory, None)],
                        None,
                    )
                } else {
                    (
                        vec![entry("root", "loop", EntryKind::Directory, None)],
                        None,
                    )
                }
            }
            "collision" => {
                if token.is_none() {
                    (vec![binary("a", "FILE", 1)], next("1"))
                } else {
                    (vec![binary("b", "file", 1)], None)
                }
            }
            "overflow" => {
                if token.is_none() {
                    (vec![binary("a", "a", u64::MAX)], next("1"))
                } else {
                    (vec![binary("b", "b", 1)], None)
                }
            }
            "foreign" => {
                let mut value = binary("a", "a", 1);
                value.revision.key.provider = ProviderInstanceId(id("other"));
                (vec![value], None)
            }
            "oversized" => (vec![binary("a", "a", 1), binary("b", "b", 1)], None),
            "unsafe" => (vec![binary("a", "../escape", 1)], None),
            "unicode" => (vec![binary("a", "résumé", 1)], None),
            "unicode-collision" => {
                if token.is_none() {
                    (vec![binary("a", "Résumé", 1)], next("1"))
                } else {
                    (vec![binary("b", "re\u{301}sume\u{301}", 1)], None)
                }
            }
            "compatibility-unsafe" => (vec![binary("a", "ＣＯＮ.txt", 1)], None),
            "alias" => (vec![binary("a", "FILE~1", 1)], None),
            "unknown" => (vec![entry("a", "a", EntryKind::Binary, None)], None),
            "document" => (vec![entry("a", "a", EntryKind::Document, None)], None),
            "directory-size" => (vec![entry("a", "a", EntryKind::Directory, Some(1))], None),
            "failure" => return Err(ProviderError::RateLimited),
            _ => (vec![binary("a", "a", 1)], None),
        };
        Ok(Page {
            entries,
            next: cursor,
        })
    }
}

fn fake(mode: &'static str) -> Fake {
    Fake {
        instance: namespace(),
        mode,
    }
}

#[test]
fn rejects_malformed_paginated_trees_and_global_identity_cycles() {
    for mode in ["cycle", "duplicate", "ancestor", "foreign", "oversized"] {
        assert_eq!(
            build_manifest(&fake(mode), &key("root"), limits()),
            Err(ManifestError::InvalidTree),
            "{mode}"
        );
    }
    assert_eq!(
        build_manifest(&fake("collision"), &key("root"), limits()),
        Err(ManifestError::NameCollision)
    );
}

#[test]
fn rejects_unsafe_names_and_nonbinary_objects() {
    for mode in ["unsafe", "compatibility-unsafe", "alias"] {
        assert_eq!(
            build_manifest(&fake(mode), &key("root"), limits()),
            Err(ManifestError::UnsafeName)
        );
    }
    for mode in ["document", "directory-size"] {
        assert_eq!(
            build_manifest(&fake(mode), &key("root"), limits()),
            Err(ManifestError::UnsupportedEntry)
        );
    }
    assert_eq!(
        build_manifest(&fake("unknown"), &key("root"), limits()),
        Err(ManifestError::UnknownSize)
    );
}

#[test]
fn bounds_entries_pages_bytes_and_overflow() {
    for (mode, policy, error) in [
        (
            "normal",
            ManifestLimits {
                entries: 0,
                ..limits()
            },
            ManifestError::EntryLimit,
        ),
        (
            "forever",
            ManifestLimits {
                pages: 1,
                ..limits()
            },
            ManifestError::PageLimit,
        ),
        (
            "normal",
            ManifestLimits {
                bytes: 0,
                ..limits()
            },
            ManifestError::ByteLimit,
        ),
        (
            "overflow",
            ManifestLimits {
                bytes: u64::MAX,
                ..limits()
            },
            ManifestError::ByteLimit,
        ),
        (
            "normal",
            ManifestLimits {
                entries: MAX_MANIFEST_ENTRIES + 1,
                ..limits()
            },
            ManifestError::InvalidLimits,
        ),
        (
            "normal",
            ManifestLimits {
                pages: 0,
                ..limits()
            },
            ManifestError::InvalidLimits,
        ),
    ] {
        assert_eq!(
            build_manifest(&fake(mode), &key("root"), policy),
            Err(error)
        );
    }
}

#[test]
fn refuses_foreign_roots_disabled_discovery_and_provider_errors() {
    let mut root = key("root");
    root.provider = ProviderInstanceId(id("other"));
    assert_eq!(
        build_manifest(&fake("normal"), &root, limits()),
        Err(ManifestError::UnauthorizedRoot)
    );
    assert_eq!(
        build_manifest(&fake("disabled"), &key("root"), limits()),
        Err(ManifestError::DiscoveryUnavailable)
    );
    assert_eq!(
        build_manifest(&fake("failure"), &key("root"), limits()),
        Err(ManifestError::Provider(ProviderError::RateLimited))
    );
}

#[test]
fn preserves_unicode_spelling_and_rejects_cross_page_collision() {
    let manifest = build_manifest(&fake("unicode"), &key("root"), limits()).unwrap();
    assert_eq!(
        manifest.entries()[0].path.as_path(),
        std::path::Path::new("résumé")
    );
    assert_eq!(
        build_manifest(&fake("unicode-collision"), &key("root"), limits()),
        Err(ManifestError::NameCollision)
    );
}
