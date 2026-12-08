# Security policy
This project is pre-release and not suitable for production data. Do not publish secrets or private paths in issues.
Report vulnerabilities privately using GitHub private vulnerability reporting when enabled; otherwise contact email@heyaniket.com with a redacted description and request a secure channel. No security audit or response SLA is claimed.

Before release: review OAuth scopes, OS vault access, path confinement, symlink/reparse points, atomic non-overwrite commits, source mutation, encrypted provider behavior, dependency risks, logs and signed distribution. Test real cloud behavior separately from mocks.
