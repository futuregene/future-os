use super::*;
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn new_session_survives_blocked_exec_without_borrowing_another_thread() {
    if crate::test_support::reexec_env_test() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("CODEX_HOME", dir.path());
    std::fs::write(dir.path().join("auth.json"), "fixture").unwrap();
    let binary = dir.path().join("codex");
    std::fs::write(&binary, r#"#!/bin/sh
set -eu
if test -f "$0.block"; then exec sleep 20; fi
IFS= read -r msg
echo '{"id":1,"result":{}}'
IFS= read -r msg
n=1
while IFS= read -r msg; do
    case "$msg" in *account/read*) ;; *) exit 1 ;; esac
    n=$((n+1))
    echo "{\"id\":$n,\"result\":{\"account\":{\"type\":\"chatgpt\",\"email\":\"fixture@example.com\"}}}"
done
"#).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let get = |name: &'static str| acquire(binary.clone(), generation(), name.into());
    let mut first = get("first").await.unwrap();
    let pid = first.server._child.id();
    first.check_thread("private").unwrap();
    first.park();
    timeout(Duration::from_secs(5), async {
        while POOL.lock().standby.is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a clean app-server should be ready before another session needs it");
    std::fs::write(binary.with_extension("block"), "").unwrap();
    let second = timeout(Duration::from_secs(4), get("second"))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(second.server._child.id(), pid);
    assert_eq!(second.session, "second");
    assert!(second.threads.is_empty() && second.continuation.is_none());
    let original = get("first").await.unwrap();
    assert_eq!(original.server._child.id(), pid);
    assert_eq!(original.threads, ["private"]);
    reset();
    let pool = POOL.lock();
    assert!(pool.standby.is_none() && pool.warming.is_none());
}

#[tokio::test]
async fn silent_cold_children_do_not_consume_three_full_rpc_deadlines() {
    let _serial = super::super::TEST_POOL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("codex");
    std::fs::write(&binary, "#!/bin/sh\nexec sleep 120\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    tokio::time::pause();
    let start = Instant::now();
    let error = fresh(binary, generation(), "cold".into())
        .await
        .err()
        .unwrap();
    assert_eq!(
        error
            .downcast_ref::<super::super::RpcTimeout>()
            .unwrap()
            .method,
        "initialize"
    );
    assert!(start.elapsed() < Duration::from_secs(60));
}
