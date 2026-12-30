# Open-Delay local API v1

The engine listens on loopback only. Ports are allocated by the OS on first launch, then remembered. Read `%LOCALAPPDATA%/Open-Delay/runtime.json` (or the native `service_info` command in the desktop app) and `status.endpoints`; never assume a fixed port. The desktop window is served from bundled files.

## Authentication

`GET /api/v1/session` with an `Origin` equal to the API's local origin returns `{token, instance_id}`. A same-origin browser is also admitted through `Sec-Fetch-Site: same-origin`. Send the token in the `X-OpenDelay-Token` header, never in a URL or file.

- `Host` must be `127.0.0.1:<port>` or `localhost:<port>` (the bound port), otherwise `403`.
- Accepted origins: the API's local origin (`127.0.0.1` or `localhost`), Tauri origins (`tauri://localhost`, `http(s)://tauri.localhost`) and, in debug builds only, the Vite dev server on `:5173`. Any other `Origin`, and any `/api/` request marked `Sec-Fetch-Site: cross-site` without `Origin`, gets `403`. Missing or wrong token: `401`.
- Only `health`, `session` and `overlay-status` are public. Three separate quotas (authenticated, public, `overlay-status`) of 120 `/api/` requests per second each; beyond that `429`. CORS preflight `OPTIONS` requests count toward no quota and answer `204` with `Access-Control-Max-Age: 600`.
- The token is compared in constant time (SHA-256 digests). Request bodies are limited to 64 KiB.
- Every response, refusals included, carries `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY` and a same-origin CSP. Responses to an admitted `Origin` carry CORS headers, `401` and `429` included, so the window can read the refusal and renew its session.

### Threat model

- **Protected:** a web page open in a browser (including via DNS rebinding) cannot read or drive the engine: it cannot obtain the token (`session` requires a local `Origin`) nor send it.
- **Not protected:** a local process of the same user can call `session` with a forged `Origin`, read `runtime.json` or process memory. It already has access to Open-Delay's files. Defending against that belongs to the OS (accounts, antivirus).
- The desktop window CSP allows `connect-src http://127.0.0.1:*` because the API port is chosen at startup. Every request is still subject to the token and `Host`/`Origin` checks. The CSP served by the API (dock, overlay) stays `connect-src 'self'`.
- LAN ingest: see [LAN input](#lan-input). Stream and secret are in clear text; trusted private networks only.

## Errors

Engine errors are JSON `{success:false, message}` (plus `reason` when there is one):

| Status | `reason` | Case |
|---|---|---|
| `400` | `invalid_command` (`commands`) or `invalid_body` (other JSON POSTs) | Malformed body: invalid JSON, unknown `action`, missing required field, unknown field (a typo such as `route_id` for `route_ids`), wrong type. `detail` carries the extractor's explanation |
| `415` | same | `Content-Type` missing or not `application/json` |
| `413` | same | Body over 64 KiB |
| `422` | `invalid_route`, `invalid_preferences` | Value refused by validation; `message` (English) names the rule |
| `404` | `unknown_route` | Unknown route (deletion) |
| `409` | `route_connected`, `stream_active`, `routes_conflict`, `preferences_conflict` | State conflict: route connected, stream active, configuration changed meanwhile (re-read, retry) |
| `503` | `shutting_down` | The engine is stopping |

## Endpoints

| Method | Path | Auth | Contract |
|---|---|---|---|
| GET | `/api/v1/health` | public | `{name, version, instance_id}` |
| GET | `/api/v1/session` | public, local `Origin` required | `{token, instance_id}` |
| GET | `/api/v1/status` | token | Status snapshot (below); `500` if the controller is unavailable |
| GET | `/api/v1/events` | token | SSE `event: status`, initial snapshot, increasing sequences, 15 s keepalive; closed on shutdown |
| POST | `/api/v1/commands` | token | Identified command; answer `{success, reason, message, status, results}`. HTTP 200 even on refusal; `500` with `reason:"config_not_saved"` (command executed, configuration not saved); `400`/`415` `invalid_command` for a malformed body |
| GET/POST | `/api/v1/routes` | token | Read `{routes, revision}`; POST a complete route to add or edit, answer `{success, routes, revision}`. Bad body or unknown field `400 invalid_body`; refused value `422 invalid_route`; connected route `409 route_connected`; concurrent edit `409 routes_conflict`; disk write failure `500` |
| DELETE | `/api/v1/routes/{id}` | token | Delete while not streaming. The `twitch` route cannot be deleted (`422`); unknown `404`; connected `409` |
| GET/POST | `/api/v1/preferences` | token | GET returns preferences (no `lan_secret`) with an `ETag`. POST is the full preferences object, conditional with `If-Match` (or a `revision` field); answer `{success, restart_required, revision, preferences}`. A sent `lan_secret` is ignored. Unknown field (also inside `hotkeys`) `400 invalid_body`; refused value `422 invalid_preferences`; port, mode, LAN or budget change while streaming `409 stream_active`; stale revision `409 preferences_conflict`. Loading `config.json` stays tolerant of unknown fields |
| GET | `/api/v1/lan` | token | LAN input: `{enabled, configured, restart_required, rtmp_port, addresses, routes}`; the only place the LAN secret appears (inside URLs) |
| POST | `/api/v1/lan/regenerate` | token | New LAN secret, saved; same answer as `GET /api/v1/lan` |
| POST | `/api/v1/twitch/ingests` | token | Twitch ingest servers; network access occurs only on this explicit POST |
| POST | `/api/v1/servers/discover` | token | `{platform, online}`; local OBS services catalogue, validated active profile server and built-in suggestions. Reads OBS `user.ini` before `global.ini`, only from `[Basic]`, preferring safe `ProfileDir` over `Profile`. OBS `Auto` has no specific active URL. `active_url` is `null` when no matching valid profile server is available; a valid active server absent from the catalogue is included in `servers`. `online:true` for Twitch explicitly fetches its ingest list; no other discovery performs network I/O. OBS stream keys are never returned |
| POST | `/api/v1/servers/probe` | token | `{urls:[string]}` with 0–16 public RTMP(S) server URLs; answer `{results:[{url,rtt_ms}], recommended_url}`. At most six concurrent probes, two 2 s attempts each, public DNS answers pinned to the socket, only ports 80/443/1935/2096, and only RTMP handshake (no RTMP connect or publish) |
| GET | `/api/v1/backup/export` | token | Local JSON backup of preferences, routes and overlay. Stream keys, mirror keys and `lan_secret` are omitted |
| POST | `/api/v1/backup/import` | token | Validates and applies a backup; refused while streaming. Mirror keys are not restored and must be entered again |
| GET | `/api/v1/support-report` | token | Local plain-text report with version, system/engine state, last-stream summary and bounded redacted log tail; no upload |
| GET | `/api/v1/metrics` | token | Measured resources `{process, history}`, each `null` if not measured |
| GET | `/api/v1/overlay-status` | public | Redacted state: no route, key, preference or upstream URL |
| GET/POST | `/api/v1/overlay-control` | token | Managed overlay configuration |
| POST | `/api/v1/overlay-test` | token | Bounded visual test of the overlay |
| GET | `/api/v1/diagnostics` | token | `{version, status, degraded, diagnostics_degraded, capabilities, logs}`: engine degradation reason (or `null`), corrupted-log flag, capabilities and bounded, redacted logs |
| POST | `/api/v1/shutdown` | token | Clean engine stop, `{success:true}`. Optional body `{"force":bool}`. While a route has a connected publisher (`status.is_connected`) the stop is **refused**: `409 {reason:"stream_active"}`; `{"force":true}` stops anyway |
| GET | `/api/v1/focus` | token | `{available:bool}`: a desktop window is attached to this engine. The OBS dock uses it to choose between raising the window and opening a tab |
| POST | `/api/v1/focus` | token | Asks the desktop window to come to the front, on `page` if given (`dashboard`, `routes`, `overlay`, `streamdeck`, `setup`, `help`, `settings`). `{success:true, accepted:true}`; `409 no_desktop` for a standalone engine; `503 stopping` or `503 window_unavailable`. Unknown field or page: `400` |

Any other address serves the UI files (`index.html` by default).

## Status snapshot

Returned by `GET /status`, every SSE event, the `status` of `commands` answers (current state after the command, including a deduplicated retry) and the native `command-result` event.

`{sequence, mode, overlay_hidden, buffer_ms, is_connected, effective_mode, desired_delay_ms, effective_delay_ms, transition_in_progress, routes, preferences, worst_route_state, route_state_counts, retention_ms}`, plus `version`, `instance_id`, `routes_revision`, `preferences_revision`, `endpoints` (`{api_base, rtmp_port}`, the ports actually bound) and, only when present, `degraded` and `configuration_warning` (configuration restored at startup). `preferences` never includes `lan_secret`.

`worst_route_state` is the most severe `state` among selected routes (`recovering` > `degraded` > `building_delay` > `transitioning` > `delayed`/`instant_delayed` > `live`), `idle` if none. `route_state_counts` counts routes per `state`.

`RouteStatus` fields:

| Field | Meaning |
|---|---|
| `id`, `name`, `platform`, `enabled`, `include_in_group` | Route configuration |
| `is_connected`, `generation`, `revision` | Publisher session; `generation` changes on each connection, `revision` on each applied command |
| `transport_state` | `connected`, `recovering`, `error` or `disconnected` |
| `effective_mode` | `live`, `building_delay`, `transitioning`, `instant_delayed` (Instant mode), `delayed` (Overlay mode) or `degraded` |
| `state` | `recovering` while resuming toward the platform, else `effective_mode` (a disconnected route keeps the default `live`: read `is_connected`) |
| `desired_delay_ms`, `effective_delay_ms`, `actual_latency_ms` | Target, deliberate delay actually applied, measured source-to-output gap |
| `buffer` | `{fill_ms, target_ms, ready, degraded, capacity_reason, size_bytes}`; `capacity_reason` is `byte_budget` or `entry_budget` when capacity limits the delay |
| `bytes_received`, `bytes_sent` | Session counters |
| `recovery` | `retrying` or `idle` |
| `error`, `error_kind` | Last message (English) and its nature: `transport` or `capacity` |
| `recovery_reason` | `publisher_reconnect` while the delay is rebuilt after an OBS reconnect, `upstream_retry` during retries toward the platform |
| `resume_build` | True while the delay kept across an OBS reconnect is rebuilt (the route is never shown live or protected meanwhile) |
| `draining`, `drain_remaining_ms` | `draining` is true while a confirmed OBS stop plays the retained tail at 1×; `drain_remaining_ms` is the estimated tail length, bounded by the drain timeout |
| `cleartext_transport` | Destination server is `rtmp://`: the stream key travels in clear text |
| `bandwidth_test` | OBS publisher used `?bandwidthtest=true` in its RTMP `publish` name; the publish name is relayed intact and never logged. A flag supplied only in `connect.app` is refused as ambiguous. |
| `warnings` | Diagnostics of the received stream (see [Stream diagnostics](#stream-diagnostics)) |
| `mirrors` | `{id,state,key_set}` for each configured destination; `key_set` reflects the key store, and state is `disabled`, `missing_key`, `connecting`, `connected`, `retrying` or `error` |

`effective_delay_ms` is the deliberate delay actually applied: it exceeds 0 only once a delayed switch is acknowledged (never the latency of a still-live output during `building_delay`). A target is never an acknowledgement.

## Commands

`POST /api/v1/commands` body: unique `id` (1-128 characters), `action`, optional `route_ids` (at most 32).

| `action` | Fields | Effect |
|---|---|---|
| `set_delay` | `delay_ms` | Target delay; `0` returns to live. Overlay mode: any lengthening, including from an applied delay, is built behind the overlay (the current delay stays applied meanwhile); a decrease is immediate |
| `prepare_delay` | `delay_ms` | Same as `set_delay` (prepare then activate); sent by the Stream Deck plugin |
| `go_live` | none | Return to live; cancels a preparation and any resume intent |
| `toggle_delay` | `delay_ms` (optional, default 15000) | Live if a delay is requested or effective, else `delay_ms` |
| `set_mode` | `mode` (`instant` or `overlay`) | Global preference (`preferences.mode`, saved): `route_ids` and group are ignored, `results` is empty. If the mode changes, **all** connected routes or routes with a resume intent return to live, even outside the group; same mode: no effect |
| `toggle_overlay` | none | Hides or shows the overlay (`overlay_hidden`); global, no media effect |
| `dump` | `seconds` (1-600) | See below |
| `panic` | none | See below |
| `cancel_drain` | none | Immediately stop a route currently draining after a confirmed OBS stop; no implicit return to live |

Delays are integers from 0 to 600000 ms; zero always returns to live.

Global refusals (`reason`, empty `results`): `invalid_command_id`, `command_id_conflict` (same `id`, different content), `invalid_delay`, `invalid_dump`, `stream_disconnected` (no targeted route), `invalid_routes` (more than 32 selectors). If at least one route refuses: `success:false`, `reason:"partial_failure"`. Per-route refusals (`results[].reason`): `unknown_route`, `stream_disconnected`, `recovering`, `buffer_degraded`, `route_draining`, `byte_budget` or `entry_budget` (the delay does not fit in the shared history), `activation_failed`, plus those specific to `dump`.

`preferences.drain_on_stop` defaults to `true`, including when loading older configuration files. A confirmed `FCUnpublish` for the active publish name, `deleteStream` with the active stream id, or `closeStream` on the active RTMP message stream ends publisher input and plays retained output to the last stored packet at 1×. The drain has a deadline of the estimated tail length plus 15 s. EOF, framing errors, timeouts, upstream failures and other ambiguous disconnects do not drain. `panic` and `cancel_drain` stop an active drain immediately. While draining, other media commands are refused with `route_draining`; a later OBS connection rebuilds its saved delay intent.

## Backup, logs and support report

`GET /api/v1/backup/export` returns a versioned JSON snapshot containing preferences, route metadata (including mirror definitions and key-storage choice), and overlay configuration. It excludes the LAN secret and all primary/mirror stream keys. Import validates the complete snapshot, refuses while any stream is active, and requires mirror keys to be entered again. If removal of old mirror credentials fails, the import is refused; a credential may have been partially removed and then be unavailable. Reset similarly clears settings and mirror credentials locally.

Persistent engine logs are written under `%LOCALAPPDATA%/Open-Delay/logs/`, rotated at 2 MiB with up to 3 old files. Values are sanitized and known secrets redacted before logging. `GET /api/v1/diagnostics` includes bounded redacted log entries. `GET /api/v1/support-report` composes a local text report from version, OS/engine status, last-stream summary and a bounded log tail; the endpoint does not transmit it.

`last-stream.json` stores a bounded operational summary of the latest session for local display and reports. The media history ring remains separate, temporary disk storage and is deleted on clean shutdown (abandoned rings are cleaned on startup when possible).

Without an explicit selection, media commands target connected routes included in the group (and, for `go_live`, `panic` and a 0 delay, also disconnected group routes that keep a resume intent). Each route result is verified separately: HTTP 200 does not imply `success:true`. A retry with the same id and content replays nothing; an id reused for another action is refused. The cache holds the last 1024 commands and is per launch: do not automatically replay an ambiguous command after a restart.

### `dump` and `panic` (`capabilities.dump` / `capabilities.panic`)

`{"id", "action":"dump", "seconds":N, "route_ids"?}` cuts the next N seconds of the delayed output: that content is **never** emitted. N is an integer 1-600 (`invalid_dump` otherwise). Per route:

- **GOP rounding:** output resumes on the first keyframe of the reference video track at **position + N or later** (never earlier, which would re-emit cut content). The real cut N' is N rounded up to the GOP (at most one keyframe interval more). At least 1 s of delay always remains: if that keyframe does not exist yet or is within 1 s of live, output is **frozen** (nothing emitted) until it is. Resume sends the configurations of all tracks, a common offset and strictly increasing DTS per track; other video tracks resume at their own keyframe.
- **After:** the effective delay becomes delay minus N'. Instant mode: the reduced delay becomes the chosen delay (`desired_delay_ms`), state `instant_delayed`, not rebuilt (rebuilding would replay the cut part); send `set_delay` to raise it. Overlay mode: the original target is rebuilt behind the overlay (state `building_delay`; output stays protected at delay minus N' meanwhile, then seeks; the replayed interval is overlay content). Never a return to live.
- **Refusals** (`results[].reason`): `stream_disconnected`, `recovering`, `buffer_degraded`, `transition_in_progress`, `no_active_delay`, `dump_exceeds_delay` (N at least the effective delay: use `panic`).

`{"id", "action":"panic", "route_ids"?}` returns to live at once **without emitting any delayed packet** while waiting for a live keyframe (unlike `go_live`, which continues the delayed segment until that keyframe). Output is frozen, then resumes on the first live keyframe preceded by the configurations of all tracks, with monotonic timestamps. The freeze is bounded to 2x the measured keyframe interval, between 2 and 10 s (10 s if unknown); beyond that the route stops with the explicit error "Panic: no live keyframe within N s; output stopped" (same bound plus 1 s for `dump`). It also clears the resume intent, even for a disconnected route. On an output already live it equals `go_live`.

Preferences: `hotkeys.dump`, `hotkeys.panic` (optional global desktop shortcuts) and `hotkeys.dump_seconds` (1-600, default 5: length cut by the shortcut and offered by the Cut button).

`hotkeys.mode` defaults to `standard` when omitted. On Windows, select `low_level` to try shortcuts in full-screen games. Elevated windows and anti-cheat software can still prevent detection. F13 through F24 can be assigned without modifiers. Each combination must be unique across actions.

`preferences.alerts` contains `sound_on_hotkey` (default `false`), `sound_on_incident` (default `true`) and `notify_on_incident` (default `true`). Incident sounds and Windows notifications are local desktop behavior; they are not sent by the service to a remote endpoint. Alert preferences are included in configuration backups.

## Routes

A route is `{id, name, platform, local_app, upstream_url, enabled, include_in_group}`. There is no stream key field. `upstream_url` must be an RTMP(S) server URL without credentials, query or fragment and without leading or trailing space, and without a path segment that looks like a key (19 characters or more, to catch four-group YouTube keys). Identity and local path are unique. Editing or deleting is refused during a session. An `rtmp://` destination is accepted but reported through `cleartext_transport`.

## Configuration revisions

Mirror key mutations are serialized with route/config changes. If credential deletion fails, a route edit or backup import returns `500` and is not applied; credentials may already have been partially removed and then remain unavailable.

`status` carries `routes_revision` and `preferences_revision`: a hex digest of the current routes and preferences (LAN secret excluded). Identical content gives the same revision whichever client or command changed it. `GET /api/v1/routes` and route write answers return the same value as `revision`: a client reloads its list whenever `status.routes_revision` differs.

Each route may include `mirrors` (default `[]`, maximum 7). A mirror has `{id,name,platform,upstream_url,enabled,key_storage}`; `key_storage` is `credential_manager` by default or `session_only`. Mirror ids are unique per route. URLs use the same strict RTMP(S) server URL validation as routes and must not contain credentials, query, fragment, or a stream key. Keys are never included in route/status/backup responses. Set or clear one with authenticated `POST` / `DELETE /api/v1/routes/{id}/mirrors/{mirror_id}/key`; POST accepts `{key:string}`, both return `{success:true}`. Key changes are refused while any stream is live. A changed URL or imported route requires entering the key again. `status.routes[].mirrors` reports `{id,state,key_set}`; state is `disabled`, `missing_key`, `connecting`, `connected`, `retrying`, or `error`.

`GET /api/v1/preferences` returns the revision in the `ETag` header. A `POST` with `If-Match: "<revision>"` (or a `"revision"` body field) applies only if preferences are unchanged since that read; otherwise `409 {reason:"preferences_conflict", revision, message}` and nothing is written. Re-read, reapply only the changed fields, retry. Without `If-Match` or `revision` (or with `If-Match: *`) the write is unconditional. An empty revision is compared like any other (so `409`); a non-string `revision` (including `null`) is refused `400 invalid_body`.

Port preferences may differ from the ports actually bound until the requested restart. Always build OBS URLs from `status.endpoints`. Failed saves never change in-memory state.

## Instance identity

`instance_id` (32 hex characters) identifies one started engine: it changes on every start, including a restart in the same app on the same port and PID, and stays stable for that engine's life. It is returned by `health`, `session`, `status` and every SSE `status` event, and is derived one way from the session token.

A client remembers its session's `instance_id`. On another value, a `401`, or an SSE stream closed by the engine, it drops token, capabilities and displayed state (a new engine's sequence restarts at zero), opens a new session and re-reads status and capabilities. The Stream Deck plugin follows this rule.

## Accepted codecs (`diagnostics.capabilities`)

`capabilities` is `{h264_aac:true, enhanced_rtmp:true, enhanced_video:["avc1","hvc1","av01","vp09"], enhanced_audio:["mp4a","Opus","fLaC","ac-3","ec-3",".mp3"], multitrack:true, aggregate:true, dump:true, panic:true, updates:"desktop_only"}`. Media is relayed as is, byte for byte, without transcoding:

- Video: classic FLV H.264 and Enhanced RTMP v1/v2: `avc1`, `hvc1` (HEVC), `av01` (AV1), `vp09` (VP9). ModEx (including `TimestampOffsetNano`) is parsed and relayed intact; `Metadata` (HDR colorInfo) is kept and resent on each resume; `SequenceEnd` and command frames are relayed in order.
- Audio: classic FLV AAC and Enhanced RTMP v2 (`mp4a`, `Opus`, `fLaC`, `ac-3`, `ec-3`, `.mp3`): `SequenceStart`, `CodedFrames`, `SequenceEnd`, `MultichannelConfig`, ModEx.
- Multitrack E-RTMP (`OneTrack`, `ManyTracks`, `ManyTracksManyCodecs`, `trackId`) is relayed in full, including Twitch Enhanced Broadcasting. A multi-track message is never split. Seeks and live returns anchor on keyframes of the reference video track: `trackId` 0, else the smallest configured video `trackId`. A message repeating a `trackId` or carrying more than 16 tracks is refused. Each resume resends all track configurations with a common time offset; another video track resumes at its own keyframe.
- Aggregate RTMP messages (type 22) are unpacked into FLV sub-messages and processed one by one. A malformed aggregate stops the route ("Malformed RTMP aggregate message"); one over 8 MiB is refused before splitting; more than 1024 sub-messages stops the route.
- Per-route session bounds: at most 16 distinct `trackId` per message type ("Too many media tracks: at most 16 audio and 16 video tracks per route") and at most 8 MiB of retained configuration and metadata ("Codec context budget exceeded: ..."). These faults stop only the affected route.
- Codec configuration changes mid-stream are accepted and relayed in place, before the keyframe that uses them. Each version is kept with its history position: a resume resends the configuration valid at the resume keyframe.

The publisher's `connect` (`fourCcList`, `videoFourCcInfoMap`, `audioFourCcInfoMap`, `capsEx`) is relayed to the platform, restricted to the codecs above and to `capsEx` Multitrack/ModEx/TimestampNanoOffset; an undeclared codec is deduced from received start sequences and coded frames. A codec appearing after the platform connection triggers a reconnect that announces it. `capsEx` Reconnect is never relayed: the engine does not act on `NetConnection.Connect.ReconnectRequest`. Refused with an explicit route error: unlisted FourCC (named in the message), reserved `AvMultitrackType`, `MPEG2TSSequenceStart`, FLV audio other than AAC.

## Stream diagnostics

Each `RouteStatus` carries `warnings`: diagnostics measured live on the received stream, recomputed on each progress sample (100 ms). Empty for a disconnected route; reset each session. A change of the list increments `sequence` (hence an SSE event). Warnings never affect the delay, `state`, `effective_mode` or commands. Clients must tolerate a missing field and unknown codes or severities.

Item: `{code, severity, detail, params}`. `severity` is `info`, `warning` (the platform may degrade or ignore the setting) or `error` (likely refusal or cut). `detail` is an English summary; the UI translates from `code` and `params`. Most severe first.

| `code` | Trigger | `params` |
|---|---|---|
| `keyframe_interval` | Largest of the last 3 keyframe intervals of the reference video track (or ongoing wait) above recommended + 100 ms: `warning`; above maximum + 100 ms: `error`; irregular intervals (gap over 1 s and 1.5x): `info`. `custom` route: `info` only above 4 s | `interval_ms`, `recommended_ms`, `max_ms`, `irregular` |
| `b_frames` | Non-zero composition offset seen in video toward a platform that asks for low latency (Kick): `info` | none |
| `codec_unsupported_by_platform` | Codec seen (any track) not in the platform's list: `error` (`warning` if the list is unofficial: TikTok). Skipped in a multitrack session to Twitch only | `track`, `codec` |
| `resolution_platform_limit` | `onMetaData` width x height over the limit: `warning` | `width`, `height`, `max_width`, `max_height` |
| `fps_platform_limit` | `onMetaData` framerate over the maximum: `warning` | `fps`, `max_fps` |
| `bitrate_platform_limit` | Declared `videodatarate` over the maximum, else (no or lower declaration: VBR/CQP) measured video bitrate (5 s moving average) over 1.1x the maximum: `warning` | `kbps`, `max_kbps`, `source` (`declared`/`measured`) |
| `bitrate_spike` | Total bitrate over 5 s above 1.5x the declared `videodatarate + audiodatarate`; shown 10 s after the last excess: `warning` | `peak_kbps`, `declared_kbps` |
| `audio_sample_rate` | Declared `audiosamplerate` not 44.1/48 kHz: `info` | `sample_rate` |
| `metadata_unreadable` | Undecodable `onMetaData` or AMF0 data message before any readable `onMetaData`: `info` (bitrate diagnostics unavailable; the stream is relayed normally). Cleared by the next readable `onMetaData` | none |

Platform limits (`twitch`, `youtube`, `kick`, `tiktok`, `restream`; `custom` and unknown platforms have none) are a dated table in `crates/service/src/diagnostics.rs` (`PLATFORM_LIMITS`, `LIMITS_REVIEWED`), with sources.

## LAN input

When **Allow RTMP input from the local network** (`preferences.lan_ingest`) is on at engine start, the RTMP input listens on all IPv4 interfaces (`0.0.0.0`); API, dock and overlay stay on `127.0.0.1`. A non-loopback OBS must publish to `rtmp://<LAN-IP>:<rtmp_port>/<local_app>~<lan_secret>` with its usual stream key; without the right secret the connection is refused (`NetConnection.Connect.Rejected`) before occupying the route. OBS on the same machine keeps `rtmp://127.0.0.1:<rtmp_port>/<local_app>`.

`GET /api/v1/lan`:

```json
{"enabled":true,"configured":true,"restart_required":false,"rtmp_port":1935,
 "addresses":[{"ip":"192.168.1.20","interface":"Ethernet"}],
 "routes":[{"id":"twitch","name":"Twitch","platform":"twitch","enabled":true,
   "url":"rtmp://192.168.1.20:1935/twitch~<secret>","urls":["rtmp://192.168.1.20:1935/twitch~<secret>"]}]}
```

- `enabled`: the LAN listener is really open; `configured`: saved preference; `restart_required`: they differ. While `enabled` is false, `addresses` and `routes` are empty: no URL (hence no secret) is returned.
- `addresses`: private IPv4 (RFC 1918) then link-local `169.254.x.x` of active interfaces, read from the local interface table (no network traffic). Excluded: loopback, public or CGNAT, point-to-point (VPN) interfaces and obvious virtual adapters (`vEthernet`/Hyper-V/WSL, VirtualBox, VMware, Docker, `vmnet*`, `vboxnet*`, `virbr*`, `br-*`, `veth*`). IPv6 is never offered.
- `routes[].urls` follows the order of `addresses`; `url` is the first (or `null`).

`POST /api/v1/lan/regenerate` (body ignored) replaces the secret, saves it to `config.json`, and returns the same view. LAN publishers admitted with the old secret are disconnected at once with the route error `LAN secret regenerated; reconnect with the new URL` (their delay resume intent is kept); loopback OBS is never cut. Regeneration does not change `preferences_revision`.

**Admission.** Before any byte is read, a peer that is neither loopback nor private is closed: RFC 1918 and link-local `169.254.0.0/16` are admitted; CGNAT `100.64.0.0/10`, public addresses and IPv6 are refused. One LAN address holds at most **2** connections pending admission (the 3rd is closed). These draw on 8 LAN slots, separate from loopback OBS. A LAN peer has **10 s** in total for handshake, `connect` and `publish`. Refusals are logged once per address and minute with their reason: `too many simultaneous connections from this address`, `not a private network address`, or a missing/invalid secret (the requested application is never logged, as it may carry the secret).

**Limit.** RTMP is not encrypted: the LAN stream and the secret (in the `connect` app) travel in clear text and can be read and replayed by a machine on the same network. Enable LAN input only on a trusted private network. There is no RTMPS input. Loopback OBS publishes without a secret: a local tunnel (ngrok, cloudflared) to the RTMP port would expose it to the Internet without a secret. Do not create one.

The secret appears in none of `status`, SSE events, `commands`, `preferences` or `diagnostics` answers, `overlay-status` or logs.

**Unadmitted publishers.** Any publisher session ending before admission is logged at `warning`: `Publisher <address> not admitted: <reason>`, at most once per address, reason and minute. Reasons: `Unknown local application`, `Local route is disabled: <route name>`, failed or timed-out handshake or setup, route already held by another publisher. A full connection pool logs `Publisher refused: too many simultaneous connections (loopback|LAN)`, once per pool and minute.

**History storage.** A failed history read or write keeps its cause (`<ErrorKind>: <message>`, never a path) in the route error and log. A panic of the writer thread, a ring still in use or a shutdown taking over 10 s, or an undeletable ring file are logged. At startup, abandoned ring files that cannot be removed no longer block the engine: `N abandoned history ring file(s) (X MiB) could not be removed...` at `warning`.

## Twitch servers (`POST /api/v1/twitch/ingests`)

The engine makes no outgoing request at startup, on `status`, on SSE events or in the background. This authenticated POST (body ignored, triggered by the "Choose a Twitch server" button, or by online Twitch discovery) makes one `GET https://ingest.twitch.tv/ingests`: verified TLS (`webpki-roots`), `User-Agent: Open-Delay`, no cookie, token, key or user data; 6 s in total; answer bounded to 256 KiB (`chunked` or `Content-Length`, `identity` encoding only). The result is cached **in memory** for 5 minutes (`cached:true`); a failure is never cached. The explicit server probe makes only pinned TCP/TLS and RTMP handshake connections as documented above.

```json
{"source":"https://ingest.twitch.tv/ingests","cached":false,"ingests":[
  {"name":"Default","url_template":"rtmps://ingest.global-contribute.live-video.net/app/{stream_key}","rtmps_url":"rtmps://ingest.global-contribute.live-video.net/app","priority":0,"default":false}]}
```

- `url_template` is Twitch's `rtmps://` template (`url_template_secure`). A server published only as a clear-text `rtmp://` `url_template` is dropped, without fallback. `rtmps_url` is that template without `/{stream_key}`, to put in `upstream_url` (the key stays in OBS).
- Each `rtmps_url` passes route validation; non-conforming servers, servers without a trailing `/{stream_key}` and `availability: 0` are dropped. Sorted by increasing `priority` (the order Twitch computes for the caller's network); the first is presented as recommended. No latency is measured.
- Errors (`reason`): `twitch_unreachable` (502), `twitch_timeout` (504), `twitch_http_error` (502, Twitch status not 200), `twitch_response_too_large` (502), `twitch_invalid_response` (502, unreadable JSON or no valid server).

## Engine resources (`GET /api/v1/metrics`)

Measured on each call; nothing in the background or in SSE. The dashboard polls it every 2 s while visible.

```json
{"process":{"cpu_percent":0.3,"cpu_window_ms":10007,"logical_cores":16,"working_set_bytes":14680064},
 "history":{"used_bytes":1288490189,"capacity_bytes":2147483648,"write_queue_bytes":0,"write_queue_limit_bytes":67108864}}
```

- `process`: the process running the engine (the desktop app, or `open-delay-service` headless). `cpu_percent` is a share of the **whole machine** (like Task Manager: process CPU time / (duration x `logical_cores`) x 100), averaged over about the last 10 s of calls; `null` until two measurements are at least 250 ms apart. `working_set_bytes` comes from Windows `GetProcessMemoryInfo`. `process` is `null` where the system gives no measurement (non-Windows).
- `history`: bytes used / capacity of the disk history, and media bytes waiting to be written / queue limit; `null` if history is unavailable.

## Managed overlay

- `GET /api/v1/overlay-control`: configuration, revision, recent source activity and current test (token).
- `POST /api/v1/overlay-control`: complete overlay configuration, validated and saved before activation (token). An unreadable or invalid `overlay.json` at startup does not stop the engine: it is moved to `overlay.json.bad-<id>`, the overlay uses defaults and a warning is added to diagnostics.
- `POST /api/v1/overlay-test`: `{"state":"live"|"building"|"delayed"|"stop", "delay_ms":15000}`; a visual test bounded to 5 s, no media command (token).
- `GET /api/v1/overlay-status?viewer=<uuid>`: redacted public status, configuration, revision and visual test. The heartbeat indicates a recently active source without certifying that OBS broadcasts that scene.

The `/overlay?managed=true` source receives styles and tests from the engine. Standalone URLs with parameters keep their own behavior.

## Native desktop commands

The HTTP service neither downloads nor installs updates. The Windows shell exposes the Tauri commands `update_status`, `check_update`, `install_update` and the `update-status` event. No URL or package supplied by the UI is accepted. The candidate version stays in native state after the HTTPS manifest is verified; the package is cryptographically verified before installation. Any connected route blocks installation; the check is repeated after download, before the engine stops cleanly. Update failures stay in the state's `error` field; refusals of the three commands are `{code, message}` objects. If installation fails, the engine restarts on the same ports with a new `instance_id`.

`desktop_status` and the `desktop-status` event expose shortcut and Windows startup errors as `{errors, problems}`: `problems` is a list of `{code, message, subject?}` with stable, UI-translated codes; `errors` keeps the English text. `apply_desktop_preferences` returns the same shape. The native commands `service_info`, `desktop_status`, `retry_service` and `apply_desktop_preferences` reject with `{code, message}`. Shortcut and tray results are sent through `command-result`, refusals included.

| Code | Meaning |
|---|---|
| `shortcut_unavailable` | Global shortcut refused by the system (`subject` = shortcut) |
| `shortcut_reset_failed` | Could not remove the old shortcuts |
| `startup_registration_failed` | Launch with Windows cannot be changed |
| `configuration_recovered` | Invalid configuration at startup, safe values restored |
| `engine_unavailable` | Local engine stopped or cannot start |
| `stream_active` | Engine restart refused during a stream |
| `update_in_progress` | An update installation is running |
| `desktop_state_unavailable` | Native state unreachable; restart the app |
| `update_busy` | An update check or installation is already running |
| `updater_state_unavailable` | Updater state unreachable |
| `update_notification_failed` | The `update-status` event could not be emitted to the window |
