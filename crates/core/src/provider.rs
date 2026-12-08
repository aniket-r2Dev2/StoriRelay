//! Provider capability and identity contracts. No network or filesystem writes.

use std::fmt;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct OpaqueId(String);

impl OpaqueId {
    /// IDs are supplied by adapters, not derived from filenames or credentials.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidId> {
        let value = value.into();
        if value.trim().is_empty() || value.chars().any(char::is_control) {
            return Err(InvalidId);
        }
        Ok(Self(value))
    }

    /// Adapter access to the raw identifier. Never log or expose it in diagnostics.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for OpaqueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OpaqueId([redacted])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidId;

/// A persisted connection namespace, independent of a display name or token.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProviderInstanceId(pub OpaqueId);

/// Stable object identity scoped to a particular connection.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjectKey {
    pub provider: ProviderInstanceId,
    pub object: OpaqueId,
}

/// Missing version evidence must not be treated as proof of unchanged content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectRevision {
    pub key: ObjectKey,
    pub version: Option<OpaqueId>,
}

impl ObjectRevision {
    pub fn same_known_revision(&self, other: &Self) -> bool {
        self.key == other.key && self.version.is_some() && self.version == other.version
    }
}

/// Independent capabilities; unavailable operations default to false.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub discover: bool,
    pub read: bool,
    pub export: bool,
    pub create_exclusive: bool,
    pub remote_confirmation: bool,
}

/// Common metadata contract. I/O extensions live in provider_io.
pub trait Provider {
    fn instance_id(&self) -> &ProviderInstanceId;
    fn capabilities(&self) -> Capabilities;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    Binary,
    Export,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    DiscoveryUnavailable,
    ReadUnavailable,
    ExportUnavailable,
    ExclusiveCreateUnavailable,
}

/// Check whether a copy route advertises the necessary operations.
/// Success is neither authorization nor proof of safe transfer execution.
pub fn validate_route(
    source: Capabilities,
    destination: Capabilities,
    kind: TransferKind,
) -> Result<(), RouteError> {
    if !source.discover {
        return Err(RouteError::DiscoveryUnavailable);
    }
    match kind {
        TransferKind::Binary if !source.read => return Err(RouteError::ReadUnavailable),
        TransferKind::Export if !source.export => return Err(RouteError::ExportUnavailable),
        _ => {}
    }
    if !destination.create_exclusive {
        return Err(RouteError::ExclusiveCreateUnavailable);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(value: &str) -> OpaqueId {
        OpaqueId::new(value).unwrap()
    }

    fn revision(provider: &str, version: Option<&str>) -> ObjectRevision {
        ObjectRevision {
            key: ObjectKey {
                provider: ProviderInstanceId(id(provider)),
                object: id("file-1"),
            },
            version: version.map(id),
        }
    }

    #[test]
    fn identities_are_scoped_and_debug_is_redacted() {
        let first = revision("private-account-a", Some("private-version"));
        let second = revision("private-account-b", Some("private-version"));
        assert_ne!(first.key, second.key);
        let debug = format!("{first:?}");
        assert!(!debug.contains("private-account"));
        assert!(!debug.contains("private-version"));
        assert!(!debug.contains("file-1"));
        assert!(OpaqueId::new("").is_err());
        assert!(OpaqueId::new("  ").is_err());
        assert!(OpaqueId::new("a\nb").is_err());
    }

    #[test]
    fn only_known_matching_versions_are_equal_evidence() {
        let first = revision("a", Some("v1"));
        assert!(first.same_known_revision(&revision("a", Some("v1"))));
        assert!(!first.same_known_revision(&revision("a", Some("v2"))));
        assert!(!first.same_known_revision(&revision("b", Some("v1"))));
        assert!(!first.same_known_revision(&revision("a", None)));
        let unknown = revision("a", None);
        assert!(!unknown.same_known_revision(&unknown));
    }

    #[test]
    fn denies_missing_capabilities() {
        let none = Capabilities::default();
        let source = Capabilities {
            discover: true,
            read: true,
            ..none
        };
        let dest = Capabilities {
            create_exclusive: true,
            ..none
        };
        assert_eq!(
            validate_route(none, dest, TransferKind::Binary),
            Err(RouteError::DiscoveryUnavailable)
        );
        assert_eq!(
            validate_route(source, dest, TransferKind::Export),
            Err(RouteError::ExportUnavailable)
        );
        assert_eq!(
            validate_route(source, none, TransferKind::Binary),
            Err(RouteError::ExclusiveCreateUnavailable)
        );
        let export_only = Capabilities {
            discover: true,
            export: true,
            ..none
        };
        assert_eq!(
            validate_route(export_only, dest, TransferKind::Binary),
            Err(RouteError::ReadUnavailable)
        );
        assert_eq!(
            validate_route(export_only, dest, TransferKind::Export),
            Ok(())
        );
        assert_eq!(validate_route(source, dest, TransferKind::Binary), Ok(()));
        assert!(!dest.remote_confirmation);
    }
}
