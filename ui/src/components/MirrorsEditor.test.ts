import { describe, expect, it } from 'vitest';
import { invalidMirrorIds } from './MirrorsEditor';
import type { RouteMirror } from '../types';

const mirror = (overrides: Partial<RouteMirror> = {}): RouteMirror => ({
  id: 'mirror-a', name: 'Backup', platform: 'custom', upstream_url: 'rtmps://backup.example/app',
  enabled: true, key_storage: 'credential_manager', ...overrides,
});

describe('mirror editor key scope and validation', () => {
  it('matches backend URL validation for disabled mirrors', () => {
    expect(invalidMirrorIds([mirror({ enabled: false, upstream_url: '' })])).toEqual([]);
    expect(invalidMirrorIds([mirror({ enabled: false, upstream_url: 'not-an-rtmp-url' })])).toEqual(['mirror-a']);
    expect(invalidMirrorIds([mirror({ enabled: true, upstream_url: '' })])).toEqual(['mirror-a']);
  });
});
