// Manual T250 acceptance, only on isolated test data. See docs/shnir.md.
// The issuer, registration, Lode stores, HTTPS, Shnir gateway, mTLS peer,
// application service and headless Slint window are real. The Shnir card,
// publisher import and Shnir-side identity/authorization callbacks are fixtures.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {randomUUID, X509Certificate} from 'node:crypto';
import {once} from 'node:events';
import {existsSync, readFileSync, unlinkSync, writeFileSync} from 'node:fs';
import {createServer, get} from 'node:https';
import {createRequire} from 'node:module';
import {join, resolve} from 'node:path';
import {DatabaseSync} from 'node:sqlite';
import {pathToFileURL} from 'node:url';
import {deskHost} from '../host/shnir.mjs';

const [psina, shnir, binDir, windowTest] = process.argv.slice(2).map(p => resolve(p));
assert(psina && shnir && binDir && windowTest);
const load = (root, path) => import(pathToFileURL(join(root, path)));
for (const name of Object.keys(process.env)) if (/^(LODE_|PSINA_)/i.test(name)) delete process.env[name];
process.env.LODE_BIN = binDir;
process.env.CARGO_TARGET_DIR = join(psina, 'target');
const {withProduct} = await load(psina,'scripts/product-lab.mjs');
const {lodeServer, spare, bin} = await load(psina,'scripts/lode-server.mjs');
const {seed, target} = await load(psina,'scripts/lode-depot.mjs');
const {scope} = await load(psina,'adapters/lode/work.mjs');
const {gateway:loginGateway} = await load(psina,'adapters/lode/login.mjs');
const {profile:loginProfile} = await load(psina,'scripts/lode-cli.mjs');
const {peer} = await load(shnir,'suite/peer.mjs');
const {gateway} = await load(shnir,'suite/gateway.mjs');
const {digest} = await load(shnir,'suite/profile.mjs');
const {Client} = createRequire(join(psina,'package.json'))('pg');
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([k]) => /^(path|home|userprofile|systemroot|windir|comspec|temp|tmp|tmpdir|pathext)$/i.test(k)));
let stage;
function mark(s) { stage = s; console.log(s); }

async function run(exe,args,cwd,extra={},input='') {
  const child = spawn(exe,args,{cwd,env:{...env,...extra},stdio:'pipe',timeout:45000,windowsHide:true});
  child.stdin.on('error',()=>{});
  child.stdin.end(input);
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data',s=>stdout+=s);
  child.stderr.setEncoding('utf8').on('data',s=>stderr+=s);
  const [exit] = await once(child,'close');
  if (exit !== 0) {
    const line = (stdout+stderr).match(/shnir_host\.rs:\d+:\d+/)?.[0] ?? 'child';
    throw Object.assign(Error('child failed'),{line});
  }
  return stdout;
}

async function prepare(s,db) {
  await seed(s);
  const cwd = join(s.dir,'seed'), file = join(s.dir,'author-key');
  const cli = (where,...args) => run(bin('lode'),['--json',...args],where,
    {LODE_SERVER:s.upstream, LODE_TOKEN_FILE:file, LODE_CONFIG_DIR:join(s.dir,'admin-config')});
  writeFileSync(file,s.original,{flag:'wx',mode:0o600});
  try {
    writeFileSync(join(cwd,target.path),'Changed in r3\n');
    await cli(cwd,'commit','-A','-m','advance HEAD');
  } finally { unlinkSync(file); }
  assert.equal((await s.api('/depots/game/revisions/3',{token:s.admin})).status,200);
  const sql = "SELECT id FROM depot WHERE name='game' AND deleted_at IS NULL";
  if (s.name === 'a') {
    const local = new DatabaseSync(join(s.dir,'meta.db'),{readOnly:true});
    try { return Number(local.prepare(sql).get().id); } finally { local.close(); }
  }
  const url = new URL(readFileSync(join(s.dir,'test-postgres-url'),'utf8').trim());
  assert(url.hostname === '127.0.0.1' && Number(url.port) === db.port && url.pathname === '/lode_lab');
  const pg = new Client({connectionString:url.href});
  await pg.connect();
  try { return Number((await pg.query(sql)).rows[0].id); } finally { await pg.end(); }
}

// Minimal trusted import for gateway's read-only SQL. No production Shnir
// data directory, shell, publisher or personal account is used.
async function card(s,site,pin,origin,pem) {
  const {issuer,project,installation,clientId} = site;
  const {depot,depot_id,branch,revision,path,object_id} = pin;
  const suite = {schema_version:1,project,
    shnir:{instance:'crash',origin:'https://shnir.example.test',project_id:project},
    smelter:{instance:'build',origin:'https://smelter.example.test',project},
    lode:{instance:'source',origin,depot,branch}};
  const entry = (product,installation_id,client_id,product_version,capabilities) => ({
    product, installation_id, client_id, product_version, capabilities,
    instance:suite[product].instance, origin:suite[product].origin,
    contract_version:1, capability_version:1,
    adapter_version:product==='lode'?'1.0+psina.740450a4':'1.0',
    projects:[{project_id:project,local_project:product==='lode'?depot:project,
      ...product==='lode'?{depot,depot_id}:{}}],
  });
  const profile = {schema_version:1,issuer,installations:[
    entry('shnir','crash-a','crash','1.0.0-rc.2',['detail.read']),
    entry('smelter','build-a','build','1.4.1',['runs.read']),
    entry('lode',installation,clientId,'0.5.4',['revision.read'])]};
  const issue = digest(randomUUID()).slice(0,32), report_sha256 = digest(randomUUID());
  const ci = {provider:'smelter',instance:'build',project,run_id:randomUUID(),attempt_id:randomUUID()};
  const build_id = digest(JSON.stringify([ci.instance,project,ci.run_id,ci.attempt_id,'game.jsonl',0]));
  const manifest = {schema_version:1,ci,build_id,report_sha256,
    package:{name:'game.bin',size:1,sha256:digest('a')},
    sources:[{kind:'lode',instance:new URL(origin).hostname,port:Number(new URL(origin).port),depot,branch,revision}]};
  const sql = new DatabaseSync(join(s.dir,'shnir.db'));
  try {
    sql.exec('CREATE TABLE events(project,id,issue,trust,payload); CREATE TABLE projects(id,archived);'+
      'CREATE TABLE issues(project,id,revision); CREATE TABLE builds(project,id,manifest);');
    sql.prepare('INSERT INTO projects VALUES (?,0)').run(project);
    sql.prepare('INSERT INTO issues VALUES (?,?,1)').run(project,issue);
    sql.prepare('INSERT INTO builds VALUES (?,?,?)').run(project,build_id,JSON.stringify(manifest));
    sql.prepare("INSERT INTO events VALUES (?,?,?,'trusted',?)").run(project,'sm-'+build_id,issue,
      JSON.stringify({build_id,tags:{report_sha256}}));
  } finally {sql.close();}
  const save = (key,row) => {
    const file = join(s.dir,key+'.json'), bytes = JSON.stringify(row);
    writeFileSync(file,bytes,{flag:'wx'});
    return {[key]:file,[key+'_sha256']:digest(bytes)};
  };
  const nav = 'https://127.0.0.2:'+await spare();
  const client = {origin:nav,ca:pem('ca'),cert:pem('f-cert'),key:pem('f-key'),name:'lode'};
  const tls = name => join(s.dir,'..','tls',name+'.pem');
  const route = gateway({data:s.dir,...save('suite',suite),...save('profile',profile),
    navigation:{version:1,origin:nav,bind:'127.0.0.2',ca:tls('adapter-ca'),cert:tls('cert'),key:tls('key'),
      peers:{lode:digest(new X509Certificate(client.cert).raw)},...save('catalog',{
        version:1,binding:{issuer,project_id:project,shnir:'crash-a',smelter:'build-a',lode:installation},
        builds:[{build_id,issue_revision:1,pipeline_id:randomUUID(),channel:null,
          source:{depot_id,revision,path,object_id}}]})}},suite,profile);
  const close = await route.start();
  let active = true;
  return {close,peer:peer(client),setActive:value=>{active=value;},launch:(sub=site.subject) => route.launch('lode',issue,
    {kind:'human',iss:issuer,sub,sid:randomUUID(),until:Date.now()+240000,
      installation:'crash-a',clientId:'crash',project,local:project},
    async()=>({issue_id:issue,revision:1,project_id:project,local_project:project,installation_id:'crash-a'}),()=>active)};
}

async function button(url,ca) {
  const response = await new Promise((ok,fail)=>get(url,{ca,agent:false,signal:AbortSignal.timeout(5000)},ok).on('error',fail));
  assert.equal(response.statusCode,200);
  assert.equal(response.headers['cache-control'],'no-store');
  let body = '';
  for await (const chunk of response) body += chunk;
  const link = 'lode://shnir/'+new URL(url).pathname.split('/').pop();
  assert(body.includes('href="'+link+'"') && !body.includes(target.path));
  return link;
}

async function exercise({lab,db,connect},name) {
  mark(name+' prepare disposable depot');
  const s = await lodeServer(db,name), cleanup = [s.close];
  try {
    const depot_id = await prepare(s,db);
    const {installation,adapter,local_id,prove} = s;
    const grant = {object_type:'revision',object_id:'rev2',operation:'revision.read'};
    const site = await connect({name,installation,local_id,local_project:'game',prove,adapter,
      targets:[grant],redirectUri:'https://127.0.0.1:'+await spare()+'/callback'});
    site.loginTarget = site.targets[0];
    await adapter.link(local_id,site.subject);
    await site.setMode('pilot');
    await site.grant();
    const scopeFor = mapped => scope({adapter,installation,project:site.project,send:site.send,
      objects:new Map([['rev2',mapped]]),executors:new Map()});
    const selection = {...target,installation_id:installation,depot_id};
    const login = await adapter.signIn(site,await site.login());
    const {object_id} = await scopeFor(selection).read(login.token,'rev2',selection);
    const pin = {...selection,object_id}, reader = scopeFor(pin);
    const pem = name => readFileSync(join(db.root,'tls',name+'.pem'));
    const port = await spare(), origin = 'https://127.0.0.3:'+port;
    mark(name+' prepare Shnir gateway');
    const flow = await card(s,site,pin,origin,pem);
    cleanup.push(flow.close);
    let interrupt, substitute = false;
    const work = {async read(...args) {
      const row = await reader.read(...args);
      if (interrupt) {
        const change = interrupt;
        interrupt = null;
        await change();
      }
      return substitute ? {...row,depot_id:row.depot_id+1} : row;
    }};
    const host = deskHost({origin,site,adapter,work,peer:flow.peer,revisions:new Map([['rev2',pin]])});
    const server = createServer({cert:pem('cert'),key:pem('key')},host.handle);
    server.listen(port,'127.0.0.3');
    await once(server,'listening');
    cleanup.push(async()=>{ const end=once(server,'close'); server.close(); server.closeAllConnections(); await end; });
    // Both clients use the same Lode credential store and SSO operation.
    // Use PSina's loopback PKCE harness instead of a real browser profile.
    const auth = await loginGateway({adapter:host.gatewayAdapter,site,tls:{key:pem('key'),cert:pem('cert')}});
    cleanup.push(()=>auth.close());
    const signIn = () => loginProfile({site,origin:auth.origin,userName:s.userName},db).login();
    mark(name+' product login via PSina gateway and PKCE');
    let session = await signIn();
    const profile = {v:1,origin,installation_id:installation,project_id:site.project,
      local_project:pin.depot,depot_id,branch:pin.branch,ca_pem:pem('ca').toString()};
    async function check(allowed,sub) {
      const link = await button(await flow.launch(sub),pem('ca'));
      const out = await run(windowTest,['--ignored','--nocapture'],s.dir,{},
        JSON.stringify({profile,link,allowed,object:object_id,token:session.token}));
      assert(out.includes('1 passed') && !out.includes(session.token));
    }
    mark(name+' headless Desk r2 at HEAD r3 and single-use replay');
    await check(true);
    mark(name+' other person and substituted evidence');
    await check(false,'another-person');
    substitute = true;
    await check(false);
    substitute = false;
    mark(name+' Shnir logout during read');
    interrupt = ()=>flow.setActive(false);
    await check(false);
    assert.equal(interrupt,null);
    flow.setActive(true);
    mark(name+' Lode ACL denial');
    const acl = await s.api('/admin/acl',{token:s.admin,body:{depot:pin.depot,branch:pin.branch,
      subject:{kind:'user',name:s.userName},path:pin.path,effect:'deny',level:'read'}});
    assert([200,201].includes(acl.status));
    await check(false);
    assert([200,204].includes((await s.api('/admin/acl/'+acl.data.id,{method:'DELETE',token:s.admin})).status));
    await check(true);
    mark(name+' revoke before first read returns');
    interrupt = ()=>site.revoke(site.targets[0],{offline:true});
    await check(false);
    assert.equal(interrupt,null);
    await site.sync();
    await site.grant();
    await check(false);
    session = await signIn();
    await check(true);
    mark(name+' issuer offline');
    await lab.shutdown();
    await check(false);
  } finally {
    for (const close of cleanup.reverse()) await close();
  }
}

try {
  for (const name of ['a','b']) {
    let dir;
    await withProduct(async context=>{dir=context.db.root; await exercise(context,name);});
    assert(!existsSync(dir));
    mark(name+' temporary lab removed');
  }
} catch (error) {
  // Never print server errors, child output, database URLs, paths or credentials.
  const at = String(error.stack).match(/(?:shnir-linked|gateway|profile|shnir)\.mjs:\d+:\d+/g);
  console.error('Failure after',stage,'at',at?.join(' '),error.line ?? '');
  process.exitCode = 1;
}
