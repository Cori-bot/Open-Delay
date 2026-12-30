import { chromium } from 'playwright';
import { launchHeadless } from './headless.mjs';
import { createServer } from 'vite';
import assert from 'node:assert/strict';

// The OBS dock view (/dock): an OBS browser dock has no minimum size, so the view must stay
// usable from 260 × 200 up: no sideways scroll, the delay and every live action visible, and
// the commands reach the engine with the same two-click safety as the dashboard.
// DOCK_SHOTS=<dir> saves a screenshot per size; DOCK_PATH=<path> captures another URL only.
const server = await createServer({ server: { host: '127.0.0.1', port: 0, strictPort: false }, logLevel: 'error' });
const preferences = { language: 'fr', mode: 'instant', buffer_ms: 60000, disk_bytes: 2147483648, cache_bytes: 67108864, api_port: 49154, rtmp_port: 49155, lan_ingest: false, startup: false, quit_on_close: false, onboarding_complete: true, hotkeys: { start_delay: null, go_live: null, toggle_overlay: null, custom_delay: null, custom_delay_ms: 60000, dump: 'Ctrl+Shift+X', panic: 'F9', dump_seconds: 5 } };
const routes = [
  { id: 'twitch', name: 'Twitch', platform: 'twitch', local_app: 'twitch', upstream_url: 'rtmps://ingest.global-contribute.live-video.net/app', enabled: true, include_in_group: true },
  { id: 'youtube', name: 'YouTube', platform: 'youtube', local_app: 'youtube', upstream_url: 'rtmp://a.rtmp.youtube.com/live2', enabled: true, include_in_group: true },
];
const runtime = (id, connected) => ({ id, is_connected: connected, generation: 1, transport_state: connected ? 'connected' : 'disconnected', effective_mode: connected ? 'instant_delayed' : 'live', desired_delay_ms: 30000, effective_delay_ms: connected ? 30000 : 0, buffer: { fill_ms: connected ? 60000 : 0, target_ms: 60000, ready: connected, degraded: false, size_bytes: 5000000 }, bytes_received: 10000000, bytes_sent: 9000000, error: null, warnings: [] });
const sizes = [{ width: 260, height: 200 }, { width: 320, height: 480 }, { width: 600, height: 400 }];
const path = process.env.DOCK_PATH || '/dock';
const shotsOnly = path !== '/dock';
const shots = process.env.DOCK_SHOTS;
const report = [];
let browser;
try {
  await server.listen();
  const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  browser = await launchHeadless(chromium, { executablePath: process.env.CHROMIUM_PATH || 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless: true, timeout: 15000 });
  for (const lang of ['fr', 'en']) for (const size of sizes) for (const scenario of ['live', 'offline']) {
    const connected = scenario === 'live';
    let draining = false;
    const page = await browser.newPage({ viewport: size, reducedMotion: 'reduce' });
    const errors = [];
    const commands = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.addInitScript(value => { localStorage.setItem('open-delay.language', value); localStorage.setItem('open-delay.intro-v1', 'seen'); }, lang);
    const status = () => ({ sequence: 1 + commands.length, version: '0.3.0', mode: 'instant', effective_mode: 'instant_delayed', is_connected: connected, desired_delay_ms: 30000, effective_delay_ms: connected ? 30000 : 0, transition_in_progress: false, overlay_hidden: false, routes: routes.map(route => ({ ...runtime(route.id, connected), draining, drain_remaining_ms: draining ? 4200 : 0 })), preferences: { ...preferences, language: lang }, endpoints: { api_base: origin, rtmp_port: 49155 } });
    await page.route('**/api/v1/**', async request => {
      const url = new URL(request.request().url()); let data;
      if (url.pathname.endsWith('/session')) data = { token: 'isolated-test' };
      else if (url.pathname.endsWith('/events')) return request.fulfill({ status: 503, body: 'unavailable' });
      else if (url.pathname.endsWith('/status')) data = status();
      else if (url.pathname.endsWith('/routes')) data = { routes };
      else if (url.pathname.endsWith('/preferences')) data = { ...preferences, language: lang };
      else if (url.pathname.endsWith('/commands')) { const body = request.request().postDataJSON(); commands.push(body); data = { success: true, status: status(), results: [] }; }
      else data = { entries: [] };
      await request.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(data) });
    });
    const label = `${lang} ${size.width}×${size.height} ${scenario}`;
    // `/dock/` (trailing slash) is the same view.
    await page.goto(`${origin}${size.width === 320 && !shotsOnly ? '/dock/' : path}`, { waitUntil: 'domcontentloaded' });
    await page.evaluate(() => document.fonts.ready);
    if (shotsOnly) {
      await page.waitForTimeout(600);
      if (shots && lang === 'fr') await page.screenshot({ path: `${shots}/dock-before-${size.width}x${size.height}-${scenario}.png` });
      await page.close();
      continue;
    }
    const dock = page.locator('.dock');
    await dock.waitFor();
    await page.waitForFunction(value => document.querySelector('.dock-delay')?.textContent?.includes(value), connected ? '30' : '—');
    const { wide, tall } = await page.evaluate(() => ({ wide: document.documentElement.scrollWidth - innerWidth, tall: document.documentElement.scrollHeight - innerHeight }));
    assert.ok(wide <= 0, `${label}: the dock scrolls sideways by ${wide}px`);
    assert.ok(tall <= 0, `${label}: the dock scrolls by ${tall}px`);
    // Every live action is on screen, inside the window.
    const t = (fr, en) => lang === 'fr' ? fr : en;
    const visible = [
      page.getByRole('button', { name: t('Revenir au direct', 'Go live'), exact: true }),
      page.getByRole('button', { name: new RegExp(t('^Couper', '^Cut')) }),
      page.getByRole('button', { name: t('Panique', 'Panic'), exact: true }),
      ...[15, 30, 60].map(value => page.getByRole('button', { name: new RegExp(`^${value}\\s?s`) })),
    ];
    for (const control of visible) {
      const box = await control.boundingBox();
      assert.ok(box, `${label}: ${await control.textContent()} is visible`);
      assert.ok(box.x >= 0 && box.y >= 0 && box.x + box.width <= size.width + 0.5 && box.y + box.height <= size.height + 0.5, `${label}: ${await control.textContent()} fits the window (${JSON.stringify(box)})`);
      assert.ok(box.height >= 24 && box.width >= 32, `${label}: ${await control.textContent()} stays clickable (${Math.round(box.width)}×${Math.round(box.height)})`);
    }
    assert.ok(await page.locator('.dock-brand').isVisible(), `${label}: brand mark`);
    if (connected) {
      // Presets and go live send their command at once.
      await page.getByRole('button', { name: /^15\s?s/ }).click();
      for (let i = 0; i < 40 && !commands.some(item => item.action === 'set_delay' && item.delay_ms === 15000); i++) await page.waitForTimeout(25);
      assert.ok(commands.some(item => item.action === 'set_delay' && item.delay_ms === 15000), `${label}: 15 s preset sends set_delay`);
      await page.getByRole('button', { name: t('Revenir au direct', 'Go live'), exact: true }).click();
      for (let i = 0; i < 40 && !commands.some(item => item.action === 'go_live'); i++) await page.waitForTimeout(25);
      assert.ok(commands.some(item => item.action === 'go_live'), `${label}: Direct sends go_live`);
      // Cut and Panic: a single click only arms; a second deliberate click confirms.
      const before = commands.length;
      const cut = page.getByRole('button', { name: new RegExp(t('^Couper', '^Cut')) });
      await cut.click();
      await page.waitForTimeout(450);
      assert.equal(commands.length, before, `${label}: one click never cuts`);
      await page.getByRole('button', { name: new RegExp(t('^Confirmer', '^Confirm')) }).click();
      for (let i = 0; i < 40 && commands.length === before; i++) await page.waitForTimeout(25);
      assert.deepEqual(commands.at(-1), { id: commands.at(-1).id, action: 'dump', seconds: 5 }, `${label}: confirmed cut sends dump 5 s`);
      const mark = commands.length;
      await page.getByRole('button', { name: t('Panique', 'Panic'), exact: true }).dblclick();
      await page.waitForTimeout(450);
      assert.equal(commands.length, mark, `${label}: a double click never panics`);
      await page.getByRole('button', { name: new RegExp(t('^Confirmer', '^Confirm')) }).click();
      for (let i = 0; i < 40 && commands.length === mark; i++) await page.waitForTimeout(25);
      assert.equal(commands.at(-1).action, 'panic', `${label}: confirmed panic`);
      await page.waitForTimeout(450);
      // Shortcuts never cut or panic in one press: the first one arms, a second one confirms.
      await page.evaluate(() => document.activeElement instanceof HTMLElement && document.activeElement.blur());
      const keyed = commands.length;
      await page.keyboard.press('F9');
      await page.waitForTimeout(450);
      assert.equal(commands.length, keyed, `${label}: one panic shortcut press only arms`);
      await page.keyboard.press('F9');
      for (let i = 0; i < 40 && commands.length === keyed; i++) await page.waitForTimeout(25);
      assert.equal(commands.at(-1).action, 'panic', `${label}: second panic shortcut confirms`);
      await page.waitForTimeout(450);
      await page.keyboard.press('Control+Shift+X');
      await page.waitForTimeout(450);
      assert.equal(commands.length, keyed + 1, `${label}: one cut shortcut press only arms`);
      await page.keyboard.press('Escape');
      // Mode change returns every connected output to live: two clicks; the current mode sends nothing.
      if (size.height >= 280) {
        const before = commands.length;
        await page.getByRole('button', { name: 'Instant', exact: true }).click();
        await page.waitForTimeout(450);
        assert.equal(commands.length, before, `${label}: the current mode sends nothing`);
        await page.getByRole('button', { name: 'Overlay', exact: true }).click();
        await page.waitForTimeout(450);
        assert.equal(commands.length, before, `${label}: one click never changes the mode while live`);
        assert.match(await page.locator('.dock-mode button.armed').innerText(), /Overlay \?/);
        await page.getByRole('button', { name: t('Confirmer : passer en Overlay', 'Confirm: switch to Overlay'), exact: true }).click();
        for (let i = 0; i < 40 && commands.length === before; i++) await page.waitForTimeout(25);
        assert.deepEqual({ ...commands.at(-1), id: undefined }, { id: undefined, action: 'set_mode', mode: 'overlay' }, `${label}: confirmed mode change`);
      }
      if (lang === 'fr' && size.width === 600) {
        draining = true;
        await page.reload({ waitUntil: 'domcontentloaded' });
        await page.getByText('VIDAGE · 5 s', { exact: true }).waitFor();
        assert.equal(await page.getByRole('button', { name: 'Revenir au direct', exact: true }).isDisabled(), true, `${label}: go live is blocked during drain`);
        assert.equal(await page.getByRole('button', { name: /^15\s?s/ }).isDisabled(), true, `${label}: delay presets are blocked during drain`);
        const beforeDrainActions = commands.length;
        await page.getByRole('button', { name: 'Couper immédiatement', exact: true }).click();
        await page.getByRole('button', { name: 'Panique immédiate', exact: true }).click();
        for (let i = 0; i < 40 && commands.length < beforeDrainActions + 2; i++) await page.waitForTimeout(25);
        assert.deepEqual(commands.slice(beforeDrainActions).map(item => item.action), ['cancel_drain', 'panic'], `${label}: Cut and Panic each send on one click`);
      }
    } else {
      // No output connected: nothing can be sent.
      for (const control of visible) assert.ok(await control.isDisabled() || await control.getAttribute('aria-disabled') === 'true', `${label}: ${await control.textContent()} disabled while offline`);
    }
    if (shots && lang === 'fr') await page.screenshot({ path: `${shots}/dock-${size.width}x${size.height}-${scenario}.png` });
    assert.deepEqual(errors, [], `${label}: page errors`);
    report.push(`${label}: ok`);
    await page.close();
  }
  if (!shotsOnly) {
    // H: a tall dock lists the outputs, only with at least two; a small dock never does. Never sideways.
    const three = [...routes, { id: 'kick', name: 'Kick avec un nom de sortie très long pour tester', platform: 'kick', local_app: 'kick', upstream_url: 'rtmp://kick.example/app', enabled: true, include_in_group: false }];
    for (const [list, size, present] of [[routes.slice(0, 1), { width: 600, height: 520 }, false], [three, { width: 600, height: 520 }, true], [three, { width: 260, height: 200 }, false], [three, { width: 260, height: 420 }, true]]) {
      const page = await browser.newPage({ viewport: size, reducedMotion: 'reduce' });
      await page.addInitScript(() => { localStorage.setItem('open-delay.language', 'fr'); });
      const focusCalls = []; let focusChecks = 0; let desktopGone = false;
      await page.route('**/api/v1/**', async request => {
        const url = new URL(request.request().url()); let data;
        if (url.pathname.endsWith('/session')) data = { token: 'isolated-test' };
        else if (url.pathname.endsWith('/events')) return request.fulfill({ status: 503, body: 'unavailable' });
        else if (url.pathname.endsWith('/status')) data = { sequence: 1, version: '0.3.0', instance_id: 'a', mode: 'instant', effective_mode: 'instant_delayed', is_connected: true, desired_delay_ms: 30000, effective_delay_ms: 30000, transition_in_progress: false, overlay_hidden: false, routes: list.map((route, index) => runtime(route.id, index !== 1)), preferences, endpoints: { api_base: origin, rtmp_port: 49155 } };
        else if (url.pathname.endsWith('/routes')) data = { routes: list };
        else if (url.pathname.endsWith('/preferences')) data = preferences;
        // G: an attached desktop window; the dock asks it to come forward instead of opening a tab.
        else if (url.pathname.endsWith('/focus')) { if (request.request().method() === 'POST') { focusCalls.push(request.request().postDataJSON()); data = { success: true, accepted: true }; } else { focusChecks += 1; data = { available: !desktopGone }; } }
        else data = { entries: [] };
        await request.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(data) });
      });
      const label = `${list.length} sortie(s) ${size.width}×${size.height}`;
      await page.goto(`${origin}/dock`, { waitUntil: 'domcontentloaded' });
      await page.waitForFunction(() => document.querySelector('.dock-delay')?.textContent?.includes('30'));
      await page.evaluate(() => document.fonts.ready);
      const outputs = page.locator('.dock-outputs');
      assert.equal(await outputs.isVisible(), present, `${label}: output list ${present ? 'shown' : 'hidden'}`);
      if (list.length < 2) assert.equal(await outputs.count(), 0, `${label}: no list with one output`);
      if (present) {
        assert.equal(await outputs.locator('li').count(), 3);
        assert.match(await outputs.innerText(), /Twitch[\s\S]*Délai actif[\s\S]*30 s[\s\S]*YouTube[\s\S]*En attente[\s\S]*—/i);
        // "Not grouped" stays visible, as a short tag in a narrow dock (the full words stay for screen readers).
        const narrow = size.width <= 340;
        assert.equal(await outputs.locator('.outside-short').isVisible(), narrow, `${label}: short not-grouped tag`);
        assert.equal(await outputs.locator('.outside-long').evaluate(element => element.getBoundingClientRect().width > 2), !narrow, `${label}: long not-grouped label`);
        assert.match(await outputs.locator('.outside-long').textContent(), /hors groupe/);
      }
      const { wide, tall } = await page.evaluate(() => ({ wide: document.documentElement.scrollWidth - innerWidth, tall: document.documentElement.scrollHeight - innerHeight }));
      assert.ok(wide <= 0 && tall <= 0, `${label}: no page scroll (${wide}, ${tall})`);
      for (const name of ['Revenir au direct', 'Panique']) {
        const box = await page.getByRole('button', { name, exact: true }).boundingBox();
        assert.ok(box && box.y + box.height <= size.height + 0.5, `${label}: ${name} visible`);
      }
      // The delay is not clipped by the list.
      const clipped = await page.evaluate(() => { const readout = document.querySelector('.dock-readout').getBoundingClientRect(); const number = document.querySelector('.dock-delay').getBoundingClientRect(); return number.bottom > readout.bottom + 1 || number.top < readout.top - 1; });
      assert.equal(clipped, false, `${label}: delay fully visible`);
      if (present && size.height === 520) {
        if (shots) await page.screenshot({ path: `${shots}/dock-${size.width}x${size.height}-outputs.png` });
        const open = page.getByRole('link', { name: 'Afficher la fenêtre Open-Delay', exact: true });
        await open.waitFor({ timeout: 3000 });
        const tabs = page.context().pages().length;
        await open.click();
        for (let i = 0; i < 40 && !focusCalls.length; i++) await page.waitForTimeout(25);
        assert.deepEqual(focusCalls, [{ page: 'dashboard' }], `${label}: focus requested`);
        await page.waitForTimeout(200);
        assert.equal(page.context().pages().length, tabs, `${label}: no browser tab opened`);
        // The window closed since: the click checks again and opens a tab (or offers a link if blocked).
        const checks = focusChecks; desktopGone = true;
        const popup = page.context().waitForEvent('page', { timeout: 3000 }).catch(() => null);
        await open.click();
        const tab = await popup;
        assert.ok(focusChecks > checks, `${label}: availability checked on click`);
        assert.equal(focusCalls.length, 1, `${label}: no focus asked of a gone window`);
        if (tab) { assert.match(tab.url(), /full=1/); await tab.close(); }
        else await page.locator('.dock-blocked a').waitFor({ timeout: 1000 });
        // Direct cancels an armed Panic.
        const panicButton = page.getByRole('button', { name: 'Panique', exact: true });
        await panicButton.click();
        await page.getByRole('button', { name: 'Confirmer : direct immédiat', exact: true }).waitFor();
        await page.getByRole('button', { name: 'Revenir au direct', exact: true }).click();
        await panicButton.waitFor({ timeout: 1000 });
        assert.equal(await page.locator('.panic-button.armed').count(), 0, `${label}: Direct disarms Panic`);
      }
      report.push(`${label}: list ${present ? 'shown' : 'hidden'}`);
      await page.close();
    }
    // G: engine without the desktop app: the link keeps opening the full app in a new tab.
    {
      const page = await browser.newPage({ viewport: { width: 320, height: 480 } });
      await page.addInitScript(() => { localStorage.setItem('open-delay.language', 'fr'); });
      await page.route('**/api/v1/**', async request => {
        const url = new URL(request.request().url()); let data;
        if (url.pathname.endsWith('/session')) data = { token: 'isolated-test' };
        else if (url.pathname.endsWith('/events')) return request.fulfill({ status: 503, body: 'unavailable' });
        else if (url.pathname.endsWith('/status')) data = { sequence: 1, version: '0.3.0', mode: 'instant', effective_mode: 'live', is_connected: false, desired_delay_ms: 0, effective_delay_ms: 0, transition_in_progress: false, overlay_hidden: false, routes: [], preferences, endpoints: { api_base: origin, rtmp_port: 49155 } };
        else if (url.pathname.endsWith('/routes')) data = { routes: [] };
        else if (url.pathname.endsWith('/focus')) data = { available: false };
        else data = preferences;
        await request.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(data) });
      });
      await page.goto(`${origin}/dock`, { waitUntil: 'domcontentloaded' });
      const open = page.getByRole('link', { name: 'Ouvrir Open-Delay en entier', exact: true });
      await open.waitFor();
      assert.equal(await open.getAttribute('target'), '_blank');
      const popup = page.context().waitForEvent('page', { timeout: 3000 });
      await open.click();
      const tab = await popup;
      assert.match(tab.url(), /full=1/);
      await tab.close();
      report.push('dock without desktop: new tab');
      await page.close();
    }
    // Inside OBS (window.obsstudio), the legacy dock address shows the dock; `full=1` and other pages keep the app.
    for (const [url, view] of [['/?page=dashboard', '.dock'], ['/', '.dock'], ['/?page=dashboard&full=1', '.app-shell'], ['/?page=settings', '.app-shell']]) {
      const page = await browser.newPage({ viewport: { width: 320, height: 480 } });
      await page.addInitScript(() => { window.obsstudio = { pluginVersion: 'test' }; localStorage.setItem('open-delay.intro-v1', 'seen'); });
      await page.route('**/api/v1/**', request => request.fulfill({ status: 503, body: 'unavailable' }));
      await page.goto(`${origin}${url}`, { waitUntil: 'domcontentloaded' });
      await page.locator(view).waitFor({ timeout: 4000 });
      report.push(`OBS ${url}: ${view}`);
      await page.close();
    }
  }
} finally {
  await browser?.close().catch(() => {});
  await server.close().catch(() => {});
}
if (!shotsOnly) console.log(`${report.join('\n')}\n\nOK dock usable at 260 × 200, 320 × 480 and 600 × 400; output list from 400 px high with 2+ outputs; focus link`);
