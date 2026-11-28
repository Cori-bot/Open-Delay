import { describe, expect, it } from 'vitest';
import { colors, overlayPalette, themes, themeSurface } from './overlay';
import { hexToRgb, rgbToOklch, surfaceBackdrops, worstContrast } from './overlayColor';

describe('overlay colours', () => {
  it('keeps every chromatic accent on one OKLCH lightness and chroma', () => {
    for (const [key, hex] of Object.entries(colors)) {
      const { l, c } = rgbToOklch(hexToRgb(hex));
      if (key === 'white') { expect(l).toBeGreaterThan(0.94); continue; }
      expect(l).toBeCloseTo(0.76, 2);
      expect(c).toBeCloseTo(0.12, 2);
    }
  });
  it('derives accent text that reads on every theme card, over a black or a white scene, in both blending models', () => {
    for (const theme of themes) for (const accent of Object.values(colors)) {
      const { surface, ink, inkLarge } = overlayPalette(theme, accent);
      expect(worstContrast(hexToRgb(ink), surface), `${theme} ${accent} small`).toBeGreaterThanOrEqual(5);
      expect(worstContrast(hexToRgb(inkLarge), surface), `${theme} ${accent} large`).toBeGreaterThanOrEqual(4.5);
    }
  });
  it('judges translucent cards in linear light too, as OBS composites them', () => {
    expect(surfaceBackdrops({ color: '#000000', alpha: 0.5, tone: 'dark' })).toHaveLength(4);
  });
  it('keeps the theme neutrals (titles and body text from overlay.css) readable', () => {
    const neutrals = { dark: ['#f5f5f7', '#d4d4d8', '#e4e4e7'], light: ['#18181b', '#52525b'] };
    for (const theme of themes) for (const accent of Object.values(colors)) {
      const surface = themeSurface(theme, accent);
      for (const text of neutrals[surface.tone]) expect(worstContrast(hexToRgb(text), surface), `${theme} ${text}`).toBeGreaterThanOrEqual(4.5);
    }
  });
});
