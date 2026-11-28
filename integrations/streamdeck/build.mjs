import { cp, mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
const root = path.dirname(fileURLToPath(import.meta.url));
const plugin = path.join(root, 'dev.opendelay.sdPlugin');
await mkdir(path.join(plugin, 'bin'), { recursive: true });
await cp(path.join(root, 'src'), path.join(plugin, 'bin'), { recursive: true });
await mkdir(path.join(plugin, 'imgs'), { recursive: true });
// The marketplace and category icons share the exact app mark.
const brand = path.resolve(root, '../../ui/public/brand');
await cp(path.join(brand, 'marketplace-144.png'), path.join(plugin, 'imgs', 'marketplace.png'));
await cp(path.join(brand, 'marketplace-288.png'), path.join(plugin, 'imgs', 'marketplace@2x.png'));
await cp(path.join(brand, 'open-delay-mark.svg'), path.join(plugin, 'imgs', 'navigation.svg'));
const { ACTIONS, keySvg, listSvg } = await import('./src/keys.mjs');
for (const action of ACTIONS) {
  const name = action.slice('dev.opendelay.'.length);
  await writeFile(path.join(plugin, 'imgs', `${name}.svg`), listSvg(action));
  await writeFile(path.join(plugin, 'imgs', `${name}-key.svg`), keySvg(action));
  await writeFile(path.join(plugin, 'imgs', `${name}-key-on.svg`), keySvg(action, { active: true }));
}
