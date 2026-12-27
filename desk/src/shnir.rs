//! A Shnir launch contains one opaque ID. Only a local, operator provisioned
//! binding can select the HTTPS host. Never treat a launch as a workspace link.
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{header, redirect, Client, StatusCode, Url};
use serde::Deserialize;

const MAX_SAFE: u64 = (1 << 53) - 1;
const MAX_RESPONSE: usize = 96 * 1024;
const MAX_PREVIEW: usize = 65536;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Failure {
    Unsupported,
    SignIn,
    Denied,
}

impl Failure {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Unsupported => "Shnir previews are unavailable. Ask your administrator to check the Desk profile and the Lode host.",
            Self::SignIn => "Sign in to the configured Lode server with PSina, then open the card again in Shnir.",
            Self::Denied => "Could not verify access to this revision. Check your connection and permissions, then open the card again in Shnir.",
        }
    }
}

fn hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(crate) fn launch(text: &str) -> Option<Result<String, Failure>> {
    const SCHEME: &str = "lode://shnir/";
    let prefix = text.get(..SCHEME.len())?;
    if !prefix.eq_ignore_ascii_case(SCHEME) {
        return None;
    }
    let id = &text[SCHEME.len()..];
    // Ordinary links to a server actually named "shnir" still use the
    // regular parser. A malformed launch must not echo a query or a path.
    if id.split_once('/').is_some_and(|(first, _)| !hex(first, 32))
        && crate::links::parse(text).is_ok()
    {
        return None;
    }
    Some(if hex(id, 32) {
        Ok(id.to_owned())
    } else {
        Err(Failure::Denied)
    })
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    v: u32,
    pub(crate) origin: String,
    installation_id: String,
    project_id: String,
    local_project: String,
    depot_id: u64,
    branch: String,
    ca_pem: Option<String>,
}

fn path(s: &str) -> bool {
    s.len() <= 4096
        && !s.contains(['#', '%'])
        && lode_core::DepotPath::parse(s).is_ok_and(|p| p.as_str() == s)
}

impl Binding {
    pub(crate) fn load(dir: &Path) -> Result<Self, Failure> {
        let file = std::fs::File::open(dir.join("shnir.json")).map_err(|_| Failure::Unsupported)?;
        let mut bytes = Vec::new();
        file.take(32769)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::Unsupported)?;
        if bytes.len() > 32768 {
            return Err(Failure::Unsupported);
        }
        let b: Self = serde_json::from_slice(&bytes).map_err(|_| Failure::Unsupported)?;
        let url = Url::parse(&b.origin).map_err(|_| Failure::Unsupported)?;
        if b.v != 1
            || url.scheme() != "https"
            || url.port() == Some(0)
            || url.origin().ascii_serialization() != b.origin
            || !(1..=MAX_SAFE).contains(&b.depot_id)
            || [&b.installation_id, &b.project_id, &b.local_project]
                .iter()
                .any(|id| {
                    id.is_empty()
                        || id.len() > 512
                        || id.chars().any(|c| c.is_control() || c.is_whitespace())
                })
            || !path(&b.branch)
            || !path(&b.local_project)
            || b.local_project.contains('/')
        {
            return Err(Failure::Unsupported);
        }
        Ok(b)
    }

    pub(crate) async fn read(&self, id: &str, token: &str) -> Result<Preview, Failure> {
        if !hex(id, 32) {
            return Err(Failure::Denied);
        }
        let mut builder = Client::builder()
            .https_only(true)
            .redirect(redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(5));
        if let Some(pem) = &self.ca_pem {
            let ca =
                reqwest::Certificate::from_pem(pem.as_bytes()).map_err(|_| Failure::Unsupported)?;
            builder = builder
                .tls_built_in_root_certs(false)
                .add_root_certificate(ca);
        }
        let mut response = builder
            .build()
            .map_err(|_| Failure::Unsupported)?
            .post(format!("{}/linked/{id}", self.origin))
            .bearer_auth(token)
            .header(header::CACHE_CONTROL, "no-store")
            .send()
            .await
            .map_err(|_| Failure::Denied)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED => return Err(Failure::SignIn),
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => {
                return Err(Failure::Unsupported)
            }
            _ => return Err(Failure::Denied),
        }
        let headers = response.headers();
        if headers
            .get(header::CACHE_CONTROL)
            .is_none_or(|v| v != "no-store")
            || headers
                .get(header::CONTENT_TYPE)
                .is_none_or(|v| v != "application/json")
            || response
                .content_length()
                .is_some_and(|n| n > MAX_RESPONSE as u64)
        {
            return Err(Failure::Denied);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Denied)? {
            if chunk.len() > MAX_RESPONSE - body.len() {
                return Err(Failure::Denied);
            }
            body.extend_from_slice(&chunk);
        }
        self.decode(id, &body).ok_or(Failure::Denied)
    }

    fn decode(&self, id: &str, bytes: &[u8]) -> Option<Preview> {
        let r: Reply = serde_json::from_slice(bytes).ok()?;
        if r.v != 1
            || r.id != id
            || r.installation_id != self.installation_id
            || r.project_id != self.project_id
            || r.local_project != self.local_project
            || r.depot_id != self.depot_id
            || r.branch != self.branch
            || !(1..=MAX_SAFE).contains(&r.revision)
            || r.size > MAX_SAFE
            || !path(&r.path)
            || !hex(&r.object_id, 64)
            || r.prefix_base64.len() > 87384
        {
            return None;
        }
        let data = STANDARD.decode(r.prefix_base64).ok()?;
        if data.len() as u64 != r.size.min(MAX_PREVIEW as u64) {
            return None;
        }
        Some(Preview {
            title: format!("{} / {}  ·  r{}", r.local_project, r.branch, r.revision),
            path: r.path,
            object: r.object_id,
            size: format!("{} of {} bytes", data.len(), r.size),
            content: display(&data, r.size > MAX_PREVIEW as u64),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    v: u32,
    id: String,
    installation_id: String,
    project_id: String,
    local_project: String,
    depot_id: u64,
    branch: String,
    revision: u64,
    path: String,
    object_id: String,
    size: u64,
    prefix_base64: String,
}

pub(crate) struct Preview {
    pub(crate) title: String,
    pub(crate) path: String,
    pub(crate) object: String,
    pub(crate) size: String,
    pub(crate) content: String,
}

fn display(data: &[u8], truncated: bool) -> String {
    if data.is_empty() {
        return "Empty file".into();
    }
    let text = match std::str::from_utf8(data) {
        Ok(s) => Some(s),
        Err(e) if truncated && e.error_len().is_none() => {
            std::str::from_utf8(&data[..e.valid_up_to()]).ok()
        }
        _ => None,
    };
    if let Some(s) = text.filter(|s| {
        !s.chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    }) {
        return s.to_owned();
    }
    // Never open a file externally or interpret active content.
    let mut out = String::from("Binary preview (hex)\n");
    for row in data.chunks(16) {
        use std::fmt::Write;
        for b in row {
            let _ = write!(out, "{b:02x} ");
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::fs;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn launch_is_opaque_and_never_chooses_a_host() {
        assert_eq!(launch(&format!("lode://shnir/{ID}")), Some(Ok(ID.into())));
        assert_eq!(launch("lode://shnir/game/r1"), None);
        assert_eq!(launch("lode://other/game/a.txt@2"), None);
        for id in [
            "",
            "hi",
            &ID.to_uppercase(),
            &format!("{ID}?token=private"),
            &format!("{ID}/r4"),
            &format!("{ID}#fragment"),
            &format!("{ID}%2fpath"),
        ] {
            assert_eq!(
                launch(&format!("lode://shnir/{id}")),
                Some(Err(Failure::Denied))
            );
        }
    }

    fn profile() -> Value {
        json!({"v":1, "origin":"https://lode.example.test:8448", "installation_id":"src",
            "project_id":"tide","local_project":"game","depot_id":17,"branch":"main"})
    }

    #[test]
    fn require_local_https_binding_before_opening_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let write = |v: Value| {
            fs::write(dir.path().join("shnir.json"), v.to_string()).unwrap();
            Binding::load(dir.path()).is_ok()
        };
        assert!(Binding::load(dir.path()).is_err());
        assert!(write(profile()));
        for (field, invalid) in [
            ("origin", json!("http://127.0.0.1")),
            ("origin", json!("https://user@site")),
            ("origin", json!("https://site/extra")),
            ("origin", json!("https://site?next=evil")),
            ("token", json!("no")),
            ("v", json!(2)),
            ("depot_id", json!(0)),
            ("branch", json!("../x")),
        ] {
            let mut p = profile();
            p[field] = invalid;
            assert!(!write(p));
        }
    }

    #[test]
    fn check_every_binding_and_bound_preview_before_display() {
        let b: Binding = serde_json::from_value(profile()).unwrap();
        let mut reply = profile();
        reply.as_object_mut().unwrap().remove("origin");
        let fields = json!({"id":ID,"revision":2,"path":"a/rock.txt","size":3,
            "object_id":"a".repeat(64),"prefix_base64":"YWJj"});
        reply
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let preview = |v: &Value| b.decode(ID, &serde_json::to_vec(v).unwrap());
        assert_eq!(preview(&reply).unwrap().content, "abc");
        for (k, v) in [
            ("id", json!("b".repeat(32))),
            ("v", json!(2)),
            ("installation_id", json!("other")),
            ("project_id", json!("elsewhere")),
            ("local_project", json!("tools")),
            ("depot_id", json!(18)),
            ("branch", json!("next")),
            ("revision", json!(0)),
            ("revision", json!(MAX_SAFE + 1)),
            ("path", json!("../private")),
            ("path", json!("x\\y")),
            ("path", json!("a/b%2ftxt")),
            ("object_id", json!("a".repeat(63))),
            ("size", json!(4)),
            ("prefix_base64", json!("%%%")),
            ("origin", json!("https://malicious.test")),
        ] {
            let mut changed = reply.clone();
            changed[k] = v;
            assert!(preview(&changed).is_none(), "{k}");
        }
        reply["size"] = json!(65537);
        reply["prefix_base64"] = json!(STANDARD.encode(vec![b'x'; 65536]));
        assert_eq!(preview(&reply).unwrap().content.len(), 65536);
        reply["prefix_base64"] = json!(STANDARD.encode(vec![b'x'; 65537]));
        assert!(preview(&reply).is_none());
        assert!(display(b"\xff\0", false).starts_with("Binary preview"));
        assert_eq!(display(b"ok\xe2", true), "ok");
    }
}
