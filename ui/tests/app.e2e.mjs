import { chromium } from 'playwright';
import { launchHeadless } from './headless.mjs';
import { createServer } from 'vite';
import assert from 'node:assert/strict';

const server = await createServer({ server: { host: '127.0.0.1', port: 0, strictPort: false }, logLevel: 'error' });
let browser;
const pages = ['dashboard','routes','overlay','streamdeck','setup','help','settings'];
const preferences = { language:'fr', mode:'instant', buffer_ms:60000, disk_bytes:2147483648, cache_bytes:67108864, api_port:49154, rtmp_port:49155, lan_ingest:false, startup:false, quit_on_close:false, onboarding_complete:true, hotkeys:{start_delay:null,go_live:null,toggle_overlay:null,custom_delay:null,custom_delay_ms:60000}, alerts:{sound_on_hotkey:false,sound_on_incident:true,notify_on_incident:true} };
const route = {id:'youtube',name:'YouTube',platform:'youtube',local_app:'youtube',upstream_url:'rtmp://a.rtmp.youtube.com/live2',enabled:true,include_in_group:true,mirrors:[{id:'mirror-a',name:'Backup',platform:'custom',upstream_url:'rtmps://backup.example/app',enabled:true,key_storage:'credential_manager'}]};
let configuredRoutes = [route];
const runtime = {id:'youtube',is_connected:true,generation:1,transport_state:'connected',effective_mode:'instant_delayed',desired_delay_ms:30000,effective_delay_ms:30000,bandwidth_test:true,mirrors:[{id:'mirror-a',state:'connected',key_set:true}],buffer:{fill_ms:60000,target_ms:60000,ready:true,degraded:false,size_bytes:5000000},bytes_received:10000000,bytes_sent:9000000,error:null,warnings:[{code:'keyframe_interval',severity:'error',detail:'Keyframe interval up to 6000 ms',params:{interval_ms:6000,recommended_ms:2000,max_ms:4000,irregular:false}},{code:'bitrate_spike',severity:'warning',detail:'Spike',params:{peak_kbps:9000,declared_kbps:6000}}]};
const metrics = {process:{cpu_percent:0.3,cpu_window_ms:10000,logical_cores:8,working_set_bytes:14680064},history:{used_bytes:1288490189,capacity_bytes:2147483648,write_queue_bytes:0,write_queue_limit_bytes:67108864}};
const summaryMock = {
  active: {
    schema_version: 1,
    started_at: '2026-12-30T11:30:00Z',
    ended_at: '',
    duration_ms: 180000,
    active: true,
    peak_delay_ms: 30000,
    dump_count: 1,
    panic_count: 0,
    incident_count: 1,
    routes: [{ id: 'youtube', name: 'YouTube', platform: 'youtube', connected_ms: 180000, bytes_received: 10485760, bytes_sent: 10240000, peak_delay_ms: 30000, incidents: 1, ended_with_error: false }],
    timeline: [
      { at: '2026-12-30T11:30:00Z', offset_ms: 0, kind: 'started' },
      { at: '2026-12-30T11:31:00Z', offset_ms: 60000, kind: 'delay_changed', delay_ms: 30000 },
      { at: '2026-12-30T11:32:00Z', offset_ms: 120000, kind: 'dump', seconds: 5, route_id: 'youtube', route_name: 'YouTube' },
      { at: '2026-12-30T11:32:30Z', offset_ms: 150000, kind: 'degraded', route_id: 'youtube', route_name: 'YouTube', detail: 'Bitrate spike' },
    ],
  },
  last: {
    schema_version: 1,
    started_at: '2026-12-30T10:00:00Z',
    ended_at: '2026-12-30T10:30:00Z',
    duration_ms: 1800000,
    active: false,
    peak_delay_ms: 60000,
    dump_count: 0,
    panic_count: 1,
    incident_count: 0,
    routes: [{ id: 'youtube', name: 'YouTube', platform: 'youtube', connected_ms: 1800000, bytes_received: 52428800, bytes_sent: 52428800, peak_delay_ms: 60000, incidents: 0, ended_with_error: false }],
    timeline: [
      { at: '2026-12-30T10:00:00Z', offset_ms: 0, kind: 'started' },
      { at: '2026-12-30T10:15:00Z', offset_ms: 900000, kind: 'panic' },
      { at: '2026-12-30T10:30:00Z', offset_ms: 1800000, kind: 'ended' },
    ],
  },
};
const supportReportMock = { generated_at: '2026-12-30T12:00:00Z', report: 'Open-Delay Support Report\nVersion: 0.1.0\nStatus: ok' };
const status = {sequence:1,version:'0.1.0',mode:'instant',effective_mode:'instant_delayed',is_connected:true,desired_delay_ms:30000,effective_delay_ms:30000,transition_in_progress:false,overlay_hidden:false,routes:[runtime],preferences,endpoints:{api_base:'http://127.0.0.1:49154',rtmp_port:49155}};
try {
  await server.listen(); const address=server.httpServer.address(); const origin=`http://127.0.0.1:${address.port}`;
  browser=await launchHeadless(chromium, {executablePath:process.env.CHROMIUM_PATH||'C:/Program Files/Google/Chrome/Application/chrome.exe',headless:true,timeout:15000});
  for (const lang of ['fr','en']) for (const width of [320,640,721,760,800,1001,1100,1440,1920]) {
    preferences.onboarding_complete = true;
    status.is_connected = true;
    status.routes = [runtime];
    const page=await browser.newPage({viewport:{width,height:820},reducedMotion:'reduce'}); const errors=[]; const commands=[]; const bodies=[];
    let overlayConfig = null;
    let releaseDelay;
    let holdDelay = false;
    let releaseDump;
    let holdDump = false;
    let eventStatus = null;
    let statusAfterTimeout = null;
    let routeReads = 0;
    let failLanguageSave = false;
    let lanReads = 0;
    let onlineDiscoveries = 0;
    let mirrorKeyDeletes = 0;
    const metricsFail = width === 640;
    const warnings = [];
    page.on('pageerror', e=>errors.push(e.message));
    page.on('console', message=>{ if (message.type() === 'warning') warnings.push(message.text()); });
    await page.addInitScript((value)=>{ localStorage.setItem('open-delay.language',value); localStorage.setItem('open-delay.intro-v1','seen'); },lang);
    await page.route('**/api/v1/**',async routeRequest=>{
      const url=new URL(routeRequest.request().url()); let data;
      if(url.pathname.endsWith('/session')) data={token:'isolated-test'};
      else if(url.pathname.endsWith('/overlay-control')) {
        if (routeRequest.request().method() === 'POST') overlayConfig = routeRequest.request().postDataJSON();
        data={config:overlayConfig,revision:0,source_recent:false,test:null};
      }
      else if(url.pathname.endsWith('/events')) {
        if (eventStatus) return routeRequest.fulfill({ contentType:'text/event-stream', body:`event: status\ndata: ${JSON.stringify(eventStatus)}\n\n` });
        return routeRequest.fulfill({status:503,body:'unavailable'});
      }
      else if(url.pathname.endsWith('/status')) data={...status,...statusAfterTimeout,preferences:{...preferences,language:lang},endpoints:{...status.endpoints,api_base:origin}};
      else if(url.pathname.endsWith('/routes')) { routeReads++; data={routes:configuredRoutes}; }
      else if(url.pathname.endsWith('/servers/discover')) { const input=routeRequest.request().postDataJSON(); onlineDiscoveries += input.online ? 1 : 0; data={servers:[{name:'Default',url:'rtmps://ingest.global-contribute.live-video.net/app'},{name:'Europe (Paris)',url:'rtmps://euw30.contribute.live-video.net/app'}],active_url:input.platform==='twitch'?'rtmps://obs-profile.example/app':null}; }
      else if(url.pathname.endsWith('/servers/probe')) data={results:[{url:'rtmps://ingest.global-contribute.live-video.net/app',rtt_ms:84},{url:'rtmps://euw30.contribute.live-video.net/app',rtt_ms:32}],recommended_url:'rtmps://euw30.contribute.live-video.net/app'};
      else if(url.pathname.endsWith('/mirrors/mirror-a/key') && routeRequest.request().method() === 'DELETE') { mirrorKeyDeletes++; data={success:true}; }
      else if(url.pathname.endsWith('/metrics')) { if (metricsFail) return routeRequest.fulfill({status:500,contentType:'application/json',body:'{}'}); data=metrics; }
      else if(url.pathname.endsWith('/summary')) data=summaryMock;
      else if(url.pathname.endsWith('/support-report')) data=supportReportMock;
      else if(url.pathname.includes('/lan')) { lanReads++; data={}; }
      else if(url.pathname.endsWith('/preferences')) {
        if (routeRequest.request().method() === 'POST') {
          if (failLanguageSave) return routeRequest.fulfill({status:409,contentType:'application/json',body:JSON.stringify({reason:'invalid_delay'})});
          Object.assign(preferences, routeRequest.request().postDataJSON());
          data={success:true,restart_required:false,preferences:{...preferences,language:lang}};
        } else data={...preferences,language:lang};
      }
      else if(url.pathname.endsWith('/commands')) {
        const body=routeRequest.request().postDataJSON(); const { action }=body;
        commands.push(action); bodies.push(body);
        if(action==='set_delay' && holdDelay) await new Promise(resolve=>{ releaseDelay=resolve; });
        if(action==='dump' && holdDump) await new Promise(resolve=>{ releaseDump=resolve; });
        data={success:action!=='set_delay',status:{...status,sequence:2,version:undefined,preferences:{...preferences,language:lang}},results:[]};
      }
      else data={entries:[]};
      await routeRequest.fulfill({status:200,contentType:'application/json',body:JSON.stringify(data)});
    });
    for (const current of pages) {
      await page.goto(`${origin}/?page=${current}`,{waitUntil:'domcontentloaded'});
      await page.locator('main h1').waitFor({ state:'visible', timeout:5000 });
      assert.equal(await page.locator('main h1').count(),1,`${lang}/${width}/${current}: heading`);
      const overflow=await page.evaluate(()=>document.documentElement.scrollWidth-document.documentElement.clientWidth);
      assert.ok(overflow<=1,`${lang}/${width}/${current}: horizontal overflow ${overflow}px`);
      if (current === 'routes') {
        assert.equal(await page.locator('.lan-panel, .route-lan').count(), 0, `${lang}/${width}: nothing LAN while LAN input is off`);
        assert.equal(lanReads, 0, `${lang}/${width}: LAN view not read while LAN input is off`);
      }
      if (current === 'dashboard') {
        // C-8: quiet engine resource line, separate from the delay state; hidden when unmeasured.
        const line = page.locator('.engine-resources');
        if (metricsFail) assert.equal(await line.count(), 0, `${lang}/${width}: no made-up metrics`);
        else {
          await line.waitFor({ state: 'visible', timeout: 3000 });
          assert.equal(await line.innerText().then(text => text.replace(/\s+/g, ' ').trim()), lang === 'fr' ? 'Moteur CPU 0,3 % RAM 14 Mo Historique 1,2/2 Go' : 'Engine CPU 0.3% RAM 14 MB History 1.2/2 GB');
          const box = await line.boundingBox();
          assert.ok(box && box.x >= 0 && box.x + box.width <= width + 1, `${lang}/${width}: metrics inside viewport`);
          assert.equal(await page.locator('.delay-stage .engine-resources').count(), 0, 'metrics stay outside the delay stage');
        }
      }
      if (current === 'routes' && (width === 320 || width === 1440)) {
        // Step 6: OBS profile and Twitch network requests happen only after explicit clicks.
        assert.equal(onlineDiscoveries, 0, `${lang}/${width}: no online Twitch request on page load`);
        // Unsaved mirror keys must be discarded when their destination changes, even if it is restored.
        status.routes = [{ ...runtime, is_connected: false }];
        await page.getByRole('button', { name: lang === 'fr' ? 'Modifier la destination' : 'Edit destination', exact: true }).first().click();
        const existingDialog = page.getByRole('dialog');
        const mirrorCard = existingDialog.locator('.mirror-editor-card').first();
        const mirrorKey = mirrorCard.locator('.mirror-key-label input');
        const mirrorServer = mirrorCard.locator('input[placeholder="rtmps://server.example/app"]');
        await mirrorKey.fill('temporary-mirror-key');
        await mirrorServer.fill('rtmps://changed.example/app');
        assert.equal(await mirrorKey.inputValue(), '', `${lang}/${width}: changing mirror destination clears the typed key`);
        await mirrorServer.fill('rtmps://backup.example/app');
        assert.equal(await mirrorKey.inputValue(), '', `${lang}/${width}: returning to the original destination does not restore the typed key`);
        await mirrorKey.fill('temporary-mirror-key');
        await mirrorCard.getByRole('button', { name: lang === 'fr' ? 'Supprimer la clé' : 'Remove key', exact: true }).click();
        // The key is cleared only after the asynchronous DELETE succeeds.
        await mirrorCard.locator('.mirror-key-label input:placeholder-shown').waitFor({ timeout: 3000 });
        assert.equal(await mirrorKey.inputValue(), '', `${lang}/${width}: deleting the stored key clears the typed replacement`);
        assert.equal(mirrorKeyDeletes, 1, `${lang}/${width}: stored key deletion reaches the API`);
        await page.keyboard.press('Escape');
        await existingDialog.waitFor({ state: 'detached', timeout: 3000 });
        status.routes = [runtime];
        // Platforms without an output are offered as "Add" chips.
        await page.getByRole('button', { name: lang === 'fr' ? 'Ajouter Twitch' : 'Add Twitch', exact: true }).click();
        const dialog = page.getByRole('dialog');
        const server = dialog.locator('input[placeholder="rtmps://server.example/app"]').first();
        assert.equal(await server.inputValue(), 'rtmps://ingest.global-contribute.live-video.net/app');
        assert.equal(onlineDiscoveries, 0, `${lang}/${width}: no online request when the form opens`);
        const mirrorAdd = dialog.getByRole('button', { name: lang === 'fr' ? 'Ajouter un miroir' : 'Add mirror', exact: true });
        for (let index = 0; index < 7; index++) await mirrorAdd.click();
        assert.equal(await dialog.locator('.mirror-editor-card').count(), 7, `${lang}/${width}: mirror limit is seven`);
        assert.equal(await mirrorAdd.isDisabled(), true, `${lang}/${width}: cannot add an eighth mirror`);
        assert.match(await dialog.locator('.mirror-editor-card').first().innerText(), lang === 'fr' ? /Coffre Windows \(par défaut\)/ : /Windows Credential Manager \(default\)/);
        assert.equal(await dialog.locator('.mirror-key-label input').first().getAttribute('type'), 'password');
        assert.equal(await dialog.locator('.mirror-key-label input').first().isDisabled(), true, 'unsaved route cannot send a mirror key');
        await dialog.getByRole('button', { name: lang === 'fr' ? 'Retirer le miroir' : 'Remove mirror', exact: true }).first().click();
        assert.equal(await dialog.locator('.mirror-editor-card').count(), 6);
        await dialog.getByRole('button', { name: lang === 'fr' ? 'Enregistrer' : 'Save', exact: true }).click();
        assert.match(await dialog.getByRole('alert').last().innerText(), lang === 'fr' ? /adresses des miroirs activés/ : /enabled mirror addresses/);
        assert.equal(await dialog.locator('.mirror-editor-card input[aria-invalid="true"]').count(), 6, 'each enabled mirror URL is validated');
        await dialog.getByRole('button', { name: lang === 'fr' ? 'Importer depuis le profil OBS' : 'Import from OBS profile', exact: true }).click();
        await dialog.getByRole('button', { name: lang === 'fr' ? 'Utiliser ce serveur' : 'Use this server', exact: true }).waitFor();
        await dialog.getByRole('button', { name: lang === 'fr' ? 'Utiliser ce serveur' : 'Use this server', exact: true }).click();
        assert.equal(await server.inputValue(), 'rtmps://obs-profile.example/app');
        assert.equal(onlineDiscoveries, 0, `${lang}/${width}: local profile import does not query Twitch`);
        await dialog.getByRole('button', { name: lang === 'fr' ? 'Tester les serveurs Twitch' : 'Test Twitch servers', exact: true }).click();
        const paris = dialog.locator('.destination-server-item').filter({ hasText: 'Europe (Paris)' });
        // The server row already exists after import, before the probe completes.
        await paris.locator('.destination-server-rtt').waitFor({ state: 'visible', timeout: 3000 });
        assert.match(await paris.innerText(), /32 ms RTT/);
        assert.match(await paris.innerText(), lang === 'fr' ? /RTT le plus bas/ : /Lowest RTT/);
        await dialog.getByRole('button', { name: lang === 'fr' ? 'Utiliser le RTT le plus bas' : 'Use lowest RTT', exact: true }).click();
        assert.equal(await server.inputValue(), 'rtmps://euw30.contribute.live-video.net/app');
        assert.equal(await paris.getAttribute('aria-pressed'), 'true');
        await server.fill('rtmps://manual.example/app');
        assert.equal(await paris.getAttribute('aria-pressed'), 'false', 'manual entry stays possible');
        assert.match(await dialog.locator('.destination-server-picker').innerText(), lang === 'fr' ? /sans vérification du débit ni authentification/ : /no bandwidth or authentication check/);
        const list = await dialog.locator('.destination-server-list').boundingBox();
        assert.ok(list && list.x >= 0 && list.x + list.width <= width + 1, `${lang}/${width}: server list inside viewport`);
        assert.equal(onlineDiscoveries, 1);
        await page.keyboard.press('Escape');
        await dialog.waitFor({ state: 'detached', timeout: 3000 });
        if (width === 320) {
          await page.getByRole('button', { name: lang === 'fr' ? 'Ajouter TikTok' : 'Add TikTok', exact: true }).click();
          await dialog.getByRole('button', { name: lang === 'fr' ? 'Tester les serveurs' : 'Test servers', exact: true }).click();
          await dialog.getByText(lang === 'fr' ? 'Aucun profil OBS actif détecté. Le catalogue de serveurs reste disponible.' : 'No active OBS profile was detected. The server catalog is still available.', { exact: true }).waitFor();
          await dialog.locator('.destination-server-item').first().waitFor();
          assert.equal(await dialog.locator('input[placeholder="rtmps://server.example/app"]').first().inputValue(), '');
          assert.equal(onlineDiscoveries, 1, `${lang}: only Twitch discovery can use the online catalog`);
          await page.keyboard.press('Escape');
          await dialog.waitFor({ state: 'detached', timeout: 3000 });
        }
      }      if (current === 'dashboard' || current === 'routes') {
        // C-3: the live OBS diagnostic badge is visible, labelled apart from the delay state.
        const badge = page.locator('.route-warnings-badge').first();
        assert.ok(await badge.isVisible(), `${lang}/${width}/${current}: warning badge`);
        assert.match(await badge.innerText(), lang === 'fr' ? /Réglages OBS/ : /OBS settings/);
        assert.match(await page.locator('.state-pill').first().innerText(), lang === 'fr' ? /DÉLAI ACTIF/ : /DELAY ACTIVE/, `${lang}/${width}/${current}: delay state kept`);
        if (current === 'routes') assert.match(await page.locator('.route-mirror-statuses').first().innerText(), lang === 'fr' ? /Backup: Connecté/ : /Backup: Connected/);
        if (current === 'routes') assert.match(await page.locator('.bandwidth-test-indicator').first().innerText(), lang === 'fr' ? /Test de débit OBS actif/ : /OBS bandwidth test active/);
        const box = await badge.boundingBox();
        assert.ok(box && box.x >= 0 && box.x + box.width <= width + 1, `${lang}/${width}/${current}: badge inside viewport`);
        if (width === 1440 || width === 320) {
          await badge.click();
          const popup = page.locator('.route-warnings-popup');
          await popup.waitFor({ state: 'visible', timeout: 3000 });
          const detail = await popup.innerText();
          assert.match(detail, lang === 'fr' ? /Paramètres → Sortie → Intervalle d’images clés = 2/ : /Settings → Output → Keyframe Interval = 2/);
          assert.match(detail, lang === 'fr' ? /Refus probable/i : /Likely refused/i);
          const popupBox = await popup.boundingBox();
          assert.ok(popupBox && popupBox.x >= 0 && popupBox.x + popupBox.width <= width + 1, `${lang}/${width}/${current}: popup inside viewport`);
          await page.keyboard.press('Escape');
          await popup.waitFor({ state: 'hidden', timeout: 3000 });
        }
      }
      if (current === 'help') {
        // D: the engine state in plain words.
        const state = await page.locator('.diagnostic-list').innerText();
        assert.match(state, lang === 'fr' ? /Moteur\s+En marche[\s\S]*Version[\s\S]*Dernière mise à jour\s+(à l’instant|il y a \d+ s)[\s\S]*Sorties connectées\s+\d+ sur \d+/ : /Engine\s+Running[\s\S]*Version[\s\S]*Last update\s+(just now|\d+ s ago)[\s\S]*Connected outputs\s+\d+ of \d+/);
        assert.doesNotMatch(state, /Séquence|sequence|Routes/);
        // The media and "live now" answers match what the engine ships.
        await page.locator('.media-details summary').click();
        const help = await page.locator('main').innerText();
        assert.doesNotMatch(help, /pas encore pris en charge|not supported yet/, `${lang}/${width}: no outdated codec claim`);
        assert.match(help, lang === 'fr' ? /Enhanced RTMP[\s\S]*multipiste[\s\S]*vertical[\s\S]*Aitum/ : /Enhanced RTMP[\s\S]*multitrack[\s\S]*Vertical[\s\S]*Aitum/);
        await page.getByRole('tab', {name: 'Questions', exact: true}).click();
        // FAQ: one answer open at a time, linked to its question; search folds accents.
        const question = page.getByRole('button', {name: lang === 'fr' ? 'Revenir au direct, Couper ou Panique : quelle différence ?' : 'Go live, Cut or Panic: what is the difference?', exact: true});
        await question.click();
        assert.equal(await question.getAttribute('aria-expanded'), 'true');
        const answerId = await question.getAttribute('aria-controls');
        assert.ok(answerId, 'an open question names its answer');
        const answer = page.locator(`[id="${answerId}"]`);
        assert.match(await answer.innerText(), lang === 'fr' ? /Couper[\s\S]*Panique/ : /Cut[\s\S]*Panic/);
        const other = page.getByRole('button', {name: lang === 'fr' ? 'Ma clé de stream est-elle en sécurité ?' : 'Is my stream key safe?', exact: true});
        await other.click();
        await page.waitForFunction(id => !document.getElementById(id), answerId);
        assert.equal(await question.getAttribute('aria-expanded'), 'false', 'opening a question closes the other');
        assert.equal(await question.getAttribute('aria-controls'), null, 'a closed question points at no missing answer');
        await page.getByRole('searchbox').fill(lang === 'fr' ? 'cle de stream' : 'stream key');
        assert.ok(await page.locator('.faq-item').count() >= 1 && await page.locator('.faq-item').count() < 6, 'search narrows the list');
        await page.getByRole('searchbox').fill('');
        await page.locator('.faq-themes button', {hasText: 'Stream Deck'}).click();
        assert.equal(await page.locator('.faq-item').count(), 1, 'topic filter');
        await page.getByRole('button', {name: new RegExp(lang === 'fr' ? '^Toutes les questions' : '^All questions')}).click();
        // Summary tab: KPIs, route list, timeline and segmented active/last switch.
        await page.getByRole('tab', {name: lang === 'fr' ? 'Dernier stream' : 'Last stream', exact: true}).click();
        await page.locator('.summary-panel .summary-kpis').waitFor({state: 'visible', timeout: 3000});
        assert.equal(await page.locator('.summary-kpi').count(), 4, `${lang}/${width}: four summary KPIs`);
        assert.ok(await page.locator('.summary-route-item').count() >= 1, `${lang}/${width}: summary route list`);
        assert.ok(await page.locator('.summary-event').count() >= 3, `${lang}/${width}: summary timeline`);
        const summaryOverflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        assert.ok(summaryOverflow <= 1, `${lang}/${width}/help-summary: horizontal overflow ${summaryOverflow}px`);
        if (width === 1100) {
          await page.locator('.summary-switch button', {hasText: lang === 'fr' ? 'Dernier stream' : 'Last stream'}).click();
          assert.match(await page.locator('.summary-panel').innerText(), /30:00/);
        }
        // Logs tab: copy support report button and clipboard fallback dialog.
        await page.getByRole('tab', {name: lang === 'fr' ? 'Journaux' : 'Logs', exact: true}).click();
        const copyReportButton = page.getByRole('button', {name: lang === 'fr' ? 'Copier le rapport de support' : 'Copy support report', exact: true});
        await copyReportButton.waitFor({state: 'visible', timeout: 3000});
        if (width === 1100) {
          await page.evaluate(() => {
            window.__savedClipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
            window.__copiedReport = '';
            Object.defineProperty(navigator, 'clipboard', {
              configurable: true,
              value: { writeText: async text => { window.__copiedReport = text; } },
            });
          });
          await copyReportButton.click();
          await page.locator('.log-actions [role="status"]').getByText(lang === 'fr' ? 'Rapport copié.' : 'Report copied.', {exact: true}).waitFor({timeout: 3000});
          assert.equal(await page.evaluate(() => window.__copiedReport), supportReportMock.report);
          await page.evaluate(() => {
            Object.defineProperty(navigator, 'clipboard', {
              configurable: true,
              value: { writeText: async () => { throw new Error('denied'); } },
            });
          });
          await copyReportButton.click();
          const fallback = page.locator('textarea.support-report-fallback');
          await fallback.waitFor({state: 'visible', timeout: 3000});
          assert.equal(await fallback.inputValue(), supportReportMock.report);
          await page.keyboard.press('Escape');
          await fallback.waitFor({state: 'detached', timeout: 3000});
          await page.evaluate(() => {
            if (window.__savedClipboard) Object.defineProperty(navigator, 'clipboard', window.__savedClipboard);
            else delete navigator.clipboard;
            delete window.__savedClipboard;
            delete window.__copiedReport;
          });
        }
      }
      if (lang === 'en' && width === 320 && current === 'dashboard') {
        const presets = await page.locator('.presets button').evaluateAll(buttons => buttons.map(button => {
          const bounds = button.getBoundingClientRect();
          const walker = document.createTreeWalker(button, NodeFilter.SHOW_TEXT);
          const textRects = [];
          let node;
          while ((node = walker.nextNode())) {
            if (!node.textContent.trim()) continue;
            const range = document.createRange();
            range.selectNodeContents(node);
            for (const rect of range.getClientRects()) textRects.push({left:rect.left,right:rect.right,top:rect.top,bottom:rect.bottom});
          }
          return {name:button.textContent.trim(),fits:button.scrollWidth <= button.clientWidth + 1 && button.scrollHeight <= button.clientHeight + 1,textFits:textRects.length > 0 && textRects.every(rect => rect.left >= bounds.left - 1 && rect.right <= bounds.right + 1 && rect.top >= bounds.top - 1 && rect.bottom <= bounds.bottom + 1)};
        }));
        assert.equal(presets.length, 3);
        for (const preset of presets) {
          assert.equal(preset.fits, true, `${preset.name}: preset content is not clipped at 320px`);
          assert.equal(preset.textFits, true, `${preset.name}: all preset text stays inside its button at 320px`);
        }
      }
      if (lang === 'fr' && width === 1100) {
        // Resize the same mounted page: this must preserve state and usable navigation.
        for (const size of [{width:760,height:400},{width:320,height:480},{width:1920,height:1080}]) {
          await page.setViewportSize(size);
          await page.waitForFunction(() => {
            const nav = document.querySelector('.sidebar nav');
            const selected = nav.querySelector('[aria-current="page"]').getBoundingClientRect();
            const bounds = nav.getBoundingClientRect();
            return selected.left >= bounds.left - 1 && selected.right <= bounds.right + 1;
          });
          assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1), `${current}: resize ${size.width}`);
          await page.locator('.language-switch').scrollIntoViewIfNeeded();
          assert.equal(await page.locator('.language-switch').isVisible(), true);
          const languageBox = await page.locator('.language-switch').boundingBox();
          assert.ok(languageBox.y >= 0 && languageBox.y + languageBox.height <= size.height, `${current}: language reachable`);
        }
        await page.setViewportSize({width,height:820});
      }
      if(current==='streamdeck') {
        const keys = page.locator('.deck-preview button[aria-pressed]');
        // The six plugin actions, Dump and Panic included.
        assert.equal(await page.locator('button.deck-preview-key[aria-pressed]').count(), 6, 'Stream Deck action previews');
        assert.deepEqual(await page.locator('button.deck-preview-key').evaluateAll(els=>els.map(el=>el.getAttribute('aria-label').split(' — ')[0])), ['Set Delay','Go Live','Toggle Delay','Status','Dump','Panic']);
        assert.match(await page.locator('main').innerText(), lang === 'fr' ? /Régler le délai · Revenir au direct · Activer\/couper le délai · État · Couper · Panique/ : /Set Delay · Go Live · Toggle Delay · Status · Dump · Panic/);
        await page.locator('button.deck-preview-key').nth(5).click();
        assert.match(await page.locator('.deck-action-detail').innerText(), lang === 'fr' ? /Panic[\s\S]*aucun contenu différé[\s\S]*N\/A/ : /Panic[\s\S]*no delayed content[\s\S]*N\/A/);
        const toggleKey = page.locator('button.deck-preview-key').nth(2);
        await toggleKey.focus(); await toggleKey.press('Space');
        assert.equal(await toggleKey.getAttribute('aria-pressed'), 'true');
        assert.match(await page.locator('.deck-action-detail').innerText(), /Toggle/);
        const sizes = await page.locator('.deck-preview-key').evaluateAll(els=>els.map(el=>[el.offsetWidth,el.offsetHeight]));
        assert.equal(sizes.length,15);
        assert.ok(sizes.every(([w,h])=>Math.abs(w-h)<=1 && Math.abs(w-sizes[0][0])<=1), 'All Stream Deck keys stay square and equal');
        assert.equal(await page.locator('.deck-model-link').count(),0);
      }
      if (lang === 'fr' && width === 1100 && current === 'settings') {
        await page.setViewportSize({width:375,height:667});
        // C: the language is chosen in the sidebar only.
        assert.equal(await page.getByRole('combobox', {name:'Langue',exact:true}).count(), 0, 'no language field in Settings');
        const languageField = page.getByRole('combobox', {name:'Historique Instant par défaut',exact:true});
        await languageField.scrollIntoViewIfNeeded();
        const hit = await languageField.evaluate(el => {
          const rect = el.getBoundingClientRect();
          const target = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
          return {onScreen:rect.top >= 0 && rect.bottom <= innerHeight,unobstructed:target === el || el.contains(target)};
        });
        assert.equal(hit.onScreen, true, 'Last field stays in view at 375×667');
        assert.equal(hit.unobstructed, true, 'Save bar does not cover the last field after scrolling');
        await languageField.click();
        await page.getByRole('option').first().waitFor();
        await page.keyboard.press('Escape');
        await page.setViewportSize({width,height:820});
      }
      if(width===1440 && current==='dashboard') {
        // "Cut" and "Panic" need a second click (armed 4 s), are disabled when not applicable, and follow their shortcuts.
        const fr = lang === 'fr';
        const before = commands.length;
        const cut = page.locator('.cut-button'); const panic = page.locator('.panic-button');
        // Explanation bubbles: linked for screen readers, shown on hover and focus, closed by Escape, never clipped.
        for (const [button, words] of [[panic, fr ? /jamais diffusé/ : /never broadcast/], [cut, fr ? /ne les verront jamais/ : /never see them/], [page.locator('.live-button'), fr ? /utilisez Panique/ : /use Panic/]]) {
          const tipId = (await button.getAttribute('aria-describedby')).split(' ').find(id => id !== 'cut-status');
          const tip = page.locator(`[id="${tipId}"]`);
          assert.match(await tip.textContent(), words);
          const isOpen = async () => (await tip.getAttribute('data-open')) === 'true';
          const until = async want => { for (let i = 0; i < 40 && await isOpen() !== want; i++) await page.waitForTimeout(50); assert.equal(await isOpen(), want); };
          assert.equal(await isOpen(), false);
          await button.hover(); await until(true);
          const box = await tip.boundingBox(); assert.ok(box.x >= 0 && box.x + box.width <= 1440 && box.y >= 0, 'bubble stays on screen');
          await page.keyboard.press('Escape'); await until(false);
          await page.mouse.move(0, 0);
        }
        // E: warm bubbles: right after one closes, the next opens at once and without animation.
        {
          const tipOf = async button => page.locator(`[id="${(await button.getAttribute('aria-describedby')).split(' ')[0]}"]`);
          const cutTip = await tipOf(cut); const panicTip = await tipOf(panic);
          await page.waitForTimeout(1100);
          await cut.hover();
          await page.waitForTimeout(150);
          assert.notEqual(await cutTip.getAttribute('data-open'), 'true', 'the first bubble waits');
          await page.waitForFunction(id => document.getElementById(id)?.dataset.open === 'true', await cutTip.getAttribute('id'));
          await panic.hover();
          await page.waitForFunction(id => document.getElementById(id)?.dataset.open === 'true', await panicTip.getAttribute('id'), {timeout: 150});
          assert.equal(await panicTip.getAttribute('data-instant'), 'true');
          await page.mouse.move(0, 0);
        }
        await panic.focus(); await page.waitForFunction(() => document.querySelector('.panic-button + [role=tooltip]')?.dataset.open === 'true', null, {timeout:2000}); await panic.blur();
        assert.match(await cut.innerText(), fr ? /Couper 5 s/ : /Cut 5 s/);
        await cut.click();
        assert.match(await cut.innerText(), fr ? /Confirmer : couper 5 s/ : /Confirm: cut 5 s/);
        assert.equal(commands.length, before, 'a single click never cuts');
        await page.waitForTimeout(450);
        await cut.click();
        for (let i = 0; i < 40 && commands.length === before; i++) await page.waitForTimeout(50);
        assert.deepEqual(bodies.at(-1), {...bodies.at(-1), action:'dump', seconds:5});
        await page.locator('.cut-length button', {hasText:'30'}).click();
        assert.equal(await cut.getAttribute('aria-disabled'), 'true', '30 s cut on a 30 s delay is unavailable');
        // UR5: an unavailable button stays focusable so its explanation is read; a click does nothing.
        await cut.focus();
        assert.equal(await cut.evaluate(element => element === document.activeElement), true, 'unavailable Cut stays focusable');
        await cut.click({force:true});
        assert.match(await cut.innerText(), fr ? /^Couper 30 s$/ : /^Cut 30 s$/, 'an unavailable Cut never arms');
        assert.match(await page.locator('.cut-status').innerText(), fr ? /Panique/ : /Panic/);
        await page.locator('.cut-length button', {hasText:'10'}).click();
        assert.notEqual(await cut.getAttribute('aria-disabled'), 'true');
        // Escape also cancels a bubble still waiting to open (no timer left behind).
        {
          const panicTip = page.locator(`[id="${(await panic.getAttribute('aria-describedby')).split(' ')[0]}"]`);
          await page.mouse.move(0, 0); await page.waitForTimeout(1100);
          await panic.hover(); await page.waitForTimeout(100);
          await page.keyboard.press('Escape'); await page.waitForTimeout(500);
          assert.notEqual(await panicTip.getAttribute('data-open'), 'true', 'Escape cancels a pending bubble');
          await page.mouse.move(0, 0);
        }
        // Go live cancels an armed Panic or Cut.
        await panic.click();
        assert.match(await panic.innerText(), fr ? /Confirmer : direct immédiat/ : /Confirm: live now/);
        await page.locator('.live-button').click();
        assert.match(await panic.innerText(), fr ? /^Panique$/ : /^Panic$/, 'Go live disarms Panic');
        await page.locator('.live-button').blur();
        await panic.click();
        assert.match(await panic.innerText(), fr ? /Confirmer : direct immédiat/ : /Confirm: live now/);
        await page.keyboard.press('Escape');
        assert.match(await panic.innerText(), fr ? /^Panique$/ : /^Panic$/);
        const count = commands.length;
        await panic.click(); await page.waitForTimeout(450); await panic.click();
        for (let i = 0; i < 40 && commands.length === count; i++) await page.waitForTimeout(50);
        assert.equal(commands.at(-1), 'panic');
        // UR1: a double click or a held Enter never confirms; a deliberate second click does.
        let mark = commands.length;
        await cut.dblclick();
        await page.waitForTimeout(300);
        assert.equal(commands.length, mark, 'a double click never cuts');
        assert.match(await cut.innerText(), fr ? /Confirmer/ : /Confirm/, 'a double click leaves Cut armed');
        await page.waitForTimeout(500);
        await cut.click();
        for (let i = 0; i < 40 && commands.length === mark; i++) await page.waitForTimeout(50);
        assert.equal(commands.length, mark + 1, 'two clicks 500 ms apart cut once');
        assert.equal(commands.at(-1), 'dump');
        mark = commands.length;
        await panic.focus();
        await page.keyboard.down('Enter');
        await page.waitForTimeout(500);
        await page.keyboard.down('Enter');
        await page.keyboard.down('Enter');
        await page.keyboard.up('Enter');
        await page.waitForTimeout(300);
        assert.equal(commands.length, mark, 'a held Enter never goes live');
        assert.match(await panic.innerText(), fr ? /Confirmer/ : /Confirm/, 'a held Enter only arms');
        await page.keyboard.press('Escape');
        // UR5: Escape disarms wherever the focus is; leaving the controls disarms too.
        await page.evaluate(() => document.activeElement instanceof HTMLElement && document.activeElement.blur());
        await panic.dispatchEvent('click');
        assert.match(await panic.innerText(), fr ? /Confirmer/ : /Confirm/);
        await page.keyboard.press('Escape');
        assert.match(await panic.innerText(), fr ? /^Panique$/ : /^Panic$/, 'Escape disarms with the focus outside');
        await panic.click();
        await page.locator('#custom-delay').focus();
        assert.match(await panic.innerText(), fr ? /^Panique$/ : /^Panic$/, 'leaving the controls disarms');
        // UR5: a second Cut is ignored while the first one is still running.
        holdDump = true;
        try {
          mark = commands.length;
          await cut.click(); await page.waitForTimeout(450); await cut.click();
          for (let i = 0; i < 40 && commands.length === mark; i++) await page.waitForTimeout(50);
          await cut.click(); await page.waitForTimeout(450); await cut.click();
          await page.waitForTimeout(200);
        } finally { holdDump = false; releaseDump?.(); }
        await page.waitForTimeout(400);
        assert.equal(commands.length, mark + 1, 'Cut ignored while a Cut is busy');
        // Looking at the length field without changing it keeps Cut armed.
        mark = commands.length;
        await cut.click();
        await page.locator('#cut-seconds').focus();
        await page.waitForTimeout(450);
        await cut.click();
        for (let i = 0; i < 40 && commands.length === mark; i++) await page.waitForTimeout(50);
        assert.equal(commands.length, mark + 1, 'an unchanged length field never disarms Cut');
        // UR5: seconds fields can be emptied while typing and are clamped on blur.
        const cutSeconds = page.locator('#cut-seconds');
        await cutSeconds.fill('');
        assert.equal(await cutSeconds.inputValue(), '', 'cut seconds can be emptied');
        await cutSeconds.fill('900'); await cutSeconds.blur();
        assert.equal(await cutSeconds.inputValue(), '600', 'cut seconds clamped on blur');
        await cutSeconds.fill(''); await cutSeconds.blur();
        assert.equal(await cutSeconds.inputValue(), '600', 'an empty field keeps the last value');
        await cutSeconds.fill('10'); await cutSeconds.blur();
        const customDelay = page.locator('#custom-delay');
        await customDelay.fill('');
        assert.equal(await customDelay.inputValue(), '', 'custom delay can be emptied');
        await customDelay.fill('700'); await customDelay.blur();
        assert.equal(await customDelay.inputValue(), '600', 'custom delay clamped on blur');
        const saved = preferences.hotkeys;
        preferences.hotkeys = {...saved, dump:'Ctrl+Shift+X', panic:'F9', dump_seconds:10};
        try {
          await page.reload({waitUntil:'domcontentloaded'}); await page.locator('.cut-button').waitFor();
          await page.locator('.cut-button', {hasText: fr ? 'Couper 10 s' : 'Cut 10 s'}).waitFor({timeout:4000});
          // Browser shortcuts (dock, browser) only arm Cut and Panic: a second press confirms.
          const keyed = commands.length;
          await page.keyboard.press('F9');
          await page.waitForTimeout(450);
          assert.equal(commands.length, keyed, 'one panic shortcut press only arms');
          assert.match(await page.locator('.panic-button').innerText(), fr ? /Confirmer/ : /Confirm/);
          await page.keyboard.press('F9');
          for (let i = 0; i < 40 && commands.length === keyed; i++) await page.waitForTimeout(50);
          assert.equal(commands.at(-1), 'panic', 'panic shortcut');
          await page.keyboard.press('Control+Shift+X');
          await page.waitForTimeout(450);
          assert.equal(commands.length, keyed + 1, 'one cut shortcut press only arms');
          await page.keyboard.press('Control+Shift+X');
          for (let i = 0; i < 40 && commands.length === keyed + 1; i++) await page.waitForTimeout(50);
          assert.deepEqual([bodies.at(-1).action, bodies.at(-1).seconds], ['dump', 10], 'dump shortcut');
        } finally { preferences.hotkeys = saved; }
      }
      if(width===1440 && current==='settings') {
        await page.getByRole('tab', {name: lang === 'fr' ? 'Raccourcis' : 'Shortcuts', exact: true}).click();
        await page.getByText(lang === 'fr' ? 'Panique (direct immédiat)' : 'Panic (live now)', {exact:true}).waitFor();
        await page.getByText(lang === 'fr' ? 'Couper le différé' : 'Cut the delayed output', {exact:true}).waitFor();
        // UR5: seconds fields can be emptied while typing and are clamped on blur.
        for (const name of lang === 'fr' ? ['Durée du raccourci personnalisé', 'Durée coupée par « Couper » et son raccourci'] : ['Custom shortcut delay', 'Length cut by “Cut” and its shortcut']) {
          const field = page.getByLabel(name, {exact:true});
          await field.fill('');
          assert.equal(await field.inputValue(), '', `${name}: can be emptied`);
          await field.fill('0'); await field.blur();
          assert.equal(await field.inputValue(), '1', `${name}: clamped to 1 on blur`);
          await field.fill('601'); await field.blur();
          assert.equal(await field.inputValue(), '600', `${name}: clamped to 600 on blur`);
        }
      }
      if(lang==='fr' && width===1100 && current==='dashboard') {
        holdDelay = true;
        await page.locator('.presets button').nth(0).click();
        const liveResponse = page.waitForResponse(response => response.url().endsWith('/commands') && response.request().postDataJSON().action === 'go_live', {timeout:4000});
        try {
          await page.getByRole('button',{name:'Revenir au direct',exact:true}).click();
          await liveResponse;
          assert.deepEqual(commands,['set_delay','go_live']);
          // Like the "Go live" button, the form's 0 s stays available while a command runs.
          const customDelay = page.locator('#custom-delay'); const typed = await customDelay.inputValue();
          await customDelay.fill('0');
          assert.equal(await page.locator('.custom-delay button.primary').isDisabled(), false, '0 s form button usable while busy');
          await customDelay.fill('60'); assert.equal(await page.locator('.custom-delay button.primary').isDisabled(), true, 'a delay waits for the running command');
          await customDelay.fill(typed);
        } finally { holdDelay = false; releaseDelay?.(); }
        await page.getByText('Commande refusée par le moteur', {exact:true}).waitFor();
        assert.equal(await page.locator('.version').innerText(), 'Open-Delay 0.1.0');
        await page.getByRole('button',{name:'Réessayer',exact:true}).click();
        await page.getByRole('alert').waitFor({state:'hidden'});
        assert.ok(warnings.some(message => message.includes('status event stream') && message.includes('503')));
        // Shorten the network deadline for the held command while using the real timeout path.
        await page.evaluate(() => {
          const timeout = AbortSignal.timeout.bind(AbortSignal);
          const fetchRequest = window.fetch.bind(window);
          window.fetch = (input, init) => String(input).endsWith('/commands')
            ? fetchRequest(input, {...init,signal:timeout(400)})
            : fetchRequest(input, init);
        });
        holdDelay = true;
        statusAfterTimeout = {sequence:3,desired_delay_ms:15000,effective_delay_ms:15000,routes:[{...runtime,desired_delay_ms:15000,effective_delay_ms:15000}]};
        try {
          await page.locator('.presets button').nth(0).click();
          await page.getByText(/Résultat incertain.*Vérifiez le délai effectif/).waitFor();
          await page.waitForFunction(()=>document.querySelector('.delay-number span')?.textContent==='15');
        } finally { holdDelay = false; releaseDelay?.(); statusAfterTimeout = null; }
      }
      console.log(`OK ${lang} ${width} ${current}`);
    }
    if (lang === 'fr' && width === 1100) {
      await page.goto(`${origin}/?page=settings&tab=shortcuts`);
      const delayField = page.getByLabel('Durée du raccourci personnalisé', {exact:true});
      await delayField.fill('75');
      await page.getByRole('navigation').getByRole('button', {name:'Aide',exact:true}).click();
      await page.getByRole('button', {name:'Rester sur cette page',exact:true}).click();
      assert.equal(await delayField.inputValue(), '75');
      await page.getByRole('navigation').getByRole('button', {name:'Aide',exact:true}).click();
      await page.getByRole('button', {name:'Quitter sans enregistrer',exact:true}).click();
      assert.match(await page.locator('main h1').innerText(), /Aide/);
      await page.getByRole('navigation').getByRole('button', {name:'Paramètres',exact:true}).click();
      assert.equal(await delayField.inputValue(), '60');
      await delayField.fill('70');
      // Simulate another client editing a field immediately before this save.
      preferences.buffer_ms = 75000;
      await page.getByRole('button', {name:'Enregistrer les réglages',exact:true}).click();
      await page.getByText('Réglages enregistrés.', {exact:true}).waitFor();
      assert.equal(preferences.buffer_ms, 75000);
      assert.equal(preferences.hotkeys.custom_delay_ms, 70000);
      preferences.buffer_ms = 60000;
      failLanguageSave = true;
      await page.getByRole('button', {name:'EN',exact:true}).click();
      await page.getByText('Requête refusée : délai invalide (0 à 600 s).', {exact:true}).waitFor();
      assert.equal(await page.getByRole('button', {name:'FR',exact:true}).getAttribute('aria-pressed'), 'true');
      failLanguageSave = false;
      await page.getByRole('navigation').getByRole('button', {name:'Aide',exact:true}).click();
      assert.equal(await page.getByRole('dialog').count(), 0);
      preferences.hotkeys.custom_delay_ms = 60000;
      await page.getByRole('navigation', {name:'Navigation principale'}).getByRole('button', {name:'Overlay',exact:true}).click();
      await page.locator('input[type=range]').fill('70');
      await page.getByRole('navigation', {name:'Navigation principale'}).getByRole('button', {name:'Aide',exact:true}).click();
      await page.getByRole('button', {name:'Rester sur cette page',exact:true}).click();
      assert.equal(await page.locator('input[type=range]').inputValue(), '70');
      await page.getByRole('button', {name:'Appliquer à la source',exact:true}).click();
      await page.getByText('Réglages appliqués à la source liée.', {exact:true}).waitFor();
      await page.getByRole('navigation', {name:'Navigation principale'}).getByRole('button', {name:'Aide',exact:true}).click();
      assert.equal(await page.getByRole('dialog').count(), 0);
      await page.goto(`${origin}/?page=routes`);
      await page.setViewportSize({width:760,height:400});
      await page.locator('.platform-chip').first().click();
      const dialog = page.getByRole('dialog');
      await dialog.getByRole('button', {name:'Enregistrer',exact:true}).scrollIntoViewIfNeeded();
      const saveBox = await dialog.getByRole('button', {name:'Enregistrer',exact:true}).boundingBox();
      assert.ok(saveBox.y >= 0 && saveBox.y + saveBox.height <= 400, 'Dialog save reachable in short window');
      await page.keyboard.press('Escape');
      assert.equal(await page.getByRole('dialog').count(), 0);
      // SSE knows about the group change before the route list fetch completes.
      const second = {...route,id:'youtube-2',local_app:'youtube-2',name:'YouTube secondaire'};
      configuredRoutes = [{...route,include_in_group:false}];
      preferences.hotkeys.go_live = 'Ctrl+Shift+L';
      await page.goto(`${origin}/?page=dashboard`);
      const goLive = page.getByRole('button',{name:'Revenir au direct',exact:true});
      await page.getByText('Groupe · 0/0 connectée(s)', {exact:true}).waitFor();
      assert.equal(await goLive.isDisabled(),true);
      const reads = routeReads;
      configuredRoutes = [route,second];
      eventStatus = {...status,sequence:10,routes:[{...runtime,enabled:true,include_in_group:true,name:route.name,platform:route.platform},{...runtime,id:second.id,enabled:true,include_in_group:true,name:second.name,platform:second.platform}],preferences,endpoints:{...status.endpoints,api_base:origin}};
      await page.getByRole('button',{name:/YouTube secondaire/}).waitFor();
      assert.ok(routeReads > reads, 'SSE triggered a route list refresh');
      assert.equal(await goLive.isEnabled(),true);
      await goLive.focus();
      const shortcutResponse = page.waitForResponse(response => response.url().endsWith('/commands') && response.request().postDataJSON().action === 'go_live');
      await page.keyboard.press('Control+Shift+l');
      await shortcutResponse;
      eventStatus = {...eventStatus,sequence:11,routes:eventStatus.routes.map(value=>({...value,is_connected:false,transport_state:'disconnected'}))};
      await page.getByRole('navigation').getByRole('button', {name:'Multi-stream',exact:true}).click();
      const secondCard = page.locator('.route-card').filter({hasText:second.name});
      await secondCard.getByRole('button',{name:'Modifier la destination',exact:true}).click();
      const secondDialog = page.getByRole('dialog');
      assert.equal(await secondDialog.getByLabel('Nom',{exact:true}).first().inputValue(),second.name);
      await secondDialog.getByRole('button',{name:'Retirer cette destination',exact:true}).click();
      assert.match(await secondDialog.getByRole('alert').innerText(),/YouTube secondaire/);
      await secondDialog.getByRole('button',{name:'Annuler',exact:true}).click();
      assert.equal(await secondDialog.getByRole('button',{name:'Confirmer la suppression',exact:true}).count(),0);
      await page.keyboard.press('Escape');
      configuredRoutes = [route];
      preferences.hotkeys.go_live = null;
    }
    if (lang==='en' && width===1100) {
      status.is_connected=false; status.routes=[{...runtime,is_connected:false,transport_state:'error',error:'Output unavailable'}];
      await page.goto(`${origin}/?page=dashboard`); await page.waitForFunction(()=>document.querySelector('.signal-indicator')?.textContent === 'Error');
      assert.equal(await page.locator('.signal-indicator').innerText(), 'Error');
      assert.equal(await page.getByRole('button',{name:'Go live',exact:true}).isDisabled(),true);
    }
    if (lang==='en' && width===1100) {
      configuredRoutes = [route, {...route,id:'twitch',name:'Twitch',platform:'twitch',local_app:'my-twitch-output'}];
      await page.goto(`${origin}/?page=setup`);
      await page.getByRole('combobox', {name:'Output to connect',exact:true}).click();
      await page.getByRole('option', {name:'Twitch',exact:true}).click();
      assert.match(await page.locator('.copy-field').first().innerText(), /my-twitch-output/);
      const longName = 'A'.repeat(64);
      configuredRoutes = [route, {...route,id:'twitch',name:longName,platform:'twitch',local_app:'my-twitch-output'}];
      await page.setViewportSize({width:320,height:400});
      await page.goto(`${origin}/?page=setup`);
      const outputSelect = page.getByRole('combobox', {name:'Output to connect',exact:true});
      await outputSelect.click();
      const longOption = page.getByRole('option', {name:longName,exact:true});
      await longOption.scrollIntoViewIfNeeded();
      const optionLayout = await longOption.evaluate(el => {
        const bounds = el.getBoundingClientRect();
        const label = el.firstElementChild;
        const text = label.getBoundingClientRect();
        return {withinViewport:bounds.left >= 0 && bounds.right <= innerWidth + 1,textFits:text.left >= bounds.left && text.right <= bounds.right + 1 && label.scrollWidth <= label.clientWidth + 1 && label.scrollHeight <= label.clientHeight + 1};
      });
      assert.equal(optionLayout.withinViewport, true, 'Long output option stays within a 320px viewport');
      assert.equal(optionLayout.textFits, true, 'A 64-character unbroken output name wraps without clipping in the menu');
      await longOption.click();
      assert.equal(await outputSelect.innerText(), longName);
      const selectedLayout = await outputSelect.evaluate(el => {
        const bounds = el.getBoundingClientRect();
        const label = el.firstElementChild;
        const text = label.getBoundingClientRect();
        return {withinViewport:bounds.left >= 0 && bounds.right <= innerWidth + 1,textFits:text.left >= bounds.left && text.right <= bounds.right + 1 && label.scrollWidth <= label.clientWidth + 1 && label.scrollHeight <= label.clientHeight + 1};
      });
      assert.equal(selectedLayout.withinViewport, true, 'Selected output control stays within a 320px viewport');
      assert.equal(selectedLayout.textFits, true, 'Selected 64-character output name remains fully readable');
      await page.setViewportSize({width,height:820});
      configuredRoutes = [];
      await page.goto(`${origin}/?page=setup`);
      await page.getByText('Set up an output in the assistant to get your OBS address.', {exact:true}).waitFor();
      assert.equal(await page.getByRole('combobox', {name:'Output to connect',exact:true}).count(), 0);
      // The quick start only shows while no output is configured, and opens the setup assistant itself.
      status.routes=[];
      await page.goto(`${origin}/?page=dashboard`);
      await page.getByRole('button',{name:'Open the setup assistant',exact:true}).click();
      await page.locator('.onboarding').waitFor();
      configuredRoutes = [route];
      status.routes=[{...runtime,is_connected:false,transport_state:'disconnected',error:null}];
      await page.goto(`${origin}/?page=dashboard`);
      await page.locator('.destination-card').waitFor();
      assert.equal(await page.locator('.quick-start').count(), 0, 'no quick start once an output exists');
      // No signal yet: a quiet line points to the assistant.
      await page.locator('.outputs-hint').getByText('Start streaming in OBS',{exact:false}).waitFor();
      preferences.onboarding_complete=false;
      await page.goto(`${origin}/?page=dashboard`);
      await page.getByRole('dialog').waitFor();
      await page.getByRole('button',{name:'Continue',exact:true}).click();
      // The assistant supports importing the Twitch profile and measuring the best RTT.
      const onboarding = page.getByRole('dialog');
      await onboarding.getByRole('combobox',{name:'Platform',exact:true}).click();
      await page.getByRole('option',{name:'Twitch',exact:true}).click();
      await onboarding.getByRole('button',{name:'Import from OBS profile',exact:true}).click();
      await onboarding.getByRole('button',{name:'Use this server',exact:true}).click();
      await onboarding.getByRole('button',{name:'Test Twitch servers',exact:true}).click();
      const parisServer = onboarding.locator('.destination-server-item').filter({hasText:'Europe (Paris)'});
      await parisServer.waitFor({state:'visible',timeout:3000});
      await onboarding.getByRole('button',{name:'Use lowest RTT',exact:true}).click();
      assert.equal(await onboarding.getByRole('textbox',{name:'Server',exact:true}).inputValue(), 'rtmps://euw30.contribute.live-video.net/app');
      await page.setViewportSize({width:320,height:820});
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=document.documentElement.clientWidth+1), 'onboarding server list fits 320px');
      const ingestList = await onboarding.locator('.destination-server-list').boundingBox();
      assert.ok(ingestList && ingestList.x >= 0 && ingestList.x + ingestList.width <= 321, 'onboarding server list inside a 320px viewport');
      await page.setViewportSize({width,height:820});
      await onboarding.getByRole('combobox',{name:'Platform',exact:true}).click();
      await page.getByRole('option',{name:'YouTube',exact:true}).click();
      await onboarding.getByRole('button',{name:'Test servers',exact:true}).click();
      await onboarding.getByText('No active OBS profile was detected. The server catalog is still available.',{exact:true}).waitFor();
      await onboarding.locator('.destination-server-item').first().waitFor();
      assert.equal(onlineDiscoveries, 1, 'non-Twitch server discovery stays offline');
      await page.getByRole('button',{name:'Continue',exact:true}).click();
      await page.getByRole('button',{name:'Continue',exact:true}).click();
      await page.getByRole('button',{name:'Skip this step',exact:true}).click();
      assert.match(await page.locator('.onboarding-signal').innerText(), /Waiting for your signal/);
      await page.locator('.setup-progress button').first().click();
      assert.equal(await page.locator('.setup-progress [aria-current=step]').innerText(), '1\nSoftware');
      assert.equal(await page.locator('.onboarding h2').evaluate(el => el === document.activeElement), true);
    }
    assert.deepEqual(errors,[]); await page.close();
  }
  {
    // Step 7: draining blocks incompatible controls, while Cut, Panic and cancel stay one-click.
    const page = await browser.newPage({ viewport: { width: 1200, height: 820 }, reducedMotion: 'reduce' });
    const commands = [];
    const drainRoute = { ...runtime, draining: true, drain_remaining_ms: 4200 };
    const drainStatus = { ...status, routes: [drainRoute], preferences: { ...preferences, drain_on_stop: true }, endpoints: { ...status.endpoints, api_base: origin } };
    await page.addInitScript(() => { localStorage.setItem('open-delay.language', 'fr'); localStorage.setItem('open-delay.intro-v1', 'seen'); });
    await page.route('**/api/v1/**', async request => {
      const url = new URL(request.request().url()); let data;
      if (url.pathname.endsWith('/session')) data = { token: 'isolated-test' };
      else if (url.pathname.endsWith('/events')) return request.fulfill({ status: 503, body: 'unavailable' });
      else if (url.pathname.endsWith('/status')) data = drainStatus;
      else if (url.pathname.endsWith('/routes')) data = { routes: [route] };
      else if (url.pathname.endsWith('/commands')) { const body = request.request().postDataJSON(); commands.push(body); data = { success: true, status: drainStatus, results: [] }; }
      else if (url.pathname.endsWith('/summary')) data = summaryMock;
      else data = preferences;
      await request.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(data) });
    });
    await page.goto(`${origin}/?page=dashboard`, { waitUntil: 'domcontentloaded' });
    await page.getByText('VIDAGE · 5 s', { exact: true }).waitFor();
    assert.equal(await page.locator('.live-button').getAttribute('aria-disabled'), 'true');
    assert.equal(await page.locator('.presets button').first().isDisabled(), true);
    assert.equal(await page.locator('.mode-switch button[aria-pressed="false"]').isDisabled(), true);
    await page.getByRole('button', { name: 'Couper immédiatement', exact: true }).click();
    await page.getByRole('button', { name: 'Panique immédiate', exact: true }).click();
    assert.deepEqual(commands.map(item => item.action), ['cancel_drain', 'panic']);
    await page.close();
  }
  {
    // Two sessions (desktop window + OBS dock) on one stateful engine with revisions.
    console.log('Checking two clients editing the same engine');
    const engine = { routes:[{...route}], prefs:structuredClone({...preferences,language:'fr',onboarding_complete:true,quit_on_close:false,lan_ingest:false,hotkeys:{...preferences.hotkeys,go_live:null,custom_delay_ms:60000}}), routesRev:1, prefsRev:1, sequence:100, raceOnNextDockRead:false, conflicts:0 };
    const snapshot = () => ({...status,sequence:engine.sequence,is_connected:false,routes:engine.routes.map(item=>({...runtime,id:item.id,is_connected:false,transport_state:'disconnected',effective_mode:'live',desired_delay_ms:0,effective_delay_ms:0,enabled:item.enabled,include_in_group:item.include_in_group,name:item.name,platform:item.platform})),preferences:engine.prefs,routes_revision:`r${engine.routesRev}`,preferences_revision:`p${engine.prefsRev}`,endpoints:{...status.endpoints,api_base:origin}});
    const json = (request, data, code = 200, headers = {}) => request.fulfill({status:code,contentType:'application/json',headers,body:JSON.stringify(data)});
    const attach = async (page, who) => page.route('**/api/v1/**', async request => {
      const url = new URL(request.request().url()); const method = request.request().method();
      if (url.pathname.endsWith('/session')) return json(request, {token:'isolated-test'});
      if (url.pathname.endsWith('/events')) return request.fulfill({status:503,body:'unavailable'});
      if (url.pathname.endsWith('/status')) return json(request, snapshot());
      if (url.pathname.endsWith('/overlay-control')) return json(request, {config:null,revision:0,source_recent:false,test:null});
      if (url.pathname.endsWith('/routes')) {
        if (method === 'POST') {
          const saved = request.request().postDataJSON();
          engine.routes = engine.routes.some(item => item.id === saved.id) ? engine.routes.map(item => item.id === saved.id ? saved : item) : [...engine.routes, saved];
          engine.routesRev++; engine.sequence++;
          return json(request, {success:true,routes:engine.routes,revision:`r${engine.routesRev}`});
        }
        return json(request, {routes:engine.routes,revision:`r${engine.routesRev}`});
      }
      if (url.pathname.endsWith('/preferences')) {
        const etag = () => ({ETag:`"p${engine.prefsRev}"`});
        if (method === 'POST') {
          const expected = request.request().headers()['if-match'];
          if (expected && expected !== `"p${engine.prefsRev}"`) { engine.conflicts++; return json(request, {success:false,reason:'preferences_conflict',revision:`p${engine.prefsRev}`,message:'stale'}, 409, etag()); }
          engine.prefs = request.request().postDataJSON(); engine.prefsRev++; engine.sequence++;
          return json(request, {success:true,restart_required:false,revision:`p${engine.prefsRev}`,preferences:engine.prefs}, 200, etag());
        }
        const read = json(request, engine.prefs, 200, etag());
        if (who === 'dock' && engine.raceOnNextDockRead) {
          // The desktop saves between the dock's read and its write.
          engine.raceOnNextDockRead = false;
          await read;
          engine.prefs = {...engine.prefs,lan_ingest:true}; engine.prefsRev++; engine.sequence++;
          return;
        }
        return read;
      }
      if (url.pathname.endsWith('/commands')) return json(request, {success:true,status:snapshot(),results:[]});
      return json(request, {entries:[]});
    });
    const context = await browser.newContext({viewport:{width:1100,height:820},reducedMotion:'reduce'});
    await context.addInitScript(()=>{ localStorage.setItem('open-delay.language','fr'); localStorage.setItem('open-delay.intro-v1','seen'); });
    const desktop = await context.newPage(); const dock = await context.newPage(); const errors = [];
    for (const [page, who] of [[desktop,'desktop'],[dock,'dock']]) { page.on('pageerror', e=>errors.push(`${who}: ${e.message}`)); await attach(page, who); await page.goto(`${origin}/?page=routes`); await page.locator('.route-server').first().waitFor(); }
    // Only the address and local path change in the dock; the desktop must follow without a reload.
    await dock.getByRole('button',{name:'Modifier la destination',exact:true}).first().click();
    const dialog = dock.getByRole('dialog');
    await dialog.getByLabel('Serveur de destination').first().fill('rtmps://b.rtmps.youtube.com/live2');
    await dialog.getByLabel('Chemin RTMP local').fill('youtube-main');
    await dialog.getByRole('button',{name:'Enregistrer',exact:true}).click();
    await dialog.waitFor({state:'detached'});
    await desktop.getByText('rtmps://b.rtmps.youtube.com/live2',{exact:true}).waitFor({timeout:5000});
    await desktop.locator('.copy-field').filter({hasText:'/youtube-main'}).waitFor({timeout:5000});
    // Both sessions save settings from the same stale revision; no change is lost.
    await desktop.goto(`${origin}/?page=settings&tab=general`); await desktop.getByRole('checkbox',{name:/Quitter à la fermeture de la fenêtre/}).waitFor();
    await dock.goto(`${origin}/?page=settings&tab=shortcuts`); await dock.getByLabel('Durée du raccourci personnalisé',{exact:true}).waitFor();
    await desktop.getByRole('checkbox',{name:/Quitter à la fermeture de la fenêtre/}).check({force:true});
    await desktop.getByRole('button',{name:'Enregistrer les réglages',exact:true}).click();
    await desktop.getByText('Réglages enregistrés.',{exact:true}).waitFor();
    assert.equal(engine.prefs.quit_on_close, true);
    await dock.getByLabel('Durée du raccourci personnalisé',{exact:true}).fill('75');
    engine.raceOnNextDockRead = true;
    await dock.getByRole('button',{name:'Enregistrer les réglages',exact:true}).click();
    await dock.getByText('Réglages enregistrés.',{exact:true}).waitFor();
    assert.equal(engine.conflicts, 1, 'The stale write was refused once, then reapplied');
    assert.equal(engine.prefs.hotkeys.custom_delay_ms, 75000);
    assert.equal(engine.prefs.quit_on_close, true, 'The desktop change survives the dock save');
    assert.equal(engine.prefs.lan_ingest, true, 'The change saved during the dock write survives');
    // Each session shows the other one's saved values.
    // Sub-tabs share one draft: switching tabs shows the values saved meanwhile.
    await desktop.getByRole('tab',{name:'Raccourcis',exact:true}).click();
    await dock.getByRole('tab',{name:'Général',exact:true}).click();
    const desktopDelay = desktop.getByLabel('Durée du raccourci personnalisé',{exact:true});
    for (let tries = 0; await desktopDelay.inputValue() !== '75' && tries < 50; tries++) await desktop.waitForTimeout(100);
    assert.equal(await desktopDelay.inputValue(), '75');
    assert.equal(await dock.getByRole('checkbox',{name:/Quitter à la fermeture de la fenêtre/}).isChecked(), true);
    assert.deepEqual(errors, []);
    await context.close();
    console.log('OK two clients: route address and settings stay in sync without overwriting');
  }
  {
    // C-6: LAN addresses per destination, IP choice, copy, regeneration with confirmation.
    console.log('Checking the LAN ingest panel');
    const secrets = ['0123456789abcdef0123456789abcdef', 'fedcba9876543210fedcba9876543210', '00112233445566778899aabbccddeeff'];
    const captures = process.env.LAN_CAPTURE_DIR;
    for (const lang of ['fr','en']) for (const [width, height] of [[320,820],[360,800],[640,820],[1280,720],[1440,900]]) for (const scenario of ['two','none']) {
      let secret = 0; const posts = []; let lanGets = 0; let lanDelay = 0; let instance = 'first'; let failRegenerate = false; let failLanRead = false; let holdRegenerate = null;
      const fr = lang === 'fr';
      const lanPrefs = {...preferences, language:lang, lan_ingest:true, onboarding_complete:true};
      const addresses = scenario === 'two' ? [{ip:'192.168.1.20',interface:'Ethernet'},{ip:'10.0.0.4',interface:'Wi-Fi'}] : [];
      const view = () => ({enabled:true,configured:true,restart_required:false,rtmp_port:49155,addresses,routes:[{id:'youtube',name:'YouTube',platform:'youtube',enabled:true,urls:addresses.map(item=>`rtmp://${item.ip}:49155/youtube~${secrets[secret]}`),url:addresses.length?`rtmp://${addresses[0].ip}:49155/youtube~${secrets[secret]}`:null}]});
      const context = await browser.newContext({viewport:{width,height},reducedMotion:'reduce',permissions:['clipboard-read','clipboard-write']});
      const page = await context.newPage(); const errors = [];
      page.on('pageerror', e=>errors.push(e.message));
      await page.addInitScript((value)=>{ localStorage.setItem('open-delay.language',value); localStorage.setItem('open-delay.intro-v1','seen'); },lang);
      await page.route('**/api/v1/**', async request => {
        const url = new URL(request.request().url()); let data;
        if (url.pathname.endsWith('/session')) data = {token:'isolated-test'};
        else if (url.pathname.endsWith('/events')) return request.fulfill({status:503,body:'unavailable'});
        else if (url.pathname.endsWith('/status')) data = {...status,instance_id:instance,is_connected:false,routes:[{...runtime,is_connected:false,transport_state:'disconnected',effective_mode:'live',warnings:[]}],preferences:lanPrefs,endpoints:{...status.endpoints,api_base:origin}};
        else if (url.pathname.endsWith('/routes')) data = {routes:[route]};
        else if (url.pathname.endsWith('/preferences')) data = lanPrefs;
        else if (url.pathname.endsWith('/lan/regenerate')) {
          posts.push(request.request().method());
          if (failRegenerate) return request.fulfill({status:500,contentType:'application/json',body:'{}'});
          if (holdRegenerate) await holdRegenerate;
          secret = Math.min(secret + 1, secrets.length - 1); data = view();
        }
        else if (url.pathname.endsWith('/lan')) { lanGets++; if (failLanRead) return request.fulfill({status:500,contentType:'application/json',body:'{}'}); data = view(); if (lanDelay) await new Promise(resolve => setTimeout(resolve, lanDelay)); }
        else data = {entries:[]};
        await request.fulfill({status:200,contentType:'application/json',body:JSON.stringify(data)});
      });
      await page.goto(`${origin}/?page=setup&tab=lan`,{waitUntil:'domcontentloaded'});
      const panel = page.locator('.lan-panel'); await panel.waitFor({timeout:5000});
      const label = `${lang}/${width}/${scenario}`;
      assert.match(await panel.innerText(), lang === 'fr' ? /OBS sur un autre PC/ : /OBS on another PC/, label);
      // The LAN input switch lives in this tab (no detour through Settings).
      await panel.locator('.lan-head input:checked').waitFor();
      assert.equal(await panel.getByRole('checkbox', {name: fr ? 'Entrée LAN' : 'LAN input', exact:true}).isChecked(), true, label);
      const regenerate = panel.getByRole('button',{name:lang === 'fr' ? 'Régénérer le secret LAN' : 'Regenerate the LAN secret'});
      if (scenario === 'none') {
        await panel.getByText(lang === 'fr' ? /Aucune adresse réseau local trouvée/ : /No local network address found/).waitFor();
        assert.equal(await page.locator('.route-lan').count(), 0, `${label}: no LAN URL without an address`);
        assert.equal(await regenerate.count(), 1, `${label}: regeneration stays available`);
      } else {
        const lanCopy = page.locator('.route-lan .copy-field code');
        await lanCopy.waitFor();
        // UR2: the LAN secret is masked by default; it can be shown and hidden again.
        assert.equal(await lanCopy.innerText(), 'rtmp://192.168.1.20:49155/youtube~••••••••', label);
        assert.equal((await page.locator('body').innerText()).includes(secrets[0]), false, `${label}: secret not visible by default`);
        const show = page.locator('.route-lan').getByRole('button', {name: fr ? 'Afficher le secret' : 'Show the secret', exact:true});
        await show.click();
        assert.equal(await lanCopy.innerText(), `rtmp://192.168.1.20:49155/youtube~${secrets[0]}`, `${label}: secret shown on request`);
        await page.locator('.route-lan').getByRole('button', {name: fr ? 'Masquer le secret' : 'Hide the secret', exact:true}).click();
        assert.equal(await lanCopy.innerText(), 'rtmp://192.168.1.20:49155/youtube~••••••••', `${label}: secret hidden again`);
        assert.match(await page.locator('.lan-routes').innerText(), lang === 'fr' ? /Clé de stream inchangée/ : /Stream key unchanged/);
        assert.match(await panel.innerText(), lang === 'fr' ? /réseaux privés uniquement/ : /private networks only/);
        // The LAN stream and its secret travel in clear text.
        assert.match(await panel.innerText(), lang === 'fr' ? /circulent en clair : à utiliser uniquement sur un réseau privé de confiance/ : /travel unencrypted: use them only on a trusted private network/, `${label}: clear-text warning`);
        if (captures && (width === 1280 || width === 360)) await page.screenshot({path:`${captures}/lan-${lang}-${width}.png`, fullPage: width === 360});
        // Choose the other network: every LAN URL follows.
        await panel.getByRole('combobox').click();
        await page.getByRole('option',{name:/10\.0\.0\.4/}).click();
        await page.waitForFunction(()=>document.querySelector('.route-lan code')?.textContent?.includes('10.0.0.4'));
        // Copy puts the exact LAN URL on the clipboard.
        await page.locator('.route-lan').getByRole('button', {name: fr ? 'Copier' : 'Copy', exact:true}).click();
        await page.locator('.route-lan .copy-feedback').waitFor();
        assert.equal(await page.evaluate(()=>navigator.clipboard.readText()), `rtmp://10.0.0.4:49155/youtube~${secrets[0]}`, `${label}: copied URL`);
        // Regeneration asks first; cancelling changes nothing.
        await regenerate.click();
        let dialog = page.getByRole('dialog'); await dialog.waitFor();
        assert.match(await dialog.innerText(), lang === 'fr' ? /déconnectés immédiatement[\s\S]*OBS sur ce PC n’est pas affecté/ : /disconnected immediately[\s\S]*OBS on this PC is not affected/);
        await dialog.getByRole('button',{name:lang === 'fr' ? 'Annuler' : 'Cancel',exact:true}).click();
        await dialog.waitFor({state:'detached'});
        assert.deepEqual(posts, [], `${label}: cancel does not regenerate`);
        // A secret shown before the regeneration never shows the new one in clear.
        await page.locator('.route-lan').getByRole('button', {name: fr ? 'Afficher le secret' : 'Show the secret', exact:true}).click();
        assert.ok((await lanCopy.innerText()).endsWith(`~${secrets[0]}`), `${label}: old secret shown`);
        await regenerate.click();
        dialog = page.getByRole('dialog'); await dialog.waitFor();
        // UR3 (one size per language): a slow read started before the regeneration never brings the old secret back.
        const slow = width === 1440;
        if (slow) {
          const reads = lanGets;
          lanDelay = 1500; instance = 'second';
          for (let i = 0; i < 60 && lanGets === reads; i++) await page.waitForTimeout(50);
          assert.ok(lanGets > reads, `${label}: a LAN read is in flight`);
        }
        await dialog.getByRole('button',{name:lang === 'fr' ? 'Régénérer' : 'Regenerate',exact:true}).click();
        await dialog.waitFor({state:'detached'});
        assert.deepEqual(posts, ['POST'], `${label}: one regeneration`);
        assert.equal(await lanCopy.innerText(), 'rtmp://10.0.0.4:49155/youtube~••••••••', `${label}: the new secret is masked after a regeneration`);
        await page.locator('.route-lan').getByRole('button', {name: fr ? 'Afficher le secret' : 'Show the secret', exact:true}).click();
        await page.waitForFunction(value=>document.querySelector('.route-lan code')?.textContent?.endsWith(value), `~${secrets[1]}`);
        if (slow) {
          await page.waitForTimeout(1800);
          lanDelay = 0;
          assert.ok((await page.locator('.route-lan code').innerText()).endsWith(`~${secrets[1]}`), `${label}: the new secret is kept after a slow read`);
          // A read triggered while the regeneration is in flight (instance change) never brings the old secret back.
          let releaseRegenerate; holdRegenerate = new Promise(resolve => { releaseRegenerate = resolve; });
          await regenerate.click();
          dialog = page.getByRole('dialog'); await dialog.waitFor();
          await dialog.getByRole('button',{name:fr ? 'Régénérer' : 'Regenerate',exact:true}).click();
          for (let i = 0; i < 60 && posts.length < 2; i++) await page.waitForTimeout(50);
          instance = 'third';
          await page.waitForTimeout(1600);
          releaseRegenerate(); holdRegenerate = null;
          await dialog.waitFor({state:'detached'});
          await page.waitForTimeout(400);
          assert.equal((await page.locator('.route-lan code').innerText()).endsWith(`~${secrets[1]}`), false, `${label}: the previous secret is not brought back by a read started during the regeneration`);
          await page.locator('.route-lan').getByRole('button', {name: fr ? 'Afficher le secret' : 'Show the secret', exact:true}).click();
          assert.ok((await page.locator('.route-lan code').innerText()).endsWith(`~${secrets[2]}`), `${label}: the regenerated secret survives a read started during the regeneration`);
          // UR3: after a failed regeneration, the addresses are read again and the outcome is called uncertain.
          failRegenerate = true;
          const reads = lanGets;
          await regenerate.click();
          dialog = page.getByRole('dialog'); await dialog.waitFor();
          await dialog.getByRole('button',{name:fr ? 'Régénérer' : 'Regenerate',exact:true}).click();
          await dialog.getByRole('alert').waitFor();
          assert.match(await dialog.getByRole('alert').innerText(), fr ? /Résultat incertain : adresses rechargées/ : /Uncertain outcome: addresses reloaded/);
          for (let i = 0; i < 40 && lanGets === reads; i++) await page.waitForTimeout(50);
          assert.ok(lanGets > reads, `${label}: addresses reloaded after a failed regeneration`);
          // If the addresses cannot be read again either, the previous secret is no longer shown.
          failLanRead = true;
          await dialog.getByRole('button',{name:fr ? 'Régénérer' : 'Regenerate',exact:true}).click();
          await page.waitForFunction(text => document.querySelector('[role=dialog] [role=alert]')?.textContent?.includes(text), fr ? 'adresses LAN indisponibles' : 'LAN addresses unavailable', {timeout:3000});
          assert.doesNotMatch(await dialog.getByRole('alert').innerText(), fr ? /adresses rechargées/ : /addresses reloaded/);
          assert.equal(await page.locator('.route-lan').count(), 0, `${label}: no LAN address (possibly revoked) left on screen`);
          failRegenerate = false; failLanRead = false;
          await dialog.getByRole('button',{name:fr ? 'Annuler' : 'Cancel',exact:true}).click();
          await dialog.waitFor({state:'detached'});
          await panel.getByRole('button',{name:fr ? 'Réessayer' : 'Retry',exact:true}).click();
          await page.locator('.route-lan .copy-field code').waitFor();
        }
      }
      if (captures && scenario === 'none' && lang === 'fr' && width === 360) await page.screenshot({path:`${captures}/lan-none-${lang}-${width}.png`, fullPage: true});
      const overflow = await page.evaluate(()=>document.documentElement.scrollWidth-document.documentElement.clientWidth);
      assert.ok(overflow <= 1, `${label}: horizontal overflow ${overflow}px`);
      const outside = await page.locator('.lan-panel, .route-lan').evaluateAll((items, viewport) => items.filter(item => { const box = item.getBoundingClientRect(); return box.left < -1 || box.right > viewport + 1; }).length, width);
      assert.equal(outside, 0, `${label}: LAN blocks inside the viewport`);
      assert.deepEqual(errors, [], label);
      await context.close();
    }
    console.log('OK LAN panel: conditional display, IP choice, copy, confirmed regeneration, no overflow');
  }
  {
    // A route list change is never lost (read already in flight, failed read, restart at the same sequence).
    console.log('Checking route list reloads');
    const engine = { instance:'a', sequence:5, revision:1, hold:false, release:null, failNext:false };
    const snapshot = () => ({...status,instance_id:engine.instance,sequence:engine.sequence,is_connected:false,routes:[{...runtime,is_connected:false,transport_state:'disconnected',effective_mode:'live',desired_delay_ms:0,effective_delay_ms:0,warnings:[]}],routes_revision:`r${engine.revision}`,preferences:{...preferences,language:'en',lan_ingest:false,onboarding_complete:true},endpoints:{...status.endpoints,api_base:origin}});
    const context = await browser.newContext({viewport:{width:1100,height:820},reducedMotion:'reduce'});
    await context.addInitScript(()=>{ localStorage.setItem('open-delay.language','en'); localStorage.setItem('open-delay.intro-v1','seen'); });
    const page = await context.newPage(); const errors = [];
    page.on('pageerror', e=>errors.push(e.message));
    await page.route('**/api/v1/**', async request => {
      const url = new URL(request.request().url()); let data;
      if (url.pathname.endsWith('/session')) data = {token:'isolated-test'};
      else if (url.pathname.endsWith('/events')) return request.fulfill({status:503,body:'unavailable'});
      else if (url.pathname.endsWith('/status')) data = snapshot();
      else if (url.pathname.endsWith('/routes')) {
        // The answer is the configuration at the time of the request.
        data = {routes:[{...route,name:`YouTube r${engine.revision}`}],revision:`r${engine.revision}`};
        if (engine.failNext) { engine.failNext = false; return request.fulfill({status:500,contentType:'application/json',body:'{}'}); }
        if (engine.hold) { engine.hold = false; await new Promise(resolve => { engine.release = resolve; }); }
      }
      else if (url.pathname.endsWith('/preferences')) data = snapshot().preferences;
      else data = {entries:[]};
      await request.fulfill({status:200,contentType:'application/json',body:JSON.stringify(data)});
    });
    const card = name => page.locator('.route-card').filter({hasText:name}).first().waitFor({timeout:6000});
    await page.goto(`${origin}/?page=routes`);
    await card('YouTube r1');
    // Read in flight (r2) when r3 is announced: r3 is still read.
    engine.hold = true; engine.revision = 2; engine.sequence = 6;
    for (let i = 0; i < 60 && !engine.release; i++) await page.waitForTimeout(50);
    assert.ok(engine.release, 'a route read is in flight');
    engine.revision = 3; engine.sequence = 7;
    await page.waitForTimeout(1500);
    engine.release();
    await card('YouTube r3');
    // A failed read is retried without a new status sequence.
    engine.failNext = true; engine.revision = 4; engine.sequence = 8;
    await card('YouTube r4');
    // The engine restarted: same sequence, new instance and revision.
    engine.instance = 'b'; engine.revision = 5;
    await card('YouTube r5');
    assert.deepEqual(errors, []);
    await context.close();
    console.log('OK route list reloads: in-flight read, failed read, restart at the same sequence');
  }
} finally {
  // Each step runs even if the previous one failed; a cleanup failure fails the run
  // without hiding the test's own error.
  for (const [label, close] of [['browser', () => browser?.close()], ['Vite server', () => server.close()]]) {
    try { await close(); } catch (error) { console.error(`Cleanup: ${label} close failed:`, error); process.exitCode ||= 1; }
  }
}

