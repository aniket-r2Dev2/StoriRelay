//! Local manifests bound to a pinned root identity, not durable content versions.

use crate::local_discovery::LocalDiscovery;
use crate::manifest::{Manifest, ManifestError, ManifestLimits, build_manifest};
use crate::provider::ProviderInstanceId;
use crate::provider_io::ProviderError;
use crate::root_identity::{RootError, RootWitness};
use std::num::NonZeroUsize;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalManifestError {
    Root(RootError),
    Discovery(ProviderError),
    Manifest(ManifestError),
}

pub struct LocalManifest {
    manifest: Manifest,
    pub(crate) root: RootWitness,
}

impl LocalManifest {
    /// Capture an authorized local path, pin its directory identity, and
    /// verify that identity again after the advisory metadata scan.
    /// Caller must exclude concurrent namespace changes during capture.
    pub fn snapshot(
        path: &Path,
        instance: ProviderInstanceId,
        max_entries: NonZeroUsize,
        limits: ManifestLimits,
    ) -> Result<Self, LocalManifestError> {
        let root = RootWitness::capture(path).map_err(LocalManifestError::Root)?;
        let discovery = LocalDiscovery::snapshot(root.path(), instance, max_entries)
            .map_err(LocalManifestError::Discovery)?;
        let manifest = build_manifest(&discovery, discovery.root(), limits)
            .map_err(LocalManifestError::Manifest)?;
        root.verify().map_err(LocalManifestError::Root)?;
        Ok(Self { manifest, root })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
}
