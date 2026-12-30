export type Language = 'fr' | 'en';
export type Mode = 'instant' | 'overlay';
export type MirrorKeyStorage = 'credential_manager' | 'session_only';
export type RouteMirror = { id: string; name: string; platform: string; upstream_url: string; enabled: boolean; key_storage: MirrorKeyStorage };
export type MirrorStatus = { id: string; state: 'disabled' | 'missing_key' | 'connecting' | 'connected' | 'retrying' | 'error'; key_set: boolean };
export type RouteConfig = { id: string; name: string; platform: string; local_app: string; upstream_url: string; enabled: boolean; include_in_group: boolean; mirrors?: RouteMirror[] };
export type RouteStatus = { id: string; name?: string; platform?: string; enabled?: boolean; include_in_group?: boolean; revision?: number; recovery?: string; bandwidth_test?: boolean; draining?: boolean; drain_remaining_ms?: number; mirrors?: MirrorStatus[]; is_connected: boolean; generation: number; transport_state: string; effective_mode: string; desired_delay_ms: number; effective_delay_ms: number; actual_latency_ms?: number; buffer: { fill_ms: number; target_ms: number; ready: boolean; degraded: boolean; size_bytes: number }; bytes_received: number; bytes_sent: number; error?: string | null; warnings?: RouteWarning[] };
export type DiscoveredServer = { name: string; url: string };
export type ServerDiscovery = { servers: DiscoveredServer[]; active_url: string | null };
export type ServerProbeResult = { url: string; rtt_ms: number | null };
export type ServerProbe = { results: ServerProbeResult[]; recommended_url: string | null };
/** Live encoder diagnostic of a connected route (C-3/K5); `severity` is `info`, `warning` or `error`. */
export type RouteWarning = { code: string; severity: string; detail?: string; params?: Record<string, unknown> };
export type HotkeyMode = 'standard' | 'low_level';
export type Hotkeys = { mode: HotkeyMode; start_delay: string | null; go_live: string | null; toggle_overlay: string | null; custom_delay: string | null; custom_delay_ms: number; dump?: string | null; panic?: string | null; dump_seconds?: number };
export type AlertsPreferences = { sound_on_hotkey: boolean; sound_on_incident: boolean; notify_on_incident: boolean };
export const defaultAlerts: AlertsPreferences = { sound_on_hotkey: false, sound_on_incident: true, notify_on_incident: true };
export type Preferences = { language: Language; mode: Mode; buffer_ms: number; disk_bytes: number; cache_bytes: number; rtmp_port: number; api_port: number; lan_ingest: boolean; startup: boolean; quit_on_close: boolean; onboarding_complete: boolean; drain_on_stop: boolean; hotkeys: Hotkeys; alerts?: AlertsPreferences };
export type Status = { sequence: number; version?: string; instance_id?: string; is_connected: boolean; mode: Mode; effective_mode: string; desired_delay_ms: number; effective_delay_ms: number; transition_in_progress: boolean; overlay_hidden: boolean; routes: RouteStatus[]; preferences: Preferences; routes_revision?: string; preferences_revision?: string; endpoints?: { api_base: string; rtmp_port: number } };
/** `GET /api/v1/lan` (C-6): LAN ingest addresses; `urls` follow `addresses` order and carry the LAN secret. */
export type LanAddress = { ip: string; interface?: string };
export type LanRoute = { id: string; name: string; platform: string; enabled: boolean; url: string | null; urls: string[] };
export type LanInfo = { enabled: boolean; configured: boolean; restart_required: boolean; rtmp_port: number; addresses: LanAddress[]; routes: LanRoute[] };
export type Command = { id: string; action: 'set_delay' | 'go_live' | 'set_mode' | 'prepare_delay' | 'toggle_delay' | 'toggle_overlay' | 'dump' | 'panic' | 'cancel_drain'; delay_ms?: number; seconds?: number; mode?: Mode; route_ids?: string[] };
export type CommandResult = { success: boolean; reason?: string | null; message?: string; status: Status; results?: { route_id: string; success: boolean; reason?: string | null }[] };
export const defaultPreferences: Preferences = { language: 'fr', mode: 'instant', buffer_ms: 60000, disk_bytes: 2147483648, cache_bytes: 67108864, rtmp_port: 0, api_port: 0, lan_ingest: false, startup: false, quit_on_close: false, onboarding_complete: false, drain_on_stop: true, hotkeys: { mode: 'standard', start_delay: null, go_live: null, toggle_overlay: null, custom_delay: null, custom_delay_ms: 60000, dump: null, panic: null, dump_seconds: 5 }, alerts: defaultAlerts };
export const platforms = [{ id: 'twitch', name: 'Twitch', color: '#a78bfa', server: 'rtmps://ingest.global-contribute.live-video.net/app' }, { id: 'youtube', name: 'YouTube', color: '#f47279', server: 'rtmps://a.rtmps.youtube.com:443/live2' }, { id: 'tiktok', name: 'TikTok', color: '#74e2df', server: '' }, { id: 'kick', name: 'Kick', color: '#a4e97b', server: '' }, { id: 'restream', name: 'Restream', color: '#f3b475', server: '' }, { id: 'custom', name: 'Custom RTMP', color: '#b3a6ff', server: '' }];
