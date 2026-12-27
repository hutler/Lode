//! Exercise the real loopback extractor, module router and transactional shelf code.

use super::*;
use axum::extract::ConnectInfo;
use base64::Engine;
use lode_meta::PsinaMode;
use lode_server::{ClientInfo, Clock};
use std::io::Write;
use uuid::Uuid;

const WORK: &str = "/_psina/work";
const RECEIPT: &str = "/_psina/receipt";

async fn post(h: &H, uri: &str, body: &Value) -> (StatusCode, Value) {
    let path = std::env::var_os("LODE_PSINA_KEY_FILE").unwrap();
    let secret = std::fs::read_to_string(path).unwrap();
    let req = Request::post(uri)
        .extension(ConnectInfo(ClientInfo("127.0.0.1:19000".parse().unwrap())))
        .header("host", format!("127.0.0.1:{}", h.state.listening().port()))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {secret}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = lode_server::router(h.state.clone())
        .oneshot(req)
        .await
        .unwrap();
    let status = res.status();
    if status.is_success() {
        assert_eq!(res.headers()["cache-control"], "no-store");
    }
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn command(h: &H, propose: bool) -> Value {
    json!({
        "subject":"Subject", "agent": if propose { Some("bot") } else { None },
        "operation": if propose {"shelf.propose"} else {"revision.read"},
        "depot":"game", "branch":"main", "path":"a.txt", "revision":2,
        "request_id":Uuid::new_v4(), "decision_id":Uuid::new_v4(),
        "expires_at_ms":h.clock.now_ms() + 5000,
    })
}

fn run_in_child(test: &str) -> bool {
    // Configure the bridge in a fresh process, never mutating other tests' environment.
    if std::env::var_os("LODE_SHELF_CHILD").is_none() {
        let mut key = tempfile::NamedTempFile::new().unwrap();
        write!(
            key,
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        )
        .unwrap();
        key.flush().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env("LODE_SHELF_CHILD", "1")
            .env("LODE_PSINA_KEY_FILE", key.path().canonicalize().unwrap())
            .env("LODE_PSINA_PORT", "1")
            .env("LODE_PSINA_INSTALLATION", "site")
            .status()
            .unwrap();
        assert!(status.success());
        return true;
    }
    false
}

#[tokio::test]
async fn adapter_work() {
    if run_in_child("psina::adapter_work") {
        return;
    }
    let h = setup().await;
    h.principal("bot", "agent", &["read", "shelve"]).await;
    let bot = h
        .state
        .meta()
        .write(|tx| {
            let ana = tx.principal_by_name("ana")?.unwrap().id;
            let bob = tx.principal_by_name("bob")?.unwrap().id;
            tx.link_psina(ana, "site", "Subject")?;
            tx.link_psina(bob, "site", "Other")?;
            tx.set_psina_mode(PsinaMode::Pilot, &[ana, bob])?;
            Ok(tx.principal_by_name("bot")?.unwrap().id)
        })
        .await
        .unwrap();

    let read = command(&h, false);
    assert_eq!(
        h.send("POST", WORK, &h.admin, read.clone()).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (s, metadata) = post(&h, WORK, &read).await;
    assert_eq!(s, StatusCode::OK, "{metadata}");
    assert_eq!(metadata["object_id"], id(b"one\ntwo\n"));
    assert_eq!(metadata["path"], "a.txt");
    assert_eq!(metadata["revision"], 2);
    assert!(metadata.get("depot_id").is_none());
    assert!(metadata.get("shelf_id").is_none());
    assert_eq!(metadata["duplicate"], false);
    assert_eq!(post(&h, WORK, &read).await.1["duplicate"], true);

    for propose in [false, true] {
        let mut delegated = command(&h, propose);
        delegated["agent"] = json!("bot");
        delegated["installation_id"] = json!("site");
        delegated["depot_id"] = json!(game_id(&h).await);
        denied_read(&h, &delegated).await;
    }
    for (field, invalid) in [
        ("path", json!("secret")),
        ("path", json!("../a.txt")),
        ("path", json!("missing")),
        ("revision", json!(1)),
        ("branch", json!("other")),
        ("agent", Value::Null),
        ("subject", json!("subject")),
        ("subject", json!("Other")),
        ("operation", json!("shelf.submit")),
        ("changes", json!([])),
        ("decision_id", json!(Uuid::nil())),
        ("request_id", json!("not-an-id")),
        ("expires_at_ms", json!(h.clock.now_ms())),
        ("expires_at_ms", json!(h.clock.now_ms() + 5001)),
    ] {
        let mut invalid_command = command(&h, true);
        invalid_command[field] = invalid;
        assert!(
            post(&h, WORK, &invalid_command).await.0.is_client_error(),
            "{field}"
        );
    }
    assert!(h.events("shelf.created").await.is_empty());

    // Force the receipt insert to fail after creating the proposal and outbox row.
    let cmd = command(&h, true);
    let ticket = json!({"request_id":cmd["request_id"], "decision_id":cmd["decision_id"]});
    h.state
        .meta()
        .write(|tx| {
            tx.conn()
                .batch("CREATE UNIQUE INDEX mod_shelves_fail ON mod_shelves_psina_receipt ((1))")
        })
        .await
        .unwrap();
    assert!(!post(&h, WORK, &cmd).await.0.is_success());
    assert!(h.list(&h.admin, "").await.is_empty());
    assert!(h.events("shelf.created").await.is_empty());
    assert_eq!(post(&h, RECEIPT, &ticket).await.0, StatusCode::NOT_FOUND);
    h.state
        .meta()
        .write(|tx| tx.conn().batch("DROP INDEX mod_shelves_fail"))
        .await
        .unwrap();

    let (first, second) = tokio::join!(post(&h, WORK, &cmd), post(&h, WORK, &cmd));
    assert_eq!((first.0, second.0), (StatusCode::OK, StatusCode::OK));
    let answer = first.1;
    assert_ne!(answer["duplicate"], second.1["duplicate"]);
    assert_eq!(answer["receipt_id"], second.1["receipt_id"]);
    assert_eq!(answer["shelf_id"], second.1["shelf_id"]);
    let shelf = answer["shelf_id"].as_u64().unwrap();
    let (s, stored) = h.get(&h.admin, shelf, "").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(stored["owner"]["name"], "bot");
    assert_eq!(stored["agent_owner"], "ana");
    assert_eq!(stored["base_rev"], 2);
    assert_eq!(
        stored["changes"],
        json!([{"path":"a.txt","action":"delete","base_id":id(b"one\ntwo\n")}])
    );
    for (field, changed) in [
        ("path", json!("b.txt")),
        ("decision_id", json!(Uuid::new_v4())),
        ("request_id", json!(Uuid::new_v4())),
        ("operation", json!("revision.read")),
    ] {
        let mut altered = cmd.clone();
        altered[field] = changed;
        assert_eq!(
            post(&h, WORK, &altered).await.0,
            StatusCode::FORBIDDEN,
            "{field}"
        );
    }
    for (who, path) in [("bot", "b.txt"), ("ana", "secret/s.txt")] {
        h.acl(json!({"depot":"game","subject":{"kind":"user","name":who},
             "branch":"main","path":path,"effect":"deny","level":"read"}))
            .await;
        let mut restricted = command(&h, true);
        restricted["path"] = json!(path);
        assert_eq!(post(&h, WORK, &restricted).await.0, StatusCode::FORBIDDEN);
        restricted["operation"] = json!("revision.read");
        assert_eq!(post(&h, WORK, &restricted).await.0, StatusCode::FORBIDDEN);
    }

    h.state
        .meta()
        .write(move |tx| tx.set_principal_disabled(bot, true))
        .await
        .unwrap();
    assert_eq!(post(&h, WORK, &cmd).await.0, StatusCode::FORBIDDEN);
    h.clock.advance_ms(5000);
    assert_eq!(post(&h, WORK, &read).await.0, StatusCode::FORBIDDEN);
    let (s, receipt) = post(&h, RECEIPT, &ticket).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(receipt["receipt_id"], answer["receipt_id"]);
    assert_eq!(receipt["shelf_id"], shelf);
    assert!(receipt.get("path").is_none() && receipt.get("object_id").is_none());
    assert_eq!(h.list(&h.admin, "").await, vec![shelf]);
    assert_eq!(h.events("shelf.created").await.len(), 1);
    assert_eq!(h.head().await, 2);
}

async fn game_id(h: &H) -> i64 {
    h.state
        .meta()
        .read(|tx| Ok(tx.depot_by_name("game")?.unwrap().id.0))
        .await
        .unwrap()
}

async fn denied_read(h: &H, request: &Value) {
    let (status, body) = post(h, WORK, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for field in [
        "prefix_base64",
        "size",
        "object_id",
        "installation_id",
        "depot",
        "depot_id",
        "branch",
        "revision",
        "path",
        "receipt_id",
    ] {
        assert!(body.get(field).is_none(), "{field}");
    }
}

#[tokio::test]
async fn pinned_revision() {
    if run_in_child("psina::pinned_revision") {
        return;
    }
    let h = setup().await;
    h.state
        .meta()
        .write(|tx| {
            let ana = tx.principal_by_name("ana")?.unwrap().id;
            tx.link_psina(ana, "site", "Subject")?;
            tx.set_psina_mode(PsinaMode::Pilot, &[ana])
        })
        .await
        .unwrap();
    let original = game_id(&h).await;
    let content = b"one\ntwo\n";
    let pin = || {
        let mut read = command(&h, false);
        read["installation_id"] = json!("site");
        read["depot_id"] = json!(original);
        read
    };
    let first = pin();
    let (status, before) = post(&h, WORK, &first).await;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["object_id"], id(content));
    let mut downgrade = first.clone();
    for key in ["installation_id", "depot_id"] {
        downgrade.as_object_mut().unwrap().remove(key);
    }
    denied_read(&h, &downgrade).await;
    assert_eq!(h.commit(&[("a.txt", Some(content), Some(b"new"))]).await, 3);
    let mut again = pin();
    again["object_id"] = before["object_id"].clone();
    let (status, after) = post(&h, WORK, &again).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after["installation_id"], "site");
    assert_eq!(after["depot_id"], original);
    assert_eq!(after["depot"], "game");
    assert_eq!(after["branch"], "main");
    assert_eq!(after["revision"], 2);
    assert_eq!(after["path"], "a.txt");
    assert_eq!(after["object_id"], id(content));
    assert_eq!(after["size"], content.len());
    assert_eq!(
        after["prefix_base64"],
        base64::engine::general_purpose::STANDARD.encode(content)
    );

    // Use fresh decision IDs so a receipt collision cannot mask a bad binding.
    for (field, invalid) in [
        ("installation_id", json!("other")),
        ("depot_id", json!(0)),
        ("depot_id", json!(-1)),
        ("depot_id", json!(9_007_199_254_740_992_u64)),
        ("depot_id", json!(original.to_string())),
        ("depot_id", json!(original + 1)),
        ("object_id", json!(id(b"new"))),
        ("object_id", Value::Null),
        ("branch", json!("other")),
        ("operation", json!("path.read")),
        ("path", json!("../a.txt")),
    ] {
        let mut bad = pin();
        bad[field] = invalid;
        denied_read(&h, &bad).await;
    }
    for field in ["installation_id", "depot_id"] {
        let mut bad = pin();
        bad.as_object_mut().unwrap().remove(field);
        denied_read(&h, &bad).await;
        let mut null = command(&h, false);
        null[field] = Value::Null;
        denied_read(&h, &null).await;
    }
    let mut unbound = command(&h, false);
    unbound["object_id"] = json!(id(content));
    denied_read(&h, &unbound).await;

    // A cached preview or a receipt must not defeat a new ACL denial.
    h.acl(
        json!({"depot":"game","subject":{"kind":"user","name":"ana"},
        "branch":"main","path":"a.txt","effect":"deny","level":"read"}),
    )
    .await;
    denied_read(&h, &first).await;
    denied_read(&h, &pin()).await;

    // Recreate the same name, r2, path and bytes. Only the depot ID differs.
    let (s, _) = h
        .send(
            "DELETE",
            "/api/v1/admin/depots/game",
            &h.admin,
            json!({"confirm":"game","force":true}),
        )
        .await;
    assert!(s.is_success());
    denied_read(&h, &pin()).await;
    let (s, _) = h
        .send("POST", "/api/v1/depots", &h.admin, json!({"name":"game"}))
        .await;
    assert_eq!(s, StatusCode::CREATED);
    h.acl(
        json!({"depot":"game","subject":{"kind":"user","name":"ana"},
        "branch":"main","path":"**","effect":"allow","level":"read"}),
    )
    .await;
    assert_eq!(h.commit(&[("a.txt", None, Some(content))]).await, 2);
    let replacement = game_id(&h).await;
    assert_ne!(replacement, original);
    let mut stale = pin();
    stale["object_id"] = json!(id(content));
    denied_read(&h, &stale).await;
    denied_read(&h, &first).await;
    let mut fresh = pin();
    fresh["depot_id"] = json!(replacement);
    let (s, current) = post(&h, WORK, &fresh).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(current["depot_id"], replacement);
    assert_eq!(current["object_id"], before["object_id"]);

    // Two files with identical previews must still have distinct full IDs.
    let mut long = vec![b'x'; 65537];
    assert_eq!(h.commit(&[("a.txt", Some(content), Some(&long))]).await, 3);
    let mut large = pin();
    large["depot_id"] = json!(replacement);
    large["revision"] = json!(3);
    let (s, preview) = post(&h, WORK, &large).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(preview["object_id"], id(&long));
    assert_eq!(preview["size"], long.len());
    assert_eq!(
        preview["prefix_base64"],
        base64::engine::general_purpose::STANDARD.encode(&long[..65536])
    );
    long[65536] = b'y';
    let mut mismatch = pin();
    mismatch["depot_id"] = json!(replacement);
    mismatch["revision"] = json!(3);
    mismatch["object_id"] = json!(id(&long));
    denied_read(&h, &mismatch).await;
    h.clock.advance_ms(5000);
    denied_read(&h, &fresh).await;
}
