use super::*;
use future_agent::tools::{edit_tool, write_tool};

fn workspace() -> std::path::PathBuf {
    crate::future_home_root().join("workspace")
}

fn agent() -> Connection {
    Connection::open(crate::future_home_root().join("agent/agent.db")).unwrap()
}

fn call(id: &str, name: &str, args: Value) -> SessionEntry {
    SessionEntry::new_assistant(
        json!([{"type":"tool_call","id":id,"name":name,"args":args}]),
        vec![],
    )
}

fn write(id: &str, name: &str, text: &str) -> [SessionEntry; 2] {
    [
        call(id, "write", json!({"path":name,"content":text})),
        SessionEntry::new_tool(
            id,
            &format!("Written to {}", workspace().join(name).display()),
        ),
    ]
}

fn history(
    text: &str,
    continuation: bool,
    tools: impl FnMut(usize) -> Vec<SessionEntry>,
) -> Connection {
    let db = with_history(text_blocks(text), continuation, tools);
    db.execute("INSERT INTO council_turn_limits SELECT request_id,'review',0 FROM council_receipts WHERE status='accepted'", []).unwrap();
    db
}

fn file(name: &str, content: &str) -> Value {
    json!({"name":name,"bytes":content.len(),"digest":format!("{:x}",Sha256::digest(content))})
}

#[test]
fn real_write_and_edit_results_are_labels_not_previews_or_live_disk_reads() {
    let _home = TestHome::new("return-real-tools");
    let csv = "数量,价格\r\n600,2400\r\n";
    let prices = json!({"path":workspace().join("prices.csv"),"content":csv});
    let notes = json!({"path":workspace().join("说明.md"),"content":"old"});
    let edit = json!({"path":notes["path"],"oldText":"old","newText":"new"});
    let tools = tokio::runtime::Runtime::new().unwrap().block_on(async {
        vec![
            call("a", "write", json!(prices.to_string())),
            SessionEntry::new_tool("a", &(write_tool().handler)(prices.clone()).await.unwrap()),
            call("b", "write", notes.clone()),
            SessionEntry::new_tool("b", &(write_tool().handler)(notes.clone()).await.unwrap()),
            call("c", "edit", edit.clone()),
            SessionEntry::new_tool("c", &(edit_tool().handler)(edit).await.unwrap()),
        ]
    });
    std::fs::write(workspace().join("prices.csv"), "other bytes").unwrap();
    let db = history("[other](<./unwritten.txt>)", false, |i| {
        if i == 0 {
            tools.clone()
        } else {
            vec![]
        }
    });
    let work = row(&db);
    assert_eq!(work["runStatus"], "completed");
    assert_eq!(
        work["files"],
        json!([file("prices.csv",csv),{"name":"说明.md"}])
    );
    assert_eq!(work["status"], "accepted");
    assert!(work.get("artifactId").is_none());
    // The angle-bracket link is not a safe answer artifact; only the
    // fixture's existing inline document is previewable.
    assert_eq!(work["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(preview(&db, &request(&work, 0)).unwrap()["content"], INLINE);
    let mut req = request(&work, 0);
    req["artifactId"] = work["files"][0]["digest"].clone();
    assert_eq!(preview(&db, &req).unwrap_err(), CONFLICT);
}

#[test]
fn choice_and_report_keep_their_own_file_versions_without_reusing_a_predecessor() {
    for (reply, continuation, version) in [
        (CHOICE, false, "draft"),
        (CHOICE, true, "selected"),
        ("```html\n<p>OK</p>\n```", false, "draft"),
    ] {
        let _home = TestHome::new("return-file-versions");
        let db = history(reply, continuation, |i| {
            let mut calls = write("first", "prices.csv", "old").to_vec();
            calls.extend(write(
                "same-id",
                "prices.csv",
                ["draft", "unrelated", "selected"][i],
            ));
            calls
        });
        let mut view = ledger::snapshot(&db).unwrap();
        project(&db, &mut view).unwrap();
        let work = &view["entries"][0];
        assert_eq!(work["files"], json!([file("prices.csv", version)]));
        if continuation {
            assert!(view["entries"][1].get("files").is_none());
        } else if reply == CHOICE {
            assert!(work.get("artifacts").is_none());
        } else {
            assert_eq!(work["artifacts"][0]["mime"], "text/html");
        }
    }
}

#[test]
fn only_unambiguous_successful_pairs_with_safe_names_and_intact_seals_count() {
    let _home = TestHome::new("return-file-scope");
    let db = history("Written to fake.csv", false, |i| {
        if i != 0 {
            return vec![write("missing", "missing.csv", "cross")[1].clone()];
        }
        let mut tools = write("good", "sub/one.csv", "a").to_vec();
        tools.push(write("missing", "missing.csv", "b")[0].clone());
        for name in [
            ".env",
            "../outside.csv",
            "token.txt",
            "img\u{202e}.svg",
            "[link].md",
        ] {
            tools.extend(write(name, name, "secret"));
        }
        let [mut user, result] = write("user", "user.csv", "c");
        user.role = "user".into();
        user.entry_type = "user".into();
        tools.extend([user, result]);
        let [call, mut result] = write("failed", "failed.md", "d");
        result.content = Some(
            json!([{"type":"tool_result","tool_call_id":"failed","is_error":true,"content":result.content}]),
        );
        tools.extend([call, result]);
        tools.extend(write("dupe", "first.md", "e"));
        tools.extend(write("dupe", "second.md", "f"));
        tools
    });
    assert_eq!(row(&db)["files"], json!([file("one.csv", "a")]));
    let agent = agent();
    agent.execute_batch("UPDATE content_references SET encoding='tool_args_string_v1' WHERE field='/content/0/args'").unwrap();
    assert_eq!(row(&db)["files"], json!([file("one.csv", "a")]));
    agent.execute_batch("UPDATE content_objects SET sha256=lower(hex(randomblob(32))) WHERE id IN (SELECT content_id FROM content_references WHERE field='/content/0/content')").unwrap();
    assert!(row(&db).get("files").is_none());
}

#[test]
fn bounded_receipts_omit_oversize_versions_and_reject_damaged_argument_seals() {
    let _home = TestHome::new("return-file-bounds");
    let db = history(ANSWER, false, |i| {
        if i != 0 {
            return vec![];
        }
        let mut tools: Vec<_> = (0..9)
            .flat_map(|n| write(&n.to_string(), &format!("a{n}.csv"), "x"))
            .collect();
        tools.extend(write("large", "large.md", &"x".repeat(128 * 1024)));
        let [call, _] = write("mismatch", "other.csv", "x");
        tools.extend([
            call,
            SessionEntry::new_tool("mismatch", "Written to not-the-same.csv"),
        ]);
        tools
    });
    let mut expected: Vec<_> = (2..9).map(|n| file(&format!("a{n}.csv"), "x")).collect();
    expected.push(json!({"name":"large.md"}));
    assert_eq!(row(&db)["files"], Value::Array(expected));
    agent().execute_batch("UPDATE content_objects SET sha256=lower(hex(randomblob(32))) WHERE byte_length<131072 AND id IN (SELECT content_id FROM content_references WHERE field='/content/0/args')").unwrap();
    assert_eq!(row(&db)["files"], json!([{"name":"large.md"}]));
}

#[test]
fn file_projection_rechecks_grant_deletion_and_archive_on_every_read() {
    let _home = TestHome::new("return-file-hide");
    let db = history(CHOICE, false, |_| write("a", "one.csv", "v").to_vec());
    let work = row(&db);
    assert!(work["files"].is_array());
    db.execute_batch("UPDATE council_turn_limits SET read_only=1")
        .unwrap();
    assert!(row(&db).get("files").is_none());
    db.execute_batch("UPDATE council_turn_limits SET read_only=0")
        .unwrap();
    let app = app();
    app.execute_batch("UPDATE artifacts SET path='one.csv',deleted_at=2 WHERE id='file'")
        .unwrap();
    assert!(row(&db).get("files").is_none());
    app.execute_batch(
        "UPDATE artifacts SET deleted_at=NULL WHERE id='file'; UPDATE threads SET archived_at=2",
    )
    .unwrap();
    assert!(row(&db).get("files").is_none());
    assert!(row(&db).get("runStatus").is_none());
    app.execute_batch("UPDATE threads SET archived_at=NULL")
        .unwrap();
    assert_eq!(row(&db), work);
    // A registered workspace can be archived even when the Council-created
    // Agent session has never acquired a GUI thread or run mirror.
    app.execute_batch("DELETE FROM artifacts; DELETE FROM runs; DELETE FROM threads")
        .unwrap();
    app.execute(
        "UPDATE workspaces SET path=?,archived_at=2",
        [workspace().to_str().unwrap()],
    )
    .unwrap();
    assert!(row(&db).get("files").is_none());
    assert!(row(&db).get("runStatus").is_none());
    app.execute_batch("UPDATE workspaces SET archived_at=NULL")
        .unwrap();
    assert_eq!(row(&db)["files"], work["files"]);
    agent()
        .execute_batch("INSERT INTO session_tombstones SELECT id,1 FROM sessions")
        .unwrap();
    assert!(row(&db).get("files").is_none());
    assert!(row(&db).get("runStatus").is_none());
}

#[test]
fn reconciled_failures_need_matching_terminal_proof_and_never_become_outputs() {
    let _home = TestHome::new("return-run-status");
    let db = history(ANSWER, false, |_| write("a", "draft.md", "v").to_vec());
    db.execute_batch("UPDATE council_entries SET status='failed' WHERE kind='work'")
        .unwrap();
    let agent = agent();
    app()
        .execute_batch("DELETE FROM artifacts; DELETE FROM runs")
        .unwrap();
    for (state, status, expected) in [
        ("error", "failed", "failed"),
        ("incomplete", "interrupted", "interrupted"),
        ("interrupted_by_restart", "interrupted", "interrupted"),
        ("cancelled", "cancelled", "cancelled"),
        ("cancelled_before_start", "withdrawn", "cancelled"),
    ] {
        agent.execute("UPDATE entries SET content_json=json_set(content_json,'$.state',?) WHERE entry_type='run_terminal'", [state]).unwrap();
        agent.execute("UPDATE runs SET status=?", [status]).unwrap();
        let work = row(&db);
        assert_eq!(work["runStatus"], expected, "{state}");
        assert!(work.get("files").is_none());
        assert!(work.get("artifacts").is_none());
        agent
            .execute_batch("UPDATE runs SET status='running'")
            .unwrap();
        assert!(row(&db).get("runStatus").is_none());
    }
}
