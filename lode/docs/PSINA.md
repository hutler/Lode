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

### Check a profile offline

Save the public installation list as a local JSON file and run
`lode --json doctor --profile profile.json`. Use the installation list
itself, without the separate suite selection or credentials. The command
checks the common v1 fields, unique bindings and the declared Lode versions,
operations and project mappings. It checks every Lode entry in file order.
The [JSON report](CLI-JSON.md#lode---json-doctor---profile-file) describes
the file only. It cannot verify the trusted digest, issuer, installed adapter,
live depot ID or access to a file. A missing or incompatible profile fails
the check without changing the configured mode.

The approved M10 profile can pass while pinned reads remain unavailable.
Do not grant navigation based on this report or a successful sign-in.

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

T249 extends the private `revision.read` for a linked human. During enrollment,
verify the active depot ID independently. The public 0.5.4 depot list omits
this ID. Bind one PSina revision object, for example `rev2`, to this exact
selection in the trusted adapter for the installation and project.

```json
{
  "installation_id": "source-a",
  "depot": "game",
  "depot_id": 17,
  "branch": "main",
  "revision": 2,
  "path": "Content/Environment/rock.txt"
}
```

The adapter checks the registered selection, project and current PSina
assignment online for each open. It includes these fields in the existing
`POST /_psina/work` request with the linked subject, operation, request ID,
decision ID and deadline. Keep the work interface on the trusted host.
Never accept a path suffix, substitute HEAD or use an agent or service for
this read. Both numeric fields must be integers from 1 through 9007199254740991.
The selection may include an expected `object_id`, the full Lode file ID
in 64 lowercase hexadecimal digits. The PSina registration key `rev2`
belongs only to the adapter and PSina.

On success the response includes all six verified fields above, the full
`object_id`, total `size` in bytes and `prefix_base64` for the first 64 KiB
or less. Check every coordinate and any expected file ID before display.
The response carries `Cache-Control: no-store`. A receipt alone grants no
access. Require fresh checks even when a preview is already available.
On revocation, loss of contact, missing evidence or a mismatch, withhold
the preview. Never retry by dropping the pin or using a raw blob URL.

The M10 request omits all three fields `installation_id`, `depot_id` and
`object_id`. It keeps its original response and retry behavior. It cannot
verify that a depot name still refers to the same depot. Keep navigation
disabled until both the adapter and the reader support the pinned contract.

The [Shnir evidence check](https://github.com/hutler/Shnir/blob/9bfc2893b30959e35b0e0a0e8f0f44368fdb3b9a/suite/profile.mjs#L92)
compares the locator to `observed` from the authorized response. Supply
the server's fields directly. Keep the resolver's other capability checks
in place. Return `unsupported_operation` for a reader that also requires
general `path.read`. Lode does not expose that operation.
The A10 fixture uses a PSina `path.read` assignment on `assets` to check the
login session. That assignment alone cannot open a file through the adapter.

## Pilot acceptance

- From `lode/`, run `cargo test --locked -p lode-mod-shelves --test shelves psina::`
  with SQLite, then with `LODE_TEST_POSTGRES` set to a disposable database.
  The `pinned_revision` test denies access to `a.txt` after a successful read,
  retries the old decision, then recreates the depot with identical content.
  These tests exercise the local bridge. Test the online assignment separately.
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

### Linked preview test

The `Lode PSina core acceptance` workflow runs the pinned A10 checks on
Windows and Ubuntu for pull requests. To qualify a specific combination,
run the same workflow manually on the Lode branch under test. Supply the
three full commit IDs `psina_sha`, `shnir_sha` and `sharilla_sha` from the
trusted repositories. This runs A10 against that PSina revision on Ubuntu,
followed by the linked preview test. Verify the Lode commit and all three
peer revisions in the run log. Leaving all three inputs empty keeps the
regular A10 matrix and its existing PSina revision.

#### Run locally

The [manual test](../crates/lode-mod-shelves/tests/psina-linked.mjs) uses
three trusted local checkouts. Prepare the PSina A10 lab with its locked
Node dependencies, `psina` and `lab-cert` in the default debug build.
Pass the PSina, Shnir and SHARillA source directories in that order. From
`lode/` on an unprivileged x64 host with Node 24 or later, run

```sh
cargo build --locked --bin lode --bin loded
node crates/lode-mod-shelves/tests/psina-linked.mjs /path/to/PSina /path/to/Shnir /path/to/SHARillA
```

The test starts fresh loopback services and creates its own accounts and
depots. It uses only a `revision.read` assignment. It exercises Shnir's
target evidence check and the SDK's in-memory preview on both backends.
It delays a valid response across an ACL denial, replaces the depot, revokes
the assignment before adapter sync, then tests a fresh session during an
issuer outage. It does not activate navigation.

Use `lode --json --version`, `lode --json doctor` and `lode --json whoami`
to check the build, connectivity and current identity. A successful identity
check can coexist with a denied path or a replaced depot. Run the exact
authorized read again before showing a preview. Use the offline profile
check separately to validate the declared versions.
