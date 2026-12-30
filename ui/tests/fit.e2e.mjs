import { chromium } from 'playwright';
import { launchHeadless } from './headless.mjs';
import { createServer } from 'vite';
import assert from 'node:assert/strict';

// Every page and sub-tab must fit both the default desktop window (1100 × 820) and the
// minimum one (960 × 640) without vertical scrolling, in French and English.
const server = await createServer({ server: { host: '127.0.0.1', port: 0, strictPort: false }, logLevel: 'error' });
const preferences = { language: 'fr', mode: 'instant', buffer_ms: 60000, disk_bytes: 2147483648, cache_bytes: 67108864, api_port: 49154, rtmp_port: 49155, lan_ingest: false, startup: false, quit_on_close: false, onboarding_complete: true, hotkeys: { mode: 'standard', start_delay: null, go_live: null, toggle_overlay: null, custom_delay: null, custom_delay_ms: 60000, dump: null, panic: null, dump_seconds: 5 }, alerts: { sound_on_hotkey: false, sound_on_incident: true, notify_on_incident: true } };
const twoRoutes = [
  { id: 'twitch', name: 'Twitch', platform: 'twitch', local_app: 'twitch', upstream_url: 'rtmps://ingest.global-contribute.live-video.net/app', enabled: true, include_in_group: true },
  { id: 'youtube', name: 'YouTube', platform: 'youtube', local_app: 'youtube', upstream_url: 'rtmp://a.rtmp.youtube.com/live2', enabled: true, include_in_group: true },
];
// Crowded case: 32 outputs (the engine's maximum) and six LAN interfaces. Their lists must
// scroll inside their own area so the page itself still does not scroll.
const manyRoutes = Array.from({ length: 32 }, (_, index) => ({ id: `out${index}`, name: `Sortie ${index + 1}`, platform: index % 2 ? 'youtube' : 'twitch', local_app: `out${index}`, upstream_url: 'rtmp://a.rtmp.youtube.com/live2', enabled: true, include_in_group: true }));
const addresses = Array.from({ length: 6 }, (_, index) => ({ ip: `192.168.${index}.20`, interface: `Ethernet ${index + 1}` }));
const lan = list => ({ enabled: true, configured: true, restart_required: false, rtmp_port: 49155, addresses, routes: list.map(route => ({ id: route.id, name: route.name, platform: route.platform, enabled: true, url: `rtmp://${addresses[0].ip}:49155/${route.local_app}~secret`, urls: addresses.map(address => `rtmp://${address.ip}:49155/${route.local_app}~secret`) })) });
const scenarios = [{ name: 'base', routes: twoRoutes, pages: ['dashboard', 'routes', 'overlay', 'streamdeck', 'setup', 'help', 'settings'] }, { name: '32 sorties', routes: manyRoutes, lan: true, pages: ['dashboard', 'routes', 'setup'] }, { name: 'sans sortie', routes: [], pages: ['dashboard', 'routes', 'setup'] }, { name: 'OBS arrêté', routes: twoRoutes, offline: true, pages: ['dashboard'] }];
const runtime = id => ({ id, is_connected: true, generation: 1, transport_state: 'connected', effective_mode: 'instant_delayed', desired_delay_ms: 30000, effective_delay_ms: 30000, buffer: { fill_ms: 60000, target_ms: 60000, ready: true, degraded: false, size_bytes: 5000000 }, bytes_received: 10000000, bytes_sent: 9000000, error: null, warnings: id === 'youtube' ? [{ code: 'keyframe_interval', severity: 'error', detail: 'Keyframe interval up to 6000 ms' }] : [] });
const metrics = { process: { cpu_percent: 0.3, cpu_window_ms: 10000, logical_cores: 8, working_set_bytes: 14680064 }, history: { used_bytes: 1288490189, capacity_bytes: 2147483648, write_queue_bytes: 0, write_queue_limit_bytes: 67108864 } };
const summaryKinds = ['started', 'delay_changed', 'go_live', 'dump', 'panic', 'drain', 'disconnect', 'degraded', 'recovering', 'recovered', 'ended'];
const makeSummary = active => ({
  schema_version: 1,
  started_at: '2026-12-30T11:00:00Z',
  ended_at: active ? '' : '2026-12-30T11:20:00Z',
  duration_ms: 1200000,
  active,
  peak_delay_ms: 30000,
  dump_count: 2,
  panic_count: 1,
  incident_count: 3,
  routes: [
    { id: 'twitch', name: 'Twitch', platform: 'twitch', connected_ms: 1185000, bytes_received: 104857600, bytes_sent: 102760448, peak_delay_ms: 30000, incidents: 1, ended_with_error: false },
    { id: 'youtube', name: 'YouTube', platform: 'youtube', connected_ms: 1120000, bytes_received: 94371840, bytes_sent: 91226112, peak_delay_ms: 30000, incidents: 2, ended_with_error: !active },
  ],
  timeline: Array.from({ length: 20 }, (_, index) => {
    const kind = summaryKinds[index % summaryKinds.length];
    const offset_ms = index * 60000;
    return {
      at: `2026-12-30T11:${String(index).padStart(2, '0')}:00Z`,
      offset_ms,
      kind,
      ...(index % 2 ? { route_id: 'youtube', route_name: 'YouTube' } : { route_id: 'twitch', route_name: 'Twitch' }),
      ...(kind === 'delay_changed' ? { delay_ms: 30000 } : {}),
      ...(kind === 'dump' ? { seconds: 5 } : {}),
      ...(index % 3 === 0 ? { detail: `Detail event ${index + 1}` } : {}),
    };
  }),
});
const summaryResponse = { active: makeSummary(true), last: makeSummary(false) };
const supportReportResponse = { generated_at: '2026-12-30T12:00:00Z', report: 'Open-Delay Support Report\nVersion: 0.3.0\nRoutes: 2' };
const sizes = [{ width: 1100, height: 820 }, { width: 960, height: 640 }];
const failures = [];
const report = [];
// FIT_SHOTS=<dir>: also save a screenshot of every page and sub-tab (French, both sizes).
const shots = process.env.FIT_SHOTS;
let browser;
try {
  await server.listen();
  const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  browser = await launchHeadless(chromium, { executablePath: process.env.CHROMIUM_PATH || 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless: true, timeout: 15000 });
  for (const scenario of scenarios) for (const lang of ['fr', 'en']) for (const size of sizes) {
    const { routes } = scenario;
    const prefs = { ...preferences, lan_ingest: !!scenario.lan };
    const page = await browser.newPage({ viewport: { width: size.width, height: size.height }, reducedMotion: 'reduce' });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.addInitScript(value => { localStorage.setItem('open-delay.language', value); localStorage.setItem('open-delay.intro-v1', 'seen'); }, lang);
    await page.route('**/api/v1/**', async request => {
      const url = new URL(request.request().url()); let data;
      if (url.pathname.endsWith('/session')) data = { token: 'isolated-test' };
      else if (url.pathname.endsWith('/events')) return request.fulfill({ status: 503, body: 'unavailable' });
      else if (url.pathname.endsWith('/overlay-control')) data = { config: null, revision: 0, source_recent: false, test: null };
      else if (url.pathname.endsWith('/status')) data = { sequence: 1, version: '0.3.0', mode: 'instant', effective_mode: 'instant_delayed', is_connected: !scenario.offline, desired_delay_ms: 30000, effective_delay_ms: 30000, transition_in_progress: false, overlay_hidden: false, routes: routes.map(item => scenario.offline ? { ...runtime(item.id), is_connected: false, transport_state: 'disconnected', effective_mode: 'live', effective_delay_ms: 0, warnings: [] } : runtime(item.id)), preferences: { ...prefs, language: lang }, endpoints: { api_base: origin, rtmp_port: 49155 } };
      else if (url.pathname.endsWith('/routes')) data = { routes };
      else if (url.pathname.endsWith('/metrics')) data = metrics;
      else if (url.pathname.endsWith('/preferences')) data = { ...prefs, language: lang };
      else if (url.pathname.endsWith('/lan')) data = lan(routes);
      else if (url.pathname.endsWith('/summary')) data = summaryResponse;
      else if (url.pathname.endsWith('/support-report')) data = supportReportResponse;
      else if (url.pathname.endsWith('/diagnostics')) data = { entries: Array.from({ length: 80 }, (_, index) => ({ at: `2026-11-28T20:${String(index % 60).padStart(2, '0')}:00Z`, level: 'info', message: `Route youtube: event ${index}` })) };
      else data = { entries: [] };
      await request.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(data) });
    });
    const measure = async name => {
      const label = scenario.name === 'base' ? name : `${name} (${scenario.name})`;
      // Wait for layout to settle (fonts, polled data) instead of a fixed delay.
      await page.evaluate(() => document.fonts.ready);
      let previous = -1;
      for (let i = 0; i < 20; i++) {
        const height = await page.evaluate(() => document.documentElement.scrollHeight);
        if (height === previous) break;
        previous = height;
        await page.waitForTimeout(60);
      }
      const { scroll, inner, wide } = await page.evaluate(() => ({ scroll: document.documentElement.scrollHeight, inner: innerHeight, wide: document.documentElement.scrollWidth - innerWidth }));
      if (wide > 1) failures.push(`${lang} ${size.width}×${size.height} ${label}: page scrolls sideways by ${wide}px`);
      const overflow = scroll - inner;
      report.push(`${lang} ${size.width}×${size.height} ${label}: ${overflow > 1 ? `+${overflow}px` : 'fits'}`);
      if (shots && lang === 'fr') await page.screenshot({ path: `${shots}/${size.width}x${size.height}-${label.replace(/[^a-z0-9]+/gi, '-').replace(/-$/, '').toLowerCase()}.png`, fullPage: true });
      if (overflow > 1) failures.push(`${lang} ${size.width}×${size.height} ${label}: page scrolls by ${overflow}px`);
    };
    for (const current of scenario.pages) {
      await page.goto(`${origin}/?page=${current}`, { waitUntil: 'domcontentloaded' });
      await page.locator('main h1').waitFor();
      if (current === 'dashboard') await page.locator('.engine-resources').waitFor({ timeout: 4000 });
      if (current === 'streamdeck') await page.locator('.deck-download').waitFor();
      if (current === 'dashboard' && scenario.offline) await page.locator('.outputs-hint').waitFor();
      if (current === 'overlay') await page.locator('.overlay-apply-bar button:not([disabled]), .overlay-apply-bar').first().waitFor();
      const tablists = page.locator('main [role=tablist]');
      const lists = await tablists.count();
      if (!lists) { await measure(current); continue; }
      for (let list = 0; list < lists; list++) {
        const tabs = tablists.nth(list).getByRole('tab');
        const count = await tabs.count();
        for (let index = 0; index < count; index++) {
          const tab = tabs.nth(index);
          const name = (await tab.innerText()).replace(/\s+/g, ' ').trim();
          await tab.click();
          await page.waitForFunction(element => element.getAttribute('aria-selected') === 'true', await tab.elementHandle());
          if (current === 'settings' && /Raccourcis|Shortcuts/.test(name)) {
            const mode = page.getByRole('combobox', { name: lang === 'fr' ? 'Mode de raccourcis globaux' : 'Global shortcut mode', exact: true });
            assert.equal(await mode.innerText(), lang === 'fr' ? 'Standard (par défaut)' : 'Standard (default)');
            await mode.click();
            await page.getByRole('option', { name: lang === 'fr' ? 'Bas niveau (jeux plein écran)' : 'Low-level (fullscreen games)', exact: true }).waitFor();
            await page.keyboard.press('Escape');
          }
          if (current === 'help' && /Dernier stream|Last stream/.test(name)) {
            await page.locator('.summary-panel .summary-kpis').waitFor();
          }
          if (current === 'help' && /Journaux|Logs/.test(name)) {
            await page.getByRole('button', { name: lang === 'fr' ? 'Charger les journaux' : 'Load logs', exact: true }).click();
            await page.locator('.log-view').waitFor();
          }
          if (scenario.lan && /autre PC|another PC/.test(name)) await page.locator('.lan-routes').waitFor();
          await measure(`${current} › ${name}`);
        }
      }
    }
    if (scenario.name === 'base') {
      // The welcome introduction: each of its four screens fits the window, without scrolling inside the dialog.
      await page.goto(`${origin}/?page=setup`, { waitUntil: 'domcontentloaded' });
      await page.getByRole('button', { name: lang === 'fr' ? 'Revoir la présentation' : 'Replay introduction', exact: true }).click();
      await page.locator('.welcome-intro').waitFor();
      for (let screen = 1; screen <= 4; screen++) {
        if (screen > 1) await page.getByRole('button', { name: lang === 'fr' ? 'Découvrir la suite' : 'Keep exploring', exact: true }).click();
        await page.waitForFunction(index => document.querySelectorAll('.welcome-navigation [aria-current=step]').length === 1 && [...document.querySelectorAll('.welcome-navigation li button')].findIndex(button => button.getAttribute('aria-current') === 'step') === index, screen - 1);
        await page.evaluate(() => document.fonts.ready);
        const box = await page.locator('.dialog').evaluate(dialog => { const rect = dialog.getBoundingClientRect(); const body = dialog.querySelector('.dialog-body'); return { top: rect.top, bottom: rect.bottom, inner: body ? body.scrollHeight - body.clientHeight : 0 }; });
        const label = `intro › écran ${screen}`;
        const fits = box.top >= 0 && box.bottom <= size.height + 1 && box.inner <= 1;
        report.push(`${lang} ${size.width}×${size.height} ${label}: ${fits ? 'fits' : `dialog ${Math.round(box.top)}–${Math.round(box.bottom)}, body +${box.inner}px`}`);
        if (!fits) failures.push(`${lang} ${size.width}×${size.height} ${label}: does not fit`);
        if (shots && lang === 'fr') await page.screenshot({ path: `${shots}/${size.width}x${size.height}-intro-${screen}.png` });
      }
    }
    assert.deepEqual(errors, [], `${lang} ${size.width}: page errors`);
    await page.close();
  }
} finally {
  await browser?.close().catch(() => {});
  await server.close().catch(() => {});
}
console.log(report.join('\n'));
if (failures.length) { console.error(`\n${failures.length} page(s) scroll:\n${failures.join('\n')}`); process.exitCode = 1; }
else console.log('\nOK every page and sub-tab fits 1100 × 820 and 960 × 640 without scrolling');
