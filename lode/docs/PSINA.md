# Lode installation profile for PSina

The suite v1 pilot uses PSina as its sole issuer and authority for assignments
and revocation. Each installation has its own OIDC client, callback and product
session. Lode keeps its users, history, groups and access rules. A connected
operation requires both a current PSina decision and permission in Lode.

## Public profile

This example shows the Lode entry in the shared installation list. Replace the
sample identifiers with values verified during enrollment. Keep the approved
profile digest and all credentials in operator-controlled storage outside the
profile. The profile describes available operations. It grants no permissions.

```json
{
  "schema_version": 1,
  "issuer": "https://accounts.example.org",
  "installations": [
    {
      "product": "lode",
      "instance": "source",
      "installation_id": "source-a",
      "origin": "https://lode.example.org",
      "client_id": "sample-source",
      "product_version": "0.5.4",
      "adapter_version": "1.0+psina.740450a4",
      "contract_version": 1,
      "capability_version": 1,
      "capabilities": ["revision.read", "shelf.propose"],
      "projects": [
        {
          "project_id": "tide",
          "local_project": "game",
          "depot": "game",
          "depot_id": 17
        }
      ]
    }
  ]
}
```

Match the trusted HTTPS issuer, product origin, installation ID and client ID
exactly. Use unique installation and client IDs and a unique instance per
product. Select the same instance and origin in the suite file. Its Lode entry
also selects a depot and branch. Each project maps once to an active depot,
with `local_project` equal to `depot`. Reject unknown fields, unsupported versions,
duplicate mappings and conflicting selections before contacting a product.

The sample identifies the M10 build of [Lode 0.5.4](https://github.com/hutler/Lode/tree/4beae06d2e43b2ebb720d4470fdaa0d449f22c64)
with the [PSina adapter](https://github.com/hutler/PSina/tree/c49e7d6c680916de46d249f4129b60a12a844cbe/adapters/lode).
The patched core tree is `740450a44f384478424ce4ad87475101508f4b8a`.
The adapter label identifies that pilot combination. Stock 0.5.4 implements
ordinary OIDC sign-in and lacks the managed bridge. Verify the actual build
and adapter before advertising capabilities.

Builds containing T248 already include the core changes from M10. Use the
external adapter with those binaries directly. Applying the historical
`core.patch` again would duplicate the changes. The adapter runs separately
on the trusted host. See [bridge configuration](ARCHITECTURE.md#4-metadata)
and [upgrade and recovery](UPGRADING.md).

## Who can do what

| Actor | M10 operation | Enforced boundary |
| --- | --- | --- |
| Human | `revision.read` | Read one registered file at one revision under the linked user’s current ACL. |
| Agent | `revision.read`, `shelf.propose` | Require an explicit owner mandate and rights for both owner and agent. A proposal offers deletion of that one file for review. It cannot submit. |
| Service | None through this bridge | Deny user and agent operations. A service credential cannot stand in for either identity. |

Link the exact PSina subject and installation to an existing Lode principal
after proof of both identities and consent. Never infer a link from email.
Keep product sessions separate even when the browser reuses one PSina login.
The adapter limits a session to five minutes or the remaining sign-in lifetime,
whichever is shorter. It checks access online. For agent work, check the signed
reservation and continuation against the same target, owner and executor.
Lode rechecks the local ACL and the decision deadline within the transaction.
The decision window is at most five seconds. Reconcile an uncertain result
using the original request and decision IDs before retrying.

Standalone is the default. After checking recovery and inventory, explicitly
select the users and their agents for pilot mode. Managed mode covers the
whole installation, including administrators. On revocation, expired proof,
pending reconciliation or loss of the authority, deny the affected operation.
Keep the configured mode. A fresh grant cannot revive a revoked session.
Returning to standalone requires an explicit transition and a new local login.

## Pinned sources

Resolve the installation, project, active depot, branch, revision and canonical
depot-relative path under the current reader. Bind the PSina revision object
to that exact selection. The Lode content ID is a separate value. Compare it
when supplied. Never substitute HEAD or accept a path suffix from a caller.
The M10 read returns the content ID, size and up to 64 KiB from the start.

For suite navigation, obtain the positive numeric `depot_id` from the active
Lode depot and check the ID and name together on the server for every open,
including cached previews. Reject a missing or ambiguous binding, a recreated
depot, an unsafe integer or a changed ACL. The public 0.5.4 depot list omits
this ID. M10 accepts a registered selection by name and cannot attest a
caller-supplied depot ID across requests. Keep navigation unavailable until
the resolver can verify this binding. The M10 gateway handles sign-in,
identity and logout. Its private work interface stays on the trusted host.

The [Shnir resolver](https://github.com/hutler/Shnir/blob/94ce1694fb8b78a7485f942159de9725a74e8335/suite/profile.mjs)
also requires `path.read` for source links. M10 does not implement that
capability. Return `unsupported_operation` for this combination. Do not infer
it from `revision.read` or forward the reader to a raw blob URL.
The A10 fixture uses a PSina `path.read` assignment on `assets` to check the
login session. That assignment alone cannot open a file through the adapter.

## Pilot acceptance

- On Windows and Linux, run [A10](https://github.com/hutler/PSina/actions/runs/52014376072)
  with SQLite and PostgreSQL. Verify the exact core and adapter, migrations,
  existing authorship, ACLs, shelves, locks and the return to standalone.
- Reject cross-installation credentials, a different object or path, a revoked
  session or mandate, and a disconnected authority. Check denial by each
  authority independently. Retry a lost shelf response without a second effect.
- Repeat the [shared sign-in test](https://github.com/hutler/Shnir/actions/runs/52146516093)
  with separate clients. Revoking another product must leave a permitted Lode
  read usable. Revoking the Lode grant must stop the next read.
- Before enabling source links, advance HEAD, re-open the pinned revision,
  verify the content ID, then test depot replacement and revocation with a
  warm preview cache. Record the tested versions and any unavailable operations.
