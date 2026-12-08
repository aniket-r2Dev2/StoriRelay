use std::io::{Cursor as ByteCursor, Read, Write};
use std::num::NonZeroUsize;
use storirelay_core::provider::{
    Capabilities, ObjectKey, ObjectRevision, OpaqueId, Provider, ProviderInstanceId,
};
use storirelay_core::provider_io::{
    CommitEvidence, Cursor, Destination, DestinationName, Discovery, DisplayName, Entry, EntryKind,
    ListRequest, MAX_PAGE_SIZE, Page, ProviderError, ReadKind, Source, StagedWrite,
};

fn id(value: &str) -> OpaqueId {
    OpaqueId::new(value).unwrap()
}

fn key(provider: &str, object: &str) -> ObjectKey {
    ObjectKey {
        provider: ProviderInstanceId(id(provider)),
        object: id(object),
    }
}

fn revision(provider: &str, object: &str) -> ObjectRevision {
    ObjectRevision {
        key: key(provider, object),
        version: Some(id("revision-1")),
    }
}

fn entry(provider: &str, object: &str) -> Entry {
    Entry {
        revision: revision(provider, object),
        name: DisplayName::new("private-name.pdf"),
        kind: EntryKind::Binary,
        size: Some(3),
    }
}

fn limit(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}

#[test]
fn rejects_invalid_limits_and_cross_parent_cursors() {
    let parent = key("account-a", "folder");
    assert_eq!(
        ListRequest::new(parent.clone(), limit(MAX_PAGE_SIZE + 1), None),
        Err(ProviderError::InvalidRequest)
    );
    let wrong_parent = Cursor::new(key("account-a", "other-folder"), id("token"));
    let wrong_account = Cursor::new(key("account-b", "folder"), id("token"));
    for cursor in [wrong_parent, wrong_account] {
        assert_eq!(
            ListRequest::new(parent.clone(), limit(1), Some(cursor)),
            Err(ProviderError::InvalidRequest)
        );
    }
}

#[test]
fn validates_pages_and_redacts_private_metadata() {
    let parent = key("account-a", "folder");
    let cursor = Cursor::new(parent.clone(), id("private-token"));
    let request = ListRequest::new(parent.clone(), limit(1), None).unwrap();
    let page = Page {
        entries: vec![entry("account-a", "file")],
        next: Some(cursor.clone()),
    };
    assert_eq!(page.validate(&request), Ok(()));
    let debug = format!("{page:?}");
    for secret in [
        "account-a",
        "private-token",
        "private-name.pdf",
        "revision-1",
    ] {
        assert!(!debug.contains(secret));
    }
    let continued = ListRequest::new(parent, limit(1), Some(cursor)).unwrap();
    assert_eq!(
        page.validate(&continued),
        Err(ProviderError::InvalidResponse)
    );
}

#[test]
fn rejects_foreign_entries_duplicates_and_oversized_pages() {
    let request = ListRequest::new(key("a", "root"), limit(2), None).unwrap();
    for entries in [
        vec![entry("b", "file")],
        vec![entry("a", "root")],
        vec![entry("a", "file"), entry("a", "file")],
        vec![entry("a", "1"), entry("a", "2"), entry("a", "3")],
    ] {
        let page = Page {
            entries,
            next: None,
        };
        assert_eq!(page.validate(&request), Err(ProviderError::InvalidResponse));
    }
    let page = Page {
        entries: vec![],
        next: Some(Cursor::new(key("a", "other"), id("token"))),
    };
    assert_eq!(page.validate(&request), Err(ProviderError::InvalidResponse));
}

#[test]
fn destination_names_are_not_paths() {
    for name in ["../escape", "/absolute", "a/b", "a\\b", "NUL", "bad."] {
        assert_eq!(
            DestinationName::new(name),
            Err(ProviderError::InvalidRequest)
        );
    }
    let name = DestinationName::new("résumé.pdf").unwrap();
    assert_eq!(name.as_str(), "résumé.pdf");
    assert!(!format!("{name:?}").contains("résumé"));
}

struct MockProvider(ProviderInstanceId);

impl Provider for MockProvider {
    fn instance_id(&self) -> &ProviderInstanceId {
        &self.0
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            discover: true,
            read: true,
            create_exclusive: true,
            ..Capabilities::default()
        }
    }
}

impl Discovery for MockProvider {
    fn list_children(&self, request: &ListRequest) -> Result<Page, ProviderError> {
        if &request.parent().provider != self.instance_id() {
            return Err(ProviderError::Unauthorized);
        }
        let mut item = entry("a", "file");
        item.size = None;
        Ok(Page {
            entries: vec![item],
            next: None,
        })
    }
}

impl Source for MockProvider {
    fn open_read(
        &self,
        revision: &ObjectRevision,
        kind: &ReadKind,
    ) -> Result<Box<dyn Read + Send>, ProviderError> {
        if &revision.key.provider != self.instance_id() {
            return Err(ProviderError::Unauthorized);
        }
        if *kind != ReadKind::Binary {
            return Err(ProviderError::Unsupported);
        }
        if revision.version != Some(id("revision-1")) {
            return Err(ProviderError::Changed);
        }
        Ok(Box::new(ByteCursor::new(b"abc")))
    }
}

#[derive(Default)]
struct MockStage(Vec<u8>);

impl Write for MockStage {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        // Simulate short writes to exercise the caller's streaming loop.
        let count = data.len().min(1);
        self.0.extend_from_slice(&data[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl StagedWrite for MockStage {
    fn commit(self: Box<Self>) -> Result<CommitEvidence, ProviderError> {
        if self.0 != b"abc" {
            return Err(ProviderError::Io);
        }
        Ok(CommitEvidence::LocalOnly)
    }

    fn abort(self: Box<Self>) -> Result<(), ProviderError> {
        Ok(())
    }
}

impl Destination for MockProvider {
    fn begin_create(
        &self,
        parent: &ObjectKey,
        _name: &DestinationName,
    ) -> Result<Box<dyn StagedWrite>, ProviderError> {
        if &parent.provider != self.instance_id() {
            return Err(ProviderError::Unauthorized);
        }
        Ok(Box::new(MockStage::default()))
    }
}

#[test]
fn synthetic_stream_handles_short_writes_without_claiming_cloud_completion() {
    let source = MockProvider(ProviderInstanceId(id("a")));
    let target = MockProvider(ProviderInstanceId(id("b")));
    let request = ListRequest::new(key("a", "root"), limit(1), None).unwrap();
    let page = source.list_children(&request).unwrap();
    page.validate(&request).unwrap();
    assert_eq!(page.entries[0].size, None);
    let rev = &page.entries[0].revision;
    let mut input = source.open_read(rev, &ReadKind::Binary).unwrap();
    let name = DestinationName::new("file.txt").unwrap();
    let mut output = target.begin_create(&key("b", "root"), &name).unwrap();
    let mut buffer = [0; 2];
    loop {
        let count = input.read(&mut buffer).unwrap();
        if count == 0 {
            break;
        }
        output.write_all(&buffer[..count]).unwrap();
    }
    assert_eq!(output.commit(), Ok(CommitEvidence::LocalOnly));
    assert!(target.begin_create(&key("a", "root"), &name).is_err());
    assert!(
        target
            .begin_create(&key("b", "root"), &name)
            .unwrap()
            .abort()
            .is_ok()
    );
    assert!(
        source
            .open_read(&revision("b", "file"), &ReadKind::Binary)
            .is_err()
    );
}
