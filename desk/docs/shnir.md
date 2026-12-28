# Open a pinned Shnir source in Desk

A Studio administrator enables this integration for one Lode installation,
project, depot and branch. Standalone Desk needs no configuration. See
[the user steps](guide.md#open-a-pinned-source-from-shnir).

## Deployment boundary

Use the Lode tree at `07e722208c451c1ab961673e7c16f08b0fcc07a7` or a
compatible T249 server, PSina `ccb3e6372ab0e0a936139588649ee8385984e5bf`,
and Shnir `09a67a6fddb600c74b33fd13bf003d3d6f025480` with its private
navigation gateway. The external adapter needs a linked human and a
registered `revision.read` selection. An older M10 receipt lacks the live
depot ID. Stock Lode 0.5.4 and the released Desk 0.5.3 lack this integration.
The Desk build here keeps its existing client library pin. Node runs on
the trusted host only.

Keep `loded` and its [private adapter](../../lode/docs/ARCHITECTURE.md#4-metadata)
on a dedicated host, for example on `127.0.0.1:7480`. Keep the identity
callback, adapter secret and every `/_psina` route private. Install
[the handler](../host/shnir.mjs) in the process that owns the Lode PSina
sessions. A public HTTPS origin such as `https://lode.studio.test:8448`
must route the Lode sign-in API and `/linked/` to that same installation.
Preserve Host, use a trusted certificate and disable caching and request
logging of credentials or bodies. Expose only the intended routes. Bind any
cleartext upstream listener to private loopback.

The module is an integration point for an enrolled operator host. It does
not provision clients, grant permissions or implement the OIDC callback.
The PSina lab login gateway at the tested commit requires a loopback callback.
A separate workstation needs a reachable registered HTTPS callback and
a compatible Lode login host. A reverse proxy alone cannot make the lab's
browser callback work on a different computer.

## Connect the host

On Node 24 or later, load the pinned Shnir `suite/peer.mjs` and PSina
`adapters/lode/work.mjs` from trusted local checkouts. Provision the private
Shnir gateway address separately from the public card host. Register
the SHA-256 digest of the DER client certificate for Lode with Shnir.
Use a separate client certificate per product. Keep the key on the server.

The example assumes the enrolled `site`, its `adapter`, the verified project
mapping, a full T249 `pin` and a private mTLS configuration `tls`. The latter
contains `origin` and PEM buffers `ca`, `cert` and `key`. Pass the same
`site` instance throughout. See the [executable fixture](../tests/shnir-linked.mjs)
for the imports and HTTP listener.

```js
const revisions = new Map([['rev2', pin]])
const work = scope({
  adapter, installation: site.installation, project: site.project,
  send: site.send, objects: revisions, executors: new Map()
})
const host = deskHost({
  origin: 'https://lode.studio.test:8448',
  site, adapter, work, revisions,
  peer: peer({...tls, name: 'lode'})
})
```

Pass `host.gatewayAdapter` to the authenticated Lode login gateway. The
gateway calls `signIn(site, login)` only after verifying the OIDC response
and PKCE. Forward logout and verified backchannel events through that same
wrapper. Mount `host.handle(req, res)` for the two methods below. Preserve
the product session across these calls. Restarting the process requires
a new sign-in.

The operator registers `pin` with the exact `installation_id`, `depot`,
numeric `depot_id`, `branch`, numeric `revision`, canonical `path` and all
64 lowercase hex digits of `object_id`. The example key `rev2` names a
PSina assignment. It never appears in the browser or Desk link. Update
the trusted catalog and Lode registration together if a binding changes.

- Shnir authorizes the card and directs the browser to
  `GET /linked/<id>`. The HTML button opens `lode://shnir/<id>`.
  The ID consists of 32 lowercase hex digits. It carries no authority,
  server name, file path, token or subject.
- Desk sends an empty `POST /linked/<id>` to the configured HTTPS origin
  with the stored Lode bearer for that origin only. It rejects redirects.
  The host uses the issuer, subject, installation, project, client and
  distinct session of the linked human. Shnir consumes the transition
  once within 30 seconds. The host checks both sides again during the
  five-second read window and verifies [T249 evidence](../../lode/docs/PSINA.md#pinned-sources).
- A success returns a no-store JSON object with `v: 1`, the same `id`,
  the eight Shnir locator fields, `size` and `prefix_base64`. A refusal
  returns HTTP 403 with only `denied`. No file fallback, `path.read`,
  checkout or persistent preview is available. The window shows a snapshot
  authorized at open time. Closing or replacing it clears the data.
  Each new open needs a fresh transition. There is no live revocation
  subscription for bytes already shown.

## Configure Desk

Install a build containing desk T250 with its normal `lode` scheme
registration on Windows or Linux. Place `shnir.json` in the protected
Lode config directory beside `settings.toml`. Use the existing
`LODE_CONFIG_DIR` if configured. The following example describes one
selected binding. Obtain the actual values from the installation owner.

```json
{
  "v": 1,
  "origin": "https://lode.studio.test:8448",
  "installation_id": "source-a",
  "project_id": "tide",
  "local_project": "game",
  "depot_id": 17,
  "branch": "main"
}
```

Use a canonical HTTPS origin without a trailing slash. Trust the server
CA in the workstation's system store for sign-in. An optional `ca_pem`
string selects a private CA for this preview connection only. Never put a
private key or session credential in the file. The profile does not select
an account. Sign in to this origin with PSina before starting the transition.
Return to Shnir to request a new link after any refusal.

## Reproduce the isolated checks

From `desk/`, run `cargo test --locked` and `node --test tests/shnir-host.test.mjs`.
For the live test use an unprivileged x64 Windows or Linux account with
Node 24+, Rust and three trusted checkouts at the commits listed above.
Keep PSina and Shnir outside Lode. The following Bash commands use absolute
paths in `PSINA` and `SHNIR`. The last step runs the otherwise ignored
Slint test binary with disposable inputs over stdin.

```bash
(cd "$PSINA" && npm ci --ignore-scripts --no-audit --no-fund &&
  cargo build --locked --target-dir target --example lab-cert --bin psina)
(cd ../lode && cargo build --locked --target-dir target --bin lode --bin loded)
window_test=$(cargo test --locked --test shnir_host --no-run --message-format=json |
  node --input-type=module -e 'import {createInterface} from "node:readline"
    for await (const line of createInterface({input:process.stdin})) {
      const row = JSON.parse(line)
      if (row.target?.name === "shnir_host" && row.executable) console.log(row.executable)
    }')
node tests/shnir-linked.mjs "$PSINA" "$SHNIR" ../lode/target/debug "$window_test"
```

The test seeds a synthetic Shnir import and supplies the source card
confirmation and identity callbacks. It runs Shnir's real mTLS exchange,
the PSina product login with PKCE and a test browser step, both Lode
databases and Desk's window through Slint's test backend. It feeds the
disposable login to an isolated credential store. It checks revision 2
after the file changes in revision 3, replay, a different person, swapped
depot ID, source logout, path denial, in-flight revocation, regrant and
issuer outage. It does not install an application, register a URL handler
or test a browser on a separate LAN workstation.
