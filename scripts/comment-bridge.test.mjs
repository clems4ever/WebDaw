// Local integration tests. No real Oyster runner, credentials or user projects.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, mkdirSync, rmSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';

async function listen(server) {
  server.listen(0, '127.0.0.1'); await once(server, 'listening');
  return `http://127.0.0.1:${server.address().port}`;
}
const post = (url, obj) => fetch(url, {method: 'POST', body: JSON.stringify(obj)});
const publicOrigin = 'https://studio.invalid';
const song = id => ({id, name: 'Same title'});
function payload(pid, branch = false) {
  const id = branch ? '1'.repeat(32) : 'ca2f-4'; // collide deliberately across songs
  const key = pid[0].repeat(32);
  const url = `${publicOrigin}/hooks/projects/${pid}/` + (branch ? `branches/${id}` : `comments/${id}/reaction`);
  return {event: branch ? 'mix_branch' : 'comment', author: 'human', text: 'Make it wider', project: song(pid), id,
    ...(branch ? {callback:{key,url}, count:2, tone:true} : {reaction:{key,url}})};
}

async function setup(t) {
  const data = mkdtempSync(join(tmpdir(), 'daw-bridge-'));
  const state = join(data, 'state.json');
  const projects = ['aaaa1','bbbb2','cccc3'].map(id => {
    const path = join(data, 'projects', id); mkdirSync(path, {recursive:true});
    writeFileSync(join(path, 'project.json'), JSON.stringify(song(id))); return path;
  });
  const requests = [], calls = [], runners = [], streams = new Map();
  let held, release;
  const barrier = new Promise(resolve => { release = resolve; });
  const api = createServer(async (req, res) => {
    const u = new URL(req.url, 'http://localhost'), runner = u.searchParams.get('runner');
    let body = ''; for await (const chunk of req) body+=chunk;
    const data = body && JSON.parse(body);
    function reply(item) {res.setHeader('content-type','application/json'); res.end(JSON.stringify(item));}
    if (u.pathname === '/open-session') {
      const id = 'runner-'+(runners.length+1);
      runners.push({id,harness:'pi',alive:true,sessionKey:data.sessionKey || id+'-key'});
      return reply({runner:runners.at(-1)});
    }
    if (u.pathname === '/runners') return reply({runners});
    if (u.pathname === '/events') {
      streams.set(runner,res);res.writeHead(200,{'content-type':'text/event-stream'});res.flushHeaders();return;
    }
    if (u.pathname === '/rpc') {
      if (data.type === 'prompt') {
        requests.push({runner, message:data.message});
        if (held) { held=false; await barrier; }
      }
      streams.get(runner).write('data: '+JSON.stringify({type:'response',success:true,id:data.id,command:data.type,data:{model:{id:'test',provider:'test'}}})+'\n\n');
      return reply({queued:true,runner});
    }
    if (u.pathname.startsWith('/hooks/')) {calls.push({path:u.pathname,data});return reply({});}
    res.writeHead(404);res.end();
  });
  const host = await listen(api);
  const probe = createServer(), base = await listen(probe); await new Promise(resolve=>probe.close(resolve));
  let child;
  const stop = async () => {if (child?.exitCode === null && !child.signalCode) {child.kill();await once(child,'exit');}};
  t.after(async()=>{release();await stop();api.closeAllConnections();api.close();rmSync(data,{recursive:true,force:true});});
  async function start() {
    await stop();
    child=spawn(process.execPath,[fileURLToPath(new URL('./comment-bridge.mjs',import.meta.url))],{env:{...process.env,
      OYSTER_URL:host,OYSTER_TOKEN:'test',BRIDGE_HARNESS:'pi',BRIDGE_QUIET:'1',BRIDGE_MODEL:'test',BRIDGE_PROVIDER:'test',
      BRIDGE_SERVERS:'',BRIDGE_PORT:new URL(base).port,BRIDGE_DATA:data,BRIDGE_STATE:state,BRIDGE_DAW_URL:host,
      DAW_PUBLIC_URL:publicOrigin,BRIDGE_PROJECTS:projects.slice(0,2).join(',')},stdio:['ignore','pipe','inherit']});
    await once(child.stdout,'data');
    return base+'/hook/'+JSON.parse(readFileSync(state)).secret;
  }
  const hook=await start();
  return {hook,start,calls,requests,projects,base,runners,hold:()=>{held=true;},release};
}
const done = req => req.message.match(/http:\/\/127\.0\.0\.1:\d+\/done\/[a-f0-9]+/)[0];

test('same name and comment ID: independent FIFO conversations, replies and restart', {timeout:10000}, async t=>{
  const s=await setup(t);s.hold();
  const first=post(s.hook,payload('aaaa1'));
  while (!s.requests.length) await sleep(10);
  const second=post(s.hook,{...payload('aaaa1'),text:'Add a bend'});
  assert.equal((await post(s.hook,payload('bbbb2'))).status,200);
  assert.equal(s.requests.length,2);s.release();
  assert.equal((await first).status,200);assert.equal((await second).status,200);
  const [a,b,a2]=s.requests;
  assert.notEqual(a.runner,b.runner);assert.equal(a.runner,a2.runner);
  assert.ok(a.message.includes(s.projects[0]) && !a.message.includes(s.projects[1]));
  assert.ok(!a.message.includes(payload('aaaa1').reaction.key));
  assert.equal((await post(done(a).replace('/done/', '/reply/'),{reply:'Which layer?'})).status,200);
  assert.equal((await post(done(b),{summary:'Edited B'})).status,200);
  s.runners.length=0;assert.equal(await s.start(),s.hook);
  assert.equal((await post(done(a),{summary:'Edited A'})).status,200);
  assert.equal((await post(done(a),{summary:'Again'})).status,404);
  assert.equal((await post(s.hook,payload('bbbb2'))).status,200);
  assert.equal(s.runners[0].sessionKey,b.runner+'-key');
  const reports=s.calls.filter(c=>c.data.reply);
  assert.deepEqual(reports.map(c=>[c.path.split('/')[3],c.data.reply,c.data.reaction]),[
    ['aaaa1','Which layer?','eyes'],['bbbb2','Edited B','cleared'],['aaaa1','Edited A','cleared']]);
  for(const c of s.calls)assert.equal(c.data.key,c.path.split('/')[3][0].repeat(32));
});

test('mix proposals have a separate conversation and single-use callback per project', {timeout:10000}, async t=>{
  const s=await setup(t);
  for(const c of [payload('aaaa1'),payload('aaaa1',true),payload('bbbb2',true)])assert.equal((await post(s.hook,c)).status,200);
  assert.equal(new Set(s.requests.map(x=>x.runner)).size,3);
  const [,a,b]=s.requests;
  assert.ok(a.message.includes('audio/branches/') && !a.message.includes(payload('aaaa1',true).callback.key));
  assert.equal((await post(done(a).replace('/done/','/reply/'),{})).status,400);
  const data={takes:[{name:'Wide',eq:[1,0,0]},{name:'Narrow',eq:[-1,0,0]}]};
  for(const req of [b,a])assert.equal((await post(done(req),data)).status,200);
  assert.equal((await post(done(a),data)).status,404);
  const jobs=s.calls.filter(c=>c.path.includes('/branches/'));
  assert.deepEqual(jobs.map(x=>x.path.split('/')[3]),['bbbb2','aaaa1']);
  assert.deepEqual(jobs[0].data.takes,data.takes);
});

test('unknown or mismatched projects and untrusted destinations never reach the agent', {timeout:10000}, async t=>{
  const s=await setup(t);
  const wrongOrigin=payload('aaaa1');wrongOrigin.reaction.url=wrongOrigin.reaction.url.replace(publicOrigin,'https://other.invalid');
  for(const c of [wrongOrigin, payload('cccc3'),payload('ddddd'),{...payload('aaaa1'),project:song('bbbb2')},
    {...payload('bbbb2',true),project:song('aaaa1')},{...payload('aaaa1'),project:{name:'Same title',folder:'aaaa1'},source:s.base}]) {
    assert.equal((await post(s.hook,c)).status,403);
  }
  assert.equal(s.requests.length,0);assert.equal(s.calls.length,0);
});
