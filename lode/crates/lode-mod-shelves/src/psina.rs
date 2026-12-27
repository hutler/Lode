//! Exact, short-lived operations from the trusted local PSina adapter.

use axum::extract::{Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use lode_core::{blob_id, Change, ChangeAction, DepotPath, EntryKind, ErrorCode};
use lode_meta::{vals, BranchState, MetaError, Reads, Sql};
use lode_server::module::{ModuleCtx, PsinaPeer};
use lode_server::{ApiError, ApiResult, Level};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::{check_content, insert_proposal, json_text, shelf_provenance, NewShelf, SCOPE_SHELVE};

#[derive(Deserialize, Serialize, PartialEq)]
enum Operation {
    #[serde(rename = "revision.read")]
    Read,
    #[serde(rename = "shelf.propose")]
    Propose,
}

// Plain Option would allow a null pin to silently select the old M10 request.
fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Command {
    subject: String,
    agent: Option<String>,
    operation: Operation,
    depot: String,
    branch: String,
    path: String,
    revision: u64,
    // Omit absent fields from the receipt binding to preserve existing M10 retries.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    installation_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    depot_id: Option<i64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    object_id: Option<String>,
    request_id: Uuid,
    decision_id: Uuid,
    // A revalidated retry may carry a new deadline but never a different action.
    #[serde(skip_serializing)]
    expires_at_ms: i64,
}

impl Command {
    fn check_pin(&self, peer: &PsinaPeer) -> ApiResult<()> {
        // The adapter and suite exchange JSON numbers with JavaScript.
        const MAX_SAFE: i64 = (1 << 53) - 1;
        match (self.installation_id.as_deref(), self.depot_id) {
            (None, None) if self.object_id.is_none() => Ok(()),
            (Some(site), Some(id))
                if self.operation == Operation::Read
                    && self.agent.is_none()
                    && site == peer.installation()
                    && (1..=MAX_SAFE).contains(&id)
                    && self.revision <= MAX_SAFE as u64 =>
            {
                Ok(())
            }
            _ => Err(denied()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    request_id: Uuid,
    decision_id: Uuid,
}

fn denied() -> ApiError {
    ApiError::new(ErrorCode::PermissionDenied, "adapter work denied")
}

// Keep the bridge's body limit and never echo rejected adapter payloads.
async fn decode<T: serde::de::DeserializeOwned>(request: Request) -> ApiResult<T> {
    let bytes = axum::body::to_bytes(request.into_body(), 16 * 1024)
        .await
        .map_err(|_| denied())?;
    serde_json::from_slice(&bytes).map_err(|_| denied())
}

fn response(value: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

struct Receipt {
    id: String,
    shelf_id: Option<i64>,
    binding: String,
}

impl Ticket {
    fn find(&self, db: &dyn Sql) -> lode_meta::Result<Option<Receipt>> {
        db.query_opt(
            "SELECT receipt_id, shelf_id, binding FROM mod_shelves_psina_receipt \
             WHERE request_id = ?1 AND decision_id = ?2",
            vals![self.request_id.to_string(), self.decision_id.to_string()],
            |r| {
                Ok(Receipt {
                    id: r.get(0)?,
                    shelf_id: r.get(1)?,
                    binding: r.get(2)?,
                })
            },
        )
    }

    fn used(&self, db: &dyn Sql) -> lode_meta::Result<bool> {
        let n: i64 = db.value(
            "SELECT count(*) FROM mod_shelves_psina_receipt \
             WHERE request_id = ?1 OR decision_id = ?2",
            vals![self.request_id.to_string(), self.decision_id.to_string()],
        )?;
        Ok(n != 0)
    }

    fn record(&self, db: &dyn Sql, receipt: &Receipt) -> lode_meta::Result<()> {
        db.execute(
            "INSERT INTO mod_shelves_psina_receipt \
             (request_id, decision_id, receipt_id, binding, shelf_id) VALUES (?1, ?2, ?3, ?4, ?5)",
            vals![
                self.request_id.to_string(),
                self.decision_id.to_string(),
                &receipt.id,
                &receipt.binding,
                receipt.shelf_id
            ],
        )?;
        Ok(())
    }

    fn response(&self, receipt: &Receipt, duplicate: bool) -> Value {
        let mut result = json!({
            "request_id": self.request_id,
            "decision_id": self.decision_id,
            "receipt_id": receipt.id,
            "duplicate": duplicate,
        });
        if let Some(id) = receipt.shelf_id {
            result["shelf_id"] = json!(id);
        }
        result
    }
}

/// A lost response must be recoverable without a second effect, even after expiry.
/// Never disclose the path or file metadata through this route.
pub(super) async fn receipt(
    State(ctx): State<ModuleCtx>,
    peer: PsinaPeer,
    request: Request,
) -> ApiResult<Response> {
    let ticket: Ticket = decode(request).await?;
    ctx.meta()
        .read(move |tx| {
            if tx.psina_installation()?.as_deref() != Some(peer.installation()) {
                return Ok(None);
            }
            Ok(ticket.find(tx.db())?.map(|row| ticket.response(&row, true)))
        })
        .await?
        .map(response)
        .ok_or_else(|| ApiError::not_found("no such receipt"))
}

pub(super) async fn work(
    State(ctx): State<ModuleCtx>,
    peer: PsinaPeer,
    request: Request,
) -> ApiResult<Response> {
    let cmd: Command = decode(request).await?;
    cmd.check_pin(&peer)?;
    let path = DepotPath::parse(&cmd.path).map_err(|_| denied())?;
    if path.as_str() != cmd.path
        || cmd.revision == 0
        || cmd.revision > i64::MAX as u64
        || cmd.request_id.is_nil()
        || cmd.decision_id.is_nil()
    {
        return Err(denied());
    }
    let identity = ctx
        .psina_work(&peer, &cmd.subject, cmd.agent.as_deref(), cmd.expires_at_ms)
        .await?;
    let propose = cmd.operation == Operation::Propose;
    if propose {
        identity
            .agent
            .as_ref()
            .ok_or_else(denied)?
            .require_scope(SCOPE_SHELVE)?;
    }

    let _fence = ctx.gc_fence().read().await;
    let depots = ctx.depots();
    let (depot, _) = depots
        .resolve(&identity.owner, &cmd.depot)
        .await
        .map_err(|_| denied())?;
    if cmd.depot_id.is_some_and(|id| id != depot.id.0) {
        return Err(denied());
    }
    let target = depots
        .readable_rev(&identity.owner, depot.id, cmd.revision)
        .await
        .map_err(|_| denied())?;
    if target.branch.name != cmd.branch
        || !target.access.allows(&path, Level::Read)
        || identity.agent.as_ref().is_some_and(|agent| {
            !ctx.auth()
                .depot_access(agent, depot.id)
                .branch(&cmd.branch)
                .allows(&path, Level::Read)
        })
    {
        return Err(denied());
    }
    let root = target.rev.root_tree;
    let entry = depots
        .lookup(depot.id, &root, &path)
        .await
        .map_err(|_| denied())?
        .filter(|e| e.kind == EntryKind::File)
        .ok_or_else(denied)?;
    if cmd
        .object_id
        .as_ref()
        .is_some_and(|id| id != &entry.id.to_string())
        || ctx.blobs().is_obliterated(depot.id, &entry.id).await?
    {
        return Err(denied());
    }
    let object = entry.id;
    // Bound a read to one 64 KiB portion. Never send even this portion until
    // the transaction has checked both ACLs, the immutable tree and the lease.
    let portion = if propose {
        None
    } else {
        let blob = ctx
            .blobs()
            .store()
            .get(depot.id, &object)
            .await
            .map_err(|_| denied())?;
        let size = blob.raw_len.min(65536);
        let mut bytes = vec![0; size as usize];
        blob.reader
            .take(size)
            .read_exact(&mut bytes)
            .await
            .map_err(|_| denied())?;
        Some((
            base64::engine::general_purpose::STANDARD.encode(bytes),
            blob.raw_len,
        ))
    };
    let branch = target.branch.id;
    let proposal = if propose {
        let agent = identity.agent.as_ref().ok_or_else(denied)?;
        let provenance = shelf_provenance(agent, None);
        let change = Change {
            path: path.clone(),
            action: ChangeAction::Delete,
            base_id: Some(object),
            new_id: None,
            kind: None,
            executable: false,
            size: None,
            copy_from: None,
        };
        let approved = check_content(
            &ctx,
            agent,
            &depot,
            &cmd.branch,
            cmd.revision,
            "PSina deletion proposal",
            std::slice::from_ref(&change),
            &[],
            Some(&provenance),
        )
        .await
        .map_err(|_| denied())?;
        if approved.id != branch {
            return Err(denied());
        }
        Some((agent.principal.id.0, change, json_text(&provenance)?))
    } else {
        None
    };

    let encoded = json_text(&(
        peer.installation(),
        &cmd,
        depot.id.0,
        branch.0,
        object,
        identity.owner.principal.id.0,
        identity.agent.as_ref().map(|a| a.principal.id.0),
    ))?;
    let binding = blob_id(encoded.as_bytes())
        .map_err(|_| ApiError::internal())?
        .to_string();
    let ticket = Ticket {
        request_id: cmd.request_id,
        decision_id: cmd.decision_id,
    };
    let clock = ctx.clock().clone();
    let (mut result, created) = ctx
        .meta()
        .store()
        .write(move |tx| {
            // The immutable root binds the exact path to the full file ID we
            // resolved above. Recheck that root without doing blob I/O in SQL.
            if (cmd.depot_id.is_some()
                && tx.psina_installation()?.as_deref() != Some(peer.installation()))
                || tx
                    .depot_by_name(&cmd.depot)?
                    .is_none_or(|d| d.id != depot.id)
                || tx
                    .branch(depot.id, &cmd.branch)?
                    .is_none_or(|b| b.id != branch || (propose && b.state != BranchState::Active))
                || tx
                    .revision(depot.id, cmd.revision)?
                    .is_none_or(|r| r.branch_id != branch || r.root_tree != root)
                || tx.obliterated_ids(depot.id)?.contains(&object)
                || !identity.permits(tx, depot.id, &cmd.branch, &path, Level::Read)?
            {
                return Ok(None);
            }
            let db = tx.conn();
            let (receipt, duplicate) = if let Some(row) = ticket.find(db)? {
                if row.binding != binding {
                    return Ok(None);
                }
                (row, true)
            } else {
                if ticket.used(db)? || !identity.current(tx)? {
                    return Ok(None);
                }
                let shelf_id = if let Some((owner_id, change, provenance)) = proposal {
                    let shelf = insert_proposal(
                        tx,
                        &NewShelf {
                            depot: depot.id,
                            branch_id: branch.0,
                            base_rev: cmd.revision,
                            owner_id,
                            description: "PSina deletion proposal",
                            provenance: Some(provenance),
                            merged_from: None,
                            changes: &[change],
                            now: clock.now_ms(),
                        },
                    )?;
                    Some(shelf.row.id)
                } else {
                    None
                };
                let row = Receipt {
                    id: Uuid::new_v4().to_string(),
                    shelf_id,
                    binding,
                };
                ticket.record(db, &row)?;
                (row, false)
            };
            // Failure here must roll back both the receipt and the shelf/outbox write.
            if !identity.current(tx)? {
                return Err(MetaError::BadValue("adapter work expired".into()));
            }
            let mut result = ticket.response(&receipt, duplicate);
            if cmd.depot_id.is_some() {
                // These are the resolved rows just rechecked in this transaction.
                result["installation_id"] = json!(peer.installation());
                result["depot_id"] = json!(depot.id.0);
                result["depot"] = json!(depot.name);
                result["branch"] = json!(target.branch.name);
            }
            result["path"] = json!(path.as_str());
            result["revision"] = json!(target.rev.num);
            result["object_id"] = json!(object.to_string());
            Ok(Some((result, propose && !duplicate)))
        })
        .await
        .map_err(|e| match e {
            MetaError::BadValue(_) => denied(),
            _ => ApiError::from(e),
        })?
        .ok_or_else(denied)?;
    if let Some((bytes, size)) = portion {
        result["prefix_base64"] = json!(bytes);
        result["size"] = json!(size);
    }
    if created {
        ctx.notify_events();
    }
    Ok(response(result))
}
