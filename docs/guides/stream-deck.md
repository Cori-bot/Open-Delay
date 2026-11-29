# Stream Deck

Control the delay from an Elgato Stream Deck with the Open-Delay plugin.

Requirements: Stream Deck 7.1+, Windows 10+. The Node.js 24 runtime is supplied by Stream Deck. The plugin is tested against a real Open-Delay engine; interaction with physical hardware is not yet validated.

## 1. Install the plugin

1. Get `Open-Delay_<VERSION>.streamDeckPlugin` from the release (or build it: `npm run pack` in [integrations/streamdeck](../../integrations/streamdeck/README.md) writes `dist/dev.opendelay.streamDeckPlugin`).
2. Open the file; Stream Deck offers to install it. Accept.
3. The actions appear in the **Open-Delay** category.

## 2. Pair with the engine

1. Start Open-Delay **before** using the keys.
2. The plugin finds the engine and its ports through `%LOCALAPPDATA%/Open-Delay/runtime.json`, including after an automatic port change. No fixed port, no stream key to enter.
3. An engine started with a custom `--data-dir` is not discovered automatically.
4. Keys update from the engine's event stream; if it drops, the plugin polls every 500 ms until it returns.

Each engine start has a new `instance_id`. When the plugin sees another id, a token refusal or another process in `runtime.json`, it forgets the session, displayed state and capabilities of the previous engine and opens a new session. Keys show `...` meanwhile: state from an old engine is never shown as current.

## 3. What each key does

Remember: with a 30 s delay, viewers see what you did 30 s ago. The seconds "waiting" are the ones you already played that viewers have not seen yet.

| Action | When pressed | What viewers see |
|---|---|---|
| **Set Delay** | Requests the key's delay (15 s by default). 0 acts like Go Live. | From live, Overlay mode: the overlay shows while the delay builds, then the delayed stream starts. Instant mode: applied at once from recorded history (prepared first if short). Longer delay: Overlay builds the extra behind the overlay; Instant replays the added seconds. Shorter delay: the picture jumps forward; skipped seconds are never broadcast. |
| **Go Live** | Smooth return to live. Also cancels a preparation. | The delayed output continues until the next live keyframe (at most one keyframe interval, 2 s advised), then jumps to live. Seconds still waiting are never broadcast. |
| **Toggle Delay** | Live: enables the key's delay. Delayed: returns to live. | Same as Set Delay then Go Live. If the key does not respond, check the state before pressing again: the plugin never resends a press by itself. |
| **Status** | Sends nothing; shows the real state. | Nothing changes. |
| **Dump** | Removes the next N seconds of the delayed output (5 s by default, set on the key). | The picture jumps forward N seconds (rounded up to the next keyframe). Never broadcast. You stay delayed: in Instant mode the delay drops by N (press Set Delay to raise it); in Overlay mode the original delay is rebuilt behind the overlay. |
| **Panic** | Immediate return to live, nothing more from the delayed output. | The stream freezes (2 to 10 s, until the next live keyframe), then live resumes. **Everything waiting in the delay is dropped**: with a 30 s delay, those 30 s are never broadcast. |

Dump is refused (alert triangle) with no active delay, during a switch or reconnect, or when N reaches the delay: use Panic then. Panic differs from Go Live: Go Live lets a short piece of the delayed output through before switching; Panic lets nothing through.

## 4. Action reference

| Action | Effect | Key settings |
|---|---|---|
| **Set Delay** | Prepares then applies a delay; 0 returns to live | **Delay** (seconds, 0-600), **Route ID** |
| **Go Live** | Cancels a preparation and returns to live | **Route ID** |
| **Toggle Delay** | Alternates between the chosen delay and live | **Delay**, **Route ID** |
| **Status** | Shows the route's real state | **Route ID** |
| **Dump** | Cuts the next N seconds | **Dump** (seconds, 1-600, default 5), **Route ID** |
| **Panic** | Returns to live, emitting no delayed content | **Route ID** |

- Empty **Route ID**: the action targets connected routes included in group commands (**Include in group commands** in Open-Delay). Otherwise enter a route id (for example `twitch`, `youtube`, `kick`).
- Every action except Status works in Multi Actions.
- Dump rounds the cut to the next keyframe, so the real cut may exceed N by a keyframe interval. At least 1 s of delay always remains. It is refused with no active delay, during a switch, on a recovering or degraded route, or when N reaches the effective delay.
- Panic freezes output until the next live keyframe. If none arrives within the bound (2x the measured keyframe interval, between 2 and 10 s), the output stops with an explicit error. On an output already live it equals Go Live.
- Dump and Panic are enabled only when the engine reports `capabilities.dump` / `capabilities.panic`; otherwise the key shows `N/A` and sends nothing.
- The Stream Deck action list uses English names (plugin manifest). Key labels follow Stream Deck's language, with French translations.

## 5. Reading the keys

| Title | Meaning |
|---|---|
| `ERR` | Engine unreachable, unreadable answer, lost link with Stream Deck software, or key cannot be drawn (see the plugin log) |
| `...` | Session opening, or a new engine detected and state not yet read |
| `N/A` | Dump or Panic not supported by this engine |
| `?` | Command sent, but the answer came from another engine (restarted meanwhile): outcome unknown, never retried. Check the state before pressing again |
| `OFF` | Engine reachable, but no targeted route is connected |
| `REC` | Reconnecting to the platform |
| `DEG` | Degraded delay (see [Troubleshooting](troubleshooting.md#degraded-delay)) |
| `N%` (for example `40%`) | Delay being prepared: history fill, the least advanced route counts (99% at most) |
| `BUILD` | Preparing, percentage unknown |
| `WAIT` | Switch in progress (waiting for a keyframe) |
| `LIVE` | Live |
| `Ns` (for example `30s`) | Actual deliberate delay of N seconds (the shortest of the targeted routes) |

A command refused by the engine shows Stream Deck's alert triangle. On a transport failure the key shows `ERR` and the plugin never automatically resends a Toggle.
