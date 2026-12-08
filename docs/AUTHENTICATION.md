# Authentication
Google: official browser-based authorization code with PKCE S256, cryptographically random state, exact loopback redirect validation, one-use code, token refresh serialization, revocation and read-only Drive scope (https://www.googleapis.com/auth/drive.readonly). Bring-your-own desktop client initially. Public restricted-scope verification and assessment eligibility are release gates. Desktop client secrets are not confidential. Validate official endpoint origins; do not send tokens to arbitrary redirected URLs.

iCloud: Apple Account session managed by macOS, NSOpenPanel, app sandbox entitlements and security-scoped bookmarks. No Apple password, cookie scraping, private API or Sign in with Apple as file permission. Coordinate file access; test sync status on real iCloud folders. Windows official sync folder subject to feasibility; Linux unsupported absent official integration.

Microsoft Graph, Dropbox, Box: official delegated OAuth with direction-specific scopes. Object storage: scoped IAM/STS/SSO or temporary keys, Azure Entra or scoped SAS. WebDAV TLS, SFTP verified host keys and SSH agent. OS Keychain/Credential Manager/Secret Service; fail closed if unavailable. Keep access tokens in memory; no secrets in flags, logs or plaintext storage.

References: https://developers.google.com/identity/protocols/oauth2/native-app and https://developers.google.com/workspace/drive/api/guides/api-specific-auth and https://developer.apple.com/documentation/security/accessing-files-from-the-macos-app-sandbox
