# CLAUDE.md

Guidance for AI coding agents working on Open-Delay (Windows stream delay: Rust RTMP engine, Tauri 2 desktop app, React UI, Stream Deck plugin).

## Repository map

| Path | Role |
|---|---|
| `crates/rtmp` | RTMP handshake, chunks, AMF0 (no session logic) |
| `crates/core` | Delay state machine, commands, config, disk history ring |
| `crates/service` | Engine: ingest, upstream relay and isolated mirrors, scheduling, local HTTP API (`/api/v1`), logs and diagnostics |
| `desktop` | Tauri 2 shell: tray, global hotkeys, updater, engine lifecycle |
| `ui` | React + Vite: app, OBS dock (`/dock`), overlay (`/overlay`) |
| `integrations/streamdeck` | Stream Deck plugin (Node 24 runtime) |
| `scripts` | Release packaging, notices/SBOM, updater signature check, benchmark; Python `test_*.py` |
| `tests` | Loopback media E2E scripts (need FFmpeg) |
| `docs` | `API.md`, `RELEASING.md`, `guides/` |

## Commands

Run from the repository root. These mirror `.github/workflows/checks.yml`.

```powershell
python scripts/release_metadata.py
python -m unittest discover -s scripts -p "test_*.py"
npm --prefix ui ci
npm --prefix ui run lint
npm --prefix ui test
npm --prefix ui run build
cargo build --locked -p open-delay-service
# The next three need the UI build and the service binary above:
npm --prefix ui run test:updates
npm --prefix ui run test:overlay:live
npm --prefix ui run test:app
python scripts/notices.py
cargo fmt --all -- --check
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo check --locked -p open-delay-desktop
npm --prefix integrations/streamdeck ci
npm --prefix integrations/streamdeck test
npm --prefix integrations/streamdeck run validate
npm --prefix ui audit --omit=dev
```

Type check only: `cd ui && npx tsc --noEmit -p .`. Engine alone: `cargo run -p open-delay-service -- --data-dir .local/dev --ui-dir ui/dist`. Desktop dev: `cd desktop && cargo tauri dev` (needs `cargo install tauri-cli --version 2.12.3 --locked`).

## Conventions

- UI text is bilingual: every user-facing string goes through `t('fr', 'en')`. Never add a one-language string.
- The HTTP API is versioned under `/api/v1`. Authenticated routes need the session token in `X-OpenDelay-Token`; `health`, `session` and `overlay-status` are public. Document changes in `docs/API.md`.
- The primary OBS stream key stays in OBS and is never stored, logged or sent to the API. Mirror keys are the explicit exception: Windows Credential Manager by default, or session-only memory. Never include any key in logs, errors, route/status/backup responses or tests.
- Media is relayed without transcoding. Delay state is reported from measured output (`effective_delay_ms`), never from the requested target.
- A route error must not be swallowed or affect other routes. No silent fallback to live when a delay cannot be sustained.
- No background network requests. Explicit Twitch discovery fetches Twitch's ingest list; explicit server probes make bounded pinned TCP/TLS and RTMP-handshake connections to public selected URLs. OBS catalogue/profile discovery is local. Normal enabled destination relays are the configured stream traffic.
- Drain is enabled by default only for confirmed OBS stop signals; ambiguous disconnects do not drain. Panic can stop an active drain immediately; other media commands are refused while draining.
- Keep changes surgical. Add a test with any protocol, timeline, capacity or concurrency fix. Do not edit lockfiles by hand.

## Pitfalls

- Windows only: paths, the `%LOCALAPPDATA%/Open-Delay/` data dir, WebView2, NSIS. Use PowerShell syntax in docs.
- Ports are allocated by the OS and persisted. Never hard-code or assume a port; read `status.endpoints` or `runtime.json`. Two instances cannot share one `--data-dir`.
- Build the installer with `cd desktop && cargo tauri build --bundles nsis`, not plain `cargo build`. `createUpdaterArtifacts` is on, so it needs `TAURI_SIGNING_PRIVATE_KEY` (and `_PASSWORD`); for a local build without them, override the config to disable it.
- Never run the installer while testing. Update tests use an isolated browser against a simulated engine.
- Updater signing keys live only in the CI `release` environment secrets. Never commit them or read them in scripts. See `docs/RELEASING.md`.
- E2E scripts (`ui/tests/*.e2e.mjs`) need `ui/dist` and a built `open-delay-service`. `tests/*.py` need a trusted FFmpeg you provide; never stream to a real platform from a test.
- `scripts/package_source.py` holds the allowlist of the source archive: update it when adding top-level files or folders.
- The license forbids selling the software. Do not add code, assets or dependencies under a license that conflicts with it.
