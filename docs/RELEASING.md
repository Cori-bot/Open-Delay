# Windows releases and in-app updates

Repository: https://github.com/Cori-bot/Open-Delay. Stable updates are read from
`https://github.com/Cori-bot/Open-Delay/releases/latest/download/latest.json`.

## Signing keys

The Tauri public key is committed in `desktop/tauri.conf.json`. The private key
must remain outside Git and source archives. Keep a separate secure backup:
losing it prevents existing installations from trusting future updates.

Store the signing secrets in the protected **`release` environment** (SR4),
not as repository secrets. Only the `sign-and-release` job declares
`environment: release`; the `build` job never sees them.

1. **Settings → Environments → New environment** `release`.
2. **Required reviewers**: at least one maintainer (enable *Prevent
   self-review* when there are two or more). Every release run then waits for
   an explicit approval before any secret reaches the runner.
3. **Deployment branches and tags**: *Selected branches and tags*, with the
   single tag rule `v*`. Branches, pull requests and other tags cannot use it.
4. Add the environment secrets below, then **delete** the repository-level
   copies (Settings → Secrets and variables → Actions) so that no other job
   can read them.
5. **Settings → Rules → Rulesets**: protect `v*` tags (creation, update and
   deletion restricted to maintainers).

Secrets of the `release` environment:

- `TAURI_SIGNING_PRIVATE_KEY`: the private signing-key file contents.
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`: its password, empty when the key is unencrypted.

The private key lives **only** in these GitHub secrets and in the maintainer's
offline backup. It is never written to the repository, the runner workspace
or a source archive, and no script reads it: `cargo tauri bundle` receives it
through the environment of that single step.

**Exposure (SR4, AGY I21).** The workflow has two jobs on two runners.

1. `build` (`contents: read`, no environment, no secret) runs every
   third-party build: `npm ci`, the UI build, the tests, `scripts/notices.py`,
   Cargo build scripts and proc macros, `cargo tauri build --no-bundle`. It
   uploads a one-day run artifact: the **unsigned**
   `open-delay-desktop.exe`, `ui/dist/`, `dist/compliance/`, the Stream Deck
   package and `build-manifest.json` (commit, version, git blob id of
   `desktop/tauri.conf.json`, SHA-256 of the binary).
2. `sign-and-release` (`needs: build`, `environment: release`,
   `contents: write`) starts on a fresh runner from a fresh checkout of the
   tag. It runs no `npm`, no Cargo build of this project and no
   `beforeBuildCommand`, and restores no cache. Before any secret is exposed it
   installs Tauri CLI 2.12.3 (`cargo install --locked`, isolated root, version
   checked), then checks the artifact: same commit, same version, binary hash,
   and a `tauri.conf.json` whose git blob id equals the committed one
   (`git rev-parse HEAD:desktop/tauri.conf.json`) in this checkout and in the
   build job. `tauri bundle` runs `build.beforeBundleCommand`, so the job
   refuses a config that defines one. Only the expected, git-ignored outputs
   are copied into place, and `git status` must show no tracked change. The
   key presence check is a boolean (`secrets.TAURI_SIGNING_PRIVATE_KEY != ''`):
   the key itself only reaches `cargo tauri bundle --bundles nsis`, which
   Authenticode-signs while bundling, then writes the minisign `.sig`.

Remaining limits: the signing job still executes third-party code with the
key in its environment: the Tauri CLI (compiled from crates.io with its
locked dependencies, the same pinned version as the build job), the NSIS
toolchain and `nsis_tauri_utils` that Tauri downloads, and `signtool`. And
the signatures vouch for the binary the `build` job produced: a dependency
compromised there cannot read the keys, but it could still alter the
application it compiles. Reviewing dependency updates remains the defence
against that.

Updater signatures protect the downloaded update package. They are separate from
Windows Authenticode certificates (see below).

## Updater signature verification in CI (F5)

After packaging, `scripts/verify_updater_signature.py` checks the exact files
that will be published, using only the public key committed in
`desktop/tauri.conf.json` (`plugins.updater.pubkey`):

1. decodes the Tauri public key and `.sig` (base64 of minisign text) and checks
   that the signature key id matches the public key;
2. verifies the Ed25519 signature of the installer (`ED`: BLAKE2b-512 prehash,
   which Tauri uses; legacy `Ed`: raw file);
3. verifies the global signature of the trusted comment, then checks that its
   `file:` and `version:` match this installer and version;
4. checks that `latest.json` has this version, exactly one `windows-x86_64`
   entry, the release URL of this installer, and a `signature` byte-identical to
   the `.sig` file.

Ed25519 is implemented in pure Python (RFC 8032 verification, public data only),
so the runner needs no extra package. Any failure stops the job before the
artifact upload and before any GitHub release is created.
`scripts/test_verify_updater_signature.py` covers it with a throwaway test key
generated during the test, never the real key. The tests cover the RFC 8032
vector, a cross-check with `cryptography` when installed, an altered file, a
wrong key, an altered trusted comment and an inconsistent `latest.json`.

Check a local build the same way:

```powershell
python scripts/verify_updater_signature.py --installer target/release/bundle/nsis/Open-Delay_0.2.2_x64-setup.exe
python scripts/verify_updater_signature.py --installer dist/Open-Delay_0.2.2_x64-setup.exe --latest dist/latest.json --version 0.2.2 --repository Cori-bot/Open-Delay
```

## Authenticode (C-9, optional)

Without a certificate, the release workflow still builds and publishes. It
skips Authenticode, emits a warning and adds an "Authenticode: skipped" section
to the job summary. `release.json` records `"authenticode_signed": false`.
Windows SmartScreen then shows an unknown publisher on first installation.

**Main path: PFX certificate.** Add these secrets to the `release` environment:

- `WINDOWS_CERTIFICATE`: the base64-encoded `.pfx`
  (`[Convert]::ToBase64String([IO.File]::ReadAllBytes('cert.pfx'))`).
- `WINDOWS_CERTIFICATE_PASSWORD`: its password.
- Optional repository variable `WINDOWS_TIMESTAMP_URL`: your CA's RFC 3161
  server. The default is `http://timestamp.digicert.com`.

The workflow imports the PFX into the runner's user certificate store and
deletes the PFX file immediately. It requires exactly one code-signing
certificate with its private key, not expired. It then passes Tauri's native
settings through a `--config` override: `bundle.windows.certificateThumbprint`,
`digestAlgorithm: sha256`, `timestampUrl` and `tsp: true`. With these, Tauri
runs `signtool /fd sha256 /tr <url> /td sha256`. `tauri.conf.json` stays
without signing settings, so local builds are unchanged.

Order: during `cargo tauri bundle`, Tauri Authenticode-signs the application
executable, the uninstaller and the NSIS installer **before** it writes the
updater `.sig`. The minisign signature therefore covers the final signed
installer, and the F5 step verifies it afterwards. Then
`signtool verify /pa /tw` and `Get-AuthenticodeSignature` check both the app
and the installer, including the expected thumbprint and the presence of a
timestamp. Every certificate imported from the PFX (the code-signing
certificate and any CA it carries) is recorded right after the import, before
any check (AGY I22). An `always()` step then removes each one from the user
stores, with its private key, and deletes the override file, even when a check
of the import step failed. A removal that fails fails the job.

Getting a certificate is a maintainer action. Since June 2023, publicly trusted
code-signing keys must be stored on hardware (HSM or token), so an exportable
PFX is mostly available from cloud-HSM offers. Options:

- **Azure Trusted Signing / Artifact Signing** (alternative, not wired in): an
  Azure account with identity validation and a certificate profile. Configure
  `bundle.windows.signCommand` with `artifact-signing-cli -e <endpoint>
  -a <account> -c <profile> -d Open-Delay %1` through the same `--config`
  override. Pass the `AZURE_CLIENT_ID`, `AZURE_TENANT_ID` and
  `AZURE_CLIENT_SECRET` secrets, or use OIDC federation, then keep the same
  verification step.
- An OV/EV certificate from a CA whose cloud signing tool works with
  `signCommand`. Use the PFX path above only if the CA delivers a PFX.

### Free options, and what does not work

- **Self-signed certificate: no.** Windows does not trust it, so SmartScreen
  shows the same warning. Users would have to import the certificate
  themselves, which is worse than the warning.
- **SignPath Foundation (free for open source): not eligible today.** Its terms
  (https://signpath.org/terms) require an OSI-approved license with no
  commercial dual license. The Open-Delay license
  (`LicenseRef-OpenDelay-NoSale-1.0`, source-available, no sale) does not meet
  this. If the project ever moves to an OSI license, apply at
  https://signpath.org/apply. SignPath then requires MFA for every member, a
  manual approval of each release, signing from the CI build, and a "Code
  signing policy" page. The publisher shown is "SignPath Foundation", not
  Open-Delay.
- **Free without a certificate: build SmartScreen reputation.**
  - Keep the same installer name and the same download source (GitHub
    Releases).
  - Submit each new installer as a false positive at
    https://www.microsoft.com/wdsi/filesubmission ("Software developer").
  - Publish to winget (`microsoft/winget-pkgs`).
  - The warning goes away as downloads build up. Users can click "More info →
    Run anyway" in the meantime. The release page and the README say so.
- **Cheapest paid option:** Azure Trusted Signing / Artifact Signing (about
  10 USD per month, identity validation required), wired as above.

## Publish a version

1. Update `[workspace.package].version` in `Cargo.toml`, `desktop/tauri.conf.json`,
   `ui/package.json` and the root entries in `ui/package-lock.json`. Refresh
   `Cargo.lock`. The Stream Deck plugin has its own independent version.
2. Commit the verified source. Run the checks before tagging.
3. Push a stable tag matching those versions, for example `v0.2.0`.

`Windows signed release` verifies versions, runs UI/Rust/plugin checks and builds
the unsigned binary in its `build` job. Its `sign-and-release` job bundles the
NSIS installer with pinned Tauri CLI 2.12.3 and signs updater artifacts. It
applies Authenticode first when it is configured. It then packages the
installer, detached signature, source ZIP, Stream Deck plugin, `latest.json`,
`release.json` and `SHA256SUMS.txt`. Finally it verifies the updater signature
and `latest.json` cryptographically (F5).

Only after all checks and artifacts succeed does it create a draft GitHub
release. All assets are uploaded before publication. Failed uploads leave the
release in draft state; rerunning the workflow can replace assets in that draft.
Published releases are immutable to this workflow: create a new version to fix one.
The manual workflow entry accepts an existing matching tag for retries.

The checks and release jobs pin third-party actions by verified commit. Review
dependency and action updates before changing those references. Updater
signing secrets are only exposed to the bundling step (the presence check
receives a boolean). Authenticode secrets are only exposed to the certificate
import step, placed right before bundling; the imported certificates are
removed by an `always()` step. Both live in the `release` environment: never exposed to pull-request
jobs, and every run waits for a reviewer.

## Build locally

From the repository root, set `TAURI_SIGNING_PRIVATE_KEY` to the path or contents
of your private key and set `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` as appropriate.
Do not put either value in a committed `.env` file or shell transcript.

```powershell
npm --prefix ui ci
npm --prefix integrations/streamdeck ci
npm --prefix integrations/streamdeck run pack
Set-Location desktop
cargo tauri build --bundles nsis -- --locked
Set-Location ..
python scripts/package_release.py --repository Cori-bot/Open-Delay --tag v0.2.0
```

Artifacts are collected in `dist/`. Packaging fails if the native executable
embeds stale UI assets, application versions disagree, or the detached updater
signature is missing or malformed. The packaging script checks the signature
envelope, `verify_updater_signature.py` checks it cryptographically (see F5),
and the Tauri updater checks it again before installation. Local research,
temporary files, signing keys and agent state are excluded from the source
archive.

## App behavior

The desktop UI checks for a newer stable version through the Rust updater bridge.
Only the update returned by the signed-manifest flow is installed; the webview
cannot supply an arbitrary download URL. Installation requires the user action
and is refused while any streaming output is connected. Downloads show progress
and failures remain visible. The local engine stops before Windows starts the
installer, then the app restarts through the updater.

A full end-to-end replacement test needs two signed versions installed in a
Windows test environment. Unit checks and successful package signing do not by
themselves prove an installed application's upgrade path.

## Performance benchmark (C-12)

`scripts/bench.py` measures the CPU, memory and history use of
`open-delay-service` (release build) with 1080p30 6 Mb/s routes and a 30 s
delay. Run it before a release that touches the media path:

```powershell
cargo build --release -p open-delay-service
python scripts/bench.py --ffmpeg C:\path\to\ffmpeg.exe
python scripts/bench.py --ffmpeg C:\path\to\ffmpeg.exe --duration 60 --routes 4
```

docs/BENCHMARK.md describes the method and gives the measured figures.
