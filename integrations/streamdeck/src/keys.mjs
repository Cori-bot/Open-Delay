// Key artwork shared by the build (static fallback images) and the plugin (localized images).
// Glyphs are the lucide icons used by the app's Stream Deck preview; colours match its keys.
const GLYPHS = {
  'dev.opendelay.setdelay': '<circle cx="12" cy="12" r="10"/><path d="M12 6v6h4"/>',
  'dev.opendelay.golive': '<path d="M16.247 7.761a6 6 0 0 1 0 8.478"/><path d="M19.075 4.933a10 10 0 0 1 0 14.134"/><path d="M4.925 19.067a10 10 0 0 1 0-14.134"/><path d="M7.753 16.239a6 6 0 0 1 0-8.478"/><circle cx="12" cy="12" r="2"/>',
  'dev.opendelay.toggle': '<path d="m2 9 3-3 3 3"/><path d="M13 18H7a2 2 0 0 1-2-2V6"/><path d="m22 15-3 3-3-3"/><path d="M11 6h6a2 2 0 0 1 2 2v10"/>',
  'dev.opendelay.status': '<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/>',
  'dev.opendelay.dump': '<circle cx="6" cy="6" r="3"/><path d="M8.12 8.12 12 12"/><path d="M20 4 8.12 15.88"/><circle cx="6" cy="18" r="3"/><path d="M14.8 14.8 20 20"/>',
  'dev.opendelay.panic': '<path d="M15.914 4a1.5 1.5 0 00-2.474-1.561l-9 9A1.5 1.5 0 005.5 14h4.002a.5.5 0 01.471.666L8.086 20a1.5 1.5 0 002.475 1.56l9-9A1.5 1.5 0 0018.5 10h-3.997a.5.5 0 01-.472-.667z"/>',
};

const LABELS = {
  en: { 'dev.opendelay.setdelay': 'Delay', 'dev.opendelay.golive': 'Live', 'dev.opendelay.toggle': 'Toggle', 'dev.opendelay.status': 'Status', 'dev.opendelay.dump': 'Cut', 'dev.opendelay.panic': 'Panic' },
  fr: { 'dev.opendelay.setdelay': 'Délai', 'dev.opendelay.golive': 'Direct', 'dev.opendelay.toggle': 'Basculer', 'dev.opendelay.status': 'État', 'dev.opendelay.dump': 'Couper', 'dev.opendelay.panic': 'Panique' },
};

export const ACTIONS = Object.keys(GLYPHS);

export function labelFor(action, language = 'en') {
  const table = String(language).toLowerCase().startsWith('fr') ? LABELS.fr : LABELS.en;
  return table[action] ?? '';
}

// 144×144 key face. The bottom band stays free for the live status title (TitleAlignment bottom).
// Active keys use the light face of the app preview's selected key.
export function keySvg(action, { active = false, language = 'en' } = {}) {
  const glyph = GLYPHS[action];
  if (!glyph) throw new Error(`Unknown action ${action}`);
  const face = active ? '#eeeeeb' : '#29292d';
  const ink = active ? '#17171a' : '#d8d8de';
  const label = labelFor(action, language).replace(/[<>&]/g, '');
  return `<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144">`
    + `<rect width="144" height="144" fill="${face}"/>`
    + `<g transform="translate(50 22) scale(1.8333)" fill="none" stroke="${ink}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${glyph}</g>`
    + `<text x="72" y="94" fill="${ink}" font-family="Segoe UI, Arial, sans-serif" font-size="19" font-weight="600" text-anchor="middle">${label}</text>`
    + `</svg>`;
}

// Action-list icon: monochrome glyph on a transparent background, as Stream Deck expects.
export function listSvg(action) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${GLYPHS[action]}</svg>`;
}

export const dataUrl = svg => `data:image/svg+xml;charset=utf8,${encodeURIComponent(svg)}`;
