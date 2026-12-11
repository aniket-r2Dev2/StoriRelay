//! Read-only local discovery. Plans are advisory, never write authorization.
use crate::name_policy::collision_key;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    Io(io::ErrorKind),
    InvalidRoot,
    OverlappingRoots,
    UnsafeName,
    UnsupportedEntry,
    NameCollision,
    DestinationConflict,
    SizeOverflow,
}

impl From<io::Error> for PlanError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct LocalPlan {
    pub files: u64,
    pub directories: u64,
    pub bytes: u64,
}

fn checked_root(path: &Path) -> Result<PathBuf, PlanError> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(PlanError::InvalidRoot);
    }
    Ok(path.canonicalize()?)
}

/// No writes. Reject known conflicts and symlinks using conservative name keys.
/// Root aliases, reparse points and concurrent mutation require further validation.
pub fn plan_local(source: &Path, destination: &Path) -> Result<LocalPlan, PlanError> {
    let source = checked_root(source)?;
    let destination = checked_root(destination)?;
    if source.starts_with(&destination) || destination.starts_with(&source) {
        return Err(PlanError::OverlappingRoots);
    }
    let source_folded = source.to_string_lossy().to_ascii_lowercase();
    let destination_folded = destination.to_string_lossy().to_ascii_lowercase();
    let source_folded = Path::new(&source_folded);
    let destination_folded = Path::new(&destination_folded);
    if source_folded.starts_with(destination_folded)
        || destination_folded.starts_with(source_folded)
    {
        return Err(PlanError::OverlappingRoots);
    }
    let destination_names: HashSet<String> = fs::read_dir(&destination)?
        .map(|entry| {
            let name = entry?.file_name();
            collision_key(name.to_str().ok_or(PlanError::UnsafeName)?)
                .map_err(|_| PlanError::UnsafeName)
        })
        .collect::<Result<_, PlanError>>()?;
    let mut plan = LocalPlan::default();
    let mut pending = vec![PathBuf::new()];
    while let Some(parent) = pending.pop() {
        let mut names = HashSet::new();
        for child in fs::read_dir(source.join(&parent))? {
            let child = child?;
            let filename = child.file_name();
            let name = filename.to_str().ok_or(PlanError::UnsafeName)?;
            let folded = collision_key(name).map_err(|_| PlanError::UnsafeName)?;
            if parent.as_os_str().is_empty() && destination_names.contains(&folded) {
                return Err(PlanError::DestinationConflict);
            }
            if !names.insert(folded) {
                return Err(PlanError::NameCollision);
            }
            let metadata = fs::symlink_metadata(child.path())?;
            if metadata.file_type().is_symlink() {
                return Err(PlanError::UnsupportedEntry);
            }
            if metadata.is_file() {
                plan.files = plan.files.checked_add(1).ok_or(PlanError::SizeOverflow)?;
                plan.bytes = plan
                    .bytes
                    .checked_add(metadata.len())
                    .ok_or(PlanError::SizeOverflow)?;
            } else if metadata.is_dir() {
                plan.directories = plan
                    .directories
                    .checked_add(1)
                    .ok_or(PlanError::SizeOverflow)?;
                pending.push(parent.join(filename));
            } else {
                return Err(PlanError::UnsupportedEntry);
            }
        }
    }
    Ok(plan)
}
