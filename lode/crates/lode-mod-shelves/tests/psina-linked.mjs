// Manual T249 integration test. Only disposable loopback servers and test users.
// Run in lode/ after building lode and loded and preparing the PSina A10 lab.
// node crates/lode-mod-shelves/tests/psina-linked.mjs PSINA_DIR SHNIR_DIR SHARILLA_DIR
// The three arguments are trusted local source trees. No product installs these readers.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {once} from 'node:events';
import {existsSync, mkdirSync, readFileSync, unlinkSync, writeFileSync} from 'node:fs';
import {createRequire} from 'node:module';
import {join, resolve} from 'node:path';
import {DatabaseSync} from 'node:sqlite';
import {pathToFileURL} from 'node:url';

const [psina, shnir, sharilla] = process.argv.slice(2).map(p => resolve(p));
assert(psina && shnir && sharilla, 'Expected PSINA_DIR SHNIR_DIR SHARILLA_DIR');
const load = (root, path) => import(pathToFileURL(join(root, path)));
const safeEnv = Object.fromEntries(Object.entries(process.env)
  .filter(([k]) => /^(path|home|userprofile|systemroot|windir|comspec|temp|tmp|tmpdir|pathext)$/i.test(k)));
for (const name of Object.keys(process.env)) {
  if (/^(LODE_|PSINA_)/i.test(name)) delete process.env[name];
}
process.env.LODE_BIN = resolve(process.env.CARGO_TARGET_DIR || 'target', 'debug');
process.env.CARGO_TARGET_DIR = join(psina, 'target');
const {withProduct} = await load(psina, 'scripts/product-lab.mjs');
const {lodeServer, spare, bin} = await load(psina, 'scripts/lode-server.mjs');
const {seed, target} = await load(psina, 'scripts/lode-depot.mjs');
const {scope} = await load(psina, 'adapters/lode/work.mjs');
const {Client} = createRequire(join(psina, 'scripts/lab-pg.mjs'))('pg');
const {checkEvidenceAtTarget} = await load(shnir, 'suite/profile.mjs');
const {pinnedRevision} = await load(sharilla, 'sdk/js/related.mjs');
assert(existsSync(bin('lode')) && existsSync(bin('loded')), 'Build Lode first');
assert.deepEqual(target, {depot:'game', branch:'main', path:'Content/Environment/rock.txt', revision:2});
const hidden = {allowed:false};
let stage = 'starting';
const mark = text => { stage = text; console.log(text); };

// Keep the event loop free for the online identity callback while the CLI runs.
async function cli(s, token, args, expected = [0], cwd = s.dir, server = false) {
  const file = join(s.dir, 'credential-' + randomUUID());
  const env = {...safeEnv, LODE_CONFIG_DIR:join(s.dir, 'profile'),
    LODE_CACHE_DIR:join(s.dir, 'download-cache'), LODE_SERVER:s.upstream};
  if (token) {
    writeFileSync(file, token, {flag:'wx', mode:0o600});
    env.LODE_TOKEN_FILE = file;
  }
  try {
    const child = spawn(bin(server ? 'loded' : 'lode'), server ? args : ['--json', ...args],
      {env, cwd, windowsHide:true, timeout:30000, stdio:['ignore', 'pipe', 'pipe']});
    let stdout = '', stderr = '';
    child.stdout.setEncoding('utf8').on('data', chunk => stdout += chunk);
    child.stderr.setEncoding('utf8').on('data', chunk => stderr += chunk);
    const [exit] = await once(child, 'close');
    for (const secret of [token, s.admin, s.original, readFileSync(join(s.dir, 'adapter-secret'), 'utf8')]) {
      if (secret) assert(!(stdout + stderr).includes(secret));
    }
    assert(!(stdout + stderr).includes('postgres://'));
    assert(expected.includes(exit));
    return {value:JSON.parse(stdout), exit};
  } finally {
    if (token) unlinkSync(file);
  }
}

async function inspect(s, token, label, ok) {
  const {value:report, exit} = await cli(s, token, ['doctor'], [ok ? 0 : 1]);
  const check = k => report.checks.find(c => c.name === k)?.status;
  assert.equal(check('info'), 'ok');
  assert.equal(check('versions'), 'ok');
  assert.equal(check('identity'), ok ? 'ok' : 'fail');
  const {value:who} = await cli(s, token, ['whoami'], ok ? [0] : [3]);
  assert.equal(who.ok, ok);
  if (ok) {
    assert.equal(who.name, s.userName);
    assert.equal(who.kind, 'user');
  } else {
    assert.equal(who.error.code, 'unauthenticated');
  }
  mark(s.installation + ' ' + label + ' doctor=' + exit + ' identity=' + check('identity'));
}

// Independent enrollment evidence from the fixture, never from the requested link.
async function activeId(s, db) {
  const sql = "SELECT id FROM depot WHERE name = 'game' AND deleted_at IS NULL";
  if (s.name === 'a') {
    const local = new DatabaseSync(join(s.dir, 'meta.db'), {readOnly:true});
    try { return Number(local.prepare(sql).get().id); } finally { local.close(); }
  }
  const cfg = new URL(readFileSync(join(s.dir, 'test-postgres-url'), 'utf8').trim());
  assert(cfg.hostname === '127.0.0.1' && Number(cfg.port) === db.port && cfg.pathname === '/lode_lab');
  const pg = new Client({connectionString:cfg.href});
  await pg.connect();
  try { return Number((await pg.query(sql)).rows[0].id); } finally { await pg.end(); }
}

async function replace(s, db) {
  assert(new URL(s.upstream).hostname === '127.0.0.1' && s.dir === join(db.root, s.installation));
  const api = (path, body, method = 'POST') => s.api(path, {token:s.admin, body, method});
  const purge = await api('/admin/depots/game', {confirm:'game', force:true}, 'DELETE');
  assert([200, 204].includes(purge.status));
  assert.equal((await api('/depots', {name:'game'})).status, 201);
  const grant = await api('/admin/acl', {depot:'game', branch:'main',
    subject:{kind:'user', name:s.userName}, path:'**', effect:'allow', level:'read'});
  assert([200, 201].includes(grant.status));
  const cwd = join(s.dir, 'replacement');
  await cli(s, s.admin, ['checkout', 'game', cwd]);
  mkdirSync(join(cwd, 'Content', 'Environment'), {recursive:true});
  writeFileSync(join(cwd, target.path), 'Environment\n');
  await cli(s, s.admin, ['commit', '-A', '-m', 'replacement fixture'], [0], cwd);
  return activeId(s, db);
}

// Use the actual SDK state and the actual evidence check. The fixture supplies
// the local human identity check. Only the test controls delivery timing.
function viewer(s, site, pin, reader, session) {
  const {depot, ...locator} = pin;
  Object.assign(locator, {project_id:site.project, local_project:depot});
  const request = {name:'lode', operation:'revision.read', locator};
  const read = () => reader.read(session.token, 'rev2', pin);
  let hold;
  const card = pinnedRevision({
    pin,
    authorize:async () => (await s.adapter.whoami(session.token)).principal.name === s.userName,
    readRevision:async () => {
      const observed = await read();
      await checkEvidenceAtTarget(request, async () => ({allowed:true, locator, observed}));
      if (hold) {
        const gate = hold;
        hold = undefined;
        gate.started.resolve();
        await gate.end.promise;
      }
      return observed;
    },
  });
  async function warm() {
    const current = await card.refresh();
    assert.deepEqual(Object.keys(current).sort(), ['allowed', 'object_id', 'path', 'revision', 'size']);
    assert(current.allowed && current.object_id === pin.object_id && current.revision === 2);
    assert.deepEqual(card.current, current);
  }
  async function deny() {
    const next = card.refresh();
    assert.deepEqual(card.current, hidden);
    assert.deepEqual(await next, hidden);
    assert.deepEqual(card.current, hidden);
  }
  async function delay() {
    const gate = {started:Promise.withResolvers(), end:Promise.withResolvers()};
    hold = gate;
    const pending = card.refresh();
    await Promise.race([gate.started.promise, pending.then(() => assert.fail('Read did not reach delivery'))]);
    return async () => {
      gate.end.resolve();
      assert.deepEqual(await pending, hidden);
      assert.deepEqual(card.current, hidden);
    };
  }
  return {warm, deny, read, delay};
}

async function link(s, db, connect) {
  const {name, installation, adapter, local_id, prove, dir} = s;
  await seed(s);
  const {value:version} = await cli(s, null, ['--version']);
  assert(version.ok && version.api && version.build);
  const {value:local, exit} = await cli(s, null,
    ['doctor', '--config', join(dir, 'loded.toml'), '--json'], [0, 2], dir, true);
  assert(local.checks.some(c => c.name === 'database' && c.status === 'ok'));
  const warnings = local.checks.filter(c => c.status === 'warn').map(c => c.name);
  mark(installation + ' ' + version.build + ' loded doctor=' + exit + ' warnings=' + warnings.join(','));
  await inspect(s, s.original, 'standalone', true);
  const depot_id = await activeId(s, db);
  assert(Number.isSafeInteger(depot_id) && depot_id > 0);
  const rev = {object_type:'revision', object_id:'rev2', operation:'revision.read'};
  const site = await connect({name, installation, local_id, local_project:'game', prove, adapter,
    targets:[rev], redirectUri:'https://127.0.0.1:' + await spare() + '/callback'});
  site.loginTarget = site.targets[0];
  await adapter.link(local_id, site.subject);
  await site.setMode('pilot');
  await site.grant();
  const session = await adapter.signIn(site, await site.login());
  await inspect(s, session.token, 'linked', true);
  await inspect(s, s.original, 'old local token after pilot', false);

  const selection = {...target, installation_id:installation, depot_id};
  const register = mapped => scope({adapter, installation, project:site.project, send:site.send,
    objects:new Map([['rev2', mapped]]), executors:new Map()});
  const row = await register(selection).read(session.token, 'rev2', selection);
  for (const [k, v] of Object.entries(selection)) assert(row[k] === v);
  assert(Buffer.from(row.prefix_base64, 'base64').toString() === 'Environment\n');
  assert(/^[a-f0-9]{64}$/.test(row.object_id));
  const pin = {...selection, object_id:row.object_id};
  const reader = register(pin);
  const open = login => viewer(s, site, pin, reader, login);
  const view = open(session);
  await view.warm();
  const release = await view.delay();
  const {value:acl} = await cli(s, s.admin, ['admin', 'acl', 'add', 'deny', 'read', 'user:' + s.userName,
    '--depot', 'game', '--branch', 'main', '--path', target.path]);
  await view.deny();
  await release();
  await assert.rejects(view.read(), e => e.status === 403);
  await inspect(s, session.token, 'path denied', true);
  await cli(s, s.admin, ['admin', 'acl', 'remove', String(acl.id)]);
  await view.warm();
  mark(installation + ' delayed response discarded, restored after grant');
  return {s, view, open, site, session, pin, register};
}

async function run(order) {
  let sandbox;
  await withProduct(async ({db, lab, connect}) => {
    sandbox = db.root;
    const servers = [], linked = [];
    try {
      for (const name of order) {
        const s = await lodeServer(db, name);
        servers.push(s);
        linked.push(await link(s, db, connect));
      }
      const [a, b] = linked;
      mark(a.s.installation + ' recreate depot');
      const replacement = await replace(a.s, db);
      assert(Number.isSafeInteger(replacement) && replacement > 0 && replacement !== a.pin.depot_id);
      await a.view.deny();
      await assert.rejects(a.view.read(), e => e.status === 403);
      // Independent M10 compatibility check. Never use that response as a preview.
      const legacy = await a.register(target).read(a.session.token, 'rev2', target);
      assert(legacy.object_id === a.pin.object_id && !Object.hasOwn(legacy, 'depot_id'));
      await inspect(a.s, a.session.token, 'replaced depot', true);

      await b.view.warm();
      await b.site.revoke(b.site.targets[0], {offline:true});
      await b.view.deny();
      await assert.rejects(b.view.read());
      await inspect(b.s, b.session.token, 'revoked before adapter sync', false);
      await b.site.sync();
      await b.site.grant();
      await b.view.deny();
      const session = await b.s.adapter.signIn(b.site, await b.site.login());
      const live = b.open(session);
      await live.warm();
      await lab.shutdown();
      await live.deny();
      await assert.rejects(live.read());
      await inspect(b.s, session.token, 'issuer offline', false);
      await inspect(b.s, b.s.original, 'old local token during outage', false);
    } finally {
      for (const server of servers) await server.close();
    }
  });
  assert(!existsSync(sandbox));
  mark('Temporary lab removed');
}

try {
  await run(['a', 'b']);
  await run(['b', 'a']);
  mark('Both storage backends passed');
} catch (error) {
  // Avoid displaying raw commands, payloads, database URLs or assertion values.
  const at = String(error.stack).match(/psina-linked\.mjs:\d+:\d+/)?.[0] ?? 'lab';
  console.error('Failure after', stage, 'at', at);
  process.exitCode = 1;
}
