use std::fs;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use storirelay_core::local_discovery::{LocalDiscovery, MAX_SNAPSHOT_ENTRIES};
use storirelay_core::provider::{ObjectKey, OpaqueId, Provider, ProviderInstanceId};
use storirelay_core::provider_io::{Cursor, Discovery, EntryKind, ListRequest, ProviderError};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        loop {
            let path = std::env::temp_dir().join(format!(
                "storirelay-discovery-{}-{}",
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

fn namespace(value: &str) -> ProviderInstanceId {
    ProviderInstanceId(OpaqueId::new(value).unwrap())
}

fn limit(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}

#[test]
fn pages_sorted_metadata_and_empty_directories_without_content_reads() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("z.txt"), b"abc").unwrap();
    fs::create_dir(fixture.0.join("empty")).unwrap();
    let adapter = LocalDiscovery::snapshot(&fixture.0, namespace("a"), limit(2)).unwrap();
    assert!(adapter.capabilities().discover);
    assert!(!adapter.capabilities().read);
    assert!(!adapter.capabilities().create_exclusive);
    assert!(!adapter.capabilities().remote_confirmation);
    let first = ListRequest::new(adapter.root().clone(), limit(1), None).unwrap();
    let page = adapter.list_children(&first).unwrap();
    assert_eq!(page.entries[0].name.as_str(), "empty");
    assert_eq!(page.entries[0].kind, EntryKind::Directory);
    assert_eq!(page.entries[0].size, None);
    let child = page.entries[0].revision.key.clone();
    let empty = ListRequest::new(child, limit(1), None).unwrap();
    let empty = adapter.list_children(&empty).unwrap();
    assert!(empty.entries.is_empty());
    assert!(empty.next.is_none());
    let second = ListRequest::new(adapter.root().clone(), limit(1), page.next).unwrap();
    let page = adapter.list_children(&second).unwrap();
    assert_eq!(page.entries[0].name.as_str(), "z.txt");
    assert_eq!(page.entries[0].size, Some(3));
    assert_eq!(page.entries[0].revision.version, None);
    assert!(page.next.is_none());
    assert_eq!(fs::read(fixture.0.join("z.txt")).unwrap(), b"abc");
}

#[test]
fn rejects_foreign_roots_and_invalid_cursors() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("one"), b"").unwrap();
    let adapter = LocalDiscovery::snapshot(&fixture.0, namespace("a"), limit(2)).unwrap();
    let foreign = ObjectKey {
        provider: namespace("b"),
        object: adapter.root().object.clone(),
    };
    let request = ListRequest::new(foreign, limit(1), None).unwrap();
    assert_eq!(
        adapter.list_children(&request).unwrap_err(),
        ProviderError::Unauthorized
    );
    for token in ["0", "1", "999", "abc", "-1", "01"] {
        let cursor = Cursor::new(adapter.root().clone(), OpaqueId::new(token).unwrap());
        let request = ListRequest::new(adapter.root().clone(), limit(1), Some(cursor)).unwrap();
        assert_eq!(
            adapter.list_children(&request).unwrap_err(),
            ProviderError::InvalidRequest
        );
    }
}

#[test]
fn enforces_snapshot_bounds() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("one"), b"").unwrap();
    fs::write(fixture.0.join("two"), b"").unwrap();
    for count in [1, MAX_SNAPSHOT_ENTRIES + 1] {
        assert!(matches!(
            LocalDiscovery::snapshot(&fixture.0, namespace("a"), limit(count)),
            Err(ProviderError::InvalidRequest)
        ));
    }
}

#[test]
fn snapshots_do_not_claim_durable_identity_or_live_state() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("one"), b"a").unwrap();
    let before = LocalDiscovery::snapshot(&fixture.0, namespace("a"), limit(2)).unwrap();
    fs::write(fixture.0.join("one"), b"updated").unwrap();
    let after = LocalDiscovery::snapshot(&fixture.0, namespace("b"), limit(2)).unwrap();
    let list = |adapter: &LocalDiscovery| {
        let request = ListRequest::new(adapter.root().clone(), limit(2), None).unwrap();
        adapter.list_children(&request).unwrap()
    };
    let first = list(&before);
    let second = list(&after);
    assert_eq!(first.entries[0].size, Some(1));
    assert_eq!(second.entries[0].size, Some(7));
    assert_ne!(
        first.entries[0].revision.key,
        second.entries[0].revision.key
    );
    assert!(
        !first.entries[0]
            .revision
            .same_known_revision(&second.entries[0].revision)
    );
}

#[cfg(unix)]
#[test]
fn rejects_symbolic_links() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let outside = Fixture::new();
    symlink(&outside.0, fixture.0.join("escape")).unwrap();
    assert!(matches!(
        LocalDiscovery::snapshot(&fixture.0, namespace("a"), limit(2)),
        Err(ProviderError::Unsupported)
    ));
    assert!(matches!(
        LocalDiscovery::snapshot(&fixture.0.join("escape"), namespace("b"), limit(2)),
        Err(ProviderError::Unsupported)
    ));
}
