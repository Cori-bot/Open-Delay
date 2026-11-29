// Colour maths for the OBS overlay. Accents are authored in OKLCH so that every hue has the same
// perceived lightness; the text drawn in the accent is then derived per theme so it stays readable
// on that theme's card (WCAG contrast measured against the card composited over black AND white,
// because a translucent card sits on top of any game).
type Rgb = [number, number, number];
export type Tone = 'dark' | 'light';
export type Surface = { color: string; alpha: number; tone: Tone };

const toLinear = (c: number) => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
const toGamma = (c: number) => c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055;
const clamp01 = (value: number) => Math.min(1, Math.max(0, value));

export function hexToRgb(hex: string): Rgb {
  const value = hex.replace('#', '');
  return [0, 2, 4].map(index => parseInt(value.slice(index, index + 2), 16) / 255) as Rgb;
}
export function rgbToHex(rgb: Rgb): string {
  return `#${rgb.map(channel => Math.round(clamp01(channel) * 255).toString(16).padStart(2, '0')).join('')}`;
}

function oklchToLinear(l: number, c: number, h: number): Rgb {
  const a = c * Math.cos(h * Math.PI / 180), b = c * Math.sin(h * Math.PI / 180);
  const l_ = (l + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m_ = (l - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s_ = (l - 0.0894841775 * a - 1.2914855480 * b) ** 3;
  return [
    4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
    -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
    -0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_,
  ];
}
export function rgbToOklch(rgb: Rgb): { l: number; c: number; h: number } {
  const [r, g, b] = rgb.map(toLinear);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  const L = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
  const A = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
  const B = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
  return { l: L, c: Math.hypot(A, B), h: (Math.atan2(B, A) * 180 / Math.PI + 360) % 360 };
}
/** OKLCH to sRGB, lowering chroma (never lightness or hue) until the colour fits the gamut. */
export function oklch(l: number, c: number, h: number): Rgb {
  let chroma = c;
  for (;;) {
    const linear = oklchToLinear(l, chroma, h);
    if (chroma <= 0 || linear.every(channel => channel >= -1e-5 && channel <= 1 + 1e-5)) return linear.map(channel => toGamma(clamp01(channel))) as Rgb;
    chroma = Math.max(0, chroma - 0.002);
  }
}

export function luminance(rgb: Rgb): number {
  const [r, g, b] = rgb.map(toLinear);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
export function contrast(a: Rgb, b: Rgb): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}
/**
 * The card as viewers can see it: alone when opaque, otherwise over the darkest and the brightest scene,
 * blended both on encoded sRGB values (browsers) and in linear light (OBS compositing). Callers keep the worst.
 */
export function surfaceBackdrops(surface: Surface): Rgb[] {
  const rgb = hexToRgb(surface.color);
  if (surface.alpha >= 1) return [rgb];
  const a = surface.alpha;
  return [0, 1].flatMap(scene => [
    rgb.map(channel => channel * a + scene * (1 - a)) as Rgb,
    rgb.map(channel => toGamma(toLinear(channel) * a + scene * (1 - a))) as Rgb,
  ]);
}
export const worstContrast = (ink: Rgb, surface: Surface) => Math.min(...surfaceBackdrops(surface).map(backdrop => contrast(ink, backdrop)));

/**
 * Same hue as the accent, lightness moved away from the card until the text reaches `target`.
 * On dark cards the authored accent usually passes untouched; on light cards it becomes a deep shade.
 */
export function accentInk(accent: string, surface: Surface, target = 4.5): string {
  const { l, c, h } = rgbToOklch(hexToRgb(accent));
  const step = surface.tone === 'dark' ? 0.005 : -0.005;
  // Deep shades keep their colour: a little more chroma than the pastel accent, clipped by the gamut.
  const chroma = surface.tone === 'light' ? Math.max(c, Math.min(0.16, c * 1.25)) : c;
  for (let lightness = l; lightness >= 0 && lightness <= 1; lightness += step) {
    // Judge the colour that ships: the rounded hex, not the unrounded maths.
    const ink = rgbToHex(oklch(lightness, chroma, h));
    if (worstContrast(hexToRgb(ink), surface) >= target) return ink;
  }
  return surface.tone === 'dark' ? '#ffffff' : '#000000';
}

export const rgba = (hex: string, alpha: number) => {
  const [r, g, b] = hexToRgb(hex).map(channel => Math.round(channel * 255));
  return alpha >= 1 ? hex : `rgb(${r} ${g} ${b} / ${Math.round(alpha * 1000) / 10}%)`;
};
/** Black or white, whichever reads better on top of `hex` (used for the check mark in swatches). */
export const onColor = (hex: string) => contrast(hexToRgb(hex), [0, 0, 0]) >= contrast(hexToRgb(hex), [1, 1, 1]) ? '#111111' : '#ffffff';
