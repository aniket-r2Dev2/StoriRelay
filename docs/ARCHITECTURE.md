# Architecture
Rust shared core, CLI, SwiftUI native macOS shell and future UniFFI bridge; Tauri/TypeScript/React on Windows and Linux after core stability. Planned Tokio, Reqwest/Rustls, SQLite, Serde, Clap, SHA-256 and tracing dependencies require review before addition.

Provider interface: capabilities, stable object identity/version, paginated discovery, streaming read/export, conditional write, integrity evidence, remote confirmation and quotas. Separate identity/authorization from transfers. A plan is not authority to write. Journal checkpoints, bound concurrency and staging disk use, retry with jitter, and never overwrite or delete by default.

LocalVerified is distinct from remote confirmation. iCloud uses native OS folder access and sync. Unknown upload status remains unknown. No centralized backend. Provider-specific guarantees and unsupported features must be visible.

The initial `provider` module defines scoped opaque object identities, optional version evidence, and fail-closed capability negotiation for binary and export copy routes. Capability declarations are not authorization, nor evidence of remote completion. Discovery and transfer I/O are intentionally deferred.

The `provider_io` module adds bounded per-page discovery (maximum 1,000 entries), parent-scoped opaque cursors, metadata with unknown sizes, redacted display names, pull-based byte streams and staged exclusive destination publication. Blocking I/O adapters must run on dedicated workers; this dependency-free boundary can be bridged to the future async scheduler. Page validation catches immediate repeated cursors, foreign IDs and duplicate entries within a page; traversal-wide cycle detection and resource limits remain executor requirements. No real adapter is enabled, and exclusive publication and upload evidence are implementation obligations, not guarantees supplied by the trait.
