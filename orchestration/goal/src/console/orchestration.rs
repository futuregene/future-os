//! Strict parsing for bounded relay authorization. A valueless flag or a
//! duplicate option must not silently change the scope of a paid launch.
use super::cmd_run;
use crate::scheduler::relay;
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use std::collections::HashMap;

fn options<'a>(args: &'a [String], allowed: &[&str]) -> Result<HashMap<&'a str, &'a str>> {
    let mut values = HashMap::new();
    let mut iter = args.iter().map(String::as_str);
    while let Some(key) = iter.next() {
        ensure!(allowed.contains(&key), "unexpected argument {key}");
        let value = if key == "--execute" {
            "true"
        } else {
            iter.next()
                .filter(|v| !v.starts_with('-') && !v.trim().is_empty())
                .with_context(|| format!("value required for {key}"))?
        };
        ensure!(
            values.insert(key, value).is_none(),
            "duplicate option {key}"
        );
    }
    Ok(values)
}

pub(super) fn evaluate(store: &Store, args: &[String]) -> Result<()> {
    let values = options(args, &["--goal", "--compare"])?;
    let mut ids = vec![*values.get("--goal").context("--goal required")?];
    if let Some(others) = values.get("--compare") {
        ids.extend(others.split(',').map(str::trim));
    }
    let report = crate::quota::evaluation::build_evaluation_report(store, &ids)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

pub(super) async fn relay(store: &Store, args: &[String]) -> Result<()> {
    let values = options(
        args,
        &[
            "--goal",
            "--agents",
            "--todos",
            "--max-turns",
            "--max-parallel",
            "--execute",
        ],
    )?;
    ensure!(
        values.contains_key("--execute"),
        "relay requires explicit --execute"
    );
    let required = |key: &str| {
        values
            .get(key)
            .copied()
            .with_context(|| format!("{key} required"))
    };
    let list = |key: &str| -> Result<Vec<String>> {
        Ok(required(key)?
            .split(',')
            .map(|s| s.trim().to_owned())
            .collect())
    };
    let opts = relay::Options {
        execute: true,
        agents: list("--agents")?,
        todos: list("--todos")?,
        max_turns: required("--max-turns")?.parse()?,
        max_parallel: required("--max-parallel")?.parse()?,
    };
    let root = store.root_path();
    let completed = relay::run(store, required("--goal")?, &opts, |args| {
        let worker = Store::open(&root);
        async move { cmd_run(&mut worker?, &args).await }
    })
    .await?;
    println!("Relay completed: {}", serde_json::to_string(&completed)?);
    Ok(())
}
