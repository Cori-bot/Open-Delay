import { chromium } from 'playwright';
import { launchHeadless } from './headless.mjs';
import { createServer } from 'vite';
import assert from 'node:assert/strict';

const server = await createServer({ server: { host: '127.0.0.1', port: 0, strictPort: false }, logLevel: 'error' });
let browser;
try {
  console.log('Starting isolated Vite server');
  await server.listen();
  console.log('Launching Chromium');
  const address = server.httpServer.address();
  browser = await launchHeadless(chromium, { executablePath: process.env.CHROMIUM_PATH || 'C:/Program Files/Google/Chrome/Application/chrome.exe', headless: true, timeout: 15000 });
  console.log('Chromium launched');
  for (const width of [320, 640, 1100]) {
    const page = await browser.newPage({ viewport: { width, height: 700 } });
    page.setDefaultTimeout(8000);
    console.log(`Opening fixture (${width}px)`);
    await page.goto(`http://127.0.0.1:${address.port}/tests/select.html`);
    const trigger = page.getByRole('combobox', { name: 'Choix' });
    await trigger.focus();
    await page.keyboard.press('Enter');
    const popup = page.locator('.select-popup');
    await popup.waitFor();
    const bounds = await popup.boundingBox();
    assert.ok(bounds && bounds.x >= 0 && bounds.x + bounds.width <= width + 1, 'Select popup stays within the viewport');
    assert.ok(await popup.evaluate(el => el.scrollWidth <= el.clientWidth + 1), 'Select popup has no clipped horizontal content');
    // An open list never locks the page: the body keeps its overflow and the wheel still scrolls the page.
    await page.evaluate(() => { const spacer = document.createElement('div'); spacer.style.height = '3000px'; document.body.append(spacer); });
    assert.notEqual(await page.evaluate(() => getComputedStyle(document.body).overflow), 'hidden', 'an open select does not lock the body');
    await page.mouse.move(Math.min(width - 5, 300), 650); await page.mouse.wheel(0, 400);
    await page.waitForFunction(() => window.scrollY > 0, null, { timeout: 2000 });
    await page.evaluate(() => window.scrollTo(0, 0));
    if (!(await popup.isVisible())) { await trigger.focus(); await page.keyboard.press('Enter'); await popup.waitFor(); }
    await page.getByRole('option', { name: 'Deuxième choix' }).click();
    assert.equal(await page.locator('output').innerText(), 'two');
    assert.equal(await page.getByRole('combobox', { name: 'Indisponible' }).isDisabled(), true);
    // The list animates out: wait until it is gone, then drive the keyboard on settled highlights.
    await page.locator('.select-popup').waitFor({ state: 'hidden' });
    await trigger.focus();
    await page.keyboard.press('Enter');
    await page.locator('.select-item[data-highlighted]', { hasText: 'Deuxième choix' }).waitFor();
    await page.keyboard.press('ArrowDown');
    await page.locator('.select-item[data-highlighted]', { hasText: 'Troisième choix' }).waitFor();
    await page.keyboard.press('Enter');
    assert.equal(await page.locator('output').innerText(), 'three');
    await page.getByRole('button', { name: 'Ouvrir dialogue' }).click();
    await page.getByRole('combobox', { name: 'Dans le dialogue' }).click();
    await page.getByRole('option', { name: 'Premier choix' }).click();
    assert.equal(await page.locator('output').innerText(), 'one');
    await page.keyboard.press('Escape');
    // The dialog plays a short exit before it is removed.
    await page.getByRole('dialog').waitFor({ state: 'detached', timeout: 2000 });
    await page.close();
    console.log(`Select mouse, keyboard, disabled and dialog: OK (${width}px)`);
  }
} finally {
  await browser?.close();
  await server.close();
}
