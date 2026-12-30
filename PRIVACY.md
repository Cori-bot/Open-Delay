# Privacy policy

Open-Delay is a local Windows application designed to run without an account, activation, telemetry, analytics, or cloud backend.

## No telemetry or accounts

- Open-Delay does not create or require user accounts.
- It collects no usage analytics, telemetry, crash reports, advertising identifiers, or behavioral metrics.
- There is no Open-Delay server or cloud service receiving data from your machine.

## Stream keys and mirror credentials

- The primary stream key stays in OBS or your encoder. Open-Delay relays it in memory to the configured primary destination; it is not saved by Open-Delay, logged, or returned by the API, SSE, support report, or backup.
- Route and mirror configuration stores only server URLs. URLs containing credentials, query strings, fragments, or path segments that look like stream keys are rejected by validation.
- A mirror needs its own destination key. By default it is saved in the per-user Windows Credential Manager (`SecretStore`); the **Session only (RAM)** option keeps it only in engine memory and loses it when the engine exits. Mirror keys are never included in route, status, diagnostic, or backup responses. Changing a mirror URL or importing its route requires entering the key again.
- If you configure a plain `rtmp://` destination, the stream key travels unencrypted between Open-Delay and that server. Open-Delay flags such routes via `cleartext_transport` and prefers `rtmps://`.

## Complete inventory of outbound network requests

Open-Delay makes **no** background requests at startup, during status polling, or over SSE. Outbound network traffic is limited to configured stream relays and the following explicit actions:

1. **RTMP/RTMPS relay to your configured destinations**: Media and your encoder's session are relayed byte for byte solely to the enabled destination server URLs you configured.
2. **Twitch ingest directory (`GET https://ingest.twitch.tv/ingests`)**: Sent only when you explicitly load Twitch servers (via authenticated `POST /api/v1/twitch/ingests` or online Twitch discovery). It uses verified TLS, sends no cookies, token, stream key or user data, times out after 6 s, caps the response at 256 KiB and caches valid RTMPS templates in memory for 5 minutes. Errors are never cached.
3. **Public server latency probe (`POST /api/v1/servers/probe`)**: Sent only after you request a probe. It performs bounded TCP/TLS and RTMP handshake connections to selected public RTMP(S) server URLs, with public DNS answers pinned to the socket, limits on concurrency, ports and attempts. It does not send stream keys, authenticate, publish, or measure bandwidth. Local OBS catalogue/profile discovery makes no network request.
4. **Desktop app updates (GitHub Releases)**: Available only in the desktop app (never in the standalone `open-delay-service` binary), triggered by explicit user action under **Settings → Updates**. It fetches the update manifest and installer over HTTPS. Packages are cryptographically verified with the embedded public key before installation (see [docs/RELEASING.md](docs/RELEASING.md)).

## Local storage

Application data is stored locally under `%LOCALAPPDATA%\Open-Delay\`:

| File | Purpose |
|---|---|
| `config.json` | Preferences, route server URLs (no stream keys), and (when LAN ingest is used) `lan_secret`. Corrupt files are quarantined as `config.json.bad-<ms>-<uuid>`; atomic writes use temporary `config.tmp-<pid>-<uuid>` files. |
| Windows Credential Manager | Mirror destination keys configured for the default `credential_manager` storage mode. These credentials are managed separately from files in the application data directory. |
| `overlay.json` | Managed overlay styling configuration. Corrupt files are quarantined as `overlay.json.bad-<uuid>`; atomic writes use temporary `overlay.tmp-<uuid>` files. |
| `runtime.json` | Currently bound local API base URL and RTMP port so local integrations can discover the engine. |
| `instance.lock` | Lock file ensuring two engine instances cannot share the same data directory. |
| `history-<uuid>.ring` | Temporary preallocated disk history ring holding delayed media. Deleted on clean exit; abandoned ring files are cleaned up on the next startup. |
| `logs/open-delay.log*` | Persistent redacted rotating logs (2 MiB per file, up to 3 rotated files); may include operational errors and event summaries, never stream keys or the LAN secret. |
| `last-stream.json` | Bounded summary of the most recent stream session, for local display and diagnostics; no stream key. |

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
- `GET /api/v1/diagnostics` returns bounded, redacted logs with no stream keys or LAN secrets. `GET /api/v1/support-report` creates a local text report containing version, system/engine state, last-stream summary and a bounded redacted log tail; it is not uploaded or sent anywhere by Open-Delay.
- Backups exported from `GET /api/v1/backup/export` include preferences, routes and overlay configuration, but no stream keys, mirror keys, or LAN secret. Import and reset are local operations and are refused while streaming.

## Alerts and validation limits

Incident sounds and desktop notifications are local and optional; their defaults are configured in Settings. No alert event is sent to a cloud service. The optional low-level Windows keyboard hook runs locally; full-screen elevated applications or anti-cheat software can still block it.

OBS profile discovery reads local OBS configuration. The `?bandwidthtest=true` publish flag is detected and relayed unchanged; it does not mean Open-Delay measured throughput. Current latency probes report handshake RTT only. CI and loopback/simulated-server tests do not qualify real Twitch or other platform ingest, long public sessions, anti-cheat behavior, or physical Stream Deck hardware. Use private tests before a public stream.

## Third-party platforms and reporting

When you relay a stream to a third-party platform (Twitch, YouTube, Kick, TikTok, Restream, or a custom RTMP server) or fetch Twitch's ingest list, that service's own privacy policy applies.

To report a privacy or security issue, follow [SECURITY.md](SECURITY.md). See also [README.md](README.md) and [LICENSE](LICENSE).
