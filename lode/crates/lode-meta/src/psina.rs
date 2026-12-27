//! Explicit PSina identities. Changing the login policy never changes a Lode principal.

use std::collections::BTreeSet;

use crate::error::unique;
use crate::{vals, MetaError, PrincipalId, PrincipalKind, Reads, Result, TokenId, WriteTx};

#[cfg(test)]
mod tests;

/// Authentication policy for the whole database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsinaMode {
    /// Existing Lode authentication, including optional SSO.
    Standalone,
    /// Only the specified users and their agents require PSina.
    Pilot,
    /// No principal can use a legacy token, including unlinked principals.
    Managed,
}

impl PsinaMode {
    /// Stable spelling used in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standalone => "standalone",
            Self::Pilot => "pilot",
            Self::Managed => "managed",
        }
    }
}

/// A permanent one-to-one binding to an existing Lode user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsinaLink {
    /// Installation id, compared exactly.
    pub installation: String,
    /// Opaque subject, independent of login name and SSO identity.
    pub subject: String,
    /// Original user id for authorship and authorization.
    pub principal_id: PrincipalId,
}

/// Origin of a Lode token issued by a PSina exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsinaToken {
    /// Installation of the linked user.
    pub installation: String,
    /// Exact linked subject.
    pub subject: String,
    /// Session that authorized the exchange.
    pub session_id: String,
}

fn validate_id(value: &str) -> Result<()> {
    if !(1..=255).contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(MetaError::BadValue("invalid PSina identifier".into()));
    }
    Ok(())
}

impl WriteTx<'_> {
    /// Serialize policy changes, token exchanges and logout even across Postgres connections.
    fn lock_psina(&self) -> Result<()> {
        self.conn()
            .execute("UPDATE psina_state SET mode = mode WHERE id = 1", vals![])?;
        Ok(())
    }

    /// Binds an existing active user. Repeating the same binding is harmless.
    /// No login, email or legacy SSO lookup is involved.
    pub fn link_psina(
        &self,
        principal: PrincipalId,
        installation: &str,
        subject: &str,
    ) -> Result<()> {
        validate_id(installation)?;
        validate_id(subject)?;
        self.lock_psina()?;
        self.principal(principal)?
            .filter(|p| p.kind == PrincipalKind::User && !p.disabled && p.deleted_at.is_none())
            .ok_or_else(|| MetaError::NotFound("active Lode user".into()))?;
        if let Some(link) = self.psina_link(principal)? {
            if link.installation == installation && link.subject == subject {
                return Ok(());
            }
            return Err(MetaError::AlreadyExists("PSina link".into()));
        }
        match self.psina_installation()? {
            Some(bound) if bound != installation => {
                return Err(MetaError::AlreadyExists("PSina installation".into()))
            }
            None => {
                self.conn().execute(
                    "UPDATE psina_state SET installation = ?1 WHERE id = 1",
                    vals![installation],
                )?;
            }
            _ => {}
        }
        self.conn()
            .execute(
                "INSERT INTO psina_link (principal_id, installation, subject) VALUES (?1, ?2, ?3)",
                vals![principal.0, installation, subject],
            )
            .map_err(unique("PSina subject"))?;
        self.bump_access_epoch()
    }

    /// Sets the whole pilot roster together with the policy. Erases old credentials
    /// on both sides of the transition, including agents owned by affected users.
    /// No-op retries preserve current sessions.
    pub fn set_psina_mode(&self, mode: PsinaMode, pilot: &[PrincipalId]) -> Result<()> {
        let next: BTreeSet<_> = pilot.iter().copied().collect();
        if (mode == PsinaMode::Pilot) == pilot.is_empty() || next.len() != pilot.len() {
            return Err(MetaError::BadValue("invalid PSina pilot roster".into()));
        }
        self.lock_psina()?;
        if mode != PsinaMode::Standalone && self.psina_installation()?.is_none() {
            return Err(MetaError::NotFound("PSina installation".into()));
        }
        for &id in &next {
            if self.psina_link(id)?.is_none() {
                return Err(MetaError::NotFound("PSina pilot link".into()));
            }
        }
        let previous = self.psina_mode()?;
        let old: BTreeSet<_> = self
            .conn()
            .query("SELECT principal_id FROM psina_pilot", vals![], |r| {
                Ok(PrincipalId(r.get(0)?))
            })?
            .into_iter()
            .collect();
        if previous == mode && old == next {
            return Ok(());
        }
        if previous == PsinaMode::Managed || mode == PsinaMode::Managed {
            self.conn().execute("DELETE FROM token", vals![])?;
        } else {
            for id in old.symmetric_difference(&next) {
                self.conn().execute(
                    "DELETE FROM token WHERE principal_id = ?1 \
                     OR principal_id IN (SELECT id FROM principal WHERE owner_id = ?1)",
                    vals![id.0],
                )?;
            }
        }
        self.conn().execute("DELETE FROM psina_pilot", vals![])?;
        for id in next {
            self.conn().execute(
                "INSERT INTO psina_pilot (principal_id) VALUES (?1)",
                vals![id.0],
            )?;
        }
        self.conn().execute(
            "UPDATE psina_state SET mode = ?1 WHERE id = 1",
            vals![mode.as_str()],
        )?;
        self.bump_access_epoch()
    }

    /// Records a verified exchange in the same transaction as token creation.
    /// The caller must propagate any error to roll the new token back.
    pub fn mark_psina_token(
        &self,
        token: TokenId,
        installation: &str,
        subject: &str,
        session_id: &str,
    ) -> Result<()> {
        validate_id(session_id)?;
        self.lock_psina()?;
        let id = self
            .psina_principal(installation, subject)?
            .ok_or_else(|| MetaError::NotFound("active PSina link".into()))?;
        if !self.psina_managed(id)? {
            return Err(MetaError::BadValue("user outside PSina policy".into()));
        }
        let n = self
            .conn()
            .execute(
                "INSERT INTO psina_token (token_id, principal_id, session_id) \
                 SELECT id, principal_id, ?3 FROM token WHERE id = ?1 AND principal_id = ?2 \
                 AND NOT EXISTS (SELECT 1 FROM psina_revoked_session WHERE session_id = ?3) \
                 AND NOT EXISTS (SELECT 1 FROM psina_token \
                                 WHERE session_id = ?3 AND principal_id <> ?2)",
                vals![token.0, id.0, session_id],
            )
            .map_err(unique("PSina token"))?;
        if n == 0 {
            return Err(MetaError::BadValue(
                "invalid token or revoked PSina session".into(),
            ));
        }
        Ok(())
    }

    /// Stops every exchange of this session, including delayed exchanges arriving
    /// after logout. Other sessions of the same principal remain valid.
    pub fn revoke_psina_session(&self, installation: &str, session_id: &str) -> Result<()> {
        validate_id(session_id)?;
        self.lock_psina()?;
        if self.psina_installation()?.as_deref() != Some(installation) {
            return Err(MetaError::NotFound("PSina installation".into()));
        }
        self.conn().execute(
            "INSERT INTO psina_revoked_session (installation, session_id) \
             VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            vals![installation, session_id],
        )?;
        self.conn().execute(
            "DELETE FROM token WHERE id IN (SELECT token_id FROM psina_token WHERE session_id = ?1)",
            vals![session_id],
        )?;
        Ok(())
    }
}
