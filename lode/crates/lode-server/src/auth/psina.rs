//! Same-host adapter. Managed membership and session revocation live in metadata:
//! removing the adapter configuration must never turn local sign-in back on.

use std::{env, fs, path::PathBuf, time::Duration};

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum::Json;
use lode_core::ErrorCode;
use lode_meta::{PrincipalId, PrincipalKind, PrincipalRow, PsinaMode, PsinaToken, Reads, TokenId};
use ring::hmac;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    authenticate, ct_eq, generate_token, hash_token, random_verifier, ClientAddr, SCOPE_READ,
};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const LIFETIME_MS: i64 = 300_000;

#[cfg(test)]
mod tests;

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Unauthenticated, "adapter request denied")
}

/// A marked token is usable only for its immutable, exact user binding.
pub(super) fn linked(
    tx: &impl Reads,
    user: &PrincipalRow,
    token: &PsinaToken,
) -> lode_meta::Result<bool> {
    Ok(user.kind == PrincipalKind::User
        && tx.psina_link(user.id)?.is_some_and(|link| {
            link.principal_id == user.id
                && link.installation == token.installation
                && link.subject == token.subject
        }))
}

fn identifier(id: &str) -> bool {
    (1..=255).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_graphic())
}

fn key_bytes(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return None;
    }
    let mut result = [0; 32];
    for (i, byte) in result.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(result)
}

/// Local trust configuration. Deliberately does not implement Debug.
pub(crate) struct Bridge {
    installation: String,
    bearer: String,
    key: hmac::Key,
    callback: String,
    client: reqwest::Client,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    allow: bool,
    proof: String,
}

impl Bridge {
    /// An absent or unusable key disables both the bridge and managed tokens.
    pub(crate) fn from_env() -> Option<Self> {
        let path = PathBuf::from(env::var_os("LODE_PSINA_KEY_FILE")?);
        let port = env::var("LODE_PSINA_PORT").ok()?.parse().ok()?;
        let installation = env::var("LODE_PSINA_INSTALLATION").ok()?;
        let meta = fs::symlink_metadata(&path).ok()?;
        if !path.is_absolute() || !meta.is_file() || meta.len() > 66 {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return None;
            }
        }
        let secret = fs::read_to_string(path).ok()?;
        Self::new(installation, port, secret.trim_end_matches(['\r', '\n']))
    }

    pub(crate) fn new(installation: String, port: u16, secret: &str) -> Option<Self> {
        if !identifier(&installation) || port == 0 {
            return None;
        }
        Some(Self {
            installation,
            bearer: format!("Bearer {secret}"),
            key: hmac::Key::new(hmac::HMAC_SHA256, &key_bytes(secret)?),
            callback: format!("http://127.0.0.1:{port}/authorize"),
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(2))
                .pool_max_idle_per_host(0)
                .build()
                .ok()?,
        })
    }

    fn authentic(&self, headers: &HeaderMap, port: u16) -> bool {
        let one = |name| headers.get_all(name).iter().count() == 1;
        one(header::AUTHORIZATION)
            && headers
                .get(header::AUTHORIZATION)
                .is_some_and(|v| ct_eq(v.as_bytes(), self.bearer.as_bytes()))
            && one(header::HOST)
            && headers
                .get(header::HOST)
                .is_some_and(|v| v.as_bytes() == format!("127.0.0.1:{port}").as_bytes())
            && headers
                .get(header::CONTENT_TYPE)
                .is_some_and(|v| v == "application/json")
            && !headers.keys().any(|k| {
                let name = k.as_str();
                name.starts_with("x-forwarded")
                    || name.starts_with("proxy-")
                    || matches!(
                        name,
                        "origin" | "cookie" | "forwarded" | "via" | "x-real-ip"
                    )
            })
    }

    /// The callback carries neither bearer token. A fresh nonce binds the signed
    /// answer to this invocation even if another process takes the local port.
    pub(super) async fn authorize(
        &self,
        marker: &PsinaToken,
        user: PrincipalId,
        id: TokenId,
    ) -> bool {
        if self.installation != marker.installation {
            return false;
        }
        let raw = json!({
            "installation": self.installation, "subject": marker.subject,
            "session_id": marker.session_id, "principal_id": user.0, "token_id": id.0,
            "method": "GET", "path": lode_proto::consts::paths::WHOAMI, "nonce": random_verifier()
        })
        .to_string();
        self.check(&raw).await.is_some()
    }

    async fn check(&self, raw: &str) -> Option<()> {
        use std::fmt::Write;
        let tag = hmac::sign(&self.key, format!("request\n{raw}").as_bytes());
        let mut signature = String::with_capacity(64);
        for b in tag.as_ref() {
            write!(signature, "{b:02x}").ok()?;
        }
        let mut response = self
            .client
            .post(&self.callback)
            .header("x-lode-psina-signature", signature)
            .header(header::CONTENT_TYPE, "application/json")
            .body(raw.to_owned())
            .send()
            .await
            .ok()?;
        if response.status() != reqwest::StatusCode::OK {
            return None;
        }
        let mut body = Vec::new();
        while let Some(bytes) = response.chunk().await.ok()? {
            if body.len() + bytes.len() > 1024 {
                return None;
            }
            body.extend_from_slice(&bytes);
        }
        let decision: Decision = serde_json::from_slice(&body).ok()?;
        if !decision.allow {
            return None;
        }
        hmac::verify(
            &self.key,
            format!("allow\n{raw}").as_bytes(),
            &key_bytes(&decision.proof)?,
        )
        .ok()
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Command {
    Identify {
        token: String,
    },
    Link {
        principal_id: i64,
        subject: String,
    },
    Mode {
        mode: String,
        #[serde(default)]
        pilot: Vec<i64>,
    },
    Session {
        subject: String,
        session_id: String,
    },
    Revoke {
        session_id: String,
    },
}

/// Authenticate the private adapter before reading any command or work payload.
pub(crate) fn adapter_identity<'a>(
    state: &'a AppState,
    ClientAddr(addr): ClientAddr,
    headers: &HeaderMap,
    uri: &axum::http::Uri,
) -> ApiResult<&'a str> {
    let adapter = state.psina.as_ref().ok_or_else(denied)?;
    if !addr.is_some_and(|ip| ip.is_loopback())
        || !adapter.authentic(headers, state.listening().port())
        || uri.authority().is_some()
        || uri.query().is_some()
    {
        return Err(denied());
    }
    Ok(&adapter.installation)
}

/// Accept commands only on a direct loopback connection with the independent
/// adapter credential. Parse after authentication and never echo rejected data.
pub(super) async fn bridge(
    State(state): State<AppState>,
    addr: ClientAddr,
    request: Request,
) -> ApiResult<Response> {
    let installation = adapter_identity(&state, addr, request.headers(), request.uri())?;
    let bytes = axum::body::to_bytes(request.into_body(), 16 * 1024)
        .await
        .map_err(|_| denied())?;
    let command = serde_json::from_slice(&bytes).map_err(|_| denied())?;
    let result = execute(&state, installation.to_owned(), command).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}

async fn execute(state: &AppState, installation: String, command: Command) -> ApiResult<Value> {
    if let Command::Identify { token } = command {
        let caller = authenticate(state, &token).await.map_err(|_| denied())?;
        if caller.principal.kind != PrincipalKind::User {
            return Err(denied());
        }
        return Ok(json!({"principal_id": caller.principal.id.0}));
    }
    let now = state.clock().now_ms();
    state
        .meta()
        .write(move |tx| dispatch(tx, installation, command, now))
        .await
        .map_err(|_| denied())?
        .ok_or_else(denied)
}

fn dispatch(
    tx: &lode_meta::WriteTx<'_>,
    installation: String,
    command: Command,
    now: i64,
) -> lode_meta::Result<Option<Value>> {
    if tx.psina_installation()?.is_some_and(|i| i != installation) {
        return Ok(None);
    }
    match command {
        Command::Link {
            principal_id,
            subject,
        } if identifier(&subject) => {
            let user = PrincipalId(principal_id);
            tx.link_psina(user, &installation, &subject)?;
        }
        Command::Mode { mode, pilot } => {
            let mode = match mode.as_str() {
                "standalone" if pilot.is_empty() => PsinaMode::Standalone,
                "pilot" if !pilot.is_empty() => PsinaMode::Pilot,
                "managed" if pilot.is_empty() => PsinaMode::Managed,
                _ => return Ok(None),
            };
            let members = pilot.into_iter().map(PrincipalId).collect::<Vec<_>>();
            tx.set_psina_mode(mode, &members)?;
        }
        Command::Session {
            subject,
            session_id,
        } if identifier(&session_id) && identifier(&subject) => {
            let Some(user) = tx.psina_principal(&installation, &subject)? else {
                return Ok(None);
            };
            if !tx.psina_managed(user)? {
                return Ok(None);
            }
            let token = generate_token(&mut rand::rngs::OsRng);
            let scopes = [SCOPE_READ.to_owned()];
            let expires = now.saturating_add(LIFETIME_MS);
            let id = tx.create_token(
                user,
                "PSina",
                &hash_token(&token),
                &scopes,
                Some(expires),
                now,
            )?;
            tx.mark_psina_token(id, &installation, &subject, &session_id)?;
            return Ok(Some(json!({
                "principal_id": user.0, "token": token, "token_id": id.0,
                "scopes": scopes, "expires_at_ms": expires
            })));
        }
        Command::Revoke { session_id } if identifier(&session_id) => {
            tx.revoke_psina_session(&installation, &session_id)?;
        }
        _ => return Ok(None),
    }
    Ok(Some(json!({"ok":true})))
}
