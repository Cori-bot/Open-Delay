import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

const read = async name => JSON.parse(await readFile(new URL(`../dev.opendelay.sdPlugin/${name}`, import.meta.url), 'utf8'));

// Stream Deck shows fr.json (root of the .sdPlugin) instead of the manifest strings when its own language is French.
test('every action has a French name and tooltip, matching the app', async () => {
  const manifest = await read('manifest.json');
  const fr = await read('fr.json');
  assert.equal(typeof fr.Name, 'string');
  assert.equal(typeof fr.Description, 'string');
  assert.deepEqual(fr.Localization, {});
  const names = manifest.Actions.map(action => {
    const entry = fr[action.UUID];
    assert.ok(entry, `${action.UUID} is translated`);
    assert.deepEqual(Object.keys(entry).sort(), ['Name', 'Tooltip'], `${action.UUID}: only manifest strings`);
    assert.ok(entry.Tooltip.length > 0);
    return entry.Name;
  });
  // Same names as step 03 of the app's Stream Deck page (ui/src/App.tsx).
  assert.deepEqual(names, ['Régler le délai', 'Revenir au direct', 'Activer/couper le délai', 'État', 'Couper', 'Panique']);
  const known = new Set([...manifest.Actions.map(action => action.UUID), 'Name', 'Description', 'Localization']);
  for (const key of Object.keys(fr)) assert.ok(known.has(key), `${key}: unknown key`);
});
