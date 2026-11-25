import test from 'node:test';
import assert from 'node:assert/strict';
import { localBase, normalizeSettings, commandFor, buttonState, OpenDelayClient, parseStreamDeckEvent, StatusCursor } from '../src/client.mjs';

const route = { id:'custom',is_connected:true,include_in_group:true,transport_state:'connected',effective_mode:'live',effective_delay_ms:0,buffer:{degraded:false} };
const status = { sequence:1,is_connected:true,effective_mode:'live',effective_delay_ms:0,transition_in_progress:false,routes:[route] };
test('settings enforce integer bounds and zero always means live', () => {
  for (const value of [-1,601,1.5,NaN,'',null,true,false,'0x10','1e2']) assert.throws(() => normalizeSettings({ delay_seconds:value }));
  for (const value of [null, [], 'bad']) assert.throws(() => normalizeSettings(value));
  assert.deepEqual(commandFor('dev.opendelay.setdelay',{ delay_seconds:0 },'a'),{ id:'a',action:'go_live' });
  assert.deepEqual(commandFor('dev.opendelay.setdelay',{ delay_seconds:30,route_id:'custom' },'b'),{id:'b',action:'prepare_delay',delay_ms:30000,route_ids:['custom']});
  assert.throws(() => normalizeSettings({ route_id:'../bad' }));
});
test('only loopback discovery origins are admitted', () => {
  assert.equal(localBase('http://127.0.0.1:54123'),'http://127.0.0.1:54123');
  for (const value of ['https://127.0.0.1:54123','http://example.com:54123','http://127.0.0.1:54123/path','http://user@127.0.0.1:54123','http://127.0.0.1:54123/?token=x']) assert.throws(() => localBase(value));
});

test('malformed Stream Deck events cannot terminate the plugin', () => {
  for (const raw of ['null','[]','"bad"','{}','{','{"event":"keyDown","context":"key","action":"not-ours"}']) {
    assert.equal(parseStreamDeckEvent(raw),null);
  }
  assert.deepEqual(parseStreamDeckEvent('{"event":"keyDown","context":"key","action":"dev.opendelay.golive"}'),
    {event:'keyDown',context:'key',action:'dev.opendelay.golive'});
});

test('obsolete session completion cannot replace a newer discovery epoch at the same address', async () => {
  let runtime={name:'Open-Delay',api_base:'http://127.0.0.1:54123',pid:1};
  const requests=[];
  const client=new OpenDelayClient({readFileImpl:async()=>JSON.stringify(runtime),fetchImpl:url=>new Promise(resolve=>requests.push({url,resolve}))});
  const firstBase=await client.discover();const old=client.session(firstBase);const oldRejected=assert.rejects(old,/Engine changed/);
  runtime={...runtime,api_base:'http://127.0.0.1:54124',pid:2};await client.discover();
  runtime={...runtime,api_base:firstBase,pid:3};await client.discover();
  const fresh=client.session(firstBase);const active=client.sessionPromise;
  requests[0].resolve({ok:true,json:async()=>({token:'obsolete-token'})});
  await oldRejected;
  assert.equal(client.sessionPromise,active);
  requests[1].resolve({ok:true,json:async()=>({token:'current-token'})});
  assert.equal(await fresh,'current-token');assert.equal(client.token,'current-token');
});
test('button titles reflect actual selected output state', () => {
  assert.equal(buttonState(null).title,'ERR');
  assert.equal(buttonState(status).title,'LIVE');
  assert.equal(buttonState({...status,routes:[{...route,effective_mode:'building_delay'}]}).title,'BUILD');
  assert.equal(buttonState({...status,routes:[{...route,transport_state:'recovering'}]}).title,'REC');
  assert.equal(buttonState({...status,routes:[{...route,buffer:{degraded:true}}]}).title,'DEG');
  assert.equal(buttonState({...status,routes:[{...route,effective_delay_ms:15000}]}).title,'15s');
  assert.equal(buttonState(status,{route_id:'missing'}).title,'OFF');
});

test('late polls cannot regress newer command status, while a new engine may reset its sequence', () => {
  const cursor=new StatusCursor();
  assert.equal(cursor.accept({...status,sequence:10},1),true);
  assert.equal(cursor.accept({...status,sequence:9},1),false);
  assert.equal(cursor.accept({...status,sequence:1},2),true);
  assert.equal(cursor.accept({...status,sequence:99},1),false);
});
test('dynamic discovery resets sessions, uses header tokens, does not retry commands', async () => {
  let base='http://127.0.0.1:54123'; const calls=[];
  const client=new OpenDelayClient({readFileImpl:async()=>JSON.stringify({name:'Open-Delay',api_base:base,pid:1}),fetchImpl:async(url,options)=>{
    calls.push({url,options});
    if(url.endsWith('/session')) return {ok:true,json:async()=>({token:'session-secret'})};
    return {ok:true,json:async()=>status};
  }});
  await client.status(); base='http://127.0.0.1:54124'; await client.status();
  assert.equal(calls.filter(call=>call.url.endsWith('/session')).length,2);
  assert(calls.every(call=>!call.url.includes('secret')));
  assert.equal(calls[1].options.headers['X-OpenDelay-Token'],'session-secret');
  let attempts=0;client.fetchImpl=async()=>{attempts++;throw new Error('transport lost');};
  await assert.rejects(client.command({id:'one',action:'toggle_delay',delay_ms:15000}));assert.equal(attempts,1);
});

test('C-5: building shows fill %, transitioning shows WAIT, other titles kept', () => {
  const building={...route,effective_mode:'building_delay',buffer:{degraded:false,fill_ms:4500,target_ms:15000}};
  assert.equal(buttonState({...status,routes:[building]}).title,'30%');
  assert.equal(buttonState({...status,routes:[{...building,buffer:{degraded:false,fill_ms:20000,target_ms:15000}}]}).title,'99%');
  assert.equal(buttonState({...status,routes:[{...building,buffer:{degraded:false}}]}).title,'BUILD');
  assert.equal(buttonState({...status,routes:[{...route,effective_mode:'transitioning'}]}).title,'WAIT');
  assert.equal(buttonState({...status,routes:[{...route,effective_mode:'preparing'}]}).title,'WAIT');
});
test('K6: dump command and settings', () => {
  assert.deepEqual(commandFor('dev.opendelay.dump',{},'d'),{id:'d',action:'dump',seconds:5});
  assert.deepEqual(commandFor('dev.opendelay.dump',{dump_seconds:'12',route_id:'custom'},'d'),{id:'d',action:'dump',seconds:12,route_ids:['custom']});
  for (const value of [0,-1,601,1.5,'',null,'1e2']) assert.throws(() => normalizeSettings({ dump_seconds:value }));
  assert.equal(parseStreamDeckEvent('{"event":"keyDown","context":"k","action":"dev.opendelay.dump"}').action,'dev.opendelay.dump');
});
function sseClient(chunks, { contentType='text/event-stream', ok=true, code=200 }={}) {
  const calls=[];
  const client=new OpenDelayClient({readFileImpl:async()=>JSON.stringify({name:'Open-Delay',api_base:'http://127.0.0.1:54123',pid:1}),fetchImpl:async(url,options)=>{
    calls.push({url,options});
    if(url.endsWith('/session')) return {ok:true,json:async()=>({token:'session-secret'})};
    const body=new ReadableStream({start(c){for(const chunk of chunks)c.enqueue(new TextEncoder().encode(chunk));c.close();}});
    return new Response(body,{status:code,headers:{'content-type':contentType}});
  }});
  return {client,calls};
}
test('C-5: events() authenticates and parses SSE status events across chunks', async () => {
  const json=JSON.stringify({...status,sequence:7});
  const {client,calls}=sseClient([': keepalive\n\n','event: status\ndata: '+json.slice(0,20),json.slice(20)+'\n\n','event: other\ndata: {}\n\n']);
  const received=[];
  for await (const value of client.events({signal:new AbortController().signal})) received.push(value.sequence);
  assert.deepEqual(received,[7]);
  const sse=calls.find(call=>call.url.endsWith('/api/v1/events'));
  assert.equal(sse.options.headers['X-OpenDelay-Token'],'session-secret');
  assert(!sse.url.includes('secret'));
});
test('C-5: events() rejects unavailable streams and invalid payloads', async () => {
  const drain=async client=>{for await (const _ of client.events({signal:new AbortController().signal}));};
  await assert.rejects(drain(sseClient([],{ok:false,code:404}).client),/404/);
  await assert.rejects(drain(sseClient(['{}'],{contentType:'application/json'}).client),/Event stream unavailable/);
  await assert.rejects(drain(sseClient(['event: status\ndata: {"bad":1}\n\n']).client),/Invalid local status/);
});
test('K6: capabilities() reads the diagnostics capability map', async () => {
  const client=new OpenDelayClient({readFileImpl:async()=>JSON.stringify({name:'Open-Delay',api_base:'http://127.0.0.1:54123',pid:1}),fetchImpl:async url=>{
    if(url.endsWith('/session')) return {ok:true,json:async()=>({token:'session-secret'})};
    assert(url.endsWith('/api/v1/diagnostics'));
    return {ok:true,status:200,json:async()=>({capabilities:{h264_aac:true,dump:true}})};
  }});
  assert.equal((await client.capabilities()).dump,true);
});
