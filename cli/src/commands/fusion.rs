//! Read-only access to the consultations attached to an ordinary Agent run.
use crate::{
    rpc::{grpc_addr, RunClient},
    Output,
};

pub const HELP:&str="future fusion — inspect multi-model consultations\n\nUsage:\n  future run '/fusion <task>'\n  future fusion settings [--enable|--disable] [--main MODEL --thinking LEVEL] [--participant MODEL --thinking LEVEL ...] [--panel-timeout SECONDS] [--json]\n  future fusion show <parent-session-id> [--run <id> --tool <id>] [--step <id>] [--offset <bytes>] [--json]\n\n--panel-timeout limits each analysis or review round. At expiry Fusion keeps completed reports and proceeds with the available material. Use 0 to clear the limit.\nWithout --run/--tool, shows the latest consultation in this session.\n--step reads an original child transcript in bounded pages. No model is called.\nStop the parent with future session abort <parent-session-id>.";

pub async fn fusion(command: Option<&str>, args: &[String], out: &Output) -> Result<(), String> {
    if command.is_none()
        || matches!(command, Some("--help" | "-h"))
        || args.iter().any(|s| s == "--help" || s == "-h")
    {
        out.log(HELP);
        return Ok(());
    }
    if command == Some("settings") {
        let client = RunClient::new(&grpc_addr());
        let current = client.fusion_settings(None).await?;
        let settings = if let Some(patch) = future_fusion::settings_patch_from_args(&current, args)
            .map_err(|error| error.to_string())?
        {
            client.fusion_settings(Some(patch)).await?
        } else {
            current
        };
        out.log(&serde_json::to_string_pretty(&settings).map_err(|error| error.to_string())?);
        return Ok(());
    }
    if command != Some("show") {
        return Err("Use future fusion show; see future fusion --help".into());
    }
    let session = args
        .first()
        .filter(|s| !s.starts_with('-'))
        .ok_or("Parent session ID is required")?;
    let mut run = String::new();
    let mut tool = String::new();
    let mut step = String::new();
    let mut offset = 0;
    let mut i = 1;
    while i < args.len() {
        let flag = &args[i];
        if flag == "--json" {
            i += 1;
            continue;
        }
        let value = args
            .get(i + 1)
            .ok_or_else(|| format!("{flag} requires a value"))?;
        match flag.as_str() {
            "--run" => run = value.clone(),
            "--tool" => tool = value.clone(),
            "--step" => step = value.clone(),
            "--offset" => offset = value.parse::<i64>().map_err(|_| "Invalid byte offset")?,
            _ => return Err(format!("Unknown argument: {flag}")),
        }
        i += 2;
    }
    if run.is_empty() != tool.is_empty() {
        return Err("Provide --run and --tool together".into());
    }
    if offset < 0 {
        return Err("Offset must be nonnegative".into());
    }
    let data = RunClient::new(&grpc_addr())
        .fusion_discussion(session, &run, &tool, &step, offset)
        .await?;
    out.log(&serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::Captured;
    use crate::test_server::MockAgent;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    fn stdout_of(captured: &Captured) -> String {
        String::from_utf8(captured.out.lock().expect("out buffer").clone()).expect("utf-8")
    }

    /// Nothing in this file had ever run: `future fusion` is new, and every
    /// branch below is the argument shape an operator typed correctly or not.
    #[tokio::test]
    async fn a_bare_group_and_any_request_for_help_print_the_usage() {
        for (command, tail) in [
            (None, args(&[])),
            (Some("--help"), args(&[])),
            (Some("show"), args(&["-h"])),
        ] {
            let (out, captured) = Output::memory();
            fusion(command, &tail, &out).await.unwrap_or_else(|error| {
                panic!("{command:?} {tail:?} must not need an Agent: {error}")
            });
            let text = stdout_of(&captured);
            assert!(
                text.contains("future fusion show") && text.contains("--panel-timeout"),
                "{command:?} {tail:?} printed: {text}"
            );
        }
    }

    #[tokio::test]
    async fn a_group_that_is_neither_settings_nor_show_is_refused_by_name() {
        let (out, captured) = Output::memory();
        let error = fusion(Some("history"), &args(&[]), &out)
            .await
            .expect_err("an unknown subcommand must be refused");
        assert!(
            error.contains("Use future fusion show"),
            "the refusal should name the command that exists, got: {error}"
        );
        assert!(
            stdout_of(&captured).is_empty(),
            "a refusal must not print a document, got: {}",
            stdout_of(&captured)
        );
    }

    /// Every one of these is decided before a socket is opened, so each case
    /// also proves the order: a bad flag is reported, not dialled.
    #[tokio::test]
    async fn show_refuses_an_incomplete_or_unreadable_invocation_before_it_dials() {
        let cases: [(&[&str], &str); 7] = [
            (&[], "Parent session ID is required"),
            (&["--run", "r"], "Parent session ID is required"),
            (
                &["parent-1", "--run", "run-1"],
                "Provide --run and --tool together",
            ),
            (
                &["parent-1", "--tool", "tool-1"],
                "Provide --run and --tool together",
            ),
            (&["parent-1", "--run"], "--run requires a value"),
            (&["parent-1", "--offset", "twelve"], "Invalid byte offset"),
            (
                &["parent-1", "--offset", "-1"],
                "Offset must be nonnegative",
            ),
        ];
        for (tail, expected) in cases {
            let (out, _captured) = Output::memory();
            let error = fusion(Some("show"), &args(tail), &out)
                .await
                .expect_err("this invocation must be refused");
            assert!(
                error.contains(expected),
                "{tail:?} should be refused with {expected:?}, got: {error}"
            );
        }
        let (out, _captured) = Output::memory();
        let error = fusion(Some("show"), &args(&["parent-1", "--wat", "x"]), &out)
            .await
            .expect_err("an unknown flag must be refused");
        assert!(
            error.contains("Unknown argument: --wat"),
            "the refusal should quote the flag, got: {error}"
        );
    }

    #[tokio::test]
    async fn show_prints_the_consultation_the_agent_answers_and_names_what_it_read() {
        let mut agent = MockAgent::default();
        agent.responses.insert(
            "get_fusion".into(),
            serde_json::json!({"entries": [{"id": "step-1", "kind": "report"}]}).to_string(),
        );
        let seen = agent.seen.clone();
        let address = crate::test_server::spawn_mock(agent).await;
        let _guard = crate::test_env::lock_env().await;
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from(address),
        )])
        .with_temp_home();

        let (out, captured) = Output::memory();
        fusion(
            Some("show"),
            &args(&[
                "parent-1", "--json", "--run", "run-1", "--tool", "tool-1", "--step", "step-9",
                "--offset", "12",
            ]),
            &out,
        )
        .await
        .expect("the mock Agent answers get_fusion");
        let text = stdout_of(&captured);
        assert!(
            text.contains("\"step-1\"") && text.contains("\"kind\": \"report\""),
            "the Agent's document should be printed verbatim, got: {text}"
        );

        let seen = seen.lock().expect("seen").clone();
        let command = seen
            .iter()
            .find(|command| command.r#type == "get_fusion")
            .unwrap_or_else(|| {
                panic!(
                    "get_fusion was never sent; the Agent saw: {:?}",
                    seen.iter().map(|c| c.r#type.as_str()).collect::<Vec<_>>()
                )
            });
        assert_eq!(
            command.session_id, "parent-1",
            "the parent session scopes the read"
        );
        assert_eq!(
            command.run_id, "run-1",
            "the run the operator named is the one read"
        );
        assert_eq!(
            command.tool_call_id.as_deref(),
            Some("tool-1"),
            "the tool call is passed as a value, not dropped"
        );
        assert_eq!(
            command.entry_id, "step-9",
            "the step is the transcript page read"
        );
        assert_eq!(command.offset, Some(12), "the byte offset is forwarded");
    }

    /// Without `--run`/`--tool` the read is "the latest consultation in this
    /// session", which the Agent expresses as an empty id rather than `None`.
    #[tokio::test]
    async fn show_without_a_run_reads_the_latest_and_sends_no_tool_call() {
        let agent = MockAgent::respond(
            "get_fusion",
            &serde_json::json!({"entries": []}).to_string(),
        );
        let seen = agent.seen.clone();
        let address = crate::test_server::spawn_mock(agent).await;
        let _guard = crate::test_env::lock_env().await;
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from(address),
        )])
        .with_temp_home();

        let (out, captured) = Output::memory();
        fusion(Some("show"), &args(&["parent-2"]), &out)
            .await
            .expect("the mock Agent answers get_fusion");
        assert!(
            stdout_of(&captured).contains("\"entries\": []"),
            "the empty consultation should still print, got: {}",
            stdout_of(&captured)
        );
        let seen = seen.lock().expect("seen").clone();
        let command = seen
            .iter()
            .find(|command| command.r#type == "get_fusion")
            .expect("get_fusion");
        assert_eq!(command.run_id, "", "no --run means the latest consultation");
        assert_eq!(
            command.tool_call_id, None,
            "no --tool means no tool call id at all"
        );
        assert_eq!(command.offset, Some(0), "the page starts at the beginning");
    }

    #[tokio::test]
    async fn settings_prints_the_stored_profile_and_only_writes_when_asked() {
        let current = future_fusion::Settings::default();
        let mut agent = MockAgent::default();
        agent.responses.insert(
            "get_fusion_settings".into(),
            serde_json::to_string(&current).expect("serialize settings"),
        );
        agent.responses.insert(
            "update_fusion_settings".into(),
            serde_json::to_string(&future_fusion::Settings {
                revision: current.revision + 1,
                configuration: future_fusion::Configuration {
                    panel_timeout_secs: Some(90),
                    ..current.configuration.clone()
                },
                ..current.clone()
            })
            .expect("serialize settings"),
        );
        let seen = agent.seen.clone();
        let address = crate::test_server::spawn_mock(agent).await;
        let _guard = crate::test_env::lock_env().await;
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from(address),
        )])
        .with_temp_home();

        let (out, captured) = Output::memory();
        fusion(Some("settings"), &args(&["--json"]), &out)
            .await
            .expect("reading the profile needs no patch");
        let text = stdout_of(&captured);
        assert!(
            text.contains("\"revision\": 0") && text.contains("\"enabled\": true"),
            "the stored profile should print, got: {text}"
        );
        assert_eq!(
            seen.lock()
                .expect("seen")
                .iter()
                .filter(|c| c.r#type == "update_fusion_settings")
                .count(),
            0,
            "--json alone must not write the settings"
        );

        let (out, captured) = Output::memory();
        fusion(Some("settings"), &args(&["--panel-timeout", "90"]), &out)
            .await
            .expect("a timeout is a valid patch");
        assert!(
            stdout_of(&captured).contains("\"panel_timeout_secs\": 90"),
            "the answer to the patch should print, got: {}",
            stdout_of(&captured)
        );
        let seen = seen.lock().expect("seen").clone();
        let update = seen
            .iter()
            .find(|command| command.r#type == "update_fusion_settings")
            .expect("the patch should have been sent as update_fusion_settings");
        let patch: serde_json::Value =
            serde_json::from_str(&update.fusion_settings_json).expect("the patch is JSON");
        assert_eq!(
            patch["expected_revision"], 0,
            "the patch is based on the revision that was read, got: {patch}"
        );
        assert_eq!(
            patch["configuration"]["panel_timeout_secs"], 90,
            "the patch carries the timeout that changed, got: {patch}"
        );
        assert!(
            patch["enabled"].is_null(),
            "--panel-timeout must not claim to change `enabled`, got: {patch}"
        );
    }

    #[tokio::test]
    async fn a_patch_the_settings_writer_refuses_is_reported_with_its_sentence() {
        let current = future_fusion::Settings::default();
        let mut agent = MockAgent::default();
        agent.responses.insert(
            "get_fusion_settings".into(),
            serde_json::to_string(&current).expect("serialize settings"),
        );
        let address = crate::test_server::spawn_mock(agent).await;
        let _guard = crate::test_env::lock_env().await;
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from(address),
        )])
        .with_temp_home();

        let (out, _captured) = Output::memory();
        let error = fusion(Some("settings"), &args(&["--enable", "--disable"]), &out)
            .await
            .expect_err("--enable and --disable in one command must be refused");
        assert!(
            error.contains("Choose --enable or --disable once"),
            "the refusal should be the settings writer's own, got: {error}"
        );
    }
}
