//! Exercise the public router and a real loopback callback without changing process env.
use std::sync::{Arc, OnceLock};

use axum::body::{to_bytes, Body};
use axum::extract::ConnectInfo;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use lode_proto::consts::paths;
use tower::ServiceExt;

use super::*;

const START: i64 = 1_800_000_000_000;
const LOCAL: &str = "127.0.0.1:19000";

async fn setup() -> (tempfile::TempDir, AppState, crate::ManualClock, String) {
    let dir = tempfile::tempdir().unwrap();
    let report = crate::init(dir.path()).await.unwrap();
    let clock = crate::ManualClock::new(START);
    let mut state = crate::open_state(
        crate::ServerConfig::with_data_dir(dir.path()),
        Arc::new(clock.clone()),
        vec![],
    )
    .await
    .unwrap();
    state.psina = Some(Arc::new(
        Bridge::new("site".into(), 1, &"ab".repeat(32)).unwrap(),
    ));
    (dir, state, clock, report.admin_token)
}

fn request(state: &AppState, body: Value, remote: &str) -> Request {
    Request::post("/_psina")
        .header(header::HOST, state.listening().to_string())
        .header(header::AUTHORIZATION, format!("Bearer {}", "ab".repeat(32)))
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(crate::ClientInfo(remote.parse().unwrap())))
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn send(state: &AppState, request: Request) -> (StatusCode, Value) {
    let response = crate::router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 8192).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn command(state: &AppState, body: Value) -> Value {
    let (status, result) = send(state, request(state, body, LOCAL)).await;
    assert_eq!(status, StatusCode::OK);
    result
}

async fn get(state: &AppState, path: &str, token: &str) -> StatusCode {
    let request = Request::get(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    send(state, request).await.0
}

#[tokio::test]
async fn adapter_requires_a_direct_authenticated_loopback_connection() {
    let (_dir, state, _, token) = setup().await;
    let identify = json!({"action":"identify","token":token});
    let mut wrong = request(&state, identify.clone(), LOCAL);
    wrong
        .headers_mut()
        .insert(header::AUTHORIZATION, "Bearer wrong".parse().unwrap());
    let mut proxy = request(&state, identify.clone(), LOCAL);
    proxy
        .headers_mut()
        .insert("x-forwarded-for", "127.0.0.1".parse().unwrap());
    let mut cross_site = request(&state, identify.clone(), LOCAL);
    cross_site
        .headers_mut()
        .insert(header::ORIGIN, "https://other.example".parse().unwrap());
    let mut wrong_host = request(&state, identify.clone(), LOCAL);
    wrong_host
        .headers_mut()
        .insert(header::HOST, "other.example".parse().unwrap());
    for req in [
        wrong,
        proxy,
        cross_site,
        wrong_host,
        request(&state, identify.clone(), "192.0.2.20:19000"),
    ] {
        let (status, body) = send(&state, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(!body.to_string().contains(&token));
    }
    let id = command(&state, identify).await["principal_id"]
        .as_i64()
        .unwrap();
    let agent = state
        .meta()
        .write(move |tx| {
            tx.create_principal(
                &lode_meta::NewPrincipal {
                    name: "bot".into(),
                    kind: PrincipalKind::Agent,
                    owner_id: Some(PrincipalId(id)),
                    display_name: None,
                    password_hash: None,
                },
                START,
            )
        })
        .await
        .unwrap();
    let issue =
        || crate::auth::issue_token(&state, agent, "bot".into(), vec![SCOPE_READ.into()], None);
    let (bot, _) = issue().await.unwrap();
    for body in [
        json!({"action":"identify","token":bot}),
        json!({"action":"link","principal_id":agent.0,"subject":"bot"}),
    ] {
        assert_eq!(
            send(&state, request(&state, body, LOCAL)).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    command(
        &state,
        json!({"action":"link","principal_id":id,"subject":"Alice"}),
    )
    .await;
    command(&state, json!({"action":"mode","mode":"pilot","pilot":[id]})).await;
    assert!(issue().await.is_err());
    assert!(authenticate(&state, &bot).await.is_err());
    assert!(authenticate(&state, &token).await.is_err());
    let mismatched = json!({"action":"session","subject":"alice","session_id":"abc"});
    assert_eq!(
        send(&state, request(&state, mismatched, LOCAL)).await.0,
        StatusCode::UNAUTHORIZED
    );
}

async fn callback(
    headers: HeaderMap,
    State(first): State<Arc<OnceLock<String>>>,
    raw: String,
) -> Json<Value> {
    assert!(!headers.contains_key(header::AUTHORIZATION));
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[0xab; 32]);
    let signature = key_bytes(headers["x-lode-psina-signature"].to_str().unwrap()).unwrap();
    hmac::verify(&key, format!("request\n{raw}").as_bytes(), &signature).unwrap();
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["subject"], "user");
    assert_eq!(body["path"], paths::WHOAMI);
    assert_eq!(body["method"], "GET");
    assert!(body["token_id"].is_number() && body["nonce"].is_string());
    // Replay the first positive answer for every later request.
    let proof = first.get_or_init(|| {
        use std::fmt::Write;
        let mut hex = String::new();
        for b in hmac::sign(&key, format!("allow\n{raw}").as_bytes()).as_ref() {
            write!(hex, "{b:02x}").unwrap();
        }
        hex
    });
    Json(json!({"allow":true,"proof":proof}))
}

#[tokio::test]
async fn managed_requests_require_a_fresh_signed_decision_and_live_session() {
    let (_dir, mut state, clock, admin) = setup().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    state.psina = Some(Arc::new(
        Bridge::new("site".into(), port, &"ab".repeat(32)).unwrap(),
    ));
    let app = Router::new()
        .route("/authorize", post(callback))
        .with_state(Arc::new(OnceLock::new()));
    let service = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let id =
        command(&state, json!({"action":"identify","token":admin})).await["principal_id"].clone();
    command(
        &state,
        json!({"action":"link","principal_id":id,"subject":"user"}),
    )
    .await;
    command(&state, json!({"action":"mode","mode":"managed"})).await;
    let issue = json!({"action":"session","subject":"user","session_id":"sid"});
    let session = command(&state, issue.clone()).await;
    assert_eq!(session["scopes"], json!(["read"]));
    assert_eq!(session["expires_at_ms"], START + 300_000);
    let bearer = session["token"].as_str().unwrap();
    assert!(authenticate(&state, bearer).await.is_err());
    assert_eq!(
        get(&state, paths::ADMIN_PRINCIPALS, bearer).await,
        StatusCode::UNAUTHORIZED
    );
    let mut offline = state.clone();
    offline.psina = None;
    // Simulate an unmarked row surviving a cutover. The mode still applies
    // even when a server restarts without its local adapter configuration.
    let legacy = generate_token(&mut rand::rngs::OsRng);
    let legacy_hash = hash_token(&legacy);
    let owner = PrincipalId(id.as_i64().unwrap());
    state
        .meta()
        .write(move |tx| {
            tx.create_token(
                owner,
                "legacy",
                &legacy_hash,
                &[SCOPE_READ.into()],
                None,
                START,
            )
        })
        .await
        .unwrap();
    assert_eq!(
        get(&state, paths::WHOAMI, &legacy).await,
        StatusCode::UNAUTHORIZED
    );
    for token in [&admin[..], bearer, &legacy[..]] {
        assert_eq!(
            get(&offline, paths::WHOAMI, token).await,
            StatusCode::UNAUTHORIZED
        );
    }
    clock.advance_ms(300_000);
    assert_eq!(
        get(&state, paths::WHOAMI, bearer).await,
        StatusCode::UNAUTHORIZED
    );
    clock.set_ms(START);
    assert_eq!(get(&state, paths::WHOAMI, bearer).await, StatusCode::OK);
    assert_eq!(
        get(&state, paths::WHOAMI, bearer).await,
        StatusCode::UNAUTHORIZED
    );
    service.abort();
    let _ = service.await;
    assert_eq!(
        get(&state, paths::WHOAMI, bearer).await,
        StatusCode::UNAUTHORIZED
    );
    command(&state, json!({"action":"revoke","session_id":"sid"})).await;
    assert_eq!(
        send(&state, request(&state, issue, LOCAL)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let hash = hash_token(bearer);
    assert!(state
        .meta()
        .read(move |tx| tx.token_by_hash(&hash))
        .await
        .unwrap()
        .is_none());
    command(&state, json!({"action":"mode","mode":"standalone"})).await;
    assert!(authenticate(&state, &admin).await.is_err());
}
