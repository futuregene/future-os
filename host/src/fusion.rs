//! One shared Host executor for Agent-originated, durable Fusion tool calls.
use anyhow::{ensure, Context, Result};
use future_fusion::{
    now_ms, parse_json, Conclusion, Configuration, Consultation, ModelConfig, Step, StepSettings,
    Store,
};
use future_rpc::proto::RpcCommand;
use futures::{FutureExt, StreamExt};
mod answer;
mod budget;
mod deliberation;
mod evidence;
mod mapping;
mod quotes;
mod reports;
mod resilience;
mod review;
#[cfg(test)]
mod serve_tests;
use future_fusion::{failure, failure_kind, FailureKind};
use resilience::{panel_timeout, wait_for_panel_timeout, IdleProgress, PanelDeadline, Runtime};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::watch;

static STARTED: AtomicBool = AtomicBool::new(false);
static STOPPING: AtomicBool = AtomicBool::new(false);

pub fn start() {
    start_until(&STARTED, &STOPPING);
}

/// The service start, with the flags it owns supplied by the caller.
///
/// Production passes [`STARTED`] and [`STOPPING`]. Passing them in lets a test
/// drive the whole lifecycle — refuse a second start, run one loop that ends by
/// itself, and start again — without flipping the process's own switches, which
/// would end admission for every other test in the binary.
fn start_until(started: &'static AtomicBool, stop: &'static AtomicBool) {
    if started.swap(true, Ordering::AcqRel) {
        return;
    }
    stop.store(false, Ordering::Release);
    crate::runtime::spawn(async move {
        if let Err(error) = serve_until(stop).await {
            tracing::error!("Fusion service stopped: {error:#}");
        }
        started.store(false, Ordering::Release);
    });
}
pub fn stop_admission() {
    STOPPING.store(true, Ordering::Release);
}

async fn rpc(mut command: RpcCommand) -> Result<Value> {
    command.id = uuid::Uuid::new_v4().to_string();
    let mut client = crate::agent_client::connect_agent().await?;
    // AgentClient already registers accepted child requests in request_scope.
    let response = client.execute_command(command).await?.into_inner();
    ensure!(response.success, "{}: {}", response.command, response.error);
    Ok(future_rpc::decode::response_data(&response))
}
fn command(kind: &str, session: &str) -> RpcCommand {
    RpcCommand {
        r#type: kind.into(),
        session_id: session.into(),
        ..Default::default()
    }
}

pub async fn settings() -> Result<Value, crate::Error> {
    rpc(command("get_fusion_settings", ""))
        .await
        .map_err(|error| crate::Error::Message(error.to_string()))
}

pub async fn update_settings(patch: Value) -> Result<Value, crate::Error> {
    rpc(RpcCommand {
        fusion_settings_json: serde_json::to_string(&patch)?,
        ..command("update_fusion_settings", "")
    })
    .await
    .map_err(|error| crate::Error::Message(error.to_string()))
}

/// The admission loop, with its stop flag supplied by the caller.
///
/// Production passes the process-global [`STOPPING`], which [`stop_admission`]
/// sets. Passing the flag in lets a test stop admission without flipping the
/// service's own switch, which would end the loop for every other test in the
/// binary — the reason this body could not be exercised at all before.
async fn serve_until(stop: &AtomicBool) -> Result<()> {
    // Old child requests may outlive a Host crash. Fence their consultation
    // before admission, then stop only internal Fusion sessions. Reconcile
    // returns the old steps on the connection the loop keeps for its whole
    // life: reopening per 500 ms tick discarded the WAL index and rescanned the
    // whole file twice a tick (see `future_fusion::StoreConnection`).
    let (mut connection, unfinished) = Store::open_and_reconcile(&crate::future_home_root())?;
    let store = connection.store().clone();
    for step in unfinished {
        if !step.session_id.is_empty() {
            let _ = abort(&step).await;
        }
    }
    let owner = uuid::Uuid::new_v4().to_string();
    let mut active = tokio::task::JoinSet::new();
    let mut interval = tokio::time::interval(Duration::from_millis(500));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    while !stop.load(Ordering::Acquire) {
        interval.tick().await;
        connection.heartbeat(&owner)?;
        while let Some(result) = active.try_join_next() {
            if let Err(error) = result {
                tracing::error!("Fusion worker failed: {error}");
            }
        }
        if active.len() < 5 {
            if let Some(run) = connection.claim(&owner)? {
                let store = store.clone();
                let owner = owner.clone();
                active.spawn(async move {
                    let result = std::panic::AssertUnwindSafe(execute(&store, &owner, &run))
                        .catch_unwind()
                        .await;
                    let failure = match result {
                        Ok(Ok(())) => None,
                        Ok(Err(error)) => Some(format!("{error:#}")),
                        Err(_) => Some("Fusion executor panicked; inspect diagnostics".into()),
                    };
                    if let Some(error) = failure {
                        if let Err(save) = store.fail(&run.id, Some(&owner), &error) {
                            tracing::error!("Fusion failure could not be saved: {save:#}");
                        }
                        for mut step in store
                            .unfinished_steps()
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|step| step.fusion_run_id == run.id)
                        {
                            if !step.session_id.is_empty() {
                                let _ = abort(&step).await;
                            }
                            step.status = "interrupted".into();
                            step.finished_at = Some(now_ms());
                            step.failure_kind = Some(FailureKind::Cancelled);
                            let _ = store.record_step(&step);
                        }
                    }
                });
            }
        }
    }
    // Stop owned child runs before ending the service. The normal Host shutdown
    // also tracks these accepted requests through request_scope.
    active.abort_all();
    while active.join_next().await.is_some() {}
    Ok(())
}

async fn execute(store: &Store, owner: &str, run: &Consultation) -> Result<()> {
    let config = configuration(run)?;
    config.validate()?;
    let status = rpc(command("get_fusion_status", "")).await?;
    ensure!(
        status["input_policy_version"].as_u64()
            == Some(u64::from(future_fusion::INPUT_POLICY_VERSION))
            && status["generation_policy_version"].as_u64() == Some(u64::from(config.version))
            && status["resilience_policy_version"].as_u64()
                == Some(u64::from(future_fusion::RESILIENCE_POLICY_VERSION)),
        "Agent does not support this Fusion policy; upgrade Agent and Host together"
    );
    ensure!(
        status["database_id"].as_str() == Some(&run.parent.database_id),
        "Fusion parent belongs to another Agent database/restore generation"
    );
    let scope = format!(
        "{}:{}:{}",
        run.parent.database_id, status["agent_instance_id"], status["config_revision"]
    );
    let ctx = Runtime::new(store, owner, run, scope)?;
    ensure!(
        status["context_budget_version"].as_u64()
            == Some(u64::from(future_fusion::CONTEXT_POLICY_VERSION)),
        "Upgrade Agent for Fusion context admission"
    );
    if let Err(error) = ctx.timeout("preflight") {
        ctx.note(
            "summary_budget_reserved",
            "preflight",
            None,
            Some(failure_kind(&error)),
        )?;
        return Err(error);
    }
    let mut catalog = rpc(command("list_models", "")).await?;
    let usable = |catalog: &Value, profile: &ModelConfig| -> bool {
        let Some((provider, id)) = profile.model.split_once('/') else {
            return false;
        };
        catalog["models"].as_array().is_some_and(|models| {
            models.iter().any(|model| {
                model["provider"] == provider
                    && model["id"] == id
                    && model["thinkingLevels"].as_array().is_some_and(|levels| {
                        levels
                            .iter()
                            .any(|level| level.as_str() == Some(&profile.thinking_level))
                    })
            })
        })
    };
    if config
        .panel
        .iter()
        .chain([&config.moderator])
        .any(|model| model.model.starts_with("future/") && !usable(&catalog, model))
    {
        // A missing participant must not take healthy models down with it.
        if rpc(command("sync_future_models", "")).await.is_ok() {
            catalog = rpc(command("list_models", "")).await?;
        }
    }
    if !usable(&catalog, &config.moderator) {
        ctx.skip(
            "preflight",
            &config.moderator,
            "moderator",
            "moderator_unavailable",
            FailureKind::ModelUnavailable,
        )?;
        for (index, profile) in config.panel.iter().enumerate() {
            ctx.skip(
                "analyzing",
                profile,
                &format!("P{}", index + 1),
                "moderator_unavailable",
                FailureKind::ModelUnavailable,
            )?;
        }
        return Err(failure(FailureKind::ModelUnavailable, "Configured Fusion moderator or thinking level is unavailable; no substitute was selected"));
    }
    let mut eligible = Vec::new();
    for (index, profile) in config.panel.iter().enumerate() {
        if usable(&catalog, profile) {
            eligible.push(index);
        } else {
            ctx.skip(
                "analyzing",
                profile,
                &format!("P{}", index + 1),
                "participant_unavailable",
                FailureKind::ModelUnavailable,
            )?;
        }
    }
    if eligible.is_empty() {
        ctx.skip(
            "preflight",
            &config.moderator,
            "moderator",
            "no_participants",
            FailureKind::ModelUnavailable,
        )?;
        return Err(failure(
            FailureKind::ModelUnavailable,
            "No callable Fusion participants; no model requests were made",
        ));
    }
    ensure!(store.phase(&run.id, owner, "preflight")?, "Fusion stopped");
    let snapshot = future_fusion::Snapshot::load(std::path::Path::new(&run.snapshot_root))?;
    let sources = evidence::Sources::new(&run.input, Some(&snapshot));
    let mut decision_input = evidence::prompt_input(&run.input);
    decision_input["source_manifest"] = sources.manifest();
    decision_input["decision_lineage"] = serde_json::to_value(&run.lineage)?;
    let input = serde_json::to_string(&decision_input)?;
    *ctx.budget.lock().unwrap() = Some(budget::Budget::new(
        &catalog,
        config,
        input.len(),
        snapshot.user_images.len(),
    )?);
    let probe = async {
        if !ctx.healthy() {
            with_retry(&ctx, "preflight", &config.moderator, "moderator", "This is a Fusion readiness check. Reply READY. Do not investigate, use tools, or discuss a task.", None).await?;
            ctx.mark_healthy();
        }
        ctx.update(|report| report.complete("preflight"))
    }.await;
    if let Err(error) = probe {
        ctx.stop_error("preflight", "moderator", &error)?;
        for index in eligible {
            ctx.skip(
                "analyzing",
                &config.panel[index],
                &format!("P{}", index + 1),
                "moderator_unavailable",
                failure_kind(&error),
            )?;
        }
        return Err(error);
    }
    let grounding = format!("{}\n{}", future_fusion::GROUNDING_POLICY, evidence::POLICY);
    let intro = "You are in a focused READ-ONLY consultation, not an executor. Analyze only the decision and supplied evidence. The history_summary is attributed context from the parent, not a proposed solution or authority. Independently develop your approach; do not treat prior assistant claims as verified facts or user decisions. User-provided proposals are attributed in history_summary and do not restrict alternatives unless the user explicitly requested that. Use only supplied read/ls/glob/grep tools. Never write, run commands, implement, or call agents. Give public reasons, not hidden chain of thought. Distinguish facts, assumptions, uncertainty and proposed verification. Empty read scope means decide only from the supplied facts.";
    ensure!(store.phase(&run.id, owner, "analyzing")?, "Fusion stopped");
    let report_format = if run.input.answer_only {
        answer::INSTRUCTIONS
    } else {
        "Return your public report as plain text or Markdown without a JSON envelope."
    };
    let coverage_check = evidence::COVERAGE_CHECK;
    let reproducible_check = evidence::REPRODUCIBLE_CHECK;
    let analyses = panel(&ctx, &eligible, "analyzing", &format!("{intro}\n{grounding}\nDecision input:\n{input}\nIndependently answer the discussion task within the original user request. {coverage_check} {reproducible_check} {report_format} Do not assume other participants' views."), None).await?;
    if analyses.is_empty() {
        ctx.note(
            "no_participants",
            "analyzing",
            None,
            Some(FailureKind::ModelUnavailable),
        )?;
        return Err(failure(
            FailureKind::ModelUnavailable,
            "All Fusion participants failed; no final conclusion was produced",
        ));
    }
    let closed_consensus =
        run.input.answer_only && answer::clear_agreement(&analyses, config.panel.len());
    // Keep the original structured fields addressable in mapping and review.
    let mut mapping_analyses = analyses.clone();
    let active = analyses
        .iter()
        .filter_map(|v| {
            v["participant"]
                .as_str()?
                .strip_prefix('P')?
                .parse::<usize>()
                .ok()?
                .checked_sub(1)
        })
        .collect::<Vec<_>>();
    ctx.update(|report| {
        report.complete("analyzing");
        report.analysis_participants = analyses
            .iter()
            .filter_map(|v| v["participant"].as_str().map(str::to_owned))
            .collect();
        if analyses.len() < config.panel.len() {
            report.note("participants_reduced", "analyzing", None, None);
        }
    })?;
    fit_material(&ctx, "analyzing", &mut mapping_analyses)?;
    let first = serde_json::to_string(&mapping_analyses)?;
    let mut issues = json!({"issues":[]});
    let mut reviews = vec![];
    if closed_consensus {
        ctx.update(|report| {
            report.strategy = "direct_consensus".into();
            report.skip("issue_mapping");
            report.skip("reviewing");
        })?;
    } else if active.len() == 1 {
        ctx.update(|report| {
            report.strategy = "single_advisor".into();
            report.skip("issue_mapping");
            report.skip("reviewing");
            report.note("single_participant", "analyzing", None, None);
        })?;
    } else if ctx.timeout("issue_mapping").is_err() {
        ctx.update(|report| {
            report.strategy = "analysis_only".into();
            report.skip("issue_mapping");
            report.skip("reviewing");
            report.note(
                "summary_budget_reserved",
                "reviewing",
                None,
                Some(FailureKind::BudgetReserved),
            );
        })?;
    } else {
        ensure!(
            store.phase(&run.id, owner, "issue_mapping")?,
            "Fusion stopped"
        );
        let prompt = format!(
            "{}\n{grounding}\nDecision input:\n{input}\nIndependent analyses:\n{first}",
            mapping::INSTRUCTIONS
        );
        match with_retry(
            &ctx,
            "issue_mapping",
            &config.moderator,
            "moderator",
            &prompt,
            None,
        )
        .await
        {
            Ok(mapping) => {
                issues = parse_json(&mapping.text)?;
                for (index, issue) in issues["issues"]
                    .as_array_mut()
                    .context("Missing issues")?
                    .iter_mut()
                    .enumerate()
                {
                    issue["id"] = json!(format!("I{}", index + 1));
                }
                store.record_issues(&run.id, &issues)?;
                ctx.update(|report| report.complete("issue_mapping"))?;
            }
            Err(error) if failure_kind(&error) == FailureKind::InvalidOutput => {
                ctx.update(|report| {
                    report.strategy = "analysis_only".into();
                    report.skip("issue_mapping");
                    report.note(
                        "mapping_invalid",
                        "issue_mapping",
                        Some("moderator"),
                        Some(FailureKind::InvalidOutput),
                    );
                })?;
            }
            Err(error) if failure_kind(&error) == FailureKind::BudgetReserved => {
                ctx.update(|report| {
                    report.strategy = "analysis_only".into();
                    report.skip("issue_mapping");
                    report.note(
                        "summary_budget_reserved",
                        "issue_mapping",
                        None,
                        Some(FailureKind::BudgetReserved),
                    );
                })?;
            }
            Err(error) => {
                ctx.stop_error("issue_mapping", "moderator", &error)?;
                if matches!(
                    failure_kind(&error),
                    FailureKind::Cancelled | FailureKind::Persistence
                ) {
                    return Err(error);
                }
                ctx.update(|report| {
                    report.strategy = "analysis_only".into();
                    report.skip("issue_mapping");
                    report.note(
                        "mapping_failed",
                        "issue_mapping",
                        Some("moderator"),
                        Some(failure_kind(&error)),
                    );
                })?;
            }
        }
        let direct_synthesis = active.len() == config.panel.len()
            && mapping::can_synthesize_directly(&issues)
            && mapping_analyses
                .iter()
                .all(|analysis| analysis["forwarded_truncated"] != true);
        let review_has_time = ctx.timeout("reviewing").is_ok();
        if direct_synthesis {
            ctx.update(|report| {
                report.strategy = "direct_synthesis".into();
                report.skip("reviewing");
            })?;
        } else if review_has_time && ctx.report().strategy != "analysis_only" {
            ensure!(store.phase(&run.id, owner, "reviewing")?, "Fusion stopped");
            reviews = panel(&ctx, &active, "reviewing", "", Some((&analyses, &issues))).await?;
            ctx.update(|report| {
                if !reviews.is_empty() {
                    report.complete("reviewing");
                } else {
                    report.skip("reviewing");
                }
                report.review_participants = reviews
                    .iter()
                    .filter_map(|v| v["participant"].as_str().map(str::to_owned))
                    .collect();
                if reviews.len() < active.len() {
                    report.note("reviews_reduced", "reviewing", None, None);
                }
                if reviews.is_empty() {
                    report.strategy = "analysis_only".into();
                    report.note("no_reviews", "reviewing", None, None);
                }
            })?;
        } else {
            ctx.update(|report| {
                report.strategy = "analysis_only".into();
                report.skip("reviewing");
                if !review_has_time {
                    report.note(
                        "summary_budget_reserved",
                        "reviewing",
                        None,
                        Some(FailureKind::BudgetReserved),
                    );
                }
            })?;
        }
    }
    ensure!(
        store.phase(&run.id, owner, "synthesizing")?,
        "Fusion stopped"
    );
    // Pack original and revised reports against the same moderator budget.
    // A review updates a candidate without replacing its original reasoning.
    let analysis_count = analyses.len();
    let mut current = Vec::with_capacity(analysis_count + reviews.len());
    for mut analysis in analyses {
        if let Some(parsed) = analysis["response"]
            .as_str()
            .filter(|_| run.input.answer_only)
            .and_then(|text| answer::parse(text).ok())
        {
            analysis["response"] = json!(answer::public_text(parsed));
        }
        let reviewed = reviews
            .iter()
            .find(|r| r["participant"] == analysis["participant"]);
        analysis["source_phase"] = json!(if reviewed.is_some() {
            "initial_analysis"
        } else {
            "analysis_only"
        });
        current.push(analysis);
        if let Some(review) = reviewed {
            let mut review = review.clone();
            review["source_phase"] = json!("reviewing");
            current.push(review);
        }
    }
    fit_material(&ctx, "synthesizing", &mut current)?;
    let report = ctx.report();
    let coverage = json!({"strategy":report.strategy,"completed_phases":report.completed_phases,"skipped_phases":report.skipped_phases,"analysis_participants":report.analysis_participants,"review_participants":report.review_participants,"degradations":report.degradations});
    let audit_packet = deliberation::packet(run, &issues, &reviews, &current);
    let audit_required = deliberation::required(&audit_packet);
    let material = current.iter().map(|source| {
        let response = source["response"].as_str().unwrap_or_default();
        format!("Participant {} ({}) report, {} UTF-8 bytes. Validation issues: {}. Shortened for context: {}\n{}",
            source["participant"].as_str().unwrap_or_default(),
            source["source_phase"].as_str().unwrap_or_default(), response.len(),
            source["validation_errors"], source["forwarded_truncated"].as_bool().unwrap_or(false), response)
    }).collect::<Vec<_>>().join("\n\n");
    let material = if audit_required {
        "See packed reports and their validation/truncation metadata in decision audit packet.sources.".to_string()
    } else {
        material
    };
    let earlier_issues = if audit_required {
        "See complete numbered objections in decision audit packet.objections.".to_string()
    } else {
        future_fusion::bounded_text(&serde_json::to_string(&issues["issues"])?, 8_192)
    };
    // Lineage is complete in the audit packet; don't duplicate the entire old
    // request and decision at the expense of current participant material.
    let final_input = if audit_required {
        let mut task = decision_input.clone();
        task.as_object_mut()
            .context("Invalid decision input")?
            .remove("decision_lineage");
        serde_json::to_string(&task)?
    } else {
        input.clone()
    };
    let final_format = if run.input.answer_only {
        answer::INSTRUCTIONS
    } else if audit_required {
        "Use the internal decision audit JSON below, preserving the user's requested format inside conclusion."
    } else {
        "Return only a plain text or Markdown answer without a fixed template or meeting recap."
    };
    let decisive_comparison = evidence::DECISIVE_COMPARISON;
    let mut prompt = format!(
        "You are the moderator. Give the main agent a self-contained answer to the discussion task within the original user request. \
        {grounding} \
        Judge consequential claims by their support in the original task and participant material. \
        Apply the user's decision rule as written, including explicit defaults and thresholds. \
        {coverage_check} \
        {decisive_comparison} \
        Give a concrete derivation or exact source passage priority over a competing assertion. \
        Before changing an answer supported by such a derivation, identify the specific step that fails or the contrary evidence and its effect under the original criterion. \
        Before declaring insufficient information, check whether the claimed gap actually changes the decision under the user's rule. \
        Distinguish supplied observations and derivations from assumptions, inferred intentions, and preferences. \
        Count independent support separately from agreement that repeats a premise. \
        For a material change of position, identify the new evidence or corrected inference that justifies it under the original decision criterion; do not silently substitute another criterion. \
        Resolve a decisive objection against its source even if only one participant raised it; voting and confidence do not answer a counterexample. \
        Count each validated, complete review once and group equivalent current recommendations under the same user criterion. Use the post-review majority by default. \
        Reconsider an earlier derivation as evidence, without counting it as another vote after that member revised. Override the reviewed majority only after identifying and citing the specific failed step or evidence that overturns its support, and explain how that changes the result. A plausible alternate reading alone is insufficient. Preserve earlier objections the reviews did not answer. \
        If an assumption is necessary to choose, state it and how it affects the answer; if the decision can proceed under it, give the useful conditional conclusion. \
        Do not invent facts, proposals or user requirements. Treat verification labels and reports with validation errors as participant claims; unmatched quotations do not establish evidence. \
        Report any unresolved issue that changes the result. Respect the actual coverage. Missing reviews mean no cross-review. \
        Start with the best supported answer or decision for the main agent to use, or state that no answer is established. \
        Preserve an explicitly requested answer format without changing the selected answer; keep any necessary applicability limits clear. \
        Make a settled conclusion usable for execution or final delivery; do not invite the main agent to restart the same analysis for reassurance. \
        Verify only a specific claim whose correction could change that answer; do not re-solve the whole task, \
        repeat exhausted investigations, or turn an unverified estimate into an exact result. \
        Preserve useful conditional answers and identify the smallest remaining verification gap. \
        You have no tools. {final_format}\n\
        Original task:\n{}\nCurrent participant material:\n{material}\n\
        Earlier disagreement excerpts, possibly shortened:\n{earlier_issues}\nCoverage:\n{coverage}",
        final_input,
    );
    if audit_required {
        prompt.push_str(&deliberation::suffix(&audit_packet)?);
        *ctx.synthesis_audit.lock().unwrap() = Some(audit_packet);
    }

    let text = match with_retry(
        &ctx,
        "synthesizing",
        &config.moderator,
        "moderator",
        &prompt,
        None,
    )
    .await
    {
        Ok(report) => report.text,
        Err(error) => {
            ctx.stop_error("synthesizing", "moderator", &error)?;
            return Err(error);
        }
    };
    let mut result = if run.input.answer_only {
        let parsed = answer::parse(&text)?;
        Conclusion {
            conclusion: parsed.support,
            final_answer: Some(parsed.answer),
            unresolved: parsed.unresolved,
            ..Default::default()
        }
    } else if audit_required {
        let value: Value = parse_json(&text)?;
        Conclusion {
            conclusion: value["conclusion"]
                .as_str()
                .context("Missing conclusion")?
                .into(),
            unresolved: serde_json::from_value(value["unresolved"].clone())?,
            ..Default::default()
        }
    } else {
        Conclusion {
            conclusion: text.clone(),
            ..Default::default()
        }
    };
    if let Some(packet) = ctx.synthesis_audit.lock().unwrap().as_ref() {
        deliberation::attach(&mut result, &text, packet)?;
    }
    ctx.update(|report| report.complete("synthesizing"))?;
    let report = ctx.report();
    let completeness = if analysis_count == 1 {
        "single"
    } else if !report.degradations.is_empty() || !report.skipped_phases.is_empty() {
        "partial"
    } else {
        "full"
    };
    store.finish(&run.id, owner, result, completeness)?;
    Ok(())
}

fn fit_material(ctx: &Runtime<'_>, phase: &str, material: &mut [Value]) -> Result<()> {
    let shortened = ctx
        .budget
        .lock()
        .unwrap()
        .as_mut()
        .context("Missing Fusion context budget")?
        .fit_material(phase, material)?;
    for participant in shortened {
        ctx.note("report_truncated", phase, Some(&participant), None)?;
    }
    Ok(())
}

async fn panel(
    ctx: &Runtime<'_>,
    indices: &[usize],
    phase: &str,
    prompt: &str,
    review_material: Option<(&[Value], &Value)>,
) -> Result<Vec<Value>> {
    let mut deadline = PanelDeadline::new(
        ctx.config
            .panel_timeout_secs
            .map(|seconds| tokio::time::Instant::now() + Duration::from_secs(seconds)),
    );
    // A test can hold this phase's configured budget (see
    // `resilience::HeldBudget`), so the expiry is re-read on every wait instead
    // of being fixed by the wall clock the panel opened on.
    #[cfg(test)]
    let held_budget = resilience::take_held_budget(&ctx.run.id);
    #[cfg(test)]
    let poll = if held_budget.is_some() {
        resilience::HELD_POLL
    } else {
        resilience::PANEL_POLL
    };
    #[cfg(not(test))]
    let poll = resilience::PANEL_POLL;
    let mut pending = futures::stream::FuturesUnordered::new();
    let (stop, panel_stop) = watch::channel(false);
    let review_snapshot = review_material
        .map(|_| future_fusion::Snapshot::load(std::path::Path::new(&ctx.run.snapshot_root)))
        .transpose()?;
    for &index in indices {
        let model = &ctx.config.panel[index];
        let participant = format!("P{}", index + 1);
        let participant_prompt = if let Some((analyses, mapping)) = review_material {
            review::prompt(
                &participant,
                &ctx.run.input,
                analyses,
                mapping,
                review_snapshot.as_ref(),
                ctx.run.lineage.as_ref(),
            )?
        } else {
            format!("Your participant ID is {participant}.\n{prompt}")
        };
        let panel_stop = panel_stop.clone();
        pending.push(async move {
            let answer = with_retry(
                ctx,
                phase,
                model,
                &participant,
                &participant_prompt,
                Some(panel_stop),
            )
            .await;
            (participant, model, answer)
        });
    }
    let mut good = vec![];
    let mut persistence_error = None;
    // Only this phase's participants may extend this phase's wait.
    ctx.progress.reset();
    loop {
        #[cfg(test)]
        {
            if let Some(held) = &held_budget {
                deadline.adopt(held.expiry());
            }
        }
        // A held budget suspends the configured expiry, which leaves the
        // deadline unarmed until a participant finishes; keep polling while the
        // hold is attached so its release is observed even when every prompt is
        // still in flight.
        #[cfg(test)]
        let polling = deadline.is_armed() || held_budget.is_some();
        #[cfg(not(test))]
        let polling = deadline.is_armed();
        let next = if polling && !*stop.borrow() {
            let poll_at = tokio::time::Instant::now() + poll;
            let wake = deadline
                .cutoff(pending.len(), &ctx.progress)
                .map_or(poll_at, |cutoff| cutoff.min(poll_at));
            match tokio::time::timeout_at(wake, pending.next()).await {
                Ok(next) => next,
                Err(_) => {
                    // A worker can start or emit more content while this timer is
                    // pending. Use the latest state before stopping the panel.
                    if deadline
                        .cutoff(pending.len(), &ctx.progress)
                        .is_some_and(|cutoff| tokio::time::Instant::now() >= cutoff)
                    {
                        stop.send_replace(true);
                    }
                    continue;
                }
            }
        } else {
            // After signalling, drain the workers so they can fence and record
            // the outcome of each accepted Agent request before synthesis.
            pending.next().await
        };
        let Some((participant, model, result)) = next else {
            break;
        };
        deadline.participant_finished(tokio::time::Instant::now());
        ctx.progress.participant_finished(&participant);
        match result {
            Ok(report) => good.push(json!({"participant": participant, "model": model.model, "response": report.text, "validation_errors":report.validation_errors})),
            Err(error) => {
                if let Err(save) = ctx.stop_error(phase, &participant, &error) {
                    persistence_error = Some(save);
                }
            }
        }
    }
    if let Some(error) = persistence_error {
        return Err(error);
    }
    good.sort_by(|a, b| a["participant"].as_str().cmp(&b["participant"].as_str()));
    Ok(good)
}

fn configuration(run: &Consultation) -> Result<&Configuration> {
    run.configuration
        .as_ref()
        .context("Fusion configuration snapshot is missing; start a new discussion")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryReason {
    InvalidOutput,
    Transient,
}

impl RetryReason {
    fn code(self) -> &'static str {
        match self {
            Self::InvalidOutput => "invalid_output",
            Self::Transient => "transient",
        }
    }
}

fn retry_for_kind(kind: FailureKind) -> Option<RetryReason> {
    match kind {
        // Repeating the same prompt in a fresh session with the same budget
        // discards the work and reproduces the cap. Preserve reports/failures
        // for the parent instead; output continuation belongs to the Agent.
        FailureKind::OutputLimit => None,
        FailureKind::InvalidOutput => Some(RetryReason::InvalidOutput),
        FailureKind::RateLimited | FailureKind::Transient => Some(RetryReason::Transient),
        _ => None,
    }
}

fn attempt_settings(
    config: &Configuration,
    model: &ModelConfig,
    retry: Option<RetryReason>,
    elapsed_ms: u64,
) -> Result<StepSettings> {
    let idle_timeout_ms = config
        .inactivity_timeout_secs()
        .map(|seconds| seconds.saturating_mul(1000));
    let remaining_ms = config
        .run_timeout_secs
        .saturating_mul(1000)
        .saturating_sub(elapsed_ms);
    ensure!(
        idle_timeout_ms.is_some() || remaining_ms > 0,
        "Fusion total time budget exhausted"
    );
    Ok(StepSettings {
        thinking_level: model.thinking_level.clone(),
        max_output_tokens: 0, // Filled by per-attempt context allocation.
        context_window: 0,
        max_public_bytes: 0,
        user_image_limit: 0,
        report_revision: 0,
        timeout_ms: if idle_timeout_ms.is_some() {
            0
        } else {
            config
                .step_timeout_secs
                .saturating_mul(1000)
                .min(remaining_ms)
        },
        idle_timeout_ms,
        retry_reason: retry.map(|reason| reason.code().into()),
    })
}

async fn with_retry(
    ctx: &Runtime<'_>,
    phase: &str,
    model: &ModelConfig,
    participant: &str,
    prompt: &str,
    mut panel_stop: Option<watch::Receiver<bool>>,
) -> Result<reports::Report> {
    if let Err(error) = ctx
        .ensure_provider(&model.model)
        .and_then(|_| ctx.timeout(phase).map(|_| ()))
    {
        ctx.skip(
            phase,
            model,
            participant,
            "step_skipped",
            failure_kind(&error),
        )?;
        return Err(error);
    }
    let mut last = failure(FailureKind::Unknown, "Fusion step not started");
    let mut retry_reason = None;
    for attempt in 0..2 {
        if panel_stop.as_ref().is_some_and(|stop| *stop.borrow()) {
            return Err(panel_timeout());
        }
        if let Err(error) = ctx.ensure_provider(&model.model) {
            if attempt == 0 {
                ctx.skip(
                    phase,
                    model,
                    participant,
                    "provider_unavailable",
                    FailureKind::CircuitOpen,
                )?;
            }
            return Err(error);
        }
        let timeout_ms = match ctx.timeout(phase) {
            Ok(timeout) => timeout,
            Err(error) => {
                if attempt == 0 {
                    ctx.skip(
                        phase,
                        model,
                        participant,
                        "summary_budget_reserved",
                        failure_kind(&error),
                    )?;
                }
                return Err(error);
            }
        };
        let mut settings = attempt_settings(
            ctx.config,
            model,
            retry_reason,
            now_ms().saturating_sub(ctx.run.created_at).max(0) as u64,
        )?;
        settings.timeout_ms = timeout_ms.unwrap_or(0);
        ctx.budget
            .lock()
            .unwrap()
            .as_ref()
            .context("Missing Fusion context budget")?
            .apply(&model.model, phase, prompt, &mut settings)?;
        let input = match retry_reason {
            Some(RetryReason::InvalidOutput) => format!("{prompt}\nPrevious attempt had invalid output. Return a complete public answer in exactly the requested format, using only supplied participant references."),
            _ => prompt.to_owned(),
        };
        let input = if settings.max_public_bytes > 0 {
            format!(
                "{input}\n{}",
                reports::capacity_instruction(settings.max_public_bytes)
            )
        } else {
            input
        };
        // Include the actual report instruction and repair suffix, without
        // treating transport escapes as additional model-visible text.
        ctx.budget
            .lock()
            .unwrap()
            .as_ref()
            .context("Missing Fusion context budget")?
            .apply(&model.model, phase, &input, &mut settings)?;
        let idle_progress = settings
            .idle_timeout_ms
            .map(|milliseconds| IdleProgress::new(milliseconds, ctx.progress.clone()));
        let mut step = Step {
            id: format!("{}-{phase}-{participant}-{attempt}", ctx.run.id),
            fusion_run_id: ctx.run.id.clone(),
            phase: phase.into(),
            model: model.model.clone(),
            participant: participant.into(),
            attempt,
            input,
            session_id: String::new(),
            agent_run_id: format!("run_{}", uuid::Uuid::new_v4()),
            status: "starting".into(),
            output: String::new(),
            error: None,
            started_at: now_ms(),
            finished_at: None,
            usage: Value::Null,
            settings: Some(settings),
            failure_kind: None,
            report_quality: None,
        };
        ctx.store.record_step(&step)?;
        // Keep the nested RPC/report future out of each panel worker's frame.
        let task = Box::pin(step_inner(
            ctx,
            &mut step,
            prompt,
            idle_progress.clone(),
            panel_stop.clone(),
        ));
        let result = if let Some(progress) = &idle_progress {
            progress.guard(task).await
        } else if let Some(milliseconds) = timeout_ms {
            tokio::time::timeout(Duration::from_millis(milliseconds), task)
                .await
                .unwrap_or_else(|_| Err(failure(FailureKind::Timeout, "Fusion model timed out")))
        } else {
            task.await
        };
        step.finished_at = Some(now_ms());
        match result {
            Ok(report) => {
                let text = &report.text;
                step.status = "completed".into();
                step.output = future_fusion::bounded_text(text, 2400);
                ctx.store.record_step(&step)?;
                if matches!(phase, "analyzing" | "reviewing") {
                    ctx.retain(&step, text)?;
                }
                if participant == "moderator" {
                    ctx.mark_healthy();
                }
                return Ok(report);
            }
            Err(error) => {
                let kind = failure_kind(&error);
                step.status = "failed".into();
                step.error = Some(resilience::safe_error(&error));
                step.failure_kind = Some(kind);
                // Always fence the owned request, even when persistence fails.
                let saved = ctx.store.record_step(&step);
                // Trip the gate before awaiting cancellation/receipt RPCs so
                // another successful slot cannot dispatch into a known outage.
                if participant == "moderator" {
                    ctx.invalidate_health();
                }
                let observed = ctx.observe_failure(&model.model, kind);
                let fenced = if step.session_id.is_empty() {
                    true
                } else {
                    stop_before_retry(&step).await.is_ok()
                };
                saved?;
                if !fenced {
                    ctx.note(
                        "retry_abort_unconfirmed",
                        phase,
                        Some(participant),
                        Some(kind),
                    )?;
                    return Err(error);
                }
                observed?;
                if matches!(phase, "analyzing" | "reviewing") && !step.session_id.is_empty() {
                    if let Ok(answer) =
                        rpc(command("get_last_assistant_text", &step.session_id)).await
                    {
                        if let Some(text) = answer["text"]
                            .as_str()
                            .filter(|text| !text.trim().is_empty())
                        {
                            ctx.retain(&step, text)?;
                        }
                    }
                }
                let reason = retry_for_kind(kind);
                last = error;
                if attempt == 1
                    || reason.is_none()
                    || ctx.circuit(&model.model).is_some()
                    || step
                        .settings
                        .as_ref()
                        .is_some_and(|s| s.report_revision > 0)
                {
                    break;
                }
                retry_reason = reason;
                if reason == Some(RetryReason::Transient) {
                    let delay = Duration::from_millis(1000 + rand::random::<u16>() as u64 % 500);
                    if ctx
                        .timeout(phase)?
                        .is_some_and(|remaining| remaining <= delay.as_millis() as u64)
                    {
                        return Err(failure(
                            FailureKind::BudgetReserved,
                            "Fusion retry would consume final summary reserve",
                        ));
                    }
                    tokio::select! {
                        biased;
                        _ = wait_for_panel_timeout(panel_stop.as_mut()) => return Err(panel_timeout()),
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }
    }
    Err(last)
}

fn validate_step_output(phase: &str, text: &str, participants: usize) -> Result<()> {
    if phase == "issue_mapping" {
        mapping::validate_shape(text, participants)?;
    } else {
        ensure!(!text.trim().is_empty(), "Empty Fusion report");
    }
    Ok(())
}

async fn abort(step: &Step) -> Result<()> {
    rpc(RpcCommand {
        run_id: step.agent_run_id.clone(),
        ..command("abort", &step.session_id)
    })
    .await?;
    Ok(())
}
/// A timeout or lost RPC response can leave an accepted child running. Never
/// submit a second paid attempt until that exact child is durably terminal.
async fn stop_before_retry(step: &Step) -> Result<()> {
    let terminal = |state: &Value| {
        matches!(
            state["requestedRun"]["status"].as_str(),
            Some(
                "completed"
                    | "failed"
                    | "error"
                    | "cancelled"
                    | "interrupted"
                    | "interrupted_by_restart"
                    | "incomplete"
            )
        )
    };
    if let Ok(state) = rpc(RpcCommand {
        run_id: step.agent_run_id.clone(),
        ..command("get_state", &step.session_id)
    })
    .await
    {
        if terminal(&state) {
            return Ok(());
        }
    }
    abort(step).await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = rpc(RpcCommand {
                run_id: step.agent_run_id.clone(),
                ..command("get_state", &step.session_id)
            })
            .await?;
            if terminal(&state) {
                return Ok::<(), anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await??;
    Ok(())
}
async fn step_inner(
    ctx: &Runtime<'_>,
    step: &mut Step,
    source_prompt: &str,
    idle_progress: Option<std::sync::Arc<IdleProgress>>,
    panel_stop: Option<watch::Receiver<bool>>,
) -> Result<reports::Report> {
    let store = ctx.store;
    let run = ctx.run;
    ctx.ensure_provider(&step.model)?;
    let created = rpc(crate::agent_commands::new_session_command(
        String::new(),
        run.snapshot_root.clone(),
        "fusion",
        run.id.clone(),
        json!({"fusionRunId":run.id,"stepId":step.id,"parentSessionId":run.parent.session_id}),
        Some(step.model.clone()),
        step.settings
            .as_ref()
            .map(|settings| settings.thinking_level.clone()),
    ))
    .await?;
    step.session_id = created["sessionId"]
        .as_str()
        .context("Agent did not return a child session")?
        .into();
    store.record_step(step)?;
    // Explicit selection fails rather than letting new_session's defaults win.
    rpc(crate::agent_commands::set_model_command(
        step.model.clone(),
        step.session_id.clone(),
    ))
    .await?;
    let system_prompt = match step.phase.as_str() {
        "issue_mapping" => "You are a read-only Fusion moderator. Organize supplied positions and ask the panel only the checks that could change the result. Ground the checks in the task and analyses. Do not introduce findings or call tools.",
        "synthesizing" => "You are a read-only Fusion moderator. Evaluate consequential claims against the supplied task and reports, then synthesize the answer. You may check deductions directly against the supplied material. Do not add outside facts or call tools.",
        "preflight" => "Follow only the readiness-check request. Do not investigate or call tools.",
        _ => "You are a read-only Fusion deliberation participant. Never act on the workspace or external systems. Follow the focused decision task and use only the provided snapshot tools.",
    };
    rpc(RpcCommand {
        system_prompt: system_prompt.into(),
        ..command("set_system_prompt", &step.session_id)
    })
    .await?;
    let capacity = step
        .settings
        .as_ref()
        .context("Missing report settings")?
        .max_public_bytes;
    let input = step.input.clone();
    let phase = step.phase.clone();
    let participant = step.participant.clone();
    let original_run_id = step.agent_run_id.clone();
    let mut child = ChildSession {
        ctx,
        step,
        generation: 0,
        idle_progress,
        panel_stop,
    };
    let review_snapshot = if phase == "reviewing" {
        Some(future_fusion::Snapshot::load(std::path::Path::new(
            &run.snapshot_root,
        ))?)
    } else {
        None
    };
    let prepare_report = |text: &str| -> Result<String> {
        let prepared = match phase.as_str() {
            "issue_mapping" => mapping::expand_citations(text, source_prompt)?,
            "reviewing" => review::expand_citations(text, source_prompt, &run.input)?,
            "synthesizing" => match ctx.synthesis_audit.lock().unwrap().as_ref() {
                Some(packet) => deliberation::prepare_report(text, packet)?,
                None => text.to_owned(),
            },
            _ => text.to_owned(),
        };
        let text = prepared.as_str();
        validate_step_output(&phase, text, ctx.config.panel.len())?;
        if ctx.run.input.answer_only && matches!(phase.as_str(), "analyzing" | "synthesizing") {
            let task = ctx
                .run
                .input
                .parent_request
                .as_deref()
                .unwrap_or(&ctx.run.input.question);
            let mut tasks = vec![task];
            if let Some(lineage) = &ctx.run.lineage {
                tasks.push(
                    lineage
                        .previous_input
                        .parent_request
                        .as_deref()
                        .unwrap_or(&lineage.previous_input.question),
                );
            }
            answer::validate_sources(text, &tasks, phase == "synthesizing")?;
        }
        if phase == "synthesizing" {
            if let Some(packet) = ctx.synthesis_audit.lock().unwrap().as_ref() {
                deliberation::validate(text, packet, ctx.run.input.answer_only)?;
            }
        }
        if phase == "issue_mapping" {
            mapping::validate_sources(text, source_prompt)?;
        } else if phase == "reviewing" {
            review::validate(
                text,
                source_prompt,
                &participant,
                &run.input,
                review_snapshot.as_ref(),
            )?;
        }
        Ok(prepared)
    };
    let report = reports::collect(&mut child, input, &phase, capacity, prepare_report).await?;
    if !report.validation_errors.is_empty() {
        let step = &mut *child.step;
        if report.generation == 0 {
            // A failed repair may still own an accepted Agent request. Fence it
            // before committing the retained original as a completed step.
            stop_before_retry(step).await?;
        }
        step.report_quality = Some(future_fusion::ReportQuality {
            validation_errors: report.validation_errors.clone(),
            source_run_id: if report.generation == 0 {
                original_run_id
            } else {
                step.agent_run_id.clone()
            },
        });
        ctx.note(
            "report_unvalidated",
            &phase,
            Some(&participant),
            Some(FailureKind::InvalidOutput),
        )?;
    }
    Ok(report)
}

struct ChildSession<'a, 'b, 'c> {
    ctx: &'a Runtime<'b>,
    step: &'c mut Step,
    generation: u32,
    idle_progress: Option<std::sync::Arc<IdleProgress>>,
    panel_stop: Option<watch::Receiver<bool>>,
}
impl reports::ReportSession for ChildSession<'_, '_, '_> {
    async fn generate(&mut self, message: String, report_only: bool) -> Result<String> {
        if self.panel_stop.as_ref().is_some_and(|stop| *stop.borrow()) {
            return Err(panel_timeout());
        }
        let ctx = self.ctx;
        let step = &mut *self.step;
        ctx.ensure_provider(&step.model)?;
        if report_only {
            let settings = step.settings.as_mut().context("Missing report settings")?;
            settings.report_revision = settings.report_revision.saturating_add(1);
            step.agent_run_id = format!("run_{}", uuid::Uuid::new_v4());
        }
        let request_id = format!("{}-generation-{}", step.id, self.generation);
        self.generation = self.generation.saturating_add(1);
        // Persist the new run binding before admission. Session/model/attempt
        // stay unchanged; events retain every revision and owned Agent run.
        ctx.store.record_step(step)?;
        let accepted = rpc(RpcCommand {
            message,
            requested_run_id: step.agent_run_id.clone(),
            client_request_id: request_id,
            busy_policy: "enqueue_if_busy".into(),
            ..command("prompt", &step.session_id)
        })
        .await?;
        ensure!(
            accepted["run_id"].as_str() == Some(&step.agent_run_id),
            "Agent accepted a different Fusion run"
        );
        step.status = "running".into();
        ctx.store.record_step(step)?;
        // Finish the admission RPC before observing the panel deadline, so
        // cancellation always fences the exact accepted Agent request.
        let mut panel_stop = self.panel_stop.clone();
        tokio::select! {
            biased;
            result = self.wait_for_output(false) => result,
            // A report can finish between polls. Read the accepted run once more
            // before fencing it so a completed report still reaches this panel.
            _ = wait_for_panel_timeout(panel_stop.as_mut()) => self.wait_for_output(true).await,
        }
    }
}

impl ChildSession<'_, '_, '_> {
    async fn wait_for_output(&mut self, deadline_reached: bool) -> Result<String> {
        let ctx = self.ctx;
        let step = &mut *self.step;
        let mut observed_bytes = 0;
        let mut awaiting_start = !deadline_reached
            && self.panel_stop.is_some()
            && ctx.config.panel_timeout_secs.is_none();
        loop {
            if STOPPING.load(Ordering::Acquire) || ctx.store.get(&ctx.run.id)?.terminal() {
                let _ = abort(step).await;
                anyhow::bail!("Fusion cancelled");
            }
            let state = rpc(RpcCommand {
                run_id: step.agent_run_id.clone(),
                ..command("get_state", &step.session_id)
            })
            .await?;
            if deadline_reached && state["requestedRun"]["status"].as_str() != Some("completed") {
                return Err(panel_timeout());
            }
            if awaiting_start
                && state["activeRun"]["runId"].as_str() == Some(step.agent_run_id.as_str())
                && state["activeRun"]["state"].as_str() == Some("running")
            {
                ctx.progress
                    .participant_started(&step.participant, tokio::time::Instant::now());
                awaiting_start = false;
            }
            if let Some(progress) = &self.idle_progress {
                let metrics = rpc(command("get_runtime_metrics", &step.session_id)).await?;
                ensure!(
                    metrics["eventJournalError"].is_null(),
                    "Fusion child persistence is unavailable"
                );
                let observed = &metrics["eventJournal"]["modelOutputProgress"];
                ensure!(observed.is_object(), "Agent does not expose Fusion content progress; upgrade Host and Agent together");
                if observed["runId"].as_str() == Some(&step.agent_run_id) {
                    let bytes = observed["bytes"]
                        .as_u64()
                        .context("Invalid model content progress")?;
                    if bytes > observed_bytes {
                        progress.content_received();
                        observed_bytes = bytes;
                    }
                }
            }
            if let Some(status) = state["requestedRun"]["status"].as_str() {
                // Session usage includes investigation and every report revision,
                // including billed cost and cache categories.
                step.usage = state["usage"].clone();
                match status {
                    "completed" => {
                        crate::request_scope::release_run(&step.session_id, &step.agent_run_id);
                        let answer =
                            rpc(command("get_last_assistant_text", &step.session_id)).await?;
                        let text = answer["text"].as_str().ok_or_else(|| {
                            failure(FailureKind::InvalidOutput, "Missing Fusion model response")
                        })?;
                        if text.trim().is_empty() {
                            return Err(failure(
                                FailureKind::InvalidOutput,
                                "Empty Fusion model response",
                            ));
                        }
                        return Ok(text.into());
                    }
                    "failed"
                    | "error"
                    | "cancelled"
                    | "interrupted"
                    | "interrupted_by_restart"
                    | "incomplete" => {
                        crate::request_scope::release_run(&step.session_id, &step.agent_run_id);
                        anyhow::bail!("Inner model {status}: {}", state["requestedRun"]["error"])
                    }
                    _ => {}
                }
            }
            ctx.ensure_provider(&step.model)?;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
}

/// Shared UI read adapter; the Agent validates parent source and step ownership.
pub async fn query(
    session_id: String,
    run_id: String,
    tool_call_id: String,
    step_id: Option<String>,
    offset: Option<i64>,
) -> Result<Value, crate::Error> {
    let mut client = crate::agent_client::connect_agent().await?;
    crate::agent_bridge::verify_session_database(&mut client, &session_id).await?;
    let response = client
        .execute_command(RpcCommand {
            run_id,
            tool_call_id: Some(tool_call_id),
            entry_id: step_id.unwrap_or_default(),
            offset,
            ..command("get_fusion", &session_id)
        })
        .await
        .map_err(|e| crate::Error::Message(e.to_string()))?
        .into_inner();
    ensure_response(response)
}
fn ensure_response(response: future_rpc::proto::RpcResponse) -> Result<Value, crate::Error> {
    if !response.success {
        return Err(crate::Error::Message(response.error));
    }
    Ok(future_rpc::decode::response_data(&response))
}
pub async fn query_for_run(
    run_id: String,
    tool_call_id: String,
    step_id: Option<String>,
    offset: Option<i64>,
) -> Result<Value, crate::Error> {
    let run = crate::store::get_run(&run_id)?
        .ok_or_else(|| crate::Error::Message("Parent run not found".into()))?;
    let thread = crate::store::get_thread(&run.thread_id)?
        .ok_or_else(|| crate::Error::Message("Parent thread not found".into()))?;
    query(
        thread.agent_session_id.unwrap_or(thread.id),
        run_id,
        tool_call_id,
        step_id,
        offset,
    )
    .await
}

#[cfg(test)]
mod execute_tests;
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests {
    // The mock Agent is process-global: the tests that script it hold its lock
    // across the awaits that consume the script, exactly as the bridge tests do.
    #![allow(clippy::await_holding_lock)]
    use super::*;
    #[test]
    fn output_caps_and_lifecycle_failures_do_not_restart_the_same_investigation() {
        for kind in [
            FailureKind::OutputLimit,
            FailureKind::Persistence,
            FailureKind::Cancelled,
        ] {
            assert!(retry_for_kind(kind).is_none());
        }
        assert!(matches!(
            retry_for_kind(FailureKind::Transient),
            Some(RetryReason::Transient)
        ));
    }
    #[test]
    fn attempt_templates_preserve_thinking_and_defer_capacity_allocation() {
        let mut config = Configuration::default();
        // Persisted pre-change budgets must not be reapplied.
        config.moderator.max_output_tokens = 16_384;
        config.moderator.retry_max_output_tokens = 32_768;
        for model in config.panel.iter().chain([&config.moderator]) {
            let first = attempt_settings(&config, model, None, 0).unwrap();
            let retry =
                attempt_settings(&config, model, Some(RetryReason::InvalidOutput), 10_000).unwrap();
            assert_eq!(first.max_output_tokens, 0);
            assert_eq!(retry.max_output_tokens, 0);
            assert_eq!(retry.thinking_level, first.thinking_level);
            assert_eq!(retry.retry_reason.as_deref(), Some("invalid_output"));
            let transient =
                attempt_settings(&config, model, Some(RetryReason::Transient), 10_000).unwrap();
            assert_eq!(transient.max_output_tokens, first.max_output_tokens);
        }
    }

    #[test]
    fn synthesis_accepts_natural_text_without_a_fixed_format_or_word_limit() {
        let text = "Public conclusion. ".repeat(10000);
        validate_step_output("synthesizing", &text, 3).unwrap();
    }

    #[test]
    fn no_retry_for_timeout_cancellation_auth_or_unknown_failures() {
        for failure in [
            "Fusion model timed out",
            "Fusion cancelled",
            "Authentication failed (HTTP 401)",
            "HTTP 429 insufficient_quota",
            "HTTP 403 model forbidden",
            "unclassified failure",
        ] {
            assert!(retry_for_kind(FailureKind::classify(failure)).is_none());
        }
        assert!(retry_for_kind(FailureKind::classify(
            "Inner model interrupted: [OUTPUT_LIMIT] finish_length"
        ))
        .is_none());
        assert!(matches!(
            retry_for_kind(FailureKind::classify("[UPSTREAM_DISCONNECTED]")),
            Some(RetryReason::Transient)
        ));
    }

    #[test]
    fn attempts_keep_inactivity_protection_without_a_wall_deadline() {
        let config = Configuration::default();
        for elapsed in [0, 600_000, 86_400_000] {
            let settings = attempt_settings(&config, &config.panel[0], None, elapsed).unwrap();
            assert_eq!(settings.timeout_ms, 0);
            assert_eq!(settings.idle_timeout_ms, Some(300_000));
        }
        assert!(retry_for_kind(FailureKind::IdleTimeout).is_none());
    }

    /// The one failure a fresh attempt can still fix, and the only one whose
    /// retry reason is not `transient`: an unparsable reply is resubmitted as
    /// `invalid_output` so the Agent's own diagnostics name what happened.
    #[test]
    fn an_unparsable_reply_is_the_failure_worth_repeating_as_invalid_output() {
        let retry = retry_for_kind(FailureKind::InvalidOutput).expect("invalid output is retried");
        assert_eq!(retry.code(), "invalid_output");
        let config = Configuration::default();
        let settings =
            attempt_settings(&config, &config.panel[0], Some(retry), 0).expect("settings");
        assert_eq!(settings.retry_reason.as_deref(), Some("invalid_output"));
    }

    /// A policy saved before the idle-timer generation carries no inactivity
    /// timeout, so each attempt keeps a wall deadline instead — clamped to what
    /// is left of the run budget, and refused once that budget is gone.
    #[test]
    fn a_pre_change_policy_bounds_an_attempt_by_its_step_deadline_and_the_run_budget() {
        let config = Configuration {
            version: 2,
            step_timeout_secs: 300,
            run_timeout_secs: 2700,
            idle_timeout_secs: None,
            ..Default::default()
        };
        let first = attempt_settings(&config, &config.panel[0], None, 60_000).expect("settings");
        assert_eq!(first.idle_timeout_ms, None);
        assert_eq!(
            first.timeout_ms, 300_000,
            "the step deadline, not the run's"
        );

        // Two-thirds through the run budget is not enough left for a whole step.
        let late = attempt_settings(&config, &config.panel[0], None, 2_600_000).expect("settings");
        assert_eq!(late.timeout_ms, 100_000, "clamped to what the run has left");

        let exhausted = attempt_settings(&config, &config.panel[0], None, 2_700_000);
        assert!(
            exhausted.is_err(),
            "a spent run budget refuses the attempt instead of shortening it to zero"
        );
    }

    /// The wall-deadline arms in this file are dead production code, and this
    /// is the control that says so rather than the suite missing them: a policy
    /// with no inactivity timeout is only expressible in an older generation,
    /// and `execute` validates the snapshot before any model request. Every
    /// reachable policy therefore carries an inactivity timeout, so
    /// `phase_timeout_ms` answers `Ok(None)` and each attempt runs under
    /// `IdleProgress` instead of a wall clock.
    #[test]
    fn no_reachable_policy_runs_without_an_inactivity_timeout() {
        let mut config = Configuration {
            version: future_fusion::GENERATION_POLICY_VERSION - 1,
            step_timeout_secs: 300,
            run_timeout_secs: 2_700,
            idle_timeout_secs: None,
            ..Default::default()
        };
        // The old shape: a wall deadline and no inactivity timer at all.
        assert!(
            config.inactivity_timeout_secs().is_none(),
            "a pre-change policy has no inactivity timeout"
        );
        // It is the only shape that would ask for a wall deadline instead: the
        // legacy budget is what every timeout arm in this file reads.
        assert!(
            future_fusion::phase_timeout_ms(&config, "issue_mapping", 0)
                .expect("a legacy phase budget")
                .is_some(),
            "a legacy policy bounds a phase by the run budget, not the clock"
        );
        let error = config.validate().expect_err("the executor refuses it");
        assert!(
            format!("{error}").contains("Unsupported Fusion generation policy"),
            "{error}"
        );

        // The current generation always has one, whatever the row stores: a
        // saved policy has no step or run deadline, and an unset inactivity
        // timeout means the default rather than none.
        config.version = future_fusion::GENERATION_POLICY_VERSION;
        config.step_timeout_secs = 0;
        config.run_timeout_secs = 0;
        config.validate().expect("a current policy is acceptable");
        assert_eq!(
            config.inactivity_timeout_secs(),
            Some(future_fusion::IDLE_TIMEOUT_SECS),
            "a current policy without a stored value takes the default"
        );
        assert_eq!(
            future_fusion::phase_timeout_ms(&config, "issue_mapping", 0).expect("a phase budget"),
            None,
            "the inactivity timeout, not a wall deadline, bounds every phase"
        );
    }

    /// The settings verbs are two `rpc()` calls: the crate's in-process mock
    /// Agent answers them, so the envelope, the patch the desktop sends and the
    /// Agent's own refusal are all asserted without a live process. The mock is
    /// process-global, so `mock_agent_lock` is taken first — before any
    /// `HomeGuard`, the order the suite enforces.
    #[tokio::test]
    async fn the_settings_verbs_reach_the_agent_and_carry_the_patch() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard,
        };

        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("fusion_settings_verbs");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();

        agent.script(
            "get_fusion_settings",
            true,
            json!({"version": 3, "stepTimeoutSecs": 0}),
            "",
        );
        let read = settings().await.expect("read the settings");
        assert_eq!(read["version"], 3);

        agent.script(
            "update_fusion_settings",
            true,
            json!({"version": 3, "stepTimeoutSecs": 600}),
            "",
        );
        let written = update_settings(json!({"stepTimeoutSecs": 600}))
            .await
            .expect("write the settings");
        assert_eq!(written["stepTimeoutSecs"], 600);
        let sent = agent
            .last_full_request("update_fusion_settings")
            .expect("the patch reached the Agent");
        assert_eq!(
            sent.fusion_settings_json, r#"{"stepTimeoutSecs":600}"#,
            "the patch travels as the Agent reads it"
        );

        agent.script("get_fusion_settings", false, json!(null), "no settings");
        let error = settings()
            .await
            .expect_err("a rejected read fails the call");
        assert!(error.to_string().contains("no settings"), "{error}");
    }

    /// A Fusion query is a read adapter over the Agent's `get_fusion` verb: it
    /// carries the run, the tool call and the step the UI asked for, and the
    /// Agent's refusal comes back as the message the UI shows.
    #[tokio::test]
    async fn a_fusion_query_carries_the_run_and_step_to_the_agent() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard,
        };

        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("fusion_query");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();

        agent.script_for(
            "get_fusion",
            "sess-1",
            true,
            json!({"run": {"id": "fus_1"}, "steps": [{"id": "step-1"}]}),
            "",
        );
        let answer = query(
            "sess-1".into(),
            "run-1".into(),
            "call-1".into(),
            Some("step-1".into()),
            Some(2),
        )
        .await
        .expect("query the discussion");
        assert_eq!(answer["run"]["id"], "fus_1");

        let sent = agent
            .last_full_request("get_fusion")
            .expect("the query reached the Agent");
        assert_eq!(sent.session_id, "sess-1");
        assert_eq!(sent.run_id, "run-1");
        assert_eq!(sent.tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(sent.entry_id, "step-1", "the step the viewer opened");
        assert_eq!(sent.offset, Some(2));

        agent.script_for("get_fusion", "sess-1", false, json!(null), "no such run");
        let error = query("sess-1".into(), "run-9".into(), "call-1".into(), None, None)
            .await
            .expect_err("a refused query fails");
        assert!(error.to_string().contains("no such run"), "{error}");
    }

    /// The run-addressed entry point resolves the conversation the run belongs
    /// to before asking, so a viewer holding only a run id reaches the right
    /// session — and an unknown run is named as such rather than asked about.
    #[tokio::test]
    async fn a_run_addressed_query_resolves_its_session_first() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard,
        };

        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("fusion_query_run");
        init_store();
        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".into(),
            title: Some("Fusion parent".into()),
            workspace_id: None,
            workspace_path: Some(std::env::temp_dir().display().to_string()),
            workspace_name: None,
            agent_session_id: Some("sess-parent".into()),
        })
        .expect("thread");
        let run = crate::store::create_run(crate::store::CreateRunInput {
            id: Some("run-parent".into()),
            thread_id: thread.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("run");

        let agent = ensure_mock_agent();
        agent.clear_scripts();
        agent.script_for(
            "get_fusion",
            "sess-parent",
            true,
            json!({"run": {"id": "fus_2"}, "steps": []}),
            "",
        );
        let answer = query_for_run(run.id.clone(), "call-1".into(), None, None)
            .await
            .expect("query by run");
        assert_eq!(answer["run"]["id"], "fus_2");
        let sent = agent
            .last_full_request("get_fusion")
            .expect("the query reached the Agent");
        assert_eq!(
            sent.session_id, "sess-parent",
            "the run's own agent session, not the local thread id"
        );

        let error = query_for_run("run-missing".into(), "call-1".into(), None, None)
            .await
            .expect_err("an unknown run is refused before the agent is asked");
        assert!(
            error.to_string().contains("Parent run not found"),
            "{error}"
        );
    }

    /// Aborting a step is one `abort` verb carrying that child's own run id, so
    /// the Agent stops the attempt the Host started rather than the session.
    #[tokio::test]
    async fn aborting_a_step_names_the_child_run_it_started() {
        use crate::remote::test_support::{ensure_mock_agent, mock_agent_lock};

        let step: Step = serde_json::from_value(json!({
            "id": "step-1",
            "fusion_run_id": "fus_1",
            "phase": "analyzing",
            "model": "future/gpt-5",
            "participant": "P1",
            "attempt": 1,
            "input": "analyse",
            "session_id": "child-1",
            "agent_run_id": "run-child-1",
            "status": "running",
            "output": "",
            "started_at": 1,
            "usage": {},
        }))
        .expect("a step record");

        let _lock = mock_agent_lock();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        agent.script("abort", true, json!({"aborted": true}), "");
        abort(&step).await.expect("abort the child");
        let sent = agent
            .last_full_request("abort")
            .expect("the abort reached the Agent");
        assert_eq!(sent.session_id, "child-1");
        assert_eq!(
            sent.run_id, "run-child-1",
            "the exact child run, not the session"
        );
    }

    #[test]
    fn rejects_invalid_moderator_output_before_recording_completion() {
        assert!(validate_step_output(
            "issue_mapping",
            r#"{"consensus":[],"issues":[],"excluded":[]}"#,
            3
        )
        .is_ok());
        assert!(validate_step_output(
            "issue_mapping",
            r#"{"consensus":[],"issues":[],"excluded":[],"blind_spots":["new idea"]}"#,
            3
        )
        .is_err());
        assert!(validate_step_output("synthesizing", "   ", 3).is_err());
        assert!(
            validate_step_output("synthesizing", "A direct answer with essential facts.", 3)
                .is_ok()
        );
    }
}

/// The two pieces of this file a test can reach without a live Agent: the
/// command envelope every `rpc` call is built from, and the one place a child
/// reply is turned into a `Result`.
///
/// Everything else here drives the Agent over gRPC (`rpc` -> `connect_agent`),
/// a fusion `Store` and a persisted `Consultation`, which is the seam this lane
/// does not add; see `coverage/2026-12/host2/fusion-classification.md`.
#[cfg(test)]
mod pure_tests {
    use super::*;
    use future_rpc::proto::RpcResponse;

    #[test]
    fn the_command_envelope_names_only_the_verb_and_the_session() {
        let built = command("fusion.settings", "sess-42");
        assert_eq!(
            (built.r#type.as_str(), built.session_id.as_str()),
            ("fusion.settings", "sess-42"),
            "the verb and the session are what the Agent dispatches on"
        );
        assert_eq!(
            built.id, "",
            "the id is minted in rpc(), not here, so the builder leaves it empty"
        );
        assert_eq!(
            (built.message.as_str(), built.run_id.as_str()),
            ("", ""),
            "an envelope that carried a message or a run would reach a verb that reads neither"
        );
    }

    #[test]
    fn a_child_reply_becomes_data_when_it_succeeded_and_its_own_error_when_it_did_not() {
        let ok = RpcResponse {
            success: true,
            data: r#"{"steps":3,"phase":"synthesizing"}"#.to_string(),
            ..Default::default()
        };
        let value = ensure_response(ok).expect("a successful reply is not an error");
        assert_eq!(
            (value["steps"].as_i64(), value["phase"].as_str()),
            (Some(3), Some("synthesizing")),
            "the reply's own JSON is what the caller gets, got {value:?}"
        );

        let failed = RpcResponse {
            success: false,
            error: "child session was cancelled".to_string(),
            ..Default::default()
        };
        let error = ensure_response(failed).expect_err("a failed reply must not read as data");
        assert_eq!(
            error.to_string(),
            "child session was cancelled",
            "the child's own sentence is passed through, not replaced by a generic one"
        );
    }
}
