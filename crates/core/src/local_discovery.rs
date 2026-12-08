//! Bounded, read-only filesystem metadata snapshots for trusted directories.
//! This is not race-safe filesystem confinement or a file-content adapter.

use crate::provider::{
    Capabilities, ObjectKey, ObjectRevision, OpaqueId, Provider, ProviderInstanceId,
};
use crate::provider_io::{
    Cursor, Discovery, DisplayName, Entry, EntryKind, ListRequest, Page, ProviderError,
};
use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

pub const MAX_SNAPSHOT_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 128;

/// The caller must supply a fresh connection namespace for every snapshot.
/// IDs are snapshot-scoped, not durable file identities. No file bytes are read.
pub struct LocalDiscovery {
    instance: ProviderInstanceId,
    root: ObjectKey,
    children: HashMap<OpaqueId, Vec<Entry>>,
}

fn io_error(error: io::Error) -> ProviderError {
    match error.kind() {
        io::ErrorKind::NotFound => ProviderError::NotFound,
        io::ErrorKind::PermissionDenied => ProviderError::Unauthorized,
        _ => ProviderError::Io,
    }
}

fn unsupported(metadata: &Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject all reparse points, including directory junctions and placeholders.
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    !metadata.is_file() && !metadata.is_dir()
}

fn id(value: impl Into<String>) -> Result<OpaqueId, ProviderError> {
    OpaqueId::new(value).map_err(|_| ProviderError::InvalidResponse)
}

impl LocalDiscovery {
    /// Take a bounded metadata snapshot. Reject links and unsupported entries.
    /// Directory changes during scanning are not guaranteed to be detected.
    /// Use only a user-authorized, trusted, quiescent directory.
    pub fn snapshot(
        root: &Path,
        instance: ProviderInstanceId,
        max_entries: NonZeroUsize,
    ) -> Result<Self, ProviderError> {
        if max_entries.get() > MAX_SNAPSHOT_ENTRIES {
            return Err(ProviderError::InvalidRequest);
        }
        let meta = fs::symlink_metadata(root).map_err(io_error)?;
        if unsupported(&meta) || !meta.is_dir() {
            return Err(ProviderError::Unsupported);
        }
        let canonical = root.canonicalize().map_err(io_error)?;
        let root_key = ObjectKey {
            provider: instance.clone(),
            object: id("root")?,
        };
        let mut children = HashMap::new();
        let mut pending = vec![(canonical, root_key.object.clone(), 0usize)];
        let mut count = 0usize;
        while let Some((directory, parent, depth)) = pending.pop() {
            let meta = fs::symlink_metadata(&directory).map_err(io_error)?;
            if unsupported(&meta) || !meta.is_dir() {
                return Err(ProviderError::Changed);
            }
            if directory.canonicalize().map_err(io_error)? != directory {
                return Err(ProviderError::Changed);
            }
            let mut entries = Vec::new();
            let mut directories: Vec<(PathBuf, OpaqueId, usize)> = Vec::new();
            for child in fs::read_dir(&directory).map_err(io_error)? {
                let child = child.map_err(io_error)?;
                if count == max_entries.get() {
                    return Err(ProviderError::InvalidRequest);
                }
                count += 1;
                let name = child
                    .file_name()
                    .into_string()
                    .map_err(|_| ProviderError::Unsupported)?;
                let metadata = fs::symlink_metadata(child.path()).map_err(io_error)?;
                if unsupported(&metadata) {
                    return Err(ProviderError::Unsupported);
                }
                let object = id(count.to_string())?;
                let (kind, size) = if metadata.is_dir() {
                    if depth == MAX_DEPTH {
                        return Err(ProviderError::InvalidRequest);
                    }
                    directories.push((child.path(), object.clone(), depth + 1));
                    (EntryKind::Directory, None)
                } else {
                    (EntryKind::Binary, Some(metadata.len()))
                };
                entries.push(Entry {
                    revision: ObjectRevision {
                        key: ObjectKey {
                            provider: instance.clone(),
                            object,
                        },
                        // Metadata alone is not a reliable content version.
                        version: None,
                    },
                    name: DisplayName::new(name),
                    kind,
                    size,
                });
            }
            entries.sort_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
            children.insert(parent, entries);
            pending.extend(directories);
        }
        Ok(Self {
            instance,
            root: root_key,
            children,
        })
    }

    pub fn root(&self) -> &ObjectKey {
        &self.root
    }
}

impl Provider for LocalDiscovery {
    fn instance_id(&self) -> &ProviderInstanceId {
        &self.instance
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            discover: true,
            ..Capabilities::default()
        }
    }
}

impl Discovery for LocalDiscovery {
    fn list_children(&self, request: &ListRequest) -> Result<Page, ProviderError> {
        if request.parent().provider != self.instance {
            return Err(ProviderError::Unauthorized);
        }
        let entries = self
            .children
            .get(&request.parent().object)
            .ok_or(ProviderError::NotFound)?;
        let start = match request.cursor() {
            None => 0,
            Some(cursor) => {
                let token = cursor.token().as_str();
                let offset = token
                    .parse::<usize>()
                    .map_err(|_| ProviderError::InvalidRequest)?;
                if offset == 0 || offset >= entries.len() || token != offset.to_string() {
                    return Err(ProviderError::InvalidRequest);
                }
                offset
            }
        };
        let end = start
            .saturating_add(request.limit().get())
            .min(entries.len());
        let next = if end < entries.len() {
            Some(Cursor::new(request.parent().clone(), id(end.to_string())?))
        } else {
            None
        };
        let page = Page {
            entries: entries[start..end].to_vec(),
            next,
        };
        page.validate(request)?;
        Ok(page)
    }
}
