# Privacy policy

Open-Delay is a local Windows application designed to run without an account, activation, telemetry, analytics, or cloud backend.

## No telemetry or accounts

- Open-Delay does not create or require user accounts.
- It collects no usage analytics, telemetry, crash reports, advertising identifiers, or behavioral metrics.
- There is no Open-Delay server or cloud service receiving data from your machine.

## Stream keys

- Stream keys are **never** stored on disk, **never** written to logs, and **never** exposed through the local HTTP API, SSE events, or diagnostics.
- Route configuration keeps only the server URL (for example `rtmps://ingest.global-contribute.live-video.net/app`). URLs containing credentials, query strings, fragments, or path segments that look like stream keys (known key prefixes of 12 characters or more, or high-entropy segments of 19 characters or more) are rejected by route validation.
- Your stream key stays inside your encoder (OBS Studio, Streamlabs Desktop, etc.) and passes through memory only when relaying the RTMP/RTMPS connection to the destination server you configured.
- If you configure a plain `rtmp://` destination, the stream key travels unencrypted between Open-Delay and that server. Open-Delay flags such routes via `cleartext_transport` and prefers `rtmps://`.

## Complete inventory of outbound network requests

Open-Delay makes **no** background requests at startup, during status polling, or over SSE. The only outbound network requests are:

1. **RTMP/RTMPS relay to your configured destinations**: Media and your encoder's session are relayed byte for byte solely to the enabled destination server URLs you configured.
2. **Twitch ingest directory (`GET https://ingest.twitch.tv/ingests`)**: Sent **only** when you explicitly click to load Twitch servers (via authenticated `POST /api/v1/twitch/ingests`, implemented in [crates/service/src/twitch.rs](crates/service/src/twitch.rs)). It uses verified TLS (`webpki-roots`), sends only `User-Agent: Open-Delay`, `Accept: application/json`, `Accept-Encoding: identity`, and `Connection: close` (no cookies, tokens, stream keys, or user data), times out after 6 s, caps the response at 256 KiB, keeps only valid `rtmps://` templates, and caches the result in memory for 5 minutes. Errors are never cached.
3. **Desktop app updates (GitHub Releases)**: Available only in the desktop app (never in the standalone `open-delay-service` binary), and triggered only by explicit user action under **Settings → Updates**. It fetches the update manifest over HTTPS from `https://github.com/Cori-bot/Open-Delay/releases/latest/download/latest.json` and downloads the Windows installer from GitHub Releases over HTTPS. Packages are verified cryptographically with the public key embedded in [desktop/tauri.conf.json](desktop/tauri.conf.json) before installation (see [docs/RELEASING.md](docs/RELEASING.md)).

## Local storage

Application data is stored locally under `%LOCALAPPDATA%\Open-Delay\`:

| File | Purpose |
|---|---|
| `config.json` | Preferences, route server URLs (no stream keys), and (when LAN ingest is used) `lan_secret`. Corrupt files are quarantined as `config.json.bad-<ms>-<uuid>`; atomic writes use temporary `config.tmp-<pid>-<uuid>` files. |
| `overlay.json` | Managed overlay styling configuration. Corrupt files are quarantined as `overlay.json.bad-<uuid>`; atomic writes use temporary `overlay.tmp-<uuid>` files. |
| `runtime.json` | Currently bound local API base URL and RTMP port so local integrations can discover the engine. |
| `instance.lock` | Lock file ensuring two engine instances cannot share the same data directory. |
| `history-<uuid>.ring` | Temporary preallocated disk history ring holding delayed media. Deleted on clean exit; abandoned ring files are cleaned up on the next startup. |

The UI also stores lightweight display state in browser/WebView2 `localStorage` (such as selected interface language `open-delay.language` and whether the welcome tour has been dismissed `open-delay.intro-v1`).

When you uninstall Open-Delay (outside an upgrade), the NSIS uninstaller hook ([desktop/installer-hooks.nsh](desktop/installer-hooks.nsh)) removes the per-user Windows autostart entry (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` `"Open-Delay"`). When you also check **Delete the application data**, it removes Open-Delay's own files from `%LOCALAPPDATA%\Open-Delay\` (the files listed above, plus `last-stream.json`, `last-stream.tmp-*`, and `logs\open-delay.log*` if present), ignores junctions or symbolic links (including `logs`), and removes each folder only once empty. Unrelated files placed in that directory are left untouched.

## Optional LAN input

LAN ingest (`lan_ingest`) is **disabled by default**. Even when enabled, the local HTTP API, OBS dock, and overlay remain bound strictly to loopback (`127.0.0.1`).

When enabled at engine startup:

- The RTMP ingest listener accepts connections only from loopback, RFC 1918 private IPv4 ranges (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), and IPv4 link-local addresses (`169.254.0.0/16`). Public IPv4, CGNAT (`100.64.0.0/10`), and IPv6 peers are refused before any byte is read.
- Non-loopback encoders must include the per-machine secret in the RTMP application name (`<local_app>~<lan_secret>`). You can revoke and replace this secret at any time via `POST /api/v1/lan/regenerate`, which immediately disconnects LAN publishers using the old secret.
- The LAN secret is never returned in `status`, SSE events, `commands`, `preferences`, `diagnostics`, `overlay-status`, or logs.
- Because RTMP is not encrypted, media and the LAN secret travel in clear text on your local network. Enable LAN input only on a trusted private network.

## Local API and diagnostics

- Local API v1 enforces `Host`, `Origin`, and `X-OpenDelay-Token` session authentication (except public `health`, `session` with a local `Origin`, and redacted `overlay-status`). Full details and threat model are documented in [docs/API.md](docs/API.md).
- `GET /api/v1/diagnostics` returns bounded, redacted logs with no stream keys or LAN secrets.

## Third-party platforms and reporting

When you relay a stream to a third-party platform (Twitch, YouTube, Kick, TikTok, Restream, or a custom RTMP server) or fetch Twitch's ingest list, that service's own privacy policy applies.

To report a privacy or security issue, follow [SECURITY.md](SECURITY.md). See also [README.md](README.md) and [LICENSE](LICENSE).
