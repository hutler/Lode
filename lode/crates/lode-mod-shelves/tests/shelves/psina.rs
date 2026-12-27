//! Exercise the real loopback extractor, module router and transactional shelf code.

use super::*;
use axum::extract::ConnectInfo;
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

#[tokio::test]
async fn adapter_work() {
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
            .args(["--exact", "psina::adapter_work"])
            .env("LODE_SHELF_CHILD", "1")
            .env("LODE_PSINA_KEY_FILE", key.path().canonicalize().unwrap())
            .env("LODE_PSINA_PORT", "1")
            .env("LODE_PSINA_INSTALLATION", "site")
            .status()
            .unwrap();
        assert!(status.success());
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
    assert!(metadata.get("shelf_id").is_none());
    assert_eq!(metadata["duplicate"], false);
    assert_eq!(post(&h, WORK, &read).await.1["duplicate"], true);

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
