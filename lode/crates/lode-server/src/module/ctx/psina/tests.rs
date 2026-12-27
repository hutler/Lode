use super::*;
use axum::extract::ConnectInfo;
use axum::http::Request;
use lode_meta::{AccessLevel, AclEffect, AclId, AclRow, AclSubject, NewPrincipal};

const START: i64 = 1_800_000_000_000;
const UNTIL: i64 = START + WINDOW_MS;

async fn extract(ctx: &ModuleCtx, route: &str, secret: &str) -> ApiResult<PsinaPeer> {
    let (mut parts, ()) = Request::post(route)
        .header("host", "127.0.0.1:7480")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {secret}"))
        .extension(ConnectInfo(crate::ClientInfo(
            "127.0.0.1:12345".parse().unwrap(),
        )))
        .body(())
        .unwrap()
        .into_parts();
    PsinaPeer::from_request_parts(&mut parts, ctx).await
}

#[tokio::test]
async fn work_is_bound_to_the_adapter_both_principals_acl_and_deadline() {
    let dir = tempfile::tempdir().unwrap();
    crate::init(dir.path()).await.unwrap();
    let clock = crate::ManualClock::new(START);
    let mut state = crate::open_state(
        crate::ServerConfig::with_data_dir(dir.path()),
        Arc::new(clock.clone()),
        vec![],
    )
    .await
    .unwrap();
    let key = "ab".repeat(32);
    state.psina = Some(Arc::new(Bridge::new("site".into(), 1, &key).unwrap()));
    let ctx = state.module_ctx("shelves");
    assert!(extract(&ctx, "/_psina/work", "wrong").await.is_err());
    let receipt = extract(&ctx, "/_psina/receipt", &key).await.unwrap();
    assert_eq!(receipt.installation(), "site");
    let (depot, owner, agent, rule) = state
        .meta()
        .write(|tx| {
            let owner = tx.principal_by_name("admin")?.unwrap().id;
            let add = |name: &str, owner_id: Option<PrincipalId>| {
                tx.create_principal(
                    &NewPrincipal {
                        kind: if owner_id.is_some() {
                            PrincipalKind::Agent
                        } else {
                            PrincipalKind::User
                        },
                        owner_id,
                        name: name.into(),
                        display_name: None,
                        password_hash: None,
                    },
                    START,
                )
            };
            let agent = add("bot", Some(owner))?;
            let other = add("other", None)?;
            add("other-bot", Some(other))?;
            tx.link_psina(owner, "site", "Subject")?;
            tx.set_psina_mode(PsinaMode::Managed, &[])?;
            let depot = tx.create_depot("art", START)?.id;
            let allow = |id, path: &str| {
                tx.insert_acl(&AclRow {
                    id: AclId(0),
                    subject: AclSubject::User(id),
                    depot_id: Some(depot),
                    branch_glob: "main".into(),
                    path_glob: path.into(),
                    effect: AclEffect::Allow,
                    level: AccessLevel::Write,
                })
            };
            allow(owner, "art/shared")?;
            allow(owner, "art/owner")?;
            allow(agent, "art/agent")?;
            let rule = allow(agent, "art/shared")?;
            Ok((depot, owner, agent, rule))
        })
        .await
        .unwrap();
    let peer = extract(&ctx, "/_psina/work", &key).await.unwrap();
    assert!(ctx
        .psina_work(&receipt, "Subject", None, UNTIL)
        .await
        .is_err());
    for (subject, agent, expiration) in [
        ("subject", None, UNTIL),
        ("Subject", Some("other-bot"), UNTIL),
        ("Subject", Some("admin"), UNTIL),
        ("Subject", None, START),
        ("Subject", None, UNTIL + 1),
    ] {
        assert!(ctx
            .psina_work(&peer, subject, agent, expiration)
            .await
            .is_err());
    }
    let human = ctx.psina_work(&peer, "Subject", None, UNTIL).await.unwrap();
    let work = ctx
        .psina_work(&peer, "Subject", Some("bot"), UNTIL)
        .await
        .unwrap();
    assert!(!ctx.auth().is_server_admin(&work.owner));
    assert_eq!(work.agent.as_ref().unwrap().scopes, ["read", "shelve"]);
    state
        .meta()
        .write(move |tx| {
            let path = DepotPath::parse("art/shared").unwrap();
            assert!(human.permits(tx, depot, "main", &path, Level::Read)?);
            assert!(!human.permits(tx, depot, "main", &path, Level::Write)?);
            assert!(work.permits(tx, depot, "main", &path, Level::Read)?);
            assert!(!work.permits(tx, depot, "main", &path, Level::Write)?);
            assert!(!work.permits(tx, depot, "main", &path, Level::Admin)?);
            assert!(!work.permits(tx, depot, "release", &path, Level::Read)?);
            for neighbor in ["art/agent", "art/owner"] {
                assert!(!work.permits(
                    tx,
                    depot,
                    "main",
                    &DepotPath::parse(neighbor).unwrap(),
                    Level::Read
                )?);
            }
            for id in [owner, agent] {
                tx.set_principal_disabled(id, true)?;
                assert!(!work.current(tx)?);
                tx.set_principal_disabled(id, false)?;
            }
            assert!(work.current(tx)?);
            tx.delete_acl(rule)?;
            assert!(!work.current(tx)?);
            Ok(())
        })
        .await
        .unwrap();
    let work = ctx
        .psina_work(&peer, "Subject", Some("bot"), UNTIL)
        .await
        .unwrap();
    let human = ctx.psina_work(&peer, "Subject", None, UNTIL).await.unwrap();
    state
        .meta()
        .write(move |tx| {
            assert!(!work.permits(
                tx,
                depot,
                "main",
                &DepotPath::parse("art/shared").unwrap(),
                Level::Read
            )?);
            tx.set_psina_mode(PsinaMode::Pilot, &[owner])?;
            assert!(!human.current(tx)?);
            Ok(())
        })
        .await
        .unwrap();
    let work = ctx
        .psina_work(&peer, "Subject", Some("bot"), UNTIL)
        .await
        .unwrap();
    clock.advance_ms(WINDOW_MS);
    assert!(!ctx.meta().read(move |tx| work.current(tx)).await.unwrap());
}
