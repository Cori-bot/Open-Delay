import { describe, expect, it } from 'vitest';
import { canonicalHotkey, isAllowedHotkey } from './hotkeys';

describe('hotkey capture', () => {
  it('canonicalizes modifier aliases and ordering for duplicate detection', () => {
    expect(canonicalHotkey('Shift+Control+f')).toBe('Ctrl+Shift+F');
    expect(canonicalHotkey('ctrl+shift+F')).toBe(canonicalHotkey('Shift+Control+f'));
    expect(canonicalHotkey('Win+F13')).toBe('Meta+F13');
  });

  it('only allows F13–F24 without a modifier', () => {
    for (let number = 1; number <= 24; number++) {
      expect(isAllowedHotkey(`F${number}`, false)).toBe(number >= 13);
      expect(isAllowedHotkey(`F${number}`, true)).toBe(true);
    }
    expect(isAllowedHotkey('F25', false)).toBe(false);
    expect(isAllowedHotkey('a', false)).toBe(false);
    expect(isAllowedHotkey('a', true)).toBe(true);
  });
});
