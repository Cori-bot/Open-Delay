import { accentInk, hexToRgb, oklch, rgbToHex, rgbToOklch, rgba } from './overlayColor';
import type { Surface } from './overlayColor';

// Twelve accents on one OKLCH ring: lightness 0.76 and chroma 0.12 for every hue (white: 0.96 / 0.012).
// Keys are stored in overlay.json and overlay URLs, so they never change; only the values are tuned.
export const colors = { red: '#f4928c', orange: '#ec9c63', yellow: '#ccae4e', lime: '#9bc06a', green: '#68c894', teal: '#3bcabb', cyan: '#3bc4e0', blue: '#7cb4fc', indigo: '#9fa9fc', purple: '#baa0f3', pink: '#ea91bc', white: '#f2f0f9' };
export const themes = ['minimal', 'studio', 'saas', 'signal', 'glass', 'light'] as const;
export type OverlayTheme = typeof themes[number];

/** The card each theme paints, as it is composited over the stream (alpha < 1 lets the game show through). */
export function themeSurface(theme: OverlayTheme, accent: string): Surface {
  switch (theme) {
    case 'studio': {
      // A deep, accent-tinted card: the hue reads as the theme, the lightness stays low for white text.
      const { c, h } = rgbToOklch(hexToRgb(accent));
      return { color: rgbToHex(oklch(0.3, Math.min(0.06, c * 0.5), h)), alpha: 0.97, tone: 'dark' };
    }
    case 'saas': return { color: '#fafafa', alpha: 1, tone: 'light' };
    case 'signal': return { color: '#0b0b0e', alpha: 0.94, tone: 'dark' };
    case 'glass': return { color: '#141418', alpha: 0.92, tone: 'dark' };
    case 'light': return { color: '#f5f5f7', alpha: 0.92, tone: 'light' };
    default: return { color: '#121215', alpha: 0.96, tone: 'dark' };
  }
}
const palettes = new Map<string, { surface: Surface; ink: string; inkLarge: string }>();
/**
 * Accent text colours for a theme: the accent's hue, its lightness moved until it reads on the card.
 * `ink` (small text) targets 5:1, a margin over WCAG's 4.5:1 for compressed video; `inkLarge` (the big
 * number and the icon) targets 4.5:1, above WCAG's 3:1 for large text, so warm hues on light cards stay
 * vivid instead of sinking to brown. A near-neutral accent (white) aims for 10:1 so it never turns grey.
 */
export function overlayPalette(theme: OverlayTheme, accent: string) {
  const key = `${theme}${accent}`;
  let palette = palettes.get(key);
  if (!palette) {
    const surface = themeSurface(theme, accent);
    const neutral = rgbToOklch(hexToRgb(accent)).c < 0.03;
    palette = { surface, ink: accentInk(accent, surface, neutral ? 10 : 5), inkLarge: accentInk(accent, surface, neutral ? 10 : 4.5) };
    palettes.set(key, palette);
  }
  return palette;
}
export function overlayAccent(config: Pick<OverlayConfig, 'color' | 'liveGreen'>, state: 'live' | 'building' | 'delayed') {
  return state === 'live' && config.liveGreen ? colors.green : colors[config.color];
}
/** CSS variables shared by the overlay and the editor's theme thumbnails. */
export function overlayColorVars(theme: OverlayTheme, accent: string): Record<string, string> {
  const { surface, ink, inkLarge } = overlayPalette(theme, accent);
  return { '--overlay-accent': accent, '--overlay-ink': ink, '--overlay-ink-large': inkLarge, '--overlay-surface': rgba(surface.color, surface.alpha) };
}
export const positions = ['top-left', 'top-center', 'top-right', 'bottom-left', 'bottom-center', 'bottom-right'] as const;
export type OverlayConfig = { theme: typeof themes[number]; color: keyof typeof colors; position: typeof positions[number]; badgeSize: 'xs' | 's' | 'm' | 'l'; popupSize: 's' | 'm' | 'l' | 'xl'; radius: number; text: string; badge: boolean; popup: boolean; icon: boolean; circleIcon: boolean; iconMatchText: boolean; hideLive: boolean; instantLive: boolean; liveGreen: boolean; motion: boolean; overrideBadgeText: boolean; lang: 'fr' | 'en' };
export const defaultOverlay: OverlayConfig = { theme: 'minimal', color: 'purple', position: 'top-right', badgeSize: 's', popupSize: 'm', radius: 64, text: '', badge: true, popup: true, icon: true, circleIcon: false, iconMatchText: false, hideLive: false, instantLive: false, liveGreen: false, motion: true, overrideBadgeText: false, lang: 'fr' };
export function overlayPresentation(status: { effective_mode: string; effective_delay_ms: number; desired_delay_ms: number; mode: string; overlay_hidden: boolean; is_connected: boolean; buffer?: { fill_ms: number; target_ms: number } } | null, config: OverlayConfig) {
  const state = status?.effective_mode === 'building_delay' || status?.effective_mode === 'preparing' ? 'building' as const : (status?.effective_delay_ms ?? 0) > 0 ? 'delayed' as const : 'live' as const;
  const delay = state === 'building' ? Math.max(0, (status?.buffer?.target_ms ?? status?.desired_delay_ms ?? 0) - (status?.buffer?.fill_ms ?? 0)) : status?.effective_delay_ms ?? 0;
  const visible = !!status && !status.overlay_hidden && status.is_connected && !['recovering', 'degraded', 'error'].includes(status.effective_mode) && !(status.mode === 'instant' && state === 'live' && !config.instantLive);
  return { state, delay, visible };
}
const bools = ['badge', 'popup', 'icon', 'circleIcon', 'iconMatchText', 'hideLive', 'instantLive', 'liveGreen', 'motion', 'overrideBadgeText'] as const;
export function overlayUrl(config: OverlayConfig, origin: string): string {
  const url = new URL('/overlay', origin);
  for (const [key, value] of Object.entries(config)) url.searchParams.set(key, String(value));
  return url.toString();
}
export function parseOverlay(params: URLSearchParams): OverlayConfig {
  const result = { ...defaultOverlay };
  const theme = params.get('theme'); if (themes.some(value => value === theme)) result.theme = theme as OverlayConfig['theme'];
  const color = params.get('color'); if (color && Object.hasOwn(colors, color)) result.color = color as OverlayConfig['color'];
  const position = params.get('position'); if (positions.some(value => value === position)) result.position = position as OverlayConfig['position'];
  const badgeSize = params.get('badgeSize'); if (['xs', 's', 'm', 'l'].includes(badgeSize ?? '')) result.badgeSize = badgeSize as OverlayConfig['badgeSize'];
  const popupSize = params.get('popupSize'); if (['s', 'm', 'l', 'xl'].includes(popupSize ?? '')) result.popupSize = popupSize as OverlayConfig['popupSize'];
  const radius = Number(params.get('radius') ?? 64); result.radius = Number.isFinite(radius) ? Math.min(100, Math.max(0, Math.round(radius))) : 64;
  result.text = (params.get('text') ?? '').trim().slice(0, 48); result.lang = params.get('lang') === 'en' ? 'en' : 'fr';
  for (const key of bools) { if (params.has(key)) result[key] = params.get(key) === 'true'; }
  if (!result.icon) { result.circleIcon = false; result.iconMatchText = false; }
  if (!result.text) result.overrideBadgeText = false;
  return result;
}
