# Contributing
Open an issue before major design changes. Use feature branches and small PRs; add synthetic tests, update docs and report actual validation. Never commit real user data, credentials, provider tokens or private logs.
Run cargo fmt --all -- --check, cargo clippy --workspace --all-targets --locked -- -D warnings, cargo test --workspace --locked and cargo build --workspace --locked. Merge only after all required CI jobs pass. Contributions are under Apache-2.0.
