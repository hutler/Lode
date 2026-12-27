//! Narrow adapter access for the shelves module. These identities are request-local:
//! no token is issued, and neither caller can submit a commit or bypass path rules.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use axum::extract::FromRequestParts;
use axum::http::{request::Parts, Method};
use lode_core::{DepotId, DepotPath, ErrorCode};
use lode_meta::{PrincipalId, PrincipalKind, PrincipalRow, PsinaMode, Reads, TokenId};
use lode_proto::commit::Via;

use super::ModuleCtx;
use crate::auth::{
    psina::{adapter_identity, Bridge},
    Caller, ClientAddr, SCOPE_READ,
};
use crate::clock::SharedClock;
use crate::error::{ApiError, ApiResult};
use crate::perm::{Level, Permissions};

const WINDOW_MS: i64 = 5_000;

#[cfg(test)]
mod tests;

fn denied() -> ApiError {
    ApiError::new(ErrorCode::PermissionDenied, "adapter work denied")
}

/// Proof that a request arrived directly from the configured local adapter.
/// Extract before the body, including for historical receipt queries.
#[derive(Clone)]
pub struct PsinaPeer {
    bridge: Weak<Bridge>,
    installation: String,
    work: bool,
    received: Instant,
    received_ms: i64,
}

impl PsinaPeer {
    /// Configured installation, independent of any identifier in the payload.
    pub fn installation(&self) -> &str {
        &self.installation
    }

    fn live(&self, now: i64, expires: i64) -> bool {
        let budget = expires.saturating_sub(self.received_ms);
        (1..=WINDOW_MS).contains(&budget)
            && (self.received_ms..expires).contains(&now)
            && self.received.elapsed() < Duration::from_millis(budget as u64)
    }
}

impl FromRequestParts<ModuleCtx> for PsinaPeer {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, ctx: &ModuleCtx) -> ApiResult<Self> {
        let received = Instant::now();
        let received_ms = ctx.clock().now_ms();
        if ctx.module_name() != "shelves" || parts.method != Method::POST {
            return Err(denied());
        }
        let work = match parts.uri.path() {
            "/_psina/work" => true,
            "/_psina/receipt" => false,
            _ => return Err(denied()),
        };
        let Ok(addr) = ClientAddr::from_request_parts(parts, ctx).await;
        let installation = adapter_identity(&ctx.state, addr, &parts.headers, &parts.uri)?;
        Ok(Self {
            bridge: Arc::downgrade(ctx.state.psina.as_ref().ok_or_else(denied)?),
            installation: installation.to_owned(),
            work,
            received,
            received_ms,
        })
    }
}

/// A PSina action bound to a local human and, for proposals, their own agent.
/// Call [Self::permits] in the transaction immediately before the effect.
#[derive(Clone)]
pub struct PsinaWork {
    /// The linked human, with no administrator or token-creation privileges.
    pub owner: Caller,
    /// The named local agent. A human working alone may only read.
    pub agent: Option<Caller>,
    peer: PsinaPeer,
    subject: String,
    mode: PsinaMode,
    epoch: u64,
    clock: SharedClock,
    expires_at_ms: i64,
}

fn caller(tx: &dyn Reads, mut principal: PrincipalRow) -> lode_meta::Result<Caller> {
    let groups = tx.groups_of(principal.id)?;
    let mut scopes = vec![SCOPE_READ.to_owned()];
    if principal.kind == PrincipalKind::Agent {
        scopes.push("shelve".to_owned());
    }
    principal.password_hash = None;
    principal.sso_id = None;
    Ok(Caller {
        principal,
        scopes,
        token_id: TokenId(0),
        groups,
        via: Via::Api,
    })
}

fn active(tx: &dyn Reads, caller: &Caller, owner: Option<PrincipalId>) -> lode_meta::Result<bool> {
    let id = caller.principal.id;
    let kind = if owner.is_some() {
        PrincipalKind::Agent
    } else {
        PrincipalKind::User
    };
    Ok(tx.principal(id)?.is_some_and(|p| {
        p.kind == kind
            && p.owner_id == owner
            && !p.disabled
            && p.deleted_at.is_none()
            && p.name == caller.principal.name
    }) && tx.psina_managed(id)?
        && tx.groups_of(id)? == caller.groups)
}

impl PsinaWork {
    fn live(&self) -> bool {
        self.peer.live(self.clock.now_ms(), self.expires_at_ms)
    }

    /// Check identity, mode, group membership and expiry against the current transaction.
    pub fn current(&self, tx: &dyn Reads) -> lode_meta::Result<bool> {
        let owner = self.owner.principal.id;
        if !self.live()
            || tx.access_epoch()? != self.epoch
            || tx.psina_mode()? != self.mode
            || tx.psina_principal(self.peer.installation(), &self.subject)? != Some(owner)
            || !active(tx, &self.owner, None)?
        {
            return Ok(false);
        }
        if let Some(agent) = &self.agent {
            if !active(tx, agent, Some(owner))? {
                return Ok(false);
            }
        }
        Ok(self.live())
    }

    /// Re-evaluate the exact path using both principals' current ACLs. Reading
    /// and proposing both need read permission. Neither may write or submit.
    pub fn permits(
        &self,
        tx: &dyn Reads,
        depot: DepotId,
        branch: &str,
        path: &DepotPath,
        need: Level,
    ) -> lode_meta::Result<bool> {
        if need != Level::Read || !self.current(tx)? {
            return Ok(false);
        }
        let Some(rules) = Permissions::in_transaction(tx, depot)? else {
            return Ok(false);
        };
        let allowed = |c: &Caller| rules.depot(c, depot).level(branch, path) >= need;
        Ok(allowed(&self.owner) && self.agent.as_ref().is_none_or(allowed) && self.live())
    }
}

impl ModuleCtx {
    /// Resolve only exact, already-linked identities. The expiry comes from the
    /// original adapter decision, so time spent waiting for the request counts.
    pub async fn psina_work(
        &self,
        peer: &PsinaPeer,
        subject: &str,
        agent: Option<&str>,
        expires_at_ms: i64,
    ) -> ApiResult<PsinaWork> {
        if self.module_name() != "shelves"
            || !peer.work
            || !self
                .state
                .psina
                .as_ref()
                .is_some_and(|bridge| peer.bridge.ptr_eq(&Arc::downgrade(bridge)))
            || !peer.live(self.clock().now_ms(), expires_at_ms)
        {
            return Err(denied());
        }
        let peer = peer.clone();
        let clock = self.clock().clone();
        let subject = subject.to_owned();
        let agent = agent.map(str::to_owned);
        self.meta()
            .read(move |tx| {
                let Some(id) = tx.psina_principal(peer.installation(), &subject)? else {
                    return Ok(None);
                };
                let Some(p) = tx.principal(id)? else {
                    return Ok(None);
                };
                let owner = caller(tx, p)?;
                let agent = match agent {
                    Some(name) => {
                        let Some(p) = tx.principal_by_name(&name)? else {
                            return Ok(None);
                        };
                        if p.name != name {
                            return Ok(None);
                        }
                        Some(caller(tx, p)?)
                    }
                    None => None,
                };
                let work = PsinaWork {
                    owner,
                    agent,
                    peer,
                    subject,
                    mode: tx.psina_mode()?,
                    epoch: tx.access_epoch()?,
                    clock,
                    expires_at_ms,
                };
                Ok(work.current(tx)?.then_some(work))
            })
            .await?
            .ok_or_else(denied)
    }
}
