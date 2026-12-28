// Fast host contract tests. No network, database or saved credentials.
import test from 'node:test';
import assert from 'node:assert/strict';
import {randomUUID} from 'node:crypto';
import {deskHost} from '../host/shnir.mjs';

const origin = 'https://lode.example.test', id = 'a'.repeat(32);
const site = {issuer:'https://psina.example.test',clientId:'source',installation:'a',
  project:'tide',local_project:'game'};
const locator = {installation_id:'a',project_id:'tide',local_project:'game',
  depot_id:17,branch:'main',revision:2,path:'private.txt',object_id:'a'.repeat(64)};
const {project_id, local_project:depot, ...rest} = locator;
const pin = {depot,...rest};
const reply = {...pin,size:1,prefix_base64:'QQ=='};

async function fixture({target=locator,read=()=>reply,confirm=()=>true}={}) {
  const token = randomUUID();
  let accepted = false, calls = 0;
  const adapter = {async signIn(){return {token};}, async whoami(value){assert(value===token);},
    async logout(){}, async backchannel(){}};
  const peer = {async accept(key,p) {
    assert(!accepted && key===id && p.kind==='human' && p.sub==='me' && !('token' in p));
    accepted = true;
    return {locator:target,confirm};
  }};
  const work = {async read(value,key,selection) {
    assert(value===token && key==='rev2');
    assert.deepEqual(selection,pin);
    return read(++calls);
  }};
  const host = deskHost({origin,site,adapter,peer,work,revisions:new Map([['rev2',pin]])});
  const claims = {iss:site.issuer,sub:'me',azp:site.clientId,sid:randomUUID(),exp:Math.floor(Date.now()/1000)+60};
  await host.gatewayAdapter.signIn(site,{claims});
  async function send(method='POST',tail=id,extra={}) {
    const headers = {host:'lode.example.test',...method==='POST'?{authorization:'Bearer '+token}:{},...extra};
    const res = {status:200,headers:{},setHeader(k,v){this.headers[k]=v;},
      writeHead(status){this.status=status;return this;},end(body){this.body=body;this.writableEnded=true;}};
    await host.handle({method,url:'/linked/'+tail,headers},res);
    assert.equal(res.headers['Cache-Control'],'no-store');
    assert(!res.body.includes(token));
    if (res.status!==200) assert.equal(res.body,'denied');
    return res;
  }
  return {send,calls:()=>calls,logout:()=>host.gatewayAdapter.logout(token,1),
    revoke:()=>host.gatewayAdapter.backchannel(claims),
    badLogin:()=>host.gatewayAdapter.signIn(site,{claims:{...claims,azp:'other'}})};
}

test('GET has only a launch ID. One accepted POST checks twice. Replay is empty.',async()=>{
  const f = await fixture();
  const page = await f.send('GET');
  assert(page.body.includes('href="lode://shnir/'+id+'"'));
  assert(!page.body.includes(locator.path));
  assert.equal(f.calls(),0);
  const result = await f.send();
  assert.deepEqual(JSON.parse(result.body),{v:1,id,...locator,size:1,prefix_base64:'QQ=='});
  assert.equal(f.calls(),2);
  assert.equal((await f.send()).status,403);
});

test('reject browser credentials, mixed clients and unexpected request inputs',async()=>{
  const f = await fixture();
  await assert.rejects(f.badLogin);
  for (const extra of [{authorization:'Bearer other'},{cookie:'other'},{origin},{host:'bad.test'},
    {'content-length':'1'},{'transfer-encoding':'chunked'}]) {
    assert.equal((await f.send('POST',id,extra)).status,403);
  }
  for (const tail of ['x',id+'?path=x',id+'/../x',id.toUpperCase()]) {
    assert.equal((await f.send('GET',tail)).status,403);
  }
  await f.logout();
  assert.equal((await f.send()).status,403);
  assert.equal(f.calls(),0);
});

test('exact installation, project, revision, file and registration before reading',async()=>{
  for (const patch of [{installation_id:'b'},{project_id:'other'},{local_project:'other'},
    {depot_id:18},{branch:'release'},{path:'other.txt'},{revision:3},{object_id:'b'.repeat(64)},
    {revision:0},{extra:true},{path:'../private.txt'}]) {
    const f = await fixture({target:{...locator,...patch}});
    assert.equal((await f.send()).status,403);
    assert.equal(f.calls(),0);
  }
});

test('deny missing T249 evidence, different content, invalid or oversized bytes and stale grants',async()=>{
  for (const patch of [{depot_id:undefined},{installation_id:'b'},{path:'elsewhere'},
    {object_id:'b'.repeat(64)},{size:2},{prefix_base64:'Q?=='},{prefix_base64:'Qg=='},
    {size:65537,prefix_base64:Buffer.alloc(65537).toString('base64')}]) {
    const f = await fixture({read:n=>n===1?reply:{...reply,...patch}});
    assert.equal((await f.send()).status,403);
  }
  let checks = 0;
  const closed = await fixture({confirm:()=>++checks<3});
  assert.equal((await closed.send()).status,403);
  const revoked = await fixture({read:async()=>{await revoked.revoke();return reply;}});
  assert.equal((await revoked.send()).status,403);
});
