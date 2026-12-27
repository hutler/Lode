// Trusted Lode host, Node 24+. Mount /linked/ over HTTPS on the same origin
// as the PSina login gateway. The browser never supplies a locator or identity.
import {createHash, randomBytes} from 'node:crypto';
import {isDeepStrictEqual as same} from 'node:util';

function requireThat(value) {
  if (!value) throw new Error('Unavailable');
}
const positive = n => Number.isSafeInteger(n) && n > 0;
const digest = token => createHash('sha256').update(token).digest('hex');
const hex = s => typeof s === 'string' && /^[a-f0-9]{64}$/.test(s);
const field = s => typeof s === 'string' && s.length > 0 && s.length <= 512 && !/[\x00-\x20]/.test(s);
const path = s => typeof s === 'string' && s.length <= 1024 && s.normalize('NFC') === s &&
  s.split('/').every(part => part && !/[. ]$/.test(part) && !/[\\:*?"<>|#%\x00-\x1f\x7f-\x9f]/.test(part));

function selection(site, locator) {
  const {installation_id, project_id, local_project, branch, depot_id, revision, path:file, object_id} = locator;
  requireThat(same(locator, {installation_id, project_id, local_project, branch, depot_id, revision, path:file, object_id}));
  requireThat(installation_id === site.installation && project_id === site.project &&
    local_project === site.local_project && positive(depot_id) && positive(revision) &&
    path(file) && path(branch) && hex(object_id));
  return {installation_id, depot:local_project, depot_id, branch, revision, path:file, object_id};
}

// Compare the full server evidence, not merely a matching prefix or filename.
function verify(pin, row) {
  for (const [k,v] of Object.entries(pin)) requireThat(row[k] === v);
  const {size, prefix_base64} = row;
  requireThat(Number.isSafeInteger(size) && size >= 0 &&
    typeof prefix_base64 === 'string' && prefix_base64.length <= 87384);
  const bytes = Buffer.from(prefix_base64, 'base64');
  requireThat(bytes.length === Math.min(size, 65536) && bytes.toString('base64') === prefix_base64);
  return {size, prefix_base64};
}

// site and adapter belong to one installation. work is the PSina scope built
// with the same Map<registration key, T249 pin> as revisions. peer is Shnir's
// private, mutually authenticated navigation client.
export function deskHost({origin, site, adapter, work, revisions, peer}) {
  const url = new URL(origin);
  requireThat(url.protocol === 'https:' && url.origin === origin && url.port !== '0');
  const {issuer, clientId, installation, project, local_project:local} = site;
  requireThat([issuer, clientId, installation, project, local].every(field));
  const registered = structuredClone(revisions);
  const sessions = new Map();

  // Only the trusted gateway calls signIn, after its OIDC callback and PKCE.
  // Keep the Desk login associated with that exact OIDC session, never with
  // a caller-supplied subject or with a token from a different product.
  const gatewayAdapter = {
    info:() => adapter.info(),
    whoami:token => adapter.whoami(token),
    async signIn(target, login) {
      const {iss, sub, sid, exp, azp} = login.claims;
      requireThat(target === site && iss === issuer && azp === clientId &&
        field(sub) && field(sid) && positive(exp) && exp * 1000 > Date.now());
      for (const [key,p] of sessions) if (p.until <= Date.now()) sessions.delete(key);
      requireThat(sessions.size < 4096);
      const issued = await adapter.signIn(site, login);
      const until = Math.min(exp * 1000, Date.now() + 300000);
      sessions.set(digest(issued.token), Object.freeze({
        kind:'human', iss, sub, sid, until, installation, clientId, project, local,
      }));
      return issued;
    },
    async logout(token, id) {
      sessions.delete(digest(token));
      return adapter.logout(token, id);
    },
    async backchannel(event) {
      for (const [key,p] of sessions) {
        if (p.sub === event.sub && p.sid === event.sid) sessions.delete(key);
      }
      return adapter.backchannel(event);
    },
  };

  async function open(id, token, active) {
    const key = digest(token), person = sessions.get(key);
    requireThat(person);
    const deadline = Math.min(Date.now() + 5000, person.until);
    function current() {
      requireThat(active() && sessions.get(key) === person && Date.now() < deadline);
    }
    current();
    await adapter.whoami(token);
    current();
    const view = await peer.accept(id, person);
    current();
    const pin = selection(site, view.locator);
    const matches = [...registered].filter(([, value]) => same(value, pin));
    requireThat(matches.length === 1);
    const [[registration]] = matches;
    async function read() {
      requireThat(await view.confirm() === true);
      current();
      const row = await work.read(token, registration, pin);
      current();
      return verify(pin, row);
    }
    const first = await read();
    // A revocation or ACL change during the first read must suppress its bytes.
    const final = await read();
    requireThat(same(first, final) && await view.confirm() === true);
    current();
    return {v:1, id, ...view.locator, ...final};
  }

  async function handle(req, res) {
    res.setHeader('Cache-Control', 'no-store');
    res.setHeader('Referrer-Policy', 'no-referrer');
    res.setHeader('X-Content-Type-Options', 'nosniff');
    res.setHeader('Content-Security-Policy', "default-src 'none'; frame-ancestors 'none'; base-uri 'none'");
    let timer;
    try {
      requireThat(req.headers.host === url.host && !req.headers['transfer-encoding'] &&
        (req.headers['content-length'] ?? '0') === '0');
      const [, id] = /^\/linked\/([a-f0-9]{32})$/.exec(req.url);
      if (req.method === 'GET') {
        const nonce = randomBytes(18).toString('base64');
        res.setHeader('Content-Security-Policy', "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; style-src 'nonce-"+nonce+"'");
        res.setHeader('Content-Type', 'text/html; charset=utf-8');
        return res.end('<!doctype html><html lang="en"><meta charset="utf-8"><title>Open in Lode Desk</title>' +
          '<meta name="viewport" content="width=device-width, initial-scale=1"><style nonce="'+nonce+'">' +
          'body{font:1rem/1.5 system-ui;color:#192838;background:#eff4f7;margin:0;padding:8vw 6vw}' +
          'main{max-width:28rem;margin:auto;background:white;border-radius:1rem;padding:2rem}' +
          'h1{font-size:1.55rem;margin:0}p{margin:1rem 0 1.6rem}' +
          'a{display:inline-block;background:#145982;color:white;text-decoration:none;border-radius:.45rem;' +
          'padding:.75rem 1rem;font-weight:600}a:hover{background:#104366}</style>' +
          '<main><h1>View pinned source</h1><p>Sign in to Lode Desk with the same PSina account you used in Shnir. ' +
          'If the link expires, open the card again.</p>' +
          '<a href="lode://shnir/' + id + '">Open in Lode Desk</a></main>');
      }
      requireThat(req.method === 'POST' && !req.headers.origin && !req.headers.cookie);
      const [, token] = /^Bearer ([^\s,]{1,2048})$/.exec(req.headers.authorization);
      const active = () => !res.destroyed && !res.writableEnded;
      const timeout = new Promise((_, reject) => { timer = setTimeout(reject, 5000); });
      const result = await Promise.race([open(id, token, active), timeout]);
      requireThat(active());
      res.setHeader('Content-Type', 'application/json');
      res.end(JSON.stringify(result));
    } catch {
      res.writeHead(403).end('denied');
    } finally { clearTimeout(timer); }
  }
  return {gatewayAdapter, handle};
}
