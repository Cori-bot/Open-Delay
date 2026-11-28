import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { runInNewContext } from 'node:vm';

async function inspector() {
  const listeners=new Map();
  const nodes=new Map(['delay','dump','route','message','delay-field','dump-field'].map(id=>[id,{value:'',textContent:'',hidden:false,addEventListener(type,fn){listeners.set(id,fn);}}]));
  const window={};const sockets=[];
  const WebSocket=class { static OPEN=1; constructor(){this.readyState=1;this.sent=[];sockets.push(this);} addEventListener(){} send(v){this.sent.push(JSON.parse(v));} };
  const source=await readFile(new URL('../dev.opendelay.sdPlugin/ui/settings.js',import.meta.url),'utf8');
  runInNewContext(source,{window,document:{getElementById:id=>nodes.get(id)},WebSocket});
  return {window,nodes,sockets,listeners};
}

test('property inspector reports malformed registration without throwing or opening a socket', async () => {
  const {window,nodes,sockets}=await inspector();
  for (const input of ['null','{','{}','{"context":"key","payload":{"settings":null}}']) {
    assert.doesNotThrow(()=>window.connectElgatoStreamDeckSocket(49155,'uuid','registerPropertyInspector','{}',input));
    assert.match(nodes.get('message').textContent,/Invalid/);
  }
  assert.equal(sockets.length,0);
});

test('K6: Dump inspector shows a seconds field (default 5) and saves dump_seconds', async () => {
  const {window,nodes,sockets,listeners}=await inspector();
  window.connectElgatoStreamDeckSocket(49155,'uuid','registerPropertyInspector','{}',JSON.stringify({context:'k',action:'dev.opendelay.dump',payload:{settings:{}}}));
  assert.equal(nodes.get('dump-field').hidden,false);
  assert.equal(nodes.get('delay-field').hidden,true);
  assert.equal(nodes.get('dump').value,5);
  nodes.get('dump').value='8'; nodes.get('delay').value='15';
  listeners.get('dump')();
  assert.equal(sockets[0].sent.at(-1).payload.dump_seconds,8);
  nodes.get('dump').value='0'; listeners.get('dump')();
  assert.match(nodes.get('message').textContent,/1–600/);
});

test('D5: the inspector explains when Dump/Panic show N/A (capability reported by the engine)', async () => {
  const html=await readFile(new URL('../dev.opendelay.sdPlugin/ui/settings.html',import.meta.url),'utf8');
  assert.doesNotMatch(html,/until Open-Delay supports it/);
  assert.match(html,/Dump and Panic show N\/A only when the running Open-Delay engine does not report the dump or panic capability/);
});

test('AGY-m9: a hidden or disabled delay field never blocks saving the Dump length or the route', async () => {
  for (const action of ['dev.opendelay.dump','dev.opendelay.panic','dev.opendelay.golive','dev.opendelay.status']) {
    const {window,nodes,sockets,listeners}=await inspector();
    window.connectElgatoStreamDeckSocket(49155,'uuid','registerPropertyInspector','{}',JSON.stringify({context:'k',action,payload:{settings:{delay_seconds:'abc'}}}));
    nodes.get('route').value='youtube';
    listeners.get('route')();
    assert.equal(sockets[0].sent.at(-1)?.payload?.route_id,'youtube',`${action}: route saved`);
    if (action === 'dev.opendelay.dump') { nodes.get('dump').value='9'; listeners.get('dump')(); assert.equal(sockets[0].sent.at(-1).payload.dump_seconds,9); }
  }
});
