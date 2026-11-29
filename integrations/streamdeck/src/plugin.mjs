import { OpenDelayClient } from './client.mjs';
import { createPlugin } from './controller.mjs';

const args = new Map();
for (let index = 2; index + 1 < process.argv.length; index += 2) args.set(process.argv[index], process.argv[index + 1]);
const port = Number(args.get('-port'));
const uuid = args.get('-pluginUUID');
const registerEvent = args.get('-registerEvent');
if (!Number.isInteger(port) || port < 1 || port > 65535 || !uuid || uuid.length > 256 || registerEvent !== 'registerPlugin') throw new Error('Stream Deck registration arguments are invalid');

let language = 'en';
try { language = JSON.parse(args.get('-info') ?? '{}')?.application?.language ?? 'en'; } catch { /* keep English */ }

const socket = new WebSocket(`ws://127.0.0.1:${port}`);
const plugin = createPlugin({
  client: new OpenDelayClient(),
  language,
  send: value => { if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify(value)); },
});
socket.addEventListener('open', () => socket.send(JSON.stringify({ event: registerEvent, uuid })));
socket.addEventListener('message', event => plugin.handleMessage(event.data));
socket.addEventListener('close', event => plugin.socketLost('closed', { code: event.code, reason: event.reason }));
socket.addEventListener('error', event => plugin.socketLost('failed', event?.error?.cause ?? event?.error ?? (event?.message || 'unknown error')));
plugin.run().catch(error => { console.error('Open-Delay: status loop crashed:', error); process.exit(1); });
