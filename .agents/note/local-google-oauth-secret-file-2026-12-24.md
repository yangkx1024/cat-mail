# Load a local Google OAuth client secret file in macOS builds

- Date: 2026-12-24
- Type: feature

## Background

Local macOS builds need `CATMAIL_GOOGLE_CLIENT_SECRET` at compile time to offer “Sign in with Google”, but the secret must not be committed and exporting it for every rebuild is easy to forget.

## Decisions

- `packaging/macos/build-dmg.sh` reads `$HOME/Library/Application Support/Catmail-Local-Build/google-client-secret` when `CATMAIL_GOOGLE_CLIENT_SECRET` is not already set, then exports it for the cargo build. `CATMAIL_LOCAL_OAUTH_DIR` overrides the directory; an explicit environment variable still wins.
- Documented in `docs/architecture/packaging.md`; no application code or dependency changes.

## Implementation

- `packaging/macos/build-dmg.sh`: local secret directory/file variables and fallback load before the platform checks.
- `docs/architecture/packaging.md`: local Google login secret bullet under macOS packaging.
- Verified with `bash -n packaging/macos/build-dmg.sh`.
