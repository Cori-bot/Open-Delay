import { describe, expect, it } from 'vitest';
import { parseLan } from './validation';

const secret = '0123456789abcdef0123456789abcdef';
const view = {
  enabled: true, configured: true, restart_required: false, rtmp_port: 1935,
  addresses: [{ ip: '192.168.1.20', interface: 'Ethernet' }, { ip: '10.0.0.4' }],
  routes: [{ id: 'twitch', name: 'Twitch', platform: 'twitch', enabled: true, url: `rtmp://192.168.1.20:1935/twitch~${secret}`, urls: [`rtmp://192.168.1.20:1935/twitch~${secret}`, `rtmp://10.0.0.4:1935/twitch~${secret}`] }],
};

describe('LAN ingest view (C-6)', () => {
  it('accepts the engine view with one URL per address', () => {
    expect(parseLan(view)).toEqual(view);
  });
  it('accepts a disabled view without addresses or URLs', () => {
    const off = { enabled: false, configured: false, restart_required: false, rtmp_port: 0, addresses: [], routes: [] };
    expect(parseLan(off)).toEqual(off);
  });
  it('accepts routes without an address (no LAN IP found)', () => {
    const none = { ...view, addresses: [], routes: [{ ...view.routes[0], url: null, urls: [] }] };
    expect(parseLan(none).routes[0].url).toBeNull();
  });
  it('rejects URLs that are not plain LAN RTMP ingest addresses', () => {
    for (const url of ['rtmps://192.168.1.20:1935/twitch~x', `rtmp://evil.example:1935/twitch~${secret}`, 'rtmp://192.168.1.20:1935/twitch', `rtmp://192.168.1.20:1935/a/b~${secret}`]) {
      expect(() => parseLan({ ...view, routes: [{ ...view.routes[0], url, urls: [url, url] }] })).toThrow();
    }
  });
  it('rejects mismatched URL lists and malformed addresses', () => {
    expect(() => parseLan({ ...view, routes: [{ ...view.routes[0], urls: [view.routes[0].urls[0]] }] })).toThrow();
    expect(() => parseLan({ ...view, addresses: [{ ip: 'fe80::1' }, { ip: '10.0.0.4' }] })).toThrow();
    expect(() => parseLan({ ...view, enabled: 'yes' })).toThrow();
  });
});
