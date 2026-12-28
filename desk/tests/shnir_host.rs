//! Invoked by tests/shnir-linked.mjs with a fresh lab login on stdin.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use lode_desk::{
    app::{self, Dialog, Links, Options},
    update::Updater,
};
use lode_ops::{
    context::{Ctx, Globals},
    output::{ProgressEvent, Ui},
};
use serde::Deserialize;
use slint::{ComponentHandle, Model};
use std::{rc::Rc, sync::Arc, time::Duration};

struct Quiet;
impl Ui for Quiet {
    fn line(&self, _: &str) {}
    fn warn(&self, _: &str) {}
    fn progress(&self, _: &ProgressEvent<'_>) {}
}

#[derive(Deserialize)]
struct Input {
    link: String,
    profile: serde_json::Value,
    token: String,
    allowed: bool,
    object: String,
}

async fn ready(links: &Links<'_>) {
    for _ in 0..800 {
        if !links.get_preview_status().starts_with("Checking") {
            return;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        slint::Timer::single_shot(Duration::from_millis(10), move || {
            let _ = tx.send(());
        });
        let _ = rx.await;
    }
    panic!("preview timeout");
}

#[test]
#[ignore = "uses the isolated PSina and Shnir host lab"]
fn linked_window() {
    let input: Input = serde_json::from_reader(std::io::stdin().lock()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_owned();
    let cfg = home.join("profile");
    let ctx = Ctx::in_dir(Globals::default(), &home, Arc::new(Quiet))
        .unwrap()
        .with_config_dir(cfg.clone());
    let origin = input.profile["origin"].as_str().unwrap();
    assert!(origin.starts_with("https://127.0.0.3:"));
    ctx.credentials()
        .save(&ctx.parse_server(origin).unwrap(), &input.token)
        .unwrap();
    std::fs::write(cfg.join("shnir.json"), input.profile.to_string()).unwrap();
    i_slint_backend_testing::init_integration_test_with_system_time();
    let w = app::build(Options {
        data_dir: home.join("app"),
        config_dir: Some(cfg),
        pick_folder: Rc::new(|_| None),
        open_browser: Arc::new(|_| false),
        updater: Updater {
            pubkey: String::new(),
            feed: String::new(),
            current: "0.1.0".into(),
            platforms: Vec::new(),
            settings_file: home.join("settings.json"),
        },
        home,
    })
    .unwrap();
    w.show().unwrap();
    slint::spawn_local(async move {
        let l = w.global::<Links>();
        w.invoke_link_arrived(input.link.as_str().into());
        assert_eq!(w.get_dialog(), Dialog::Shnir);
        ready(&l).await;
        if input.allowed {
            assert!(l.get_preview_title().ends_with("r2"));
            assert!(l.get_preview_content() == "Environment\n");
            assert!(l.get_preview_path() == "Content/Environment/rock.txt");
            assert!(l.get_preview_object() == input.object);
            // Replaying the same link drops the visible bytes synchronously.
            w.invoke_link_arrived(input.link.into());
            assert!(l.get_preview_content().is_empty() && l.get_preview_path().is_empty());
            ready(&l).await;
        }
        assert!(l.get_preview_status().starts_with("Could not verify"));
        assert!(
            l.get_preview_content().is_empty()
                && l.get_preview_path().is_empty()
                && l.get_preview_object().is_empty()
                && l.get_preview_title().is_empty()
        );
        assert_eq!(w.get_workspaces().row_count(), 0);
        l.invoke_close();
        assert_eq!(w.get_dialog(), Dialog::None);
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop_until_quit().unwrap();
}
