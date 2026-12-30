import { chromium } from 'playwright';
import { launchHeadless } from './headless.mjs';
import { createServer } from 'vite';
import assert from 'node:assert/strict';

const server = await createServer({ server: { host: '127.0.0.1', port: 0, strictPort: false }, logLevel: 'error' });
let browser;
const prefs = { language:'en',mode:'instant',buffer_ms:60000,disk_bytes:2147483648,cache_bytes:67108864,api_port:49154,rtmp_port:49155,lan_ingest:false,startup:false,quit_on_close:false,onboarding_complete:true,hotkeys:{start_delay:null,go_live:null,toggle_overlay:null,custom_delay:null,custom_delay_ms:60000} };
const status = { sequence:1,version:'0.1.0',mode:'instant',effective_mode:'live',is_connected:false,desired_delay_ms:0,effective_delay_ms:0,transition_in_progress:false,overlay_hidden:false,routes:[],preferences:prefs };
const control = { config:null,revision:0,source_recent:false,test:null };
const commands = [];
let failOverlayStatus=false;
let holdNextRead=false; let releaseRead; let heldRead; let failNextSave=false;
const errors = [];
try {
  await server.listen();
  const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  browser = await launchHeadless(chromium, { executablePath: process.env.CHROMIUM_PATH || 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless:true });
  const context = await browser.newContext({ viewport:{ width:1100,height:900 },reducedMotion:'reduce' });
  context.setDefaultTimeout(10000);
  await context.addInitScript(()=>localStorage.setItem('open-delay.language','en'));
  await context.route('**/api/v1/**', async route=>{
    const request = route.request(); const url = new URL(request.url()); let data;
    if(control.test && control.test.expires_at_ms<=Date.now()) control.test=null;
    if(url.pathname.endsWith('/session')) data={token:'isolated-test'};
    else if(url.pathname.endsWith('/overlay-control')) {
      if(request.method()==='POST') {
        if(failNextSave) { failNextSave=false; return route.fulfill({status:500,contentType:'application/json',body:JSON.stringify({message:'Save rejected for test'})}); }
        assert.equal(request.headers()['x-opendelay-token'],'isolated-test');
        control.config=request.postDataJSON(); control.revision++;
      }
      if(request.method()==='GET' && holdNextRead) {
        holdNextRead=false; heldRead=structuredClone(control);
        await new Promise(resolve=>{releaseRead=resolve;});
        return route.fulfill({status:200,contentType:'application/json',body:JSON.stringify(heldRead)});
      }
      data=control;
    } else if(url.pathname.endsWith('/overlay-test')) {
      assert.equal(request.headers()['x-opendelay-token'],'isolated-test');
      const body=request.postDataJSON();
      control.test=body.state==='stop'?null:{id:crypto.randomUUID(),state:body.state,delay_ms:body.delay_ms,expires_at_ms:Date.now()+5000};
      data=control;
    } else if(url.pathname.endsWith('/overlay-status')) {
      if(failOverlayStatus) return route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({message:'Engine stopped for test'})});
      if(url.searchParams.has('viewer')) control.source_recent=true;
      data={...status,...control};
    } else if(url.pathname.endsWith('/events')) return route.fulfill({status:503,body:'unavailable'});
    else if(url.pathname.endsWith('/status')) data={...status,endpoints:{api_base:origin,rtmp_port:49155}};
    else if(url.pathname.endsWith('/preferences')) data=prefs;
    else if(url.pathname.endsWith('/routes')) data={routes:[]};
    else if(url.pathname.endsWith('/commands')) { commands.push(request.postDataJSON()); data={success:true,status}; }
    else if(url.pathname.endsWith('/metrics')) return route.fulfill({status:503,body:'unavailable'});
    else throw new Error(`Unexpected request ${url.pathname}`);
    await route.fulfill({status:200,contentType:'application/json',body:JSON.stringify(data)});
  });
  console.log('Starting overlay interactions');
  const page=await context.newPage(); page.on('pageerror',e=>errors.push(e.message));
  await page.goto(`${origin}/?page=overlay`);
  await page.getByRole('button',{name:'Apply to source',exact:true}).waitFor();
  await page.getByRole('tab',{name:'Content',exact:true}).click();
  await page.getByRole('textbox',{name:'Custom text'}).fill('SOURCE TEST');
  await page.getByRole('checkbox',{name:'Use my text in the badge'}).check();
  // "Match icon to text" must visibly change the icon: accent by default, the badge label colour when on.
  const iconColors=()=>page.locator('.scaled-overlay .overlay-badge').evaluate(badge=>({icon:getComputedStyle(badge.querySelector('.overlay-symbol')).color,label:getComputedStyle(badge.querySelector(':scope > span:not(.overlay-symbol)')).color}));
  const accentIcon=await iconColors();
  assert.notEqual(accentIcon.icon,accentIcon.label,'The icon is accent-coloured by default');
  await page.getByRole('checkbox',{name:'Match icon to text'}).check();
  await page.locator('.scaled-overlay .overlay-symbol.match').waitFor();
  // The colour follows a style recalculation: poll instead of reading it once.
  let matchedIcon=await iconColors();
  for(let tries=0;tries<40 && matchedIcon.icon!==matchedIcon.label;tries++){ await page.waitForTimeout(25); matchedIcon=await iconColors(); }
  assert.equal(matchedIcon.icon,matchedIcon.label,'Match icon to text gives the icon the label colour');
  await page.getByRole('checkbox',{name:'Match icon to text'}).uncheck();
  await page.getByRole('button',{name:'Apply to source',exact:true}).click();
  // Live tests live in the OBS source tab, next to the source URL.
  await page.getByRole('tab',{name:'OBS source',exact:true}).click();
  await page.getByRole('button',{name:'Test delay',exact:true}).waitFor({state:'visible'});
  assert.equal(control.config.text,'SOURCE TEST');
  const source=await context.newPage(); source.on('pageerror',e=>errors.push(e.message));
  await source.goto(`${origin}/overlay?managed=true`);
  await page.getByText('Source recently active',{exact:true}).waitFor();
  await page.getByRole('button',{name:'Test delay',exact:true}).click();
  await source.locator('.overlay-badge').waitFor();
  assert.match(await source.locator('.overlay-badge').innerText(),/SOURCE TEST/);
  assert.match(await source.locator('.overlay-popup').innerText(),/SOURCE TEST/);
  assert.equal(commands.length,0,'Visual tests never send media commands');
  await page.getByRole('button',{name:'Stop test',exact:true}).click();
  await source.locator('.overlay-canvas').waitFor({state:'detached'});
  await page.getByRole('button',{name:'Test building',exact:true}).click();
  await source.locator('.overlay-canvas').waitFor();
  await source.locator('.overlay-canvas').waitFor({state:'detached',timeout:8000});
  // An independent URL must not adopt managed test or styling.
  await page.getByRole('button',{name:'Test live',exact:true}).click();
  const legacy=await context.newPage();
  await legacy.goto(`${origin}/overlay?theme=studio`); await legacy.waitForTimeout(700);
  assert.equal(await legacy.locator('.overlay-canvas').count(),0);
  await legacy.close();
  console.log('Checking disconnected overlay signal');
  failOverlayStatus=true;
  const liveSource=await context.newPage(); const liveWarnings=[]; liveSource.on('console',message=>{ if(message.type()==='warning') liveWarnings.push(message.text()); }); liveSource.on('pageerror',e=>errors.push(e.message));
  await liveSource.goto(`${origin}/overlay?managed=true`); await liveSource.waitForTimeout(900);
  assert.equal(await liveSource.locator('.overlay-disconnected').count(),0,'A live OBS source never shows the disconnected indicator');
  assert.equal(await liveSource.locator('.overlay-canvas').count(),0,'A live OBS source stays hidden while the engine is unreachable');
  assert.ok(liveWarnings.some(text=>/overlay/i.test(text)),'The fetch failure is logged instead of being swallowed');
  const previewSource=await context.newPage(); previewSource.on('pageerror',e=>errors.push(e.message));
  await previewSource.goto(`${origin}/overlay?preview=true&lang=en`);
  await previewSource.locator('.overlay-disconnected').waitFor();
  assert.match(await previewSource.locator('.overlay-disconnected').innerText(),/Overlay disconnected/);
  failOverlayStatus=false;
  await previewSource.locator('.overlay-disconnected').waitFor({state:'detached'});
  await liveSource.close(); await previewSource.close();
  console.log('Checking async responses');
  // A read started before a mutation must not undo its Stop-test state.
  holdNextRead=true;
  for(let tries=0;!releaseRead && tries<100;tries++) await new Promise(resolve=>setTimeout(resolve,30));
  assert.ok(releaseRead);
  await page.getByRole('button',{name:'Test delay',exact:true}).click();
  releaseRead();
  await page.waitForTimeout(100);
  assert.equal(await page.getByRole('button',{name:'Stop test',exact:true}).isEnabled(),true);
  await page.getByRole('button',{name:'Stop test',exact:true}).click();
  await page.getByRole('tab',{name:'Content',exact:true}).click();
  await page.getByRole('textbox',{name:'Custom text'}).fill('RETRY SAVE');
  failNextSave=true;
  await page.getByRole('button',{name:'Apply to source',exact:true}).click();
  await page.getByRole('alert').waitFor();
  await page.waitForTimeout(1800);
  assert.match(await page.getByRole('alert').innerText(),/Save rejected/);
  await page.getByRole('button',{name:'Apply to source',exact:true}).click();
  console.log('Checking popup expiry across a language change');
  await page.getByRole('button',{name:'Apply to source',exact:true}).waitFor();
  for(let tries=0;control.config?.text!=='RETRY SAVE' && tries<100;tries++) await new Promise(resolve=>setTimeout(resolve,30));
  control.test=null; Object.assign(status,{mode:'overlay',is_connected:true,effective_mode:'live',effective_delay_ms:0});
  const popupSource=await context.newPage(); popupSource.on('pageerror',e=>errors.push(e.message));
  await popupSource.goto(`${origin}/overlay?managed=true`);
  await popupSource.locator('.overlay-badge').waitFor(); await popupSource.waitForTimeout(700);
  Object.assign(status,{effective_mode:'delayed',effective_delay_ms:15000});
  await popupSource.locator('.overlay-popup').waitFor(); const shownAt=Date.now();
  await popupSource.waitForTimeout(1000);
  // A language change never restarts the status loop (no body class churn on the OBS source).
  const readsBefore=await popupSource.evaluate(()=>{ window.__bodyClassChanges=0; new MutationObserver(records=>{ window.__bodyClassChanges+=records.length; }).observe(document.body,{attributes:true,attributeFilter:['class']}); return performance.getEntriesByType('resource').filter(entry=>entry.name.includes('/overlay-status')).length; });
  control.config={...control.config,lang:control.config.lang==='en'?'fr':'en'};
  await popupSource.waitForFunction(lang=>document.documentElement.lang===lang,control.config.lang);
  await popupSource.waitForTimeout(50);
  assert.equal(await popupSource.evaluate(()=>window.__bodyClassChanges),0,'The transparent background is never removed by a language change');
  assert.ok(readsBefore>0);
  await popupSource.waitForTimeout(Math.max(0,4200-(Date.now()-shownAt)));
  assert.equal(await popupSource.locator('.overlay-popup').count(),0,'The popup still hides 3.5 s after it appeared when the language changes meanwhile');
  assert.equal(await popupSource.locator('.overlay-badge').count(),1);
  await popupSource.close();
  Object.assign(status,{mode:'instant',is_connected:false,effective_mode:'live',effective_delay_ms:0});
  // First launch presentation, immediate skip, then real setup wizard.
  prefs.onboarding_complete=false;
  await page.goto(`${origin}/?page=dashboard`);
  await page.locator('.welcome-intro').waitFor();
  await page.getByRole('button',{name:'Keep exploring',exact:true}).click();
  assert.match(await page.locator('.welcome-story h2').innerText(),/Cut a mistake/);
  await page.getByRole('button',{name:'Skip introduction',exact:true}).click();
  await page.locator('.onboarding').waitFor();
  assert.equal(await page.evaluate(()=>localStorage.getItem('open-delay.intro-v1')),'seen');
  console.log('Checking intro layouts');
  prefs.onboarding_complete=true;
  for (const reducedMotion of ['reduce','no-preference']) for (const width of [320,640,1100]) {
    console.log(`Intro ${width} ${reducedMotion}`);
    await page.emulateMedia({reducedMotion});
    await page.setViewportSize({width,height:820});
    await page.goto(`${origin}/?page=setup`);
    await page.getByRole('button',{name:'Replay introduction',exact:true}).click();
    await page.locator('.welcome-intro').waitFor();
    assert.ok(await page.locator('.dialog').evaluate(el=>el.scrollWidth<=el.clientWidth+1),`Intro fits ${width}/${reducedMotion}`);
    // Four screens, each one keeps the dialog inside the viewport; the last one opens the setup assistant.
    for (let screen=0; screen<3; screen++) {
      await page.getByRole('button',{name:'Keep exploring',exact:true}).click();
      assert.ok(await page.locator('.dialog').evaluate(el=>el.scrollWidth<=el.clientWidth+1),`Intro screen ${screen+2} fits ${width}/${reducedMotion}`);
      if (screen===1 && width===1100) await page.locator('.welcome-frame .overlay-badge').waitFor();
    }
    await page.getByRole('button',{name:'Set up my stream',exact:true}).click();
    await page.locator('.onboarding').waitFor();
  }
  assert.deepEqual(errors,[]);
  console.log('OK overlay: applied settings, linked source heartbeat, remote test, stop, expiry, legacy isolation, no media command; intro skip and setup');
} finally { await browser?.close(); await server.close(); }
