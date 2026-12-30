# Changelog

All notable changes to Open-Delay are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Windows Credential Manager-backed mirror credentials (default) with a session-only RAM option; up to seven isolated mirrors per route.
- Configurable local incident sounds and live notifications, with per-route/kind coalescing.
- Optional Windows low-level global hotkeys and F13–F24 bindings.
- Read-only local OBS service/profile discovery, bounded public RTMP(S) latency probes, bandwidth-test flag detection, confirmed-stop drain, persistent redacted rotating logs, support report and last-stream summary.
- Validated settings backup, restore and reset; backups exclude LAN and stream credentials.
- Route and preferences revisions for client conflict detection, plus expanded failure, E2E and dependency audit checks.
- Hardened updater signature enforcement and uninstall cleanup, added privacy/source-archive governance and expanded CI coverage.
- Windows High Contrast (`forced-colors: active`) accessibility styles across the workspace shell, live console, dialogs, tooltips, active states, focus rings, meters, buffer track, toggles, and OBS dock (`ui/src/studio.css`, `ui/src/components/DockView.css`).
- [PRIVACY.md](PRIVACY.md) documenting local-only operation, stream-key handling, the complete outbound network request inventory, `%LOCALAPPDATA%\Open-Delay\` storage, and optional LAN ingest boundaries.
- `CHANGELOG.md` tracking project releases and unreleased changes.
- Expanded `.github/workflows/checks.yml` to run all remaining UI Playwright E2E suites (`test:dock`, `test:fit`, `test:select`, `test:overlay`, `test:ux:live`) and `cargo audit` against RustSec.

### Security

- Mirror keys are isolated from route configuration and API responses; Credential Manager is the default store and session-only storage is available.
- Server probes are bounded, restricted to public DNS results and approved ports, and pin the resolved address for each connection.
- Configured the Tauri updater to enforce signed version metadata (`plugins.updater.requireSignedVersion: true`) with a regression test in `scripts/test_release_metadata.py`.
- Extended NSIS uninstall cleanup with autostart removal and an expanded allowlist for Open-Delay files in `%LOCALAPPDATA%\Open-Delay\`.
- Included `PRIVACY.md`, `CHANGELOG.md`, and `.cargo/audit.toml` in the public source archive allowlist (`scripts/package_source.py`).

## [0.1.0] - 2026-11-29

### Added

- **Rust RTMP / E-RTMP engine** (`crates/rtmp`, `crates/core`, `crates/service`):
  - Byte-for-byte media relay with no transcoding and 0–600 s configurable delay.
  - *Instant* mode (pre-built history for immediate delay activation) and *Overlay* mode (build delay behind an overlay while live output continues).
  - *Dump* (drop the next N seconds of delayed output, GOP-aligned) and *Panic* (immediate live return without emitting delayed packets) controls.
  - Multi-route isolation with one independent route per encoder output and protected reconnects (no silent fallback to live).
  - Enhanced RTMP v1/v2 support (HEVC, AV1, VP9, Opus, FLAC, AC-3, E-AC-3, MP3, multitrack, aggregate messages) and live stream diagnostics against dated platform limits.
  - Preallocated temporary disk history ring (`history-<uuid>.ring`) cleaned up on exit.
  - Optional LAN ingest restricted to private RFC 1918 and link-local IPv4 peers and protected by a revocable per-machine secret.
  - On-demand Twitch `rtmps://` ingest directory lookup (`POST /api/v1/twitch/ingests`) with 5-minute in-memory caching.
  - Versioned local HTTP API (`/api/v1`) with SSE events, `Host`/`Origin` enforcement, and `X-OpenDelay-Token` session authentication.
- **Tauri 2 desktop app** (`desktop`): system tray, global hotkeys, Windows startup option, signed in-app updater with detached Ed25519/minisign verification, and NSIS installer with optional application-data removal.
- **Bilingual React + Vite UI** (`ui`, English and French): main workspace, compact OBS browser dock (`/dock`), customizable browser-source overlay (`/overlay`), setup assistant, interactive FAQ, and fluid motion transitions.
- **Stream Deck plugin** (`integrations/streamdeck`): six actions (*Set Delay*, *Go Live*, *Toggle Delay*, *Status*, *Dump*, *Panic*) for Stream Deck 7.1+.
- **Release and compliance tooling** (`scripts`): version validation, public source archive allowlist, third-party notices generation, and updater signature verification.
