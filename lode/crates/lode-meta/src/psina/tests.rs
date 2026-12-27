//! Exercise the real 9 -> 10 upgrade with populated data on each available backend.

use crate::migrate;
use crate::pg::PgTarget;
use crate::*;
use std::time::Duration;

const USER: PrincipalId = PrincipalId(1);
const OTHER: PrincipalId = PrincipalId(2);
const AGENT: PrincipalId = PrincipalId(3);

fn snapshot(db: &dyn Sql) -> Result<Vec<Vec<Row>>> {
    [
        "principal",
        "grp",
        "grp_member",
        "depot",
        "branch",
        "revision",
        "acl",
        "mod_locks_lock",
        "mod_shelves_shelf",
        "mod_shelves_change",
    ]
    .iter()
    .map(|table| db.rows(&format!("SELECT * FROM {table} ORDER BY 1"), vals![]))
    .collect()
}

fn seed_v9(db: &dyn Sql) -> Result<Vec<Vec<Row>>> {
    assert_eq!(schema_version(db, "core")?, 9);
    // Keep the module v1 row layouts in this fixture. The modules themselves
    // depend on the server and therefore cannot be dependencies of lode-meta.
    db.batch(
        "CREATE TABLE mod_locks_lock (
            depot_id BIGINT NOT NULL, branch_id BIGINT NOT NULL, path TEXT NOT NULL,
            owner_id BIGINT NOT NULL, workspace TEXT NOT NULL, comment TEXT, created_at BIGINT NOT NULL,
            PRIMARY KEY (depot_id, branch_id, path));
         CREATE TABLE mod_shelves_shelf (
            id BIGINT PRIMARY KEY, depot_id BIGINT NOT NULL, branch_id BIGINT NOT NULL,
            base_rev BIGINT NOT NULL, owner_id BIGINT NOT NULL, description TEXT NOT NULL,
            state TEXT NOT NULL, submitted_rev BIGINT, provenance TEXT, version BIGINT NOT NULL DEFAULT 1,
            merged_from TEXT, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL);
         CREATE TABLE mod_shelves_change (
            shelf_id BIGINT NOT NULL, path TEXT NOT NULL, action TEXT NOT NULL, kind TEXT,
            base_id BYTEA, new_id BYTEA, size BIGINT, flags BIGINT NOT NULL DEFAULT 0,
            copy_from_path TEXT, copy_from_rev BIGINT, PRIMARY KEY (shelf_id, path));
         INSERT INTO schema_version VALUES ('locks', 1), ('shelves', 1);
         INSERT INTO principal (id, kind, name, owner_id, created_at, sso_id) VALUES
            (1, 'user', 'artist', NULL, 1, 'prior'),
            (2, 'user', 'reviewer', NULL, 1, 'subject'),
            (3, 'agent', 'bot', 1, 1, NULL);
         INSERT INTO grp VALUES (1, 'artists');
         INSERT INTO grp_member VALUES (1, 1);
         INSERT INTO depot (id, name, next_rev, created_at) VALUES (1, 'main', 2, 1);
         INSERT INTO branch (id, depot_id, name, head_rev, created_rev) VALUES (1, 1, 'main', 1, 1);
         INSERT INTO acl VALUES (1, 1, 'user', 1, '*', 'art/**', 'allow', 'write'),
                                (2, 1, 'group', 1, '*', 'private/**', 'deny', 'read');
         INSERT INTO mod_locks_lock VALUES (1, 1, 'art/a', 1, 'studio', NULL, 2);
         INSERT INTO mod_shelves_shelf VALUES (1, 1, 1, 1, 1, 'work', 'open', NULL, NULL, 2, NULL, 1, 2);
         INSERT INTO mod_shelves_change (shelf_id, path, action) VALUES (1, 'art/b', 'D');"
    )?;
    db.execute(
        "INSERT INTO revision (depot_id, num, branch_id, root_tree, author_id, submitter_id, created_at, message)
         VALUES (1, 1, 1, ?1, 1, 2, 1, 'initial')", vals![&[42_u8; 32]],
    )?;
    for n in 1_u8..=3 {
        db.execute(
            "INSERT INTO token (principal_id, name, hash, scopes, created_at)
             VALUES (?1, 'legacy', ?2, 'read', 1)",
            vals![n, &[n; 32]],
        )?;
    }
    snapshot(db)
}

fn prepare(database: &Database) -> Result<Vec<Vec<Row>>> {
    let v9 = MigrationSet {
        namespace: "core",
        migrations: &CORE_MIGRATIONS.migrations[..9],
    };
    match database {
        Database::Sqlite(path) => {
            let mut writer = open_writer(path, Duration::from_secs(2))?;
            migrate::run(&mut writer, &v9)?;
            seed_v9(&writer)
        }
        Database::Postgres(url) => {
            let mut writer = PgTarget::parse(url)?.connect()?;
            migrate::run_pg(&mut writer, &v9)?;
            let tx = writer.begin_write()?;
            let before = seed_v9(&tx)?;
            tx.commit()?;
            Ok(before)
        }
    }
}

fn exchange(tx: &WriteTx<'_>, n: u8, session: &str) -> Result<TokenId> {
    let id = tx.create_token(USER, "exchange", &[n; 32], &[], Some(2000), 1000)?;
    tx.mark_psina_token(id, "Lode", "Subject", session)?;
    Ok(id)
}

fn upgrade(database: &Database) -> Result<()> {
    let before = prepare(database)?;
    let open = || MetaStore::open_database(database, &[], MetaConfig::default());
    let store = open()?;
    store.write_blocking(|tx| {
        assert_eq!(schema_version(tx.conn(), "core")?, 10);
        assert_eq!(schema_version(tx.conn(), "locks")?, 1);
        assert_eq!(schema_version(tx.conn(), "shelves")?, 1);
        assert_eq!(snapshot(tx.conn())?, before);
        assert_eq!(tx.psina_mode()?, PsinaMode::Standalone);
        assert_eq!(tx.psina_installation()?, None);
        for id in [USER, OTHER, AGENT] {
            assert_eq!(tx.tokens_of(id)?.len(), 1);
            assert!(!tx.psina_managed(id)?);
        }
        assert_eq!(tx.psina_principal("Lode", "Subject")?, None);
        tx.link_psina(USER, "Lode", "Subject")?;
        tx.link_psina(USER, "Lode", "Subject")?;
        assert_eq!(tx.psina_principal("Lode", "Subject")?, Some(USER));
        tx.set_principal_sso(USER, Some("updated@example.test"))?;
        assert_eq!(tx.psina_principal("Lode", "Subject")?, Some(USER));
        assert_eq!(
            tx.principal_by_sso("updated@example.test")?.map(|p| p.id),
            Some(USER)
        );
        tx.set_principal_sso(USER, Some("prior"))?;
        assert_eq!(tx.psina_principal("Lode", "subject")?, None);
        assert_eq!(tx.psina_principal("lode", "Subject")?, None);
        assert_eq!(tx.principal_by_sso("subject")?.map(|p| p.id), Some(OTHER));
        Ok(())
    })?;
    for (id, installation, subject) in [
        (USER, "Lode", "rebound"),
        (OTHER, "Lode", "Subject"),
        (OTHER, "lode", "other"),
        (OTHER, "Lode", ""),
        (OTHER, "Lode", "two words"),
        (AGENT, "Lode", "bot"),
        (PrincipalId(77), "Lode", "missing"),
    ] {
        assert!(store
            .write_blocking(|tx| tx.link_psina(id, installation, subject))
            .is_err());
    }
    assert!(store.write_blocking(|tx| exchange(tx, 5, "a")).is_err());
    assert!(store
        .write_blocking(|tx| tx.set_psina_mode(PsinaMode::Pilot, &[OTHER]))
        .is_err());
    store.write_blocking(|tx| {
        tx.link_psina(OTHER, "Lode", "subject")?;
        assert_eq!(tx.psina_principal("Lode", "subject")?, Some(OTHER));
        assert_eq!(tx.tokens_of(USER)?.len(), 1);
        tx.set_psina_mode(PsinaMode::Pilot, &[USER])?;
        assert!(tx.psina_managed(USER)? && tx.psina_managed(AGENT)?);
        assert!(!tx.psina_managed(OTHER)?);
        assert!(tx.tokens_of(USER)?.is_empty() && tx.tokens_of(AGENT)?.is_empty());
        assert_eq!(tx.tokens_of(OTHER)?.len(), 1);
        Ok(())
    })?;
    assert!(store
        .write_blocking(|tx| {
            let id = tx.create_token(OTHER, "wrong", &[50; 32], &[], None, 1)?;
            tx.mark_psina_token(id, "Lode", "Subject", "a")
        })
        .is_err());
    let (a, b) = store.write_blocking(|tx| Ok((exchange(tx, 5, "a")?, exchange(tx, 6, "b")?)))?;
    drop(store);
    let store = open()?;
    assert!(store
        .write_blocking(|tx| tx.revoke_psina_session("lode", "a"))
        .is_err());
    store.write_blocking(|tx| {
        tx.set_psina_mode(PsinaMode::Pilot, &[USER])?;
        assert_eq!(
            tx.psina_token(a)?,
            Some(PsinaToken {
                installation: "Lode".into(),
                subject: "Subject".into(),
                session_id: "a".into(),
            })
        );
        tx.revoke_psina_session("Lode", "a")?;
        tx.revoke_psina_session("Lode", "a")?;
        assert!(tx.psina_token(a)?.is_none() && tx.token_by_hash(&[5; 32])?.is_none());
        assert!(tx.psina_token(b)?.is_some() && tx.token_by_hash(&[6; 32])?.is_some());
        Ok(())
    })?;
    assert!(store.write_blocking(|tx| exchange(tx, 7, "a")).is_err());
    assert!(store
        .write_blocking(|tx| {
            tx.set_psina_mode(PsinaMode::Managed, &[])?;
            Err::<(), _>(MetaError::Setup("abort switch".into()))
        })
        .is_err());
    store.write_blocking(|tx| {
        assert_eq!(tx.psina_mode()?, PsinaMode::Pilot);
        assert!(tx.psina_token(b)?.is_some());
        tx.set_psina_mode(PsinaMode::Pilot, &[OTHER])?;
        assert!(!tx.psina_managed(USER)? && tx.psina_managed(OTHER)?);
        assert!(tx.psina_token(b)?.is_none() && tx.tokens_of(OTHER)?.is_empty());
        tx.create_token(USER, "local", &[8; 32], &[], None, 1)?;
        tx.set_psina_mode(PsinaMode::Managed, &[])?;
        assert!(tx.tokens_of(USER)?.is_empty());
        let id = exchange(tx, 9, "c")?;
        let wrong = tx.create_token(OTHER, "another", &[51; 32], &[], None, 1)?;
        assert!(tx.mark_psina_token(wrong, "Lode", "subject", "c").is_err());
        tx.delete_token(wrong)?;
        tx.set_psina_mode(PsinaMode::Standalone, &[])?;
        assert!(tx.psina_token(id)?.is_none());
        let local = tx.create_token(USER, "local", &[10; 32], &[], None, 1)?;
        assert!(tx.psina_token(local)?.is_none());
        assert_eq!(snapshot(tx.conn())?, before);
        Ok(())
    })?;
    drop(store);
    open()?.write_blocking(|tx| {
        assert_eq!(tx.psina_mode()?, PsinaMode::Standalone);
        assert_eq!(snapshot(tx.conn())?, before);
        for n in 1..=9 {
            assert!(tx.token_by_hash(&[n; 32])?.is_none());
        }
        assert!(tx.token_by_hash(&[10; 32])?.is_some());
        tx.set_principal_disabled(USER, true)?;
        assert_eq!(tx.psina_principal("Lode", "Subject")?, None);
        tx.set_principal_disabled(USER, false)?;
        tx.delete_principal(USER, 3000)?;
        assert_eq!(tx.psina_principal("Lode", "Subject")?, None);
        assert!(tx.psina_link(USER)?.is_some());
        Ok(())
    })
}

#[test]
fn psina_upgrade_sqlite() -> Result<()> {
    let dir = tempfile::tempdir().map_err(|e| MetaError::Setup(e.to_string()))?;
    upgrade(&Database::Sqlite(dir.path().join("meta.db")))
}

#[test]
fn psina_upgrade_postgres() -> Result<()> {
    let Some(url) = test_postgres_url() else {
        return Ok(());
    };
    upgrade(&Database::Postgres(url?))
}

#[test]
fn psina_policy_and_sessions_copy_to_postgres() -> Result<()> {
    let Some(url) = test_postgres_url() else {
        return Ok(());
    };
    let dir = tempfile::tempdir().map_err(|e| MetaError::Setup(e.to_string()))?;
    let src = MetaStore::open(dir.path().join("meta.db"), &[], MetaConfig::default())?;
    let token = src.write_blocking(|tx| {
        let principal = tx.create_principal(
            &NewPrincipal {
                kind: PrincipalKind::User,
                name: "artist".into(),
                owner_id: None,
                display_name: None,
                password_hash: None,
            },
            1,
        )?;
        assert_eq!(principal, USER);
        tx.link_psina(USER, "Lode", "Subject")?;
        tx.set_psina_mode(PsinaMode::Pilot, &[USER])?;
        tx.revoke_psina_session("Lode", "closed")?;
        exchange(tx, 1, "active")
    })?;
    let dest = MetaStore::open_postgres(&url?, &[], MetaConfig::default())?;
    src.copy_into(&dest)?;
    dest.write_blocking(|tx| {
        assert_eq!(tx.psina_mode()?, PsinaMode::Pilot);
        assert!(tx.psina_managed(USER)?);
        assert_eq!(tx.psina_principal("Lode", "Subject")?, Some(USER));
        assert_eq!(
            tx.psina_token(token)?.map(|t| t.session_id),
            Some("active".into())
        );
        Ok(())
    })?;
    assert!(dest.write_blocking(|tx| exchange(tx, 2, "closed")).is_err());
    Ok(())
}
