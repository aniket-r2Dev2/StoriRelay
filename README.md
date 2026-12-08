# StoriRelay

Your files. Any cloud. Your control.

Local-first, open-source cloud storage migration. **Development preview:** the only executable feature is a read-only local inventory planner; no cloud authentication or copying is implemented.

Initial target: Google Drive to iCloud Drive on macOS. Rust core and CLI, native SwiftUI macOS app, planned UniFFI bridge and Tauri desktop clients. No mandatory backend.

## Development
Install stable Rust (minimum 1.85).
```sh
cargo test --workspace --locked
cargo run -p storirelay --locked -- plan /path/to/source /path/to/destination
```
Both directories must exist. Plans do not write files and are not authorization to copy. Do not use this preview for real migration.

## Documentation
- [Roadmap](docs/ROADMAP.md)
- [Architecture](docs/ARCHITECTURE.md)
- [Providers](docs/PROVIDERS.md)
- [Authentication](docs/AUTHENTICATION.md)
- [Threat model](docs/THREAT_MODEL.md)
- [Privacy](PRIVACY.md)
- [Security](SECURITY.md)
- [Contributing](CONTRIBUTING.md)

Apache-2.0. Provider names belong to their owners; no affiliation.
