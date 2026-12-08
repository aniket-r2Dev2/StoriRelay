# Privacy
Development preview: no network access, telemetry or credential handling is implemented. The planner reads file metadata and prints aggregate counts only.
 
Future release requirements:
- No mandatory account, backend, tracking, ads or automatic crash reports.
- Transfers run on the user's device through official provider endpoints. Providers independently process data under their policies.
- Credentials in native OS vaults; access tokens in memory; never collect provider passwords or cookies. Fail closed if a vault is unavailable.
- Temporary files and SQLite state may contain personal data; restrict permissions, minimize retained metadata, make retention visible and offer user-controlled clearing. Do not promise secure erasure on SSDs or cloud storage.
- Redact filenames, paths, tokens and content from diagnostic logs. Reports are local and user-controlled; review before sharing.
- Copy-only by default, no source deletion or automatic overwrite. Remote completion requires evidence; unknown remains unknown.
- Document exact network endpoints, data fields, retention and revocation before enabling any provider.
