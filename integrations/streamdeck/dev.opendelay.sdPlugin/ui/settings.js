let socket, context, settings = {};
const delay = document.getElementById('delay');
const dump = document.getElementById('dump');
const route = document.getElementById('route');
const message = document.getElementById('message');
const delayField = document.getElementById('delay-field');
const dumpField = document.getElementById('dump-field');
let isDump = false;
window.connectElgatoStreamDeckSocket = (port, uuid, registerEvent, _info, actionInfo) => {
  const portNumber = Number(port);
  let info;
  try { info = JSON.parse(actionInfo); } catch { message.textContent = 'Invalid Stream Deck action information.'; return; }
  if (!Number.isInteger(portNumber) || portNumber < 1 || portNumber > 65535
      || typeof uuid !== 'string' || !uuid || uuid.length > 256 || registerEvent !== 'registerPropertyInspector'
      || !info || typeof info !== 'object' || Array.isArray(info) || typeof info.context !== 'string' || !info.context
      || !info.payload || typeof info.payload !== 'object' || Array.isArray(info.payload)) {
    message.textContent = 'Invalid Stream Deck registration.'; return;
  }
  context = info.context;
  const actionSettings = info.payload.settings;
  if (actionSettings !== undefined && (!actionSettings || typeof actionSettings !== 'object' || Array.isArray(actionSettings))) {
    message.textContent = 'Invalid Stream Deck settings.'; return;
  }
  settings = actionSettings ?? {};
  delay.value = settings.delay_seconds ?? 15; dump.value = settings.dump_seconds ?? 5; route.value = settings.route_id ?? '';
  isDump = info.action === 'dev.opendelay.dump';
  // Panic has no length setting: only the output selection applies.
  delayField.hidden = isDump || info.action === 'dev.opendelay.panic'; dumpField.hidden = !isDump;
  if (info.action === 'dev.opendelay.golive' || info.action === 'dev.opendelay.status') delay.disabled = true;
  socket = new WebSocket(`ws://127.0.0.1:${portNumber}`);
  socket.addEventListener('open', () => socket.send(JSON.stringify({ event: registerEvent, uuid })));
  socket.addEventListener('close', () => { message.textContent = 'Stream Deck connection closed.'; });
  socket.addEventListener('error', () => { message.textContent = 'Stream Deck connection failed.'; });
};
function save() {
  const seconds = Number(delay.value); const skip = Number(dump.value); const routeId = route.value.trim();
  // AGY-m9: a hidden or disabled delay field is not this action's setting: it never blocks a save.
  const usesDelay = !delayField.hidden && !delay.disabled;
  if (routeId && !/^[a-zA-Z0-9_-]{1,64}$/.test(routeId)) { message.textContent = 'Use a valid route ID.'; return; }
  if (usesDelay && (!/^\d+$/.test(String(delay.value)) || !Number.isInteger(seconds) || seconds < 0 || seconds > 600)) { message.textContent = 'Use an integer delay 0–600 and a valid route ID.'; return; }
  if (isDump && (!/^\d+$/.test(String(dump.value)) || !Number.isInteger(skip) || skip < 1 || skip > 600)) { message.textContent = 'Use an integer dump of 1–600 seconds.'; return; }
  settings = { ...settings, route_id: routeId, ...(usesDelay ? { delay_seconds: seconds } : {}), ...(isDump ? { dump_seconds: skip } : {}) };
  if (socket?.readyState === WebSocket.OPEN) { socket.send(JSON.stringify({ event: 'setSettings', context, payload: settings })); message.textContent = 'Saved / Enregistré'; }
}
delay.addEventListener('change', save); dump.addEventListener('change', save); route.addEventListener('change', save);
