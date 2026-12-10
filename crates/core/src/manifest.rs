//! Read-only recursive mapping from a bounded provider discovery tree.
//! A manifest is advisory; it is not destination authorization or a live snapshot.

use crate::provider::{ObjectKey, ObjectRevision};
use crate::provider_io::{Discovery, EntryKind, ListRequest, MAX_PAGE_SIZE, ProviderError};
use crate::relative_path::RelativeFilePath;
use std::collections::{HashSet, VecDeque};
use std::num::NonZeroUsize;

pub const MAX_MANIFEST_ENTRIES: usize = 10_000;
pub const MAX_MANIFEST_PAGES: usize = 20_001;
const MAX_ID_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManifestLimits {
    pub entries: usize,
    pub pages: usize,
    pub page_size: NonZeroUsize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestError {
    InvalidLimits,
    UnauthorizedRoot,
    DiscoveryUnavailable,
    Provider(ProviderError),
    InvalidTree,
    UnsafeName,
    NameCollision,
    UnsupportedEntry,
    UnknownSize,
    EntryLimit,
    PageLimit,
    ByteLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestKind {
    Directory,
    File { bytes: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub path: RelativeFilePath,
    pub revision: ObjectRevision,
    pub kind: ManifestKind,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Manifest {
    root: ObjectKey,
    entries: Vec<ManifestEntry>,
    files: usize,
    directories: usize,
    bytes: u64,
}

impl Manifest {
    pub fn root(&self) -> &ObjectKey {
        &self.root
    }

    /// Sorted by relative path; parents precede their descendants.
    pub fn entries(&self) -> &[ManifestEntry] {
        &self.entries
    }

    pub fn files(&self) -> usize {
        self.files
    }

    pub fn directories(&self) -> usize {
        self.directories
    }

    pub fn total_bytes(&self) -> u64 {
        self.bytes
    }
}

fn valid_id(key: &ObjectKey) -> bool {
    key.object.as_str().len() <= MAX_ID_BYTES && key.provider.0.as_str().len() <= MAX_ID_BYTES
}

/// Enumerate a tree without reading file contents or writing any destination.
/// Reject repeated object identities globally, malformed pages, cursor cycles,
/// unknown binary sizes and unsupported entry kinds. ASCII destination names
/// and rejection of tilde aliases are conservative interim portability rules.
/// The caller must authorize the source and later revalidate destination
/// conflicts and source revisions before any execution.
pub fn build_manifest(
    discovery: &dyn Discovery,
    root: &ObjectKey,
    limits: ManifestLimits,
) -> Result<Manifest, ManifestError> {
    if limits.entries > MAX_MANIFEST_ENTRIES
        || limits.pages == 0
        || limits.pages > MAX_MANIFEST_PAGES
        || limits.page_size.get() > MAX_PAGE_SIZE
    {
        return Err(ManifestError::InvalidLimits);
    }
    if &root.provider != discovery.instance_id() || !valid_id(root) {
        return Err(ManifestError::UnauthorizedRoot);
    }
    if !discovery.capabilities().discover {
        return Err(ManifestError::DiscoveryUnavailable);
    }

    let mut manifest = Manifest {
        root: root.clone(),
        entries: Vec::new(),
        files: 0,
        directories: 0,
        bytes: 0,
    };
    let mut seen = HashSet::from([root.clone()]);
    let mut pending = VecDeque::from([(root.clone(), Vec::<String>::new())]);
    let mut pages = 0usize;
    while let Some((parent, prefix)) = pending.pop_front() {
        let mut names = HashSet::new();
        let mut cursors = HashSet::new();
        let mut cursor = None;
        loop {
            if pages == limits.pages {
                return Err(ManifestError::PageLimit);
            }
            pages += 1;
            let request = ListRequest::new(parent.clone(), limits.page_size, cursor)
                .map_err(ManifestError::Provider)?;
            let page = discovery
                .list_children(&request)
                .map_err(ManifestError::Provider)?;
            page.validate(&request)
                .map_err(|_| ManifestError::InvalidTree)?;
            if let Some(next) = &page.next {
                if next.token().as_str().len() > MAX_ID_BYTES
                    || !cursors.insert(next.token().clone())
                {
                    return Err(ManifestError::InvalidTree);
                }
            }

            for entry in page.entries {
                if manifest.entries.len() == limits.entries {
                    return Err(ManifestError::EntryLimit);
                }
                if !valid_id(&entry.revision.key)
                    || entry
                        .revision
                        .version
                        .as_ref()
                        .is_some_and(|v| v.as_str().len() > MAX_ID_BYTES)
                    || !seen.insert(entry.revision.key.clone())
                {
                    return Err(ManifestError::InvalidTree);
                }
                let name = entry.name.as_str();
                if !name.is_ascii() || name.contains('~') || !crate::portable_segment(name) {
                    return Err(ManifestError::UnsafeName);
                }
                if !names.insert(name.to_ascii_lowercase()) {
                    return Err(ManifestError::NameCollision);
                }
                let mut components = prefix.clone();
                components.push(name.to_owned());
                let segments: Vec<&str> = components.iter().map(String::as_str).collect();
                let path =
                    RelativeFilePath::new(&segments).map_err(|_| ManifestError::UnsafeName)?;
                let kind = match entry.kind {
                    EntryKind::Directory if entry.size.is_none() => {
                        manifest.directories += 1;
                        pending.push_back((entry.revision.key.clone(), components));
                        ManifestKind::Directory
                    }
                    EntryKind::Binary => {
                        let bytes = entry.size.ok_or(ManifestError::UnknownSize)?;
                        manifest.bytes = manifest
                            .bytes
                            .checked_add(bytes)
                            .filter(|total| *total <= limits.bytes)
                            .ok_or(ManifestError::ByteLimit)?;
                        manifest.files += 1;
                        ManifestKind::File { bytes }
                    }
                    _ => return Err(ManifestError::UnsupportedEntry),
                };
                manifest.entries.push(ManifestEntry {
                    path,
                    revision: entry.revision,
                    kind,
                });
            }
            match page.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
    }
    manifest
        .entries
        .sort_by(|a, b| a.path.as_path().cmp(b.path.as_path()));
    Ok(manifest)
}
