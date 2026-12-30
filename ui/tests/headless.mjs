// Blood Browser dans WSL (démarré puis arrêté avec le script), sinon Chrome : CI, WSL absent, HEADLESS_BROWSER=chrome.
import { spawn } from 'node:child_process';

function startBlood() {
  return new Promise((resolve, reject) => {
    const child = spawn('wsl.exe', ['-d', 'Ubuntu-24.04', '-u', 'root', '--exec', '/usr/local/bin/blood-browser', 'serve', '--cdp', '--port', '0'], { windowsHide: true });
    const timer = setTimeout(() => { child.kill(); reject(new Error('démarrage trop long')); }, 20_000);
    let output = '';
    const read = chunk => {
      output += chunk;
      const port = /127\.0\.0\.1:(\d+)/.exec(output)?.[1];
      if (port) { clearTimeout(timer); resolve({ child, url: `http://127.0.0.1:${port}` }); }
    };
    child.stdout.on('data', read);
    child.stderr.on('data', read);
    child.on('error', error => { clearTimeout(timer); reject(error); });
    child.on('exit', () => { clearTimeout(timer); reject(new Error(output.trim() || 'arrêt immédiat')); });
  });
}

export async function launchHeadless(chromium, options) {
  if (chromium.name() !== 'chromium' || process.platform !== 'win32' || process.env.CI || process.env.HEADLESS_BROWSER === 'chrome') return chromium.launch(options);
  let blood;
  try {
    blood = await startBlood();
    const browser = await chromium.connectOverCDP(blood.url);
    browser.on('disconnected', () => blood.child.kill());
    return browser;
  } catch (error) {
    blood?.child.kill();
    console.warn(`Blood Browser indisponible (${error.message}), repli sur Chrome.`);
    return chromium.launch(options);
  }
}
