//! Offline checks of the public PSina profile. No working login or server required.
#![allow(clippy::unwrap_used)]
use lode_testkit::TestWorkspace;
use serde_json::{json, Value};

const FILE: &str = "private-fixture/profile.json";

fn profile() -> Value {
    // Exercise the example that operators actually copy.
    let doc = include_str!("../../../docs/PSINA.md");
    let sample = doc
        .split_once("```json")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    serde_json::from_str(sample).unwrap()
}

fn run(ws: &TestWorkspace, args: &[&str], code: i32) -> Value {
    let output = ws
        .cmd()
        .env("LODE_SERVER", "http://127.0.0.1:1/private-fixture")
        .env("LODE_TOKEN_FILE", "private-fixture/missing-token")
        .args(["--json", "doctor"])
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(output.stderr.is_empty());
    assert_eq!(output.status.code(), Some(code));
    for private in [
        "private-fixture",
        "https:",
        "http:",
        "example.org",
        "source-a",
        "sample-source",
        "tide",
        "game",
        "token-value",
    ] {
        assert!(!text.contains(private));
    }
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["ok"], code == 0);
    report
}

#[test]
fn profile_checks_compatibility_without_claiming_access() {
    let ws = TestWorkspace::detached();
    ws.write(FILE, profile().to_string());
    let report = run(&ws, &["--profile", FILE], 0);
    assert_eq!(report["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["build"], lode_build::VERSION);
    assert_eq!(report["profile_compatible"], true);
    assert_eq!(report["profile_mode"], "connected");
    assert_eq!(report["online_checked"], false);
    assert_eq!(report["identity_checked"], false);
    assert_eq!(report["resource_access"], "not_checked");
    assert_eq!(report["adapter_verified"], false);
    assert_eq!(report["pinned_read"], false);
    let roles = &report["installations"][0]["roles"];
    assert_eq!(roles["human"], json!(["revision.read"]));
    assert_eq!(roles["agent"], json!(["revision.read", "shelf.propose"]));
    assert_eq!(roles["service"], json!([]));
    assert!(report.get("server").is_none());
    assert!(!ws.config_dir().exists());
}

#[test]
fn profile_never_contacts_the_declared_or_configured_server() {
    let ws = TestWorkspace::detached();
    let trap = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    trap.set_nonblocking(true).unwrap();
    let addr = trap.local_addr().unwrap();
    let mut v = profile();
    v["installations"][0]["origin"] = json!(format!("https://{addr}"));
    v["issuer"] = json!(format!("https://localhost:{}", addr.port()));
    ws.write(FILE, v.to_string());
    let output = ws
        .cmd()
        .env("LODE_SERVER", format!("http://{addr}"))
        .env("LODE_PROXY", format!("http://{addr}"))
        .args(["--json", "doctor", "--profile", FILE])
        .timeout(std::time::Duration::from_secs(10))
        .output()
        .unwrap();
    assert!(matches!(trap.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert!(!String::from_utf8(output.stdout)
        .unwrap()
        .contains(&addr.to_string()));
}

#[test]
fn shared_profile_checks_every_binding_and_reports_only_lode_roles() {
    let ws = TestWorkspace::detached();
    let mut v = profile();
    let mut second = v["installations"][0].clone();
    second["instance"] = json!("secondary");
    second["origin"] = json!("https://secondary.example.org");
    second["client_id"] = json!("client-two");
    second["installation_id"] = json!("source-b");
    second["capabilities"] = json!(["shelf.propose"]);
    let peer = json!({
        "product":"shnir", "instance":"errors", "origin":"https://errors.example.org",
        "installation_id":"reports", "client_id":"client-three",
        "product_version":"1.0.0-rc.2", "adapter_version":"1.0",
        "contract_version":1, "capability_version":1, "capabilities":["summary.read"],
        "projects":[{"project_id":"tide","local_project":"tide"}]
    });
    v["installations"]
        .as_array_mut()
        .unwrap()
        .extend([peer, second]);
    ws.write(FILE, v.to_string());
    let report = run(&ws, &["--profile", FILE], 0);
    let entries = report["installations"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1]["roles"]["human"], json!([]));
    assert_eq!(entries[1]["roles"]["agent"], json!(["shelf.propose"]));
    v["installations"][1]["client_id"] = json!("client-two");
    ws.write(FILE, v.to_string());
    assert_eq!(
        run(&ws, &["--profile", FILE], 1)["error"]["code"],
        "binding_mismatch"
    );
}

#[test]
fn version_is_checked_before_v1_fields_and_duplicate_fields_are_rejected() {
    let ws = TestWorkspace::detached();
    ws.write(FILE, br#"{"schema_version":2,"new_field":"token-value"}"#);
    assert_eq!(
        run(&ws, &["--profile", FILE], 1)["error"]["code"],
        "unsupported_version"
    );
    let duplicate = profile()
        .to_string()
        .replacen('{', r#"{"schema_version":1,"#, 1);
    ws.write(FILE, duplicate);
    assert_eq!(
        run(&ws, &["--profile", FILE], 1)["error"]["code"],
        "invalid_profile"
    );
    let mut v = profile();
    v["installations"][0]["projects"][0] = json!(["tide", "game", "game", 17]);
    ws.write(FILE, v.to_string());
    assert_eq!(
        run(&ws, &["--profile", FILE], 1)["error"]["code"],
        "invalid_profile"
    );
}

#[test]
fn refuses_incompatible_and_ambiguous_profiles_without_echoing_input() {
    let ws = TestWorkspace::detached();
    for (field, invalid, expected) in [
        ("/schema_version", json!(2), "unsupported_version"),
        (
            "/installations/0/contract_version",
            json!(0),
            "unsupported_version",
        ),
        (
            "/installations/0/capability_version",
            json!(2),
            "unsupported_version",
        ),
        (
            "/installations/0/product_version",
            json!("0.5.0"),
            "unsupported_version",
        ),
        (
            "/installations/0/adapter_version",
            json!("token-value"),
            "unsupported_version",
        ),
        (
            "/installations/0/capabilities",
            json!(["path.read"]),
            "unsupported_operation",
        ),
        (
            "/installations/0/capabilities",
            json!(["revision.read", "revision.read"]),
            "invalid_profile",
        ),
        (
            "/issuer",
            json!("http://private-fixture"),
            "invalid_profile",
        ),
        (
            "/installations/0/origin",
            json!("https://token-value@private-fixture"),
            "invalid_profile",
        ),
        (
            "/installations/0/origin",
            json!("https://accounts.example.org"),
            "binding_mismatch",
        ),
        (
            "/installations/0/projects/0/depot_id",
            json!(0),
            "invalid_profile",
        ),
        (
            "/installations/0/projects/0/depot_id",
            json!(9007199254740992_u64),
            "invalid_profile",
        ),
        (
            "/installations/0/projects/0/depot",
            json!("other"),
            "binding_mismatch",
        ),
        ("/installations", json!([]), "binding_mismatch"),
    ] {
        let mut v = profile();
        *v.pointer_mut(field).unwrap() = invalid;
        ws.write(FILE, v.to_string());
        let failure = run(&ws, &["--profile", FILE], 1);
        assert_eq!(failure["error"]["code"], expected, "{field}");
        let d = &failure["error"]["details"];
        assert_eq!(d["profile_compatible"], false);
        assert_eq!(d["resource_access"], "not_checked");
        assert_eq!(d["online_checked"], false);
    }
    let mut v = profile();
    v["installations"][0]["password"] = json!("token-value");
    ws.write(FILE, v.to_string());
    assert_eq!(
        run(&ws, &["--profile", FILE], 1)["error"]["code"],
        "invalid_profile"
    );
    let mut duplicate = profile();
    duplicate["installations"]
        .as_array_mut()
        .unwrap()
        .push(profile()["installations"][0].clone());
    ws.write(FILE, duplicate.to_string());
    assert_eq!(
        run(&ws, &["--profile", FILE], 1)["error"]["code"],
        "binding_mismatch"
    );
}

#[test]
fn no_fallback_to_network_or_raw_errors() {
    let ws = TestWorkspace::detached();
    assert_eq!(
        run(&ws, &["--profile", FILE], 1)["error"]["code"],
        "profile_unavailable"
    );
    ws.write(FILE, b"token-value");
    assert_eq!(
        run(&ws, &["--profile", FILE], 1)["error"]["code"],
        "invalid_profile"
    );
    ws.write(FILE, profile().to_string());
    assert_eq!(
        run(&ws, &["--profile", FILE, "https://private-fixture"], 2)["error"]["code"],
        "usage"
    );
    assert_eq!(
        run(
            &ws,
            &["--profile", FILE, "https://private-fixture", "token-value"],
            2
        )["error"]["code"],
        "usage"
    );
    let bad = ws
        .cmd()
        .args(["doctor", "--profile=private-fixture", "--token-value"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
    let message = String::from_utf8(bad.stderr).unwrap();
    assert!(!message.contains("private-fixture") && !message.contains("token-value"));
    let report = run(
        &ws,
        &["-C", "private-fixture", "--profile", "profile.json"],
        0,
    );
    assert_eq!(report["online_checked"], false);
}
