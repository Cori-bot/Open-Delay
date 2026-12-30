# Releasing

How to publish a Windows release and in-app update from this repository. Forks must set their own keys and URLs (see [Forking](#forking)).

The official repository is https://github.com/Cori-bot/Open-Delay. Stable updates are read from `https://github.com/Cori-bot/Open-Delay/releases/latest/download/latest.json`.

## Windows dependency checks

Pushes, pull requests and release builds run the same RustSec checks. The release build checks the tagged source before compiling. Signing depends on that build succeeding. There is no scheduled scan.

Run these commands from the repository root on Windows x64 with the MSVC Rust toolchain and Python 3.13.

```powershell
cargo install --locked cargo-audit --version 0.23.0
python scripts/tauri_updates.py
python scripts/audit_windows.py
```

The Tauri report lists available updates without installing them. The global audit covers all of `Cargo.lock`. Vulnerabilities anywhere in the lockfile block the build. Every RustSec warning affecting the Windows desktop build also blocks it, including unmaintained dependencies and withdrawn versions. Warnings limited to other targets or development dependencies remain visible in the global report.

If dependency resolution or the audit fails, correct the underlying issue and rerun the checks before publishing. Use `cargo tree --locked -p open-delay-desktop --target x86_64-pc-windows-msvc -e normal,build -i NAME@VERSION` to trace a flagged dependency.

## Publish a version

1. Set the same version in `[workspace.package].version` of `Cargo.toml`, `desktop/tauri.conf.json`, `ui/package.json` and the root entries of `ui/package-lock.json`. Refresh `Cargo.lock`. The Stream Deck plugin has its own independent version.
2. Commit, and run the checks from [CLAUDE.md](../CLAUDE.md) before tagging.
3. Push a stable tag matching those versions, for example `v0.1.0`.

The `Windows signed release` workflow (`.github/workflows/release.yml`):

- `build` job (no secret, `contents: read`): verifies versions, runs UI, Rust and plugin checks, builds the unsigned binary and uploads a one-day run artifact (binary, `ui/dist/`, `dist/compliance/`, Stream Deck package, `build-manifest.json`).
- `sign-and-release` job (protected `release` environment): starts on a fresh runner and checkout of the tag, runs no `npm` or project Cargo build, and restores no cache. Before any secret is exposed it checks the artifact (same commit, same version, binary hash, `tauri.conf.json` identical to the committed one). It then bundles the NSIS installer with the pinned Tauri CLI and signs the updater artifacts, applying Authenticode first when configured.
- It packages the installer, detached `.sig`, source ZIP, Stream Deck plugin, `latest.json`, `release.json` and `SHA256SUMS.txt`, then verifies the updater signature and `latest.json` cryptographically.
- Only when everything succeeds is a **draft** GitHub release created, with all assets uploaded before publication. A failed upload leaves the draft; rerunning can replace its assets. Published releases are immutable to this workflow: ship a new version to fix one. Manual runs (`workflow_dispatch`) accept an existing matching tag for retries.

Third-party actions are pinned by commit. Review dependency and action updates before changing those references.

## Signing keys and secrets

The Tauri updater **public key** is committed in `desktop/tauri.conf.json` (`plugins.updater.pubkey`). The **private key** must stay outside Git and source archives, with a separate secure backup: losing it prevents existing installations from trusting future updates.

Store signing secrets in a protected **`release`** GitHub environment, not as repository secrets. Only `sign-and-release` declares it.

1. **Settings -> Environments -> New environment** named `release`.
2. **Required reviewers**: at least one maintainer (enable *Prevent self-review* with two or more). Every run then waits for approval before any secret reaches the runner.
3. **Deployment branches and tags**: *Selected branches and tags* with the single tag rule `v*`.
4. Add the environment secrets below, then delete any repository-level copies.
5. **Settings -> Rules -> Rulesets**: protect `v*` tags (creation, update and deletion restricted to maintainers).

| Secret | Content |
|---|---|
| `TAURI_SIGNING_PRIVATE_KEY` | Contents of the private updater key |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Its password (empty if unencrypted) |
| `WINDOWS_CERTIFICATE` | Optional: base64 of the Authenticode `.pfx` |
| `WINDOWS_CERTIFICATE_PASSWORD` | Optional: its password |

Optional repository variable `WINDOWS_TIMESTAMP_URL`: your CA's RFC 3161 server (default `http://timestamp.digicert.com`).

The private key lives only in these secrets and in the maintainer's offline backup. No script reads it: `cargo tauri bundle` receives it through the environment of that single step.

Remaining limit: the signing job still runs third-party code with the key in its environment (the pinned Tauri CLI built from crates.io with locked dependencies, the NSIS toolchain Tauri downloads, and `signtool`). Signatures also vouch for the binary the `build` job produced: a compromised dependency there cannot read keys but could alter the app it compiles. Reviewing dependency updates is the defense.

## Updater signature verification

After packaging, `scripts/verify_updater_signature.py` checks the exact files to be published, using only the committed public key:

1. decodes the public key and `.sig` and checks the key id matches;
2. verifies the Ed25519 signature of the installer (BLAKE2b-512 prehash `ED`, as Tauri uses; legacy `Ed` raw file);
3. verifies the global signature of the trusted comment, then checks its `file:` and `version:`;
4. checks `latest.json`: this version, exactly one `windows-x86_64` entry, the release URL of this installer, and a `signature` identical to the `.sig`.

Ed25519 is implemented in pure Python (public data only), so the runner needs no extra package. Any failure stops the job before the artifact upload and before any release is created. `scripts/test_verify_updater_signature.py` covers it with a throwaway key generated during the test. Check a local build the same way:

```powershell
python scripts/verify_updater_signature.py --installer target/release/bundle/nsis/Open-Delay_0.1.0_x64-setup.exe
python scripts/verify_updater_signature.py --installer dist/Open-Delay_0.1.0_x64-setup.exe --latest dist/latest.json --version 0.1.0 --repository Cori-bot/Open-Delay
```

## Authenticode and SmartScreen

Authenticode is optional. Without a certificate the workflow still builds and publishes, skips Authenticode with a warning, and records `"authenticode_signed": false` in `release.json`. Windows SmartScreen then shows "unknown publisher" on first installation: users click **More info -> Run anyway**, after checking the file against `SHA256SUMS.txt`. The README says so.

**With a PFX certificate.** Add `WINDOWS_CERTIFICATE` and `WINDOWS_CERTIFICATE_PASSWORD` (`[Convert]::ToBase64String([IO.File]::ReadAllBytes('cert.pfx'))`). The workflow imports the PFX into the runner's user store and deletes the file at once, requires exactly one valid code-signing certificate with its private key, and passes Tauri's native settings through a `--config` override (`bundle.windows.certificateThumbprint`, `digestAlgorithm: sha256`, `timestampUrl`, `tsp: true`). `tauri.conf.json` itself stays without signing settings, so local builds are unchanged. During `cargo tauri bundle`, Tauri signs the executable, uninstaller and installer **before** it writes the updater `.sig`, so the minisign signature covers the final signed installer. `signtool verify /pa /tw` and `Get-AuthenticodeSignature` then check app and installer, including thumbprint and timestamp. Every imported certificate is recorded before any check and removed (with its private key) by an `always()` step.

Since June 2023, publicly trusted code-signing keys must live on hardware, so an exportable PFX is mostly available from cloud-HSM offers. Another path is **Azure Trusted Signing / Artifact Signing** (not wired in): configure `bundle.windows.signCommand` with `artifact-signing-cli` through the same `--config` override and pass the Azure credentials (or OIDC), keeping the same verification step.

**Free options and what does not work.**

- A self-signed certificate does not help: Windows does not trust it.
- SignPath Foundation requires an OSI-approved license; this project's source-available license does not qualify.
- Build SmartScreen reputation instead: keep the installer name and download source (GitHub Releases), submit each installer as a false positive at https://www.microsoft.com/wdsi/filesubmission ("Software developer"), and publish to winget (`microsoft/winget-pkgs`). The warning fades as downloads accumulate.

## Build locally

Set `TAURI_SIGNING_PRIVATE_KEY` (path or contents) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` in your shell. Never put them in a committed `.env` file or transcript.

```powershell
npm --prefix ui ci
npm --prefix integrations/streamdeck ci
npm --prefix integrations/streamdeck run pack
Set-Location desktop
cargo tauri build --bundles nsis -- --locked
Set-Location ..
python scripts/package_release.py --repository Cori-bot/Open-Delay --tag v0.1.0
```

Artifacts are collected in `dist/`. Packaging fails if the executable embeds stale UI assets, versions disagree, or the detached updater signature is missing or malformed. Local research, temporary files, signing keys and agent state are excluded from the source archive (allowlist in `scripts/package_source.py`).

## In-app update behavior

The desktop UI checks for a newer stable version through the Rust updater bridge. Only the update returned by the signed-manifest flow is installed; the webview cannot supply a download URL. Installation needs a user action and is refused while any output is connected. Downloads show progress and failures stay visible. The engine stops before Windows starts the installer, then the app restarts through the updater.

A full end-to-end replacement test needs two signed versions installed in a Windows test environment; unit checks and successful signing do not prove an installed app's upgrade path.

## Benchmark

`scripts/bench.py` measures CPU, memory and history use of `open-delay-service` (release build) with 1080p30 6 Mb/s routes and a 30 s delay. Run it before a release that touches the media path:

```powershell
cargo build --release -p open-delay-service
python scripts/bench.py --ffmpeg C:\path\to\ffmpeg.exe
python scripts/bench.py --ffmpeg C:\path\to\ffmpeg.exe --duration 60 --routes 4
```

## Forking

To publish your own builds:

1. Generate your own updater key pair with `cargo tauri signer generate` and replace `plugins.updater.pubkey` in `desktop/tauri.conf.json`.
2. Point `plugins.updater.endpoints` (and the `--repository` arguments above) at your repository.
3. Change `identifier` and `productName` in `desktop/tauri.conf.json`, and do not present your builds as official Open-Delay releases ([license](../LICENSE), section 5).
4. Create the `release` environment and secrets as described above.
