//! Offline smoke tests exercise the command registry and the actual binary.
use std::process::Command;

fn run(root: &std::path::Path, args: &[&str], success: bool) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_future-goal"))
        .current_dir(root)
        .env("FUTURE_GOAL_ROOT", root)
        .env("FUTURE_GOAL_NO_DETACH", "1")
        .env("FUTURE_AGENT_SOCKET", root.join("absent.sock"))
        .args(args)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.success(),
        success,
        "{args:?}: {stdout} {stderr}"
    );
    if success {
        stdout.into_owned()
    } else {
        stderr.into_owned()
    }
}

#[test]
fn offline_comparison_and_peer_report() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    for id in ["one", "two"] {
        run(
            dir,
            &["init", "--objective", "fixture", "--goal-id", id],
            true,
        );
    }
    let out = run(
        dir,
        &["quota", "evaluate", "--goal", "one", "--compare", "two"],
        true,
    );
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["reference_goal_id"], "one");
    assert_eq!(report["comparisons"][0]["goal_id"], "two");
    assert!(report["comparisons"][0]["minus_reference"]["cost_cny"].is_null());
    run(
        dir,
        &[
            "report",
            "--goal",
            "one",
            "--agent-id",
            "a",
            "--to",
            "b",
            "--message",
            "check the graph",
        ],
        true,
    );
    let store = future_goal::store::Store::open(dir.to_str().unwrap()).unwrap();
    let events = store.events("one").unwrap();
    let inbox = |agent| {
        future_goal::turn_envelope::collaboration::report_notes(&events, "one", "", Some(agent))
    };
    assert!(inbox("b").join(" ").contains("check the graph"));
    assert!(inbox("c").is_empty());
}

#[test]
fn relay_never_implies_consent() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    run(
        dir,
        &["init", "--objective", "fixture", "--goal-id", "one"],
        true,
    );
    let error = run(
        dir,
        &[
            "scheduler",
            "relay",
            "--goal",
            "one",
            "--agents",
            "a",
            "--todos",
            "t",
            "--max-turns",
            "1",
            "--max-parallel",
            "1",
        ],
        false,
    );
    assert!(error.contains("--execute"), "{error}");
    assert!(!dir.join("detached").exists());
}
