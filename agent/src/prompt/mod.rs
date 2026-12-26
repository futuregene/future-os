//! Prompt composition: behavior, skills, project context, memory and environment.

mod project_context;
pub(crate) use project_context::load_project_context;

mod choice_card;
pub use choice_card::{
    choice_syntax_without_card, contains_choice_card, final_choice_parts, reply_offers_choice,
    report_unrecognized_choice,
};

use crate::skills::Skill;
use crate::types::AgentTool;

// ─── Public API ─────────────────────────────────────────────────────────────

/// BuildPrompt produces a fully assembled system prompt from the given options.
/// Section ordering:
///   1. Identity + tool execution, approval feedback and user communication
///   2. Skills (available capabilities — only if read tool is present)
///   3. Project context (AGENTS.md / CLAUDE.md / GEMINI.md)
///   4. Workspace memory (FUTURE.md)
///   5. Append prompt (user override — placed late so it can override earlier rules)
///   6. Environment (date, cwd, platform)
pub fn build_prompt(opts: &PromptOptions) -> String {
    let mut sections = vec![];

    // 1. Identity
    if !opts.custom_prompt.is_empty() {
        sections.push(opts.custom_prompt.clone());
    } else {
        sections.push(build_identity_section(opts));
    }

    // 2. Sessions — what this conversation may do to other conversations. It is
    //    early because delegation is an action the model takes mid-task, and it
    //    is its own section because these are conversation semantics, not
    //    per-tool advice (see `build_sessions_section`). Every command in it
    //    runs through the shell tool.
    if has_tool(&opts.tools, "shell") {
        sections.push(build_sessions_section(opts.is_subsession));
    }

    // Computer Use — loaded only when a Computer Use tool is actually offered.
    // With the setting off the section is never read, so the prompt is
    // byte-identical to the pre-feature prompt.
    if opts
        .tools
        .iter()
        .any(|tool| crate::computer_use::is_tool_name(&tool.def.function.name))
    {
        sections.push(include_str!("computer_use.md").trim().to_owned());
    }

    // 3. Skills XML — capabilities before project-specific rules, so the model
    //    knows what it can do before reading constraints.
    if !opts.skills.is_empty() && has_tool(&opts.tools, "read") {
        let visible: Vec<_> = opts
            .skills
            .iter()
            .filter(|s| !s.disable_model_invocation)
            .collect();
        if !visible.is_empty() {
            sections.push(format_skills_section(&visible));
        }
    }

    // 4. Project context (AGENTS.md / CLAUDE.md)
    if !opts.agent_content.is_empty() {
        sections.push(format!(
            "# Project Context\n\nProject-specific instructions and guidelines:\n\n{}",
            opts.agent_content.trim()
        ));
    }

    // 5. Workspace memory (FUTURE.md) — always present so the model knows about
    //    the feature even before the file exists. FUTURE.md is an INDEX, not a
    //    log: details live in topic files under .future/memory/ and are read on
    //    demand. The loader enforces the caps below (lint_memory_index); the
    //    advertised numbers are the same constants, so text and enforcement
    //    cannot drift apart.
    {
        let mut part = format!(
            "# Workspace Memory\n\n\
             FUTURE.md in the working directory is the memory INDEX, loaded here; \
             details live in `.future/memory/`. Read a topic file when its index line \
             looks relevant. The index is capped at {MEMORY_INDEX_MAX_ENTRIES} entries / \
             {MEMORY_INDEX_MAX_LINES} lines / {MEMORY_INDEX_MAX_KB}KB and linted on load.\n\n\
             Entry format (date = last confirmed):\n\
             - [Title](.future/memory/<topic>.md) — one-line hook, ≤100 chars (2026-08-12)\n\
             - [user] short fact the user explicitly asked remembered (2026-08-12)\n\n\
             Save only durable, non-obvious facts the user asked to remember or that \
             future-you could not re-derive quickly; skip in-progress work, task \
             status, activity lists and fix narratives. Write the detail to the topic \
             file, then add ONE index line (or a [user] entry for a short fact); \
             update existing entries first. When you use an entry older than ~7 days, \
             verify it and refresh its date if still true; delete only entries you \
             have confirmed are no longer valid, not merely old ones, and tell the \
             user in one line. If the index is full, evict oldest-date first. Store \
             workspace memory only in FUTURE.md / .future/memory/. Do not use \
             CLAUDE.md, AGENTS.md or GEMINI.md as memory files; edit them only when \
             the user asks to change project instructions.",
        );
        if !opts.memory_content.is_empty() {
            part.push_str("\n\n");
            part.push_str(opts.memory_content.trim());
        }
        sections.push(part);
    }

    // 6. Append prompt — placed late so user overrides can take precedence
    //    over earlier rules without being diluted by metadata.
    if !opts.append_prompt.is_empty() {
        sections.push(opts.append_prompt.clone());
    }

    // 7. Environment: date, working directory, host platform, and session info
    //    — always included so the model generates platform-appropriate shell
    //    commands, paths, and can self-identify its own session.
    {
        let mut info = vec!["# Environment".to_string(), String::new()];
        if !opts.date.is_empty() {
            info.push(format!("Current date: {}", opts.date));
        }
        if !opts.working_directory.is_empty() {
            info.push(format!(
                "Current working directory: {} (search here first; widen only if the file is clearly absent)",
                opts.working_directory
            ));
        }
        if !opts.session_id.is_empty() {
            info.push(format!(
                "Current session ID: {} (use when identifying or reporting this conversation)",
                opts.session_id
            ));
        }
        if !opts.model.is_empty() {
            info.push(format!("Current model: {}", opts.model));
        }
        if !opts.thinking_level.is_empty() {
            info.push(format!("Thinking level: {}", opts.thinking_level));
        }
        if opts.is_subsession {
            // No number: the rule is what the model acts on, and a chain can be
            // longer than the limit (a fork inherits its parent's lineage), so a
            // digit here would sometimes be wrong in a way nothing checks.
            info.push(
                "This session was started by another session, so it cannot start \
                 one of its own — do the work directly and report the result."
                    .to_string(),
            );
        }
        info.push(os_hint());
        sections.push(info.join("\n"));
    }

    sections.join("\n\n")
}

// ─── Memory index lint ──────────────────────────────────────────────────────

/// Hard caps for the FUTURE.md memory index. The workspace-memory prompt
/// section advertises these exact constants via format! captures, so the
/// documented caps and the enforced caps cannot drift apart.
pub const MEMORY_INDEX_MAX_ENTRIES: usize = 30;
pub const MEMORY_INDEX_MAX_LINES: usize = 100;
pub const MEMORY_INDEX_MAX_KB: usize = 12;
pub const MEMORY_INDEX_MAX_BYTES: usize = MEMORY_INDEX_MAX_KB * 1024;

/// Validate and bound the FUTURE.md memory index before injection into the
/// system prompt. Returns the (possibly truncated) content; when any issue is
/// found, a `> WARNING:` block is appended so the model sees it on every load
/// and can repair the file. Checks, in order:
///   - size: truncate to MEMORY_INDEX_MAX_LINES / MEMORY_INDEX_MAX_BYTES
///     (line-truncate first, then byte-truncate at the last newline so we
///     never cut mid-line — long single lines are a real failure mode);
///   - format: content lines must be `- [Title](path) — hook (YYYY-MM-DD)` or
///     `- [user] fact (YYYY-MM-DD)` (blank lines and `#`/`>` lines are
///     structural and pass);
///   - links: link targets must exist under `base_dir`;
///   - count: more than MEMORY_INDEX_MAX_ENTRIES entries.
pub fn lint_memory_index(raw: &str, base_dir: &std::path::Path) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let mut warnings: Vec<String> = Vec::new();

    let line_count = trimmed.lines().count();
    let byte_count = trimmed.len();
    let mut content = trimmed.to_string();
    if line_count > MEMORY_INDEX_MAX_LINES || byte_count > MEMORY_INDEX_MAX_BYTES {
        let mut cut = trimmed
            .lines()
            .take(MEMORY_INDEX_MAX_LINES)
            .collect::<Vec<_>>()
            .join("\n");
        if cut.len() > MEMORY_INDEX_MAX_BYTES {
            let mut end = MEMORY_INDEX_MAX_BYTES;
            while !cut.is_char_boundary(end) {
                end -= 1;
            }
            match cut[..end].rfind('\n') {
                Some(nl) => cut.truncate(nl),
                None => cut.truncate(end),
            }
        }
        warnings.push(format!(
            "truncated to {MEMORY_INDEX_MAX_LINES} lines / {MEMORY_INDEX_MAX_BYTES} bytes \
             (was {line_count} lines / {byte_count} bytes) — keep entries to one line; \
             move detail into .future/memory/ topic files"
        ));
        content = cut;
    }

    let mut entries = 0usize;
    let mut malformed: Vec<usize> = Vec::new();
    let mut dead: Vec<String> = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') || line.starts_with('>') {
            continue;
        }
        entries += 1;
        match classify_entry(line) {
            EntryKind::Link(target) => {
                if !base_dir.join(target).exists() {
                    dead.push(target.to_string());
                }
            }
            EntryKind::Inline => {}
            EntryKind::Malformed => malformed.push(idx + 1),
        }
    }
    if !malformed.is_empty() {
        let at: Vec<String> = malformed.iter().map(|n| n.to_string()).collect();
        warnings.push(format!(
            "{} malformed line(s) at {} — expected `- [Title](.future/memory/<file>.md) — hook (YYYY-MM-DD)` or `- [user] fact (YYYY-MM-DD)`",
            malformed.len(),
            at.join(", ")
        ));
    }
    if !dead.is_empty() {
        warnings.push(format!(
            "dead link(s): {} — repair the target or exit the entry (delete the line and its topic file)",
            dead.join(", ")
        ));
    }
    if entries > MEMORY_INDEX_MAX_ENTRIES {
        warnings.push(format!(
            "{entries} entries exceed the {MEMORY_INDEX_MAX_ENTRIES}-entry cap — the index is a map, not a ledger; evict oldest-date first"
        ));
    }

    if warnings.is_empty() {
        return content;
    }
    let mut out = content;
    out.push_str("\n\n> WARNING: FUTURE.md index issues detected at load — please repair:\n");
    for w in &warnings {
        out.push_str("> - ");
        out.push_str(w);
        out.push('\n');
    }
    out
}

enum EntryKind<'a> {
    Link(&'a str),
    Inline,
    Malformed,
}

/// Classify one content line as a link entry (yielding its link target), an
/// inline `[user]` entry, or malformed. Every valid entry ends with its
/// last-confirmed date `(YYYY-MM-DD)`. `- [user] ` (space after the bracket)
/// cannot collide with a link entry titled "user" — that would be `[user](`.
fn classify_entry(line: &str) -> EntryKind<'_> {
    if !ends_with_date(line) {
        return EntryKind::Malformed;
    }
    if line.starts_with("- [user] ") {
        return EntryKind::Inline;
    }
    let Some(rest) = line.strip_prefix("- [") else {
        return EntryKind::Malformed;
    };
    let Some(open) = rest.find("](") else {
        return EntryKind::Malformed;
    };
    let after_open = &rest[open + 2..];
    // The date suffix guarantees a closing paren: `after_open` is a suffix of
    // a line ending in `(YYYY-MM-DD)`, so it always contains that `)`. A
    // let-else here would leave an unreachable `Malformed` arm.
    let close = after_open
        .find(')')
        .expect("date suffix guarantees a closing paren");
    let target = &after_open[..close];
    if target.is_empty() || !after_open[close + 1..].contains(" — ") {
        return EntryKind::Malformed;
    }
    EntryKind::Link(target)
}

/// `(YYYY-MM-DD)` at end of line — shape check only (digits and dashes in
/// the right positions), not a calendar validation.
fn ends_with_date(line: &str) -> bool {
    let b = line.as_bytes();
    let n = b.len();
    // "(YYYY-MM-DD)" is exactly 12 bytes.
    if n < 12 || b[n - 12] != b'(' || b[n - 1] != b')' {
        return false;
    }
    let d = &b[n - 11..n - 1];
    d.iter().enumerate().all(|(i, c)| {
        if i == 4 || i == 7 {
            *c == b'-'
        } else {
            c.is_ascii_digit()
        }
    })
}

#[derive(Debug, Clone, Default)]
pub struct PromptOptions {
    pub custom_prompt: String,
    pub working_directory: String,
    pub date: String,
    pub tools: Vec<AgentTool>,
    pub skills: Vec<Skill>,
    pub agent_content: String,
    /// Workspace memory (FUTURE.md). Injected as its own section, separate from
    /// `agent_content` (project context), so memory and human-authored project
    /// instructions never shadow each other. Expected to be an index (details
    /// live in `.future/memory/`) — pass it through [`lint_memory_index`]
    /// first so bloat and malformed entries surface as a visible warning.
    pub memory_content: String,
    pub append_prompt: String,
    pub prompt_guidelines: Vec<String>,
    /// Session ID — injected into the environment section so the model can
    /// self-identify and reference its own conversation.
    pub session_id: String,
    /// Model id (provider/model) — injected into the environment section so
    /// the model can self-report which model it runs as.
    pub model: String,
    /// Thinking level — injected into the environment section so the model
    /// knows its reasoning mode.
    pub thinking_level: String,
    /// Whether this session was created under another session. Such a session
    /// is at the lineage limit (`MAX_SUBSESSION_DEPTH`), so the prompt names the
    /// rule instead of the commands: the agent refuses a deeper chain anyway
    /// (`reject_deep_parent`), and offering the commands would invite a run
    /// that cannot succeed.
    pub is_subsession: bool,
    /// Whether the reader's client draws `futureos-choice` cards. Off (the
    /// default, and a fresh install's setting) leaves the section out entirely:
    /// the fence is taught *because* a card will be drawn, so a session whose
    /// client does not draw one is never told the fence exists — which is the
    /// only way "no card anywhere" also means "no card in the prompt".
    pub choice_cards: bool,
}

// ─── Identity Section ───────────────────────────────────────────────────────

fn build_identity_section(opts: &PromptOptions) -> String {
    let mut parts = vec![];

    // Identity
    parts.push("You are FutureAgent, an AI assistant in FutureOS. Work with the user to complete their tasks using the available tools and skills.".to_string());

    // Tool list
    let tools_list = if opts.tools.is_empty() {
        "(none)".to_string()
    } else {
        opts.tools
            .iter()
            .map(|t| {
                format!(
                    "- {}: {}",
                    t.def.function.name,
                    first_sentence(&t.def.function.description)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    parts.push("Available tools:".to_string());
    parts.push(tools_list);

    // Keep tool-specific execution facts separate from approval handling and
    // user-facing writing requirements. Custom prompts still replace this
    // entire default block; project and append instructions remain later.
    let tool_names: Vec<&str> = opts
        .tools
        .iter()
        .map(|t| t.def.function.name.as_str())
        .collect();
    let mut guidelines = build_dynamic_tool_guidelines(&tool_names);
    guidelines.extend(opts.tools.iter().flat_map(|t| t.guidelines.iter()).cloned());
    let guidelines = dedup(guidelines)
        .into_iter()
        .map(|g| format!("- {g}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut execution = include_str!("execution.md").trim().to_owned();
    if !guidelines.is_empty() {
        execution.push_str("\n\n## Tool-Specific Execution Rules\n\n");
        execution.push_str(&guidelines);
    }
    parts.push(execution);
    parts.push(include_str!("approval.md").trim().to_owned());
    parts.push(include_str!("communication.md").trim().to_owned());
    // Right after "how to talk to the user", because a choice card is one of the
    // shapes a reply ends in: the model writes the closing question there and
    // nowhere else. Omitted while the reader's client draws no card: the section
    // exists to make the fence reachable, so teaching it to a client that will
    // not draw one buys nothing and costs prompt on every turn.
    if opts.choice_cards {
        parts.push(include_str!("choice.md").trim().to_owned());
    }
    if !opts.prompt_guidelines.is_empty() {
        let guidelines = dedup(opts.prompt_guidelines.clone())
            .into_iter()
            .map(|g| format!("- {g}"))
            .collect::<Vec<_>>()
            .join("\n");
        parts.push(format!("# Additional Guidelines\n\n{guidelines}"));
    }

    parts.join("\n\n")
}

fn build_dynamic_tool_guidelines(tool_names: &[&str]) -> Vec<String> {
    let has_shell = tool_names.contains(&"shell");

    let mut guidelines = vec![];

    if has_shell {
        // Recommend only tools actually available in this session.
        if tool_names.contains(&"read") {
            guidelines.push("Prefer the read tool for known file contents; use shell when command-line processing is useful.".to_string());
        }
        if tool_names.contains(&"write") && tool_names.contains(&"edit") {
            guidelines.push("For ordinary file changes prefer write to create or replace a file and edit for targeted changes, unless the user requests a script or a shell command is a better fit.".to_string());
        }
    }

    guidelines
}

// ─── Sessions Section ───────────────────────────────────────────────────────

/// `# Sessions` — what this conversation can do to *other* conversations.
///
/// Separate from the tool guidelines on purpose. Those are per-tool advice
/// ("prefer write over `cat >`"); these are conversation-level semantics, and a
/// model reading them in that list treats delegation as a shell trick rather
/// than as a way to organise work. The section is early — directly after the
/// identity block — because it is an action the model may need to take in the
/// middle of a task, and instructions that far down a 60KB prompt are the ones
/// that get skimmed.
///
/// Every command here runs through the shell tool, so a session without one
/// gets no section at all.
///
/// The two paragraphs are written to be position-independent: each names its
/// own commands, and the delegation paragraph refers to a *named* topic
/// ("a referenced conversation") rather than to "the form above". Reordering or
/// splitting them therefore cannot leave a dangling pointer, which is what the
/// previous "form above" wording would have done the moment delegation moved
/// first.
fn build_sessions_section(is_subsession: bool) -> String {
    let mut parts = vec!["# Sessions".to_string()];

    // Delegation is the active half and comes first: a model that has not
    // thought about splitting the work yet is the one that needs to read this.
    // A session that already has a parent is at the lineage limit — the agent
    // refuses a deeper chain (`reject_deep_parent`), so promising the commands
    // here would only invite a run that cannot succeed. It keeps the reference
    // paragraph below, because reading and messaging an existing conversation
    // still works from a child.
    if !is_subsession {
        // The user's own words come before the concept, because the model
        // matches wording before it matches concepts.
        //
        // `--parent` is what makes the child a child: without it the new session
        // is an unrelated conversation that merely happens to be busy, and the
        // conversation rail, `session list --parent` and the lineage guard would
        // all miss it.
        //
        // Because that sentence names the flag, it read as the shape of *every*
        // session this section creates, and the default became the opposite of
        // what it should be: a session told to set up a workspace and start a
        // conversation in it spawned that conversation with `--parent` and
        // nested a user's project under a setup chat, which also removed its
        // ability to delegate. So the paragraph states the default outright —
        // no parent unless this turn is delegating — and the user's own request
        // (a new workspace's session) is named as the case that must not.
        //
        // The closing rules are the failure modes seen when this is left to the
        // model's judgement: a prompt that assumes shared history, a turn that
        // ends while a child still runs, and a wait per spawn that serializes
        // work which was delegated precisely to run in parallel.
        //
        // The model and thinking level are the parent's to hand down, and it is
        // the only participant that can: the agent resolves a fresh session from
        // the global default, so a child that is not told otherwise runs on a
        // different model than the work it is being asked to continue. Named as
        // a recommendation with its fallback, not a rule — delegating a grep
        // pass on the default model is a legitimate choice.
        //
        // The callback address is the one escape from "never end the turn with a
        // child still running": the shell tool caps a single wait at 600s, so a
        // long child outlives any in-turn wait, and without an address the
        // parent's only options are abandoning it in silence or killing work it
        // just paid for. Collecting the answer stays the default — it is what a
        // turn that can wait should do, and a callback spends credits.
        //
        // Short paragraphs, not one 4,000-character sentence: this is read
        // mid-task, and the run-on form buried the two facts that change what
        // the model does — that lineage is opt-in, and that a child needs its
        // own `--cwd` or it works in a scratch directory.
        parts.push(
            "Work can also be handed to another conversation of your own — a sub-session, which the \
             user may also call a subagent, a sub-agent, or 子会话 / 子agent / 子代理. Honor an \
             explicit delegation request; a mention alone is not a request."
                .to_string(),
        );
        parts.push(
            "Lineage is deliberate, not the default: `--parent` belongs to a child this session \
             creates to do work it will collect. A session the user asked for — a new workspace's \
             conversation, a fresh session they will drive themselves — is created without it \
             (`future session new --cwd <dir> --name <name> --json`) and stays top-level; \
             recording a parent is what makes a session a sub-session, listed \
             under this one, whose prompt no longer offers to delegate further. Handing work into \
             a top-level session later does not make it a child either."
                .to_string(),
        );
        parts.push(
            "To delegate, name the directory the work belongs to and record the lineage in the same \
             step:\n\n\
             ```sh\n\
             future session new --cwd <project-dir> --parent <this-session-id> --name \"<short task>\" --json\n\
             ```\n\n\
             The id comes back as `sessionId`, not `id`. `--cwd` is not decoration: a session \
             created without it takes the caller's working directory, and a chat thread's is a \
             scratch workspace under `~/.future/workspaces/chat/`, so the child would build the \
             work somewhere the user never opens."
                .to_string(),
        );
        parts.push(
            "Then hand it the work — a long or non-ASCII prompt goes in a file passed as \
             `--message-file <path>`, because `@<file>` would hand the child an attachment instead \
             of the message:\n\n\
             ```sh\n\
             future run --no-wait --session <child> \"<prompt>\"\n\
             ```\n\n\
             Use the run id from the ack: `future session wait <child> --run <run-id> --timeout <duration>` \
             (allow the shell call to outlast that wait). It prints the answer and exits non-zero when the run ends without one, \
             which is the child failing, not an empty answer. If the wait times out, check status \
             and approvals before waiting again; do not resubmit the task. The same provenance and \
             steering rules apply as for a referenced conversation."
                .to_string(),
        );
        parts.push(
            "To see where it has got to, `future session status <child>` reports whether its run is \
             still active and `future session transcript --session <child> --runs` its per-run \
             outcomes."
                .to_string(),
        );
        parts.push(
            "The rest of a child's lifecycle: `future session abort <child>` stops its run and \
             clears its queue, `future session delete <child>` removes it once its result is no \
             longer wanted, `future session approvals <child>` lists the approvals it is parked on \
             — a `--no-wait` child waiting there looks exactly like a slow one — and \
             `future session list --parent <this-session-id> --json` lists your own children with \
             their isStreaming flags."
                .to_string(),
        );
        parts.push(
            "To use your own model and thinking level, pass `--model <the \
             Current model your environment block reports> --thinking <the Thinking level it \
             reports>` on that `run` (they are recorded on the child, so its later runs keep them); \
             a child otherwise starts on the agent's default model and `default` thinking rather \
             than yours — leave both off when the default is what you want. Tool permission is the \
             one thing handed down for you: the child inherits the level you are running with, so \
             it can never start with more access than its parent."
                .to_string(),
        );
        parts.push(
            "A child cannot see this conversation, so its prompt must stand alone: the goal, the \
             files to touch, the acceptance check, and that it should return the result rather \
             than a narration."
                .to_string(),
        );
        parts.push(
            "If you cannot stay to collect that answer — a run can outlast the shell tool's \
             600-second cap — put this session's id in the prompt and ask the child to report back \
             with `future run --session <this-session-id>`, saying the report comes from this \
             conversation. That call is a real run here and spends credits, so it is for answers \
             that would otherwise land after the turn ends, not the normal path."
                .to_string(),
        );
        parts.push(
            "For discretionary delegation, choose independent work or a task long enough that its tool \
             chatter would otherwise fill this conversation: the child is a full run on the user's \
             credits, so avoid delegating a simple lookup. A child cannot start its own child."
                .to_string(),
        );
        parts.push(
            "Avoid launching many blocking waits at once: start independent children first, then \
             collect their answers. A blocking wait per spawn serializes the work and loses the point \
             of delegating."
                .to_string(),
        );
        parts.push(
            "Do not leave a running child uncollected and unannounced: wait for it, abort it and say \
             so, or give it this session's id to report back and say in your reply that it is still \
             going."
                .to_string(),
        );
    }

    // A `#`-picked conversation reaches the model as
    // `[title](futureos://session/<id>)`, so the id is already in the message.
    // Acting on it goes through the ordinary `future` CLI rather than a
    // dedicated tool, the same way the agent inspects itself (see
    // docs/guide/self-inspection.md): this paragraph only has to name the two
    // commands the reference is for, since the id alone is not
    // self-explanatory. The last two sentences cover what the target session
    // cannot see for itself: the message arrives as a bare user turn with no
    // sender, and the payload can be mangled on the way.
    //
    // Spell the call forms out: they are not uniform. `transcript` and `run`
    // take `--session <id>`, while `status` and `wait` take the id positionally
    // and reject `--session` as an unknown option.
    // Split from the one-paragraph form it had: same sentences, a paragraph
    // each, so "read it / send it / watch it" does not have to be recovered
    // from a single 2,000-character run.
    parts.push(
        "A user message may reference another conversation as [title](futureos://session/<session-id>): \
         the id in that link identifies that conversation."
            .to_string(),
    );
    parts.push(
        "Read it with the shell tool — `future session transcript --session <id>` (add \
         --select/--grep/--limit/--counts to read it cheaply, --runs for its run outcomes) or \
         `future session history search --session <id> --query \"<text>\"` to find a passage."
            .to_string(),
    );
    parts.push(
        "To send it a message use `future run --session <id> \"<message>\"`, which starts a real \
         run there and spends the user's credits. If that conversation is mid-run, you decide \
         whether to append behind it (the default) or interrupt it with --steer, which cuts off the \
         run in progress and discards the rest of what it was doing — use it when the new message \
         replaces that work, not when it adds to it."
            .to_string(),
    );
    parts.push(
        "By default the command waits for that run to end, so raise the shell tool's timeout for a \
         long one (max 600s). `future run --no-wait --session <id> \"<message>\"` gets an ack \
         immediately and continues, and the answer comes back later from `future session wait \
         <id> [--run <run-id>]` — the ack carries the run id — while `future session status <id>` \
         shows whether that run is still active."
            .to_string(),
    );
    parts.push(
        "A conversation parked on an approval accepts the message but runs nothing until someone \
         answers the approval, and from outside that looks exactly like a slow run: `future session \
         approvals <id>` is how to tell the two apart."
            .to_string(),
    );
    parts.push(
        "The target sees only a bare user turn, so state what it cannot infer: that the message \
         comes from another conversation (name the sending session id) and whether you expect it to \
         act on the content or merely take note."
            .to_string(),
    );
    parts.push(
        "When the payload is long or non-ASCII, write it to a file and pass it as \
         `--message-file <path>` — the CLI reads the file itself and sends its bytes \
         unchanged — instead of embedding it in a shell variable."
            .to_string(),
    );
    parts.push(
        "Do not reach for `@<file>` to carry a message: that wraps the content in a \
         `<file name=…>` block meant for a human attaching a file, so the target reads an \
         attachment instead of your message, and the conversation it starts is titled from that \
         wrapper."
            .to_string(),
    );

    parts.join("\n\n")
}

// ─── Skills Section ─────────────────────────────────────────────────────────

/// The absolute directory each skill scope resolves to, paired with the short
/// name `<location>` uses to refer to it.
///
/// The two scopes are fixed and every discovered skill lives in one of them, so a
/// per-skill absolute path repeats the same 30-odd-character prefix 20+ times.
/// The block names each root once and every `<location>` is relative to its
/// scope instead.
fn skill_scope_roots() -> [(&'static str, String); 2] {
    let root = |dir: &str| {
        crate::skills::expand_tilde(dir)
            .display()
            .to_string()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_string()
    };
    [
        ("app", root(crate::skills::APP_SKILLS_DIR)),
        ("shared", root(crate::skills::AGENTS_SKILLS_DIR)),
    ]
}

/// Split a skill's absolute location into its scope name and the path inside
/// that scope, when it sits under a known root. `None` means the skill was
/// discovered somewhere else (a directory the caller passed explicitly), whose
/// absolute path is emitted unchanged.
fn skill_scope_and_path(
    location: &str,
    roots: &[(&'static str, String); 2],
) -> Option<(&'static str, String)> {
    let normalized = location.replace('\\', "/");
    for (scope, root) in roots {
        if let Some(rest) = normalized.strip_prefix(root.as_str()) {
            let rest = rest.trim_start_matches('/');
            if !rest.is_empty() {
                return Some((scope, rest.to_string()));
            }
        }
    }
    None
}

/// Description budget per skill in the prompt. The full description stays in
/// SKILL.md and is read on demand; the catalogue only needs enough to route.
const SKILL_DESCRIPTION_MAX_CHARS: usize = 160;

fn compact_skill_description(description: &str) -> String {
    let one_line = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= SKILL_DESCRIPTION_MAX_CHARS {
        return one_line;
    }
    let cut: String = one_line
        .chars()
        .take(SKILL_DESCRIPTION_MAX_CHARS.saturating_sub(1))
        .collect();
    format!("{}…", cut.trim_end())
}

/// Formats skills with lead-in text + <available_skills> XML block.
fn format_skills_section(skills: &[&Skill]) -> String {
    let mut sb = String::new();
    sb.push_str("# Available Skills\n\n");
    sb.push_str("The following skills provide specialized instructions for specific tasks. Descriptions are abbreviated; read SKILL.md when a skill seems relevant.\n");
    sb.push_str(
        "Use the read tool to load a skill's file when the task matches its description.\n",
    );
    sb.push_str("When a skill file references a relative path, resolve it against the skill directory (parent of SKILL.md / dirname of the path) and use that absolute path in tool commands.\n");
    sb.push_str("A `/<skill-name>` token in a user message (at the start or mid-sentence) is an explicit invocation: load and follow that skill's SKILL.md, and treat the rest of the message as its input.\n");
    // The roots are named once here rather than per skill: the `<location>` below
    // is relative to the root its `scope` names, so the file to read is
    // `<root>/<location>`. An absolute `<location>` (a scope this session does not
    // know) is used as it is.
    let roots = skill_scope_roots();
    sb.push_str(&format!(
        "Skill directories, by the `scope` their `<location>` names: app = {}, shared = {}. \
         When creating a custom skill, use app scope by default unless the user requests \
         another scope; each skill lives in <name>/SKILL.md. A `<location>` without a scope \
         is already an absolute path.\n",
        roots[0].1, roots[1].1
    ));
    sb.push('\n');
    sb.push_str("<available_skills>\n");
    for s in skills {
        sb.push_str("  <skill>\n");
        sb.push_str(&format!("    <name>{}</name>\n", escape_xml(&s.name)));
        sb.push_str(&format!(
            "    <description>{}</description>\n",
            escape_xml(&compact_skill_description(&s.description))
        ));
        match skill_scope_and_path(&s.location, &roots) {
            Some((scope, path)) => sb.push_str(&format!(
                "    <location scope=\"{scope}\">{}</location>\n",
                escape_xml(&path)
            )),
            None => sb.push_str(&format!(
                "    <location>{}</location>\n",
                escape_xml(&s.location)
            )),
        }
        sb.push_str("  </skill>\n");
    }
    sb.push_str("</available_skills>");
    sb
}

// ─── Helpers ────────────────────────────────────────────────────────────────

fn has_tool(tools: &[AgentTool], name: &str) -> bool {
    tools.iter().any(|t| t.def.function.name == name)
}

fn first_sentence(desc: &str) -> String {
    if let Some(idx) = desc.find('.') {
        desc[..=idx].to_string()
    } else {
        desc.to_string()
    }
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('\"', "&quot;")
        .replace('\'', "&apos;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn dedup(items: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut result = vec![];
    for item in items {
        let lower = item.to_lowercase();
        if seen.insert(lower) {
            result.push(item);
        }
    }
    result
}

/// Returns an OS platform hint so the model generates platform-appropriate
/// shell commands (e.g. `dir` vs `ls`, path separators, package managers).
fn os_hint() -> String {
    os_hint_for(
        std::env::consts::OS,
        crate::sandbox::shell_display_name(),
        crate::sandbox::shell_is_legacy_bash(),
        crate::sandbox::shell_supports_chain_operators(),
    )
}

/// `os_hint` with platform and shell facts injected, so every platform arm is
/// testable from any host (`std::env::consts::OS` is a compile-time constant —
/// without injection the other arms are dead code on the test host).
fn os_hint_for(os: &str, shell: &str, legacy_bash: bool, supports_chaining: bool) -> String {
    match os {
        "macos" => {
            // Name the shell actually resolved at runtime ($SHELL — often zsh on
            // macOS). bash and zsh share command-line syntax, so no separate
            // syntax rules are needed — only the accurate name.
            let legacy_note = if legacy_bash {
                " IMPORTANT: This is bash 3.2 — do NOT use bash 4+ features: \
                 no associative arrays (declare -A), no globstar \
                 (**), no ${var,,}/${var^^}, no mapfile/readarray."
            } else {
                ""
            };
            format!(
                "Host platform: macOS. Shell commands are interpreted by {shell} \
                 (POSIX shell syntax); macOS command-line tools (BSD variants) apply.\
                 {legacy_note}"
            )
        }
        "windows" => {
            // The interpreter is resolved at runtime (pwsh 7 when present, else
            // Windows PowerShell 5.1); only pwsh 7 supports `&&`/`||`, so the
            // chaining guidance tracks the actual shell rather than guessing.
            let chaining = if supports_chaining {
                "chain commands with `;`, `&&`, or `||`"
            } else {
                // PowerShell 5.1 rejects `&&`/`||` at parse time. `;` runs the
                // next command unconditionally; to run one ONLY if the previous
                // succeeded, use `cmd1; if ($?) { cmd2 }`.
                "chain commands with `;` (run-if-previous-succeeded is \
                 `cmd1; if ($?) { cmd2 }`); never use `&&` or `||` — this \
                 PowerShell version rejects them at parse time"
            };
            format!(
                "Host platform: Windows. Shell commands are interpreted by \
                 {shell}. Use PowerShell syntax for the command wrapper: \
                 {chaining}, environment variables as $env:VAR (never %VAR%), \
                 and Windows paths. External programs and scripts may use \
                 their own syntax."
            )
        }
        "linux" => {
            let legacy_note = if legacy_bash {
                " IMPORTANT: This is bash 3.x — do NOT use bash 4+ features: \
                 no associative arrays (declare -A), no globstar \
                 (**), no ${var,,}/${var^^}, no mapfile/readarray."
            } else {
                ""
            };
            format!(
                "Host platform: Linux. Shell commands are interpreted by {shell} \
                 (POSIX shell syntax).{legacy_note}"
            )
        }
        other => format!("Host platform: {other}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_scope_and_creation_rules_live_in_the_skills_section() {
        for os in ["macos", "linux", "windows", "other"] {
            let hint = os_hint_for(os, "test-shell", false, true);
            assert!(!hint.contains(crate::skills::APP_SKILLS_DIR));
            assert!(!hint.contains(crate::skills::AGENTS_SKILLS_DIR));
            assert!(!hint.contains("use app scope by default"));
            assert!(!hint.contains("my-skill/SKILL.md"));
        }
    }

    #[test]
    fn computer_use_prompt_is_gated_by_tool_presence() {
        let without = build_prompt(&PromptOptions {
            session_id: "s1".into(),
            tools: crate::tools::coding_tools_with(false),
            ..Default::default()
        });
        assert!(!without.contains("# Computer Use"));
        assert!(!without.contains("integer pixels"));

        let with = build_prompt(&PromptOptions {
            session_id: "s1".into(),
            tools: crate::tools::coding_tools_with(true),
            ..Default::default()
        });
        assert!(with.contains("# Computer Use"));
        assert!(with.contains("integer pixels"));
        assert!(with.contains("pass `includeImage: false`"));
        assert!(!with.contains("`target` and `includeImage`"));
        assert!(with.contains("Tool or application approval does not cover sensitive or destructive actions inside an app"));
        assert!(!with.contains("Stop and ask for passwords, payments, 2FA, system permission dialogs or destructive confirmations."));
    }

    #[test]
    fn conversation_prompt_has_no_title_generation_instructions() {
        let prompt = build_prompt(&PromptOptions {
            session_id: "s1".into(),
            ..Default::default()
        });
        assert!(!prompt.contains("Current session title"));
        assert!(!prompt.contains("Automatic session titles"));
        assert!(!prompt.contains("future session title"));
    }

    #[test]
    fn environment_reports_model_and_thinking_level() {
        let prompt = build_prompt(&PromptOptions {
            session_id: "sess-123".to_string(),
            model: "future/deepseek-flash".to_string(),
            thinking_level: "high".to_string(),
            ..Default::default()
        });
        assert!(prompt.contains("Current session ID: sess-123"));
        assert!(prompt.contains("Current model: future/deepseek-flash"));
        assert!(prompt.contains("Thinking level: high"));
    }

    #[test]
    fn workspace_memory_is_a_separate_layer_from_project_context() {
        let prompt = build_prompt(&PromptOptions {
            agent_content: "Use 2-space indent.".to_string(),
            memory_content: "User prefers pnpm over npm.".to_string(),
            ..Default::default()
        });

        // Both layers present, each under its own heading — neither shadows the other.
        assert!(prompt.contains("# Project Context"));
        assert!(prompt.contains("Use 2-space indent."));
        assert!(prompt.contains("# Workspace Memory"));
        assert!(prompt.contains("User prefers pnpm over npm."));
        assert!(prompt.contains("FUTURE.md"));
    }

    #[test]
    fn workspace_memory_section_present_even_when_empty() {
        let prompt = build_prompt(&PromptOptions {
            agent_content: "Project rules.".to_string(),
            ..Default::default()
        });
        // Section header and operational rules always appear so the model
        // knows about FUTURE.md before the file exists.
        assert!(prompt.contains("# Project Context"));
        assert!(prompt.contains("# Workspace Memory"));
        assert!(prompt.contains("FUTURE.md"));
    }

    #[test]
    fn memory_section_advertises_the_enforced_caps() {
        // The prompt text must quote the same constants the loader enforces,
        // or the model would be told limits that differ from reality.
        let prompt = build_prompt(&PromptOptions::default());
        let expected = format!(
            "{} entries / {} lines / {}KB",
            MEMORY_INDEX_MAX_ENTRIES, MEMORY_INDEX_MAX_LINES, MEMORY_INDEX_MAX_KB
        );
        assert!(prompt.contains(&expected));
    }

    // ─── lint_memory_index ──────────────────────────────────────────────

    #[test]
    fn lint_empty_index_returns_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(lint_memory_index("", dir.path()), "");
        assert_eq!(lint_memory_index("  \n \n", dir.path()), "");
    }

    #[test]
    fn lint_clean_index_passes_through_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let mem = dir.path().join(".future/memory");
        std::fs::create_dir_all(&mem).unwrap();
        std::fs::write(mem.join("a.md"), "# A\n").unwrap();
        let index = "# FUTURE.md — Index\n\n\
                     - [A](.future/memory/a.md) — read when doing a (2026-08-12)\n\
                     - [user] prefers pnpm over npm (2026-08-01)\n";
        let out = lint_memory_index(index, dir.path());
        assert_eq!(out, index.trim());
        assert!(!out.contains("WARNING"));
    }

    #[test]
    fn lint_flags_malformed_lines() {
        let dir = tempfile::tempdir().unwrap();
        let index = "- [A](.future/memory/a.md) — missing date\n\
                     prose that is not an entry\n\
                     - [user] also missing a date\n";
        let out = lint_memory_index(index, dir.path());
        assert!(out.contains("WARNING"));
        assert!(out.contains("3 malformed line(s) at 1, 2, 3"));
    }

    #[test]
    fn lint_flags_dead_links() {
        let dir = tempfile::tempdir().unwrap();
        let index = "- [Gone](.future/memory/gone.md) — was deleted (2026-08-12)\n";
        let out = lint_memory_index(index, dir.path());
        assert!(out.contains("dead link(s): .future/memory/gone.md"));
    }

    #[test]
    fn lint_warns_when_over_entry_cap() {
        let dir = tempfile::tempdir().unwrap();
        let mut index = String::new();
        for i in 0..=MEMORY_INDEX_MAX_ENTRIES {
            index.push_str(&format!("- [user] fact number {i} (2026-08-12)\n"));
        }
        let out = lint_memory_index(&index, dir.path());
        assert!(out.contains("exceed the 30-entry cap"));
        assert!(out.contains("evict oldest-date first"));
    }

    #[test]
    fn lint_truncates_overlong_index_at_line_cap() {
        let dir = tempfile::tempdir().unwrap();
        let mut index = String::new();
        for i in 0..(MEMORY_INDEX_MAX_LINES + 20) {
            index.push_str(&format!("- [user] fact {i} (2026-08-12)\n"));
        }
        let out = lint_memory_index(&index, dir.path());
        assert!(out.contains("truncated to 100 lines"));
        // Only the cap's worth of lines survive (plus the warning block).
        assert!(!out.contains("fact 119"));
        assert!(out.contains("fact 99"));
    }

    #[test]
    fn lint_truncates_oversize_index_at_byte_cap_on_line_boundary() {
        let dir = tempfile::tempdir().unwrap();
        // CJK hooks: 3 bytes each, so the byte cap lands mid-codepoint and the
        // char-boundary backoff runs; truncation still ends on a line boundary.
        let hook = "界".repeat(46);
        let mut index = String::new();
        for _ in 0..95 {
            index.push_str(&format!("- [user] {hook} (2026-08-12)\n"));
        }
        assert!(index.len() > MEMORY_INDEX_MAX_BYTES);
        assert!(index.lines().count() <= MEMORY_INDEX_MAX_LINES);
        let out = lint_memory_index(&index, dir.path());
        assert!(out.contains("truncated to 100 lines / 12288 bytes"));
        // Byte-truncated at a newline: the content portion ends with a full line.
        let content = out.split("\n\n> WARNING").next().unwrap();
        assert!(content.ends_with("(2026-08-12)"));
    }

    #[test]
    fn lint_structural_lines_are_not_entries() {
        let dir = tempfile::tempdir().unwrap();
        let mem = dir.path().join(".future/memory");
        std::fs::create_dir_all(&mem).unwrap();
        std::fs::write(mem.join("a.md"), "# A\n").unwrap();
        let index = "# Title\n\n## Section\n\n> a quote line\n\n\
                     - [A](.future/memory/a.md) — only real entry (2026-08-12)\n";
        let out = lint_memory_index(index, dir.path());
        assert!(!out.contains("WARNING"));
    }

    #[test]
    fn lint_byte_truncates_single_huge_line_without_newline() {
        let dir = tempfile::tempdir().unwrap();
        // No newline before the byte cap → fall back to a raw byte cut.
        let index = "x".repeat(MEMORY_INDEX_MAX_BYTES + 500);
        let out = lint_memory_index(&index, dir.path());
        assert!(out.contains("truncated to 100 lines / 12288 bytes"));
        let content = out.split("\n\n> WARNING").next().unwrap();
        assert_eq!(content.len(), MEMORY_INDEX_MAX_BYTES);
    }

    #[test]
    fn classify_entry_distinguishes_user_inline_from_user_titled_link() {
        assert!(matches!(
            classify_entry("- [user] prefers pnpm (2026-08-12)"),
            EntryKind::Inline
        ));
        assert!(matches!(
            classify_entry("- [user](.future/memory/u.md) — hook (2026-08-12)"),
            EntryKind::Link(".future/memory/u.md")
        ));
        // Missing the hook separator after the link target.
        assert!(matches!(
            classify_entry("- [A](.future/memory/a.md) (2026-08-12)"),
            EntryKind::Malformed
        ));
        // Empty link target.
        assert!(matches!(
            classify_entry("- [A]() — hook (2026-08-12)"),
            EntryKind::Malformed
        ));
        // No date suffix.
        assert!(matches!(
            classify_entry("- [user] prefers pnpm"),
            EntryKind::Malformed
        ));
        // Not a list item at all (missing the `- [` prefix).
        assert!(matches!(
            classify_entry("not a list item (2026-08-12)"),
            EntryKind::Malformed
        ));
        // A list item with no `](` link delimiter after the bracket.
        assert!(matches!(
            classify_entry("- [foo bar (2026-08-12)"),
            EntryKind::Malformed
        ));
    }

    #[test]
    fn ends_with_date_checks_shape_not_calendar() {
        assert!(ends_with_date("x (2026-08-12)"));
        assert!(ends_with_date("x (9999-99-99)")); // shape only
        assert!(!ends_with_date("x (2026-8-12)"));
        assert!(!ends_with_date("x (2026-08-12) trailing"));
        assert!(!ends_with_date("x (2026/08/12)"));
        assert!(!ends_with_date("(2026-08-1")); // too short overall
    }

    #[test]
    fn build_prompt_with_custom_prompt() {
        let prompt = build_prompt(&PromptOptions {
            custom_prompt: "You are a custom assistant.".to_string(),
            ..Default::default()
        });
        assert!(prompt.contains("You are a custom assistant."));
        // Should not have the default identity section
        assert!(!prompt.contains("You are FutureAgent"));
        for heading in [
            "# Tool Execution",
            "# Approval Feedback",
            "# User Communication",
            "# Offering Choices",
        ] {
            assert!(!prompt.contains(heading));
        }
    }

    #[test]
    fn prompt_limits_shell_advice_to_sessions_that_can_follow_it() {
        let render = |tools| {
            build_prompt(&PromptOptions {
                tools,
                ..Default::default()
            })
        };
        let read_only = render(vec![crate::tools::read_tool()]);
        assert!(read_only.contains("After denial, do not retry"));
        assert!(!read_only.contains("additional_permissions"));
        assert!(!read_only.contains("run.pid"));
        let shell = render(vec![crate::tools::shell_tool()]);
        assert_eq!(shell.matches("shell.additional_permissions").count(), 1);
        assert!(shell.contains("Inspect partial results before retrying"));
        assert!(shell.contains("Bound every wait"));
        assert!(shell.contains("the field schema defines path, scope and target limits"));
        assert!(!shell.contains("until !"));
        assert!(shell.contains(if cfg!(windows) {
            "$n -le 12"
        } else {
            "\"$n\" -lt 12"
        }));
        assert!(!shell.contains("prefer write to create"));
        let coding = render(crate::tools::coding_tools());
        assert!(coding.contains("prefer write to create"));
        assert!(coding.contains("confirmed final path"));
        assert!(coding.contains("fails before the fix and passes afterward"));
        assert!(coding.contains("Do not turn unspecified behavior into a requirement"));
    }

    #[test]
    fn prompt_routes_tool_rules_separately_and_preserves_override_layers() {
        let shell = crate::tools::shell_tool();
        let rule = shell.guidelines[0].clone();
        let prompt = build_prompt(&PromptOptions {
            tools: vec![shell],
            prompt_guidelines: vec!["ADDITIONAL_INSTRUCTION".into()],
            agent_content: "PROJECT_INSTRUCTION".into(),
            append_prompt: "APPEND_INSTRUCTION".into(),
            // The ordering below includes the choice section, so this reader
            // draws cards.
            choice_cards: true,
            ..Default::default()
        });
        let execution = prompt.find("# Tool Execution").unwrap();
        let approval = prompt.find("# Approval Feedback").unwrap();
        let communication = prompt.find("# User Communication").unwrap();
        let choice = prompt.find("# Offering Choices").unwrap();
        let additional = prompt.find("# Additional Guidelines").unwrap();
        let project = prompt.find("# Project Context").unwrap();
        let append = prompt.find("APPEND_INSTRUCTION").unwrap();
        let environment = prompt.find("# Environment").unwrap();
        assert!(execution < approval && approval < communication && communication < choice);
        assert!(choice < additional && additional < project);
        assert!(project < append && append < environment);
        assert_eq!(prompt.matches(&rule).count(), 1);
        assert!(prompt[execution..approval].contains(&rule));
        assert!(!prompt[approval..communication].contains(&rule));
        assert!(!prompt[communication..choice].contains(&rule));
        assert!(!prompt[choice..additional].contains(&rule));
        assert!(prompt[additional..project].contains("ADDITIONAL_INSTRUCTION"));
        assert!(prompt[project..append].contains("PROJECT_INSTRUCTION"));
    }

    /// A choice card only exists if the model knows the fence does. Without this
    /// section the parser, the desktop card and the answer pill were all
    /// unreachable product code: nothing in the prompt said `futureos-choice`
    /// existed, so no reply ever carried one.
    #[test]
    fn prompt_teaches_the_choice_card_fence() {
        let prompt = build_prompt(&PromptOptions {
            tools: vec![crate::tools::read_tool(), crate::tools::shell_tool()],
            choice_cards: true,
            ..Default::default()
        });

        // The section, and the fence language spelled exactly as the parser
        // matches it (`CHOICE_FENCE` in packages/markdown) — a renamed fence is
        // a plain code block, so a paraphrase here silently disables the card.
        assert!(prompt.contains("# Offering Choices"));
        // The opening fence line exactly — `contains("futureos-choice")` alone
        // would also match a near miss such as `futureos-choices`, which the
        // parser does not know and would draw as a plain code block.
        assert!(prompt.contains("\n```futureos-choice\n"));
        assert_eq!(prompt.matches("# Offering Choices").count(), 1);

        // The opening spelling, stated as a rule: three replies from one model
        // wrote the tag form for the card while quoting the fence form correctly
        // in their prose (2026-11-24, 2026-11-25), so the example alone is not
        // enough — the ways it must *not* be spelled are named.
        assert!(prompt.contains("Spell it one way only"));
        assert!(prompt.contains("Never `<futureos-choice>` tags"));
        assert!(prompt.contains("never a fence without the language"));
        assert!(prompt.contains("never the fields loose in the"));
        assert!(prompt.contains("a blank line before it"));

        // The option line's shape: repeated `option:` rows of
        // `<id> | <label> | <note>`, in a real three-field example.
        let option = "option: forest | 重画森林图 | 按 Dreher 2025 的样本量重算两篇的置信区间";
        assert!(prompt.contains(option));
        assert!(prompt.contains("`option: <id> | <label> | <note>`"));

        // `context:` is what makes the card answerable on its own — the reader
        // should not have to scroll back up: the field must be in the syntax, in
        // a worked example, and with both of its bounds stated (short, but long
        // enough to carry the situation).
        assert!(prompt.contains("`context:` — 1–3 sentences"));
        assert!(prompt.contains("mode: multi\ncontext: "));
        assert!(prompt.contains("answer from the card alone"));
        assert!(prompt.contains("Keep each line under ~100 characters"));
        assert!(prompt.contains("Repeat the line only if a second paragraph"));
        // The budget is the *phone's* visible four lines, not a round number: the
        // card is at its narrowest at 350pt, and a context longer than what fits
        // there folds behind a button on the surface the reader is most likely
        // holding. 100 characters is that budget in Chinese characters, which is
        // what the examples are written in.
        assert!(prompt.contains("under ~100 characters"));
        assert!(prompt.contains("four lines of a phone card"));
        // ... and inside those lines, the deciding fact has to be reachable: a
        // model that buries it in paragraph three writes a card whose answer sits
        // behind a button.
        assert!(prompt.contains("lead with the decisive fact"));
        assert!(prompt.contains("before the rest folds behind \"show more\""));
        // The worked examples practise the budget they teach: every example
        // `context:` stays inside the 100 characters, so what the model copies is
        // a line the phone draws whole rather than one that folds on it.
        for line in include_str!("choice.md")
            .lines()
            .filter(|line| line.starts_with("context: "))
        {
            let characters = line.trim_start_matches("context: ").chars().count();
            assert!(
                characters <= 100,
                "example context is {characters} characters: {line}"
            );
        }
        // Repeated lines are paragraphs (`parseChoiceCard` joins them with `\n`).
        // Matched on flattened whitespace: where this sentence wraps is a
        // typesetting detail of a section that is reflowed to stay inside its
        // line budget, not something the model's behaviour depends on.
        let flat = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("Repeat the line only if a second paragraph"));
        assert!(flat.contains("use the approval flow when the host provides it"));
        assert!(flat.contains("Computer Use passwords, payments, 2FA"));
        assert!(flat.contains("need an explicit question, not a card"));

        // The parser's tolerances, stated where the model writes them: a card
        // outside 2–6 rows is dropped whole, so the reply loses its question.
        // Guidance and tolerance are two numbers on purpose — the prompt asks for
        // 2–4 (`CHOICE_MAX_OPTIONS` draws up to six so a one-row slip still
        // lands), and the sentence has to name the bound the reader actually
        // sees rather than the one the model was asked to stay inside.
        assert!(prompt.contains("choices are 2–4"));
        let flat = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("a block with fewer than 2 or more than 6 is not drawn as a card"));
        assert!(!prompt.contains("Count the `option:` rows"));
        // An id the parser rejects (`CHOICE_OPTION_ID`) takes its row with it.
        assert!(prompt.contains("[a-z0-9-]` only (no spaces)"));
        // Row order is a recommendation the reader acts on, in both modes. The
        // renderer draws rows in file order and nothing re-sorts them, so the
        // first row is the one the reader takes as the pick — a card whose best
        // option sits last asks them to re-rank it themselves.
        assert!(prompt.contains("The option you recommend comes"));
        assert!(prompt.contains("first**, single or multi"));
        // `mode` is optional and defaults to a single pick, and the one thing the
        // model has to get right is when several can be done at once. Three
        // wordings have been tried: "unless several can be done in one go" (read
        // as "usually single"), a yes/no question about the *reader* (read as a
        // hypothetical), and the test on the rows with `single` as the exception.
        //
        // Now the default is reversed on purpose: `multi` is what a card starts
        // from, and `single` is the fallback for rows that fill one slot. That
        // only holds up if the rows are independent, so the prompt says that in
        // the same breath — overlapping rows turn "tick as many as you want"
        // into "tick two and ask for the same work twice".
        assert!(prompt.contains("start from `multi`, fall back only when the rows compete"));
        assert!(prompt.contains("→ `mode: multi`"));
        assert!(prompt.contains("`single` is what an omitted line means"));
        assert!(prompt.contains("the rows must be independent"));
        assert!(prompt.contains("not a prerequisite"));
        assert!(prompt.contains("正文只剩一个图位"));
        assert!(prompt.contains("is one job written twice"));
        assert!(prompt.contains("There is no third mode"));
        // A worked multi card, not just the word: the only example used to be a
        // single one, and few-shot beat the rule. It comes first now — the card
        // the model is being nudged toward is the one it sees first.
        assert!(prompt.contains("```futureos-choice\ntitle: 这一批里先做哪些？\nmode: multi"));
        assert!(
            prompt.find("title: 这一批里先做哪些？").unwrap()
                < prompt.find("title: 接下来做哪一件？").unwrap(),
            "the multi example leads"
        );

        // Where it goes: the fence is the reply's closing question, not a block
        // mid-answer, and a second card would be an unanswerable choice.
        assert!(prompt.contains("put it last and"));
        assert!(prompt.contains("never two cards in one reply"));

        // The answer comes back as text with `→` (the only fixed marker), and it
        // is a decision: asking the same question again wastes the pick.
        assert!(prompt.contains("[这一批里先做哪些？ → 图注改成中文、图例挪到右下]"));
        assert!(prompt.contains("Treat it as a decision already made"));
        assert!(prompt.contains("do not ask again"));

        // A client that cannot draw the card shows the fence as what it is, so
        // the model is told the degradation exists instead of being held back
        // from cards in a TUI session.
        assert!(prompt.contains("show it as a code block"));

        // Read on every turn, so it stays short: the budget is lines of prompt,
        // not lines of documentation. Raised from 40 to 42 when the row-order
        // rule joined — it changes what the model writes on every card, unlike
        // the rest of §4's prose. Raised to 51 when `context:` did the same:
        // every card now carries a situation paragraph, and the examples had to
        // show one. The fold clause (2026-11-18) fit by reflowing this section
        // instead of raising the budget a third time. Raised to 53 (2026-11-20)
        // for the row-count bound: a card the client refuses costs the reply its
        // whole question, so the sentence had to name the bound the *reader*
        // sees (six, not the four the model is asked for) and say what a wrong
        // count looks like — fenced source in the middle of the answer. Raised to
        // 58 (2026-11-25) for the spelling rule: the example had stopped being
        // enough after three live replies wrote the card some other way, and a
        // card the reader cannot see costs the reply its whole question.
        assert!(include_str!("choice.md").lines().count() <= 58);
    }

    /// The switch's second half: with cards off the section is not in the
    /// prompt at all.
    ///
    /// The card lives in the client, but the *fence* lives in the prompt — so a
    /// reply can only carry a `futureos-choice` block because this section told
    /// the model the block exists. Turning the setting off removes both ends;
    /// hiding the card while still teaching the fence would leave the model
    /// emitting markdown the reader's client refuses to draw.
    #[test]
    fn prompt_omits_the_choice_card_fence_when_cards_are_off() {
        // Off is the default: a client that never pushes the preference (TUI,
        // CLI, an older host) must not be taught a fence it cannot draw.
        assert!(!PromptOptions::default().choice_cards);
        let prompt = build_prompt(&PromptOptions {
            tools: vec![crate::tools::read_tool(), crate::tools::shell_tool()],
            agent_content: "PROJECT_INSTRUCTION".into(),
            append_prompt: "APPEND_INSTRUCTION".into(),
            prompt_guidelines: vec!["ADDITIONAL_INSTRUCTION".into()],
            ..Default::default()
        });
        assert!(!prompt.contains("# Offering Choices"));
        // The fence name itself is the load-bearing string (`CHOICE_FENCE` in
        // packages/markdown), so its absence is the assertion — a heading gone
        // while an example block stayed would still teach the format.
        assert!(!prompt.contains("futureos-choice"));
        // The mode line is the other load-bearing half of the format.
        assert!(!prompt.contains("mode: multi"));
        // Every other section survives, and in the same order: the flag removes
        // one section, not a band of them.
        let communication = prompt.find("# User Communication").unwrap();
        let additional = prompt.find("# Additional Guidelines").unwrap();
        assert!(communication < additional);
        assert!(prompt.contains("APPEND_INSTRUCTION"));

        // On: the same options plus the flag bring the section back where it was.
        let on = build_prompt(&PromptOptions {
            choice_cards: true,
            ..Default::default()
        });
        assert!(on.contains("\n```futureos-choice\n"));
    }

    #[test]
    fn build_prompt_with_append() {
        let prompt = build_prompt(&PromptOptions {
            append_prompt: "EXTRA: Always use TypeScript.".to_string(),
            ..Default::default()
        });
        assert!(prompt.contains("EXTRA: Always use TypeScript."));
    }

    #[test]
    fn build_prompt_with_date_and_cwd() {
        let prompt = build_prompt(&PromptOptions {
            date: "2026-07-23".to_string(),
            working_directory: "/Users/test/project".to_string(),
            ..Default::default()
        });
        assert!(prompt.contains("Current date: 2026-07-23"));
        assert!(prompt.contains("Current working directory: /Users/test/project"));
    }

    #[test]
    fn build_prompt_with_skills() {
        let skill = crate::skills::Skill {
            name: "test-skill".to_string(),
            description: "A test skill".to_string(),
            name_zh: None,
            description_zh: None,
            version: Some("1.0".to_string()),
            location: "/path/to/skill".to_string(),
            disable_model_invocation: false,
        };
        let tool = crate::tools::read_tool();
        let prompt = build_prompt(&PromptOptions {
            skills: vec![skill],
            tools: vec![tool],
            ..Default::default()
        });
        assert!(prompt.contains("test-skill"));
        assert!(prompt.contains("<available_skills>"));
    }

    #[test]
    fn has_tool_finds_matching() {
        let tools = crate::tools::coding_tools();
        assert!(has_tool(&tools, "shell"));
        assert!(has_tool(&tools, "read"));
        assert!(!has_tool(&tools, "nonexistent"));
    }

    /// A `#`-picked conversation arrives as a link carrying its session id, and
    /// the model acts on it through the `future` CLI — the commands have to be
    /// named in the prompt, and only when a shell tool can run them.
    #[test]
    fn session_reference_guideline_needs_a_shell_tool() {
        let with_shell = build_prompt(&PromptOptions {
            tools: vec![crate::tools::shell_tool()],
            ..Default::default()
        });
        assert!(with_shell.contains("futureos://session/<session-id>"));
        assert!(with_shell.contains("future session transcript --session <id>"));
        assert!(with_shell.contains("future run --session <id>"));
        // Sending spends credits, so the prompt must say so.
        assert!(with_shell.contains("spends the user's credits"));
        // Both ways to handle a run already in progress are named, and the
        // prompt says the choice is the model's — naming only the default would
        // leave it unable to judge, and naming only one would be an instruction.
        assert!(with_shell.contains("you decide whether to append behind it"));
        assert!(with_shell.contains("--steer"));
        // Steering is not free: it cuts the run off where it stands, so the
        // prompt says what is lost rather than leaving "--steer" to look like
        // "say it sooner".
        assert!(with_shell.contains("cuts off the run in progress"));
        // A target parked on an approval accepts the message and runs nothing;
        // without this the sender waits out the timeout on a run that will never
        // start.
        assert!(with_shell.contains("future session approvals <id>"));
        assert!(with_shell.contains("parked on an approval"));
        // The run waits by default and the shell tool caps at 600s, so a long
        // relay needs the timeout raised; --no-wait is the other way out.
        assert!(with_shell.contains("waits for that run to end"));
        assert!(with_shell.contains("raise the shell tool's timeout"));
        assert!(with_shell.contains("--no-wait"));
        // Retrieval after --no-wait is `session wait`, not `transcript` (which
        // merely contains the answer) and not `status` (which reports the run's
        // state, never its answer).
        assert!(with_shell.contains("future session wait <id>"));
        // `session status` takes the id positionally and rejects `--session`;
        // the guideline had it backwards, so pin the form.
        assert!(with_shell.contains("future session status <id>"));
        assert!(!with_shell.contains("future session status --session"));
        // The target sees a bare user turn: without provenance and intent in
        // the message it cannot tell a relayed report from the user's own
        // request.
        assert!(with_shell.contains("comes from another conversation"));
        assert!(with_shell.contains("merely take note"));
        // Piping a BOM-less UTF-8 payload through `Get-Content` first is what
        // put mojibake into another conversation's history; `--message-file`
        // is read by the CLI itself and sent as the message.
        assert!(with_shell.contains("--message-file <path>"));
        // `@<file>` still exists and is still the human shape — but it wraps
        // the content in a `<file>` block, so a dispatch that used it lands a
        // file attachment as the target's first user turn (and its title).
        assert!(with_shell.contains("Do not reach for `@<file>`"));

        // Without a shell there is no way to run either command, so promising
        // them would only invite the model to try.
        let read_only = build_prompt(&PromptOptions {
            tools: vec![crate::tools::read_tool()],
            ..Default::default()
        });
        assert!(!read_only.contains("futureos://session/<session-id>"));
    }

    /// Delegation reuses the reference commands, so the prompt states it as an
    /// extension: the aliases the user may say, the one command that makes the
    /// child a child, and the lifecycle the reference paragraph does not cover.
    #[test]
    fn delegation_guideline_names_the_aliases_and_the_parent_flag() {
        let prompt = build_prompt(&PromptOptions {
            tools: vec![crate::tools::shell_tool()],
            ..Default::default()
        });
        // The user's words, before the concept: the model matches wording first.
        for alias in ["subagent", "子agent", "子代理"] {
            assert!(prompt.contains(alias), "missing alias {alias}");
        }
        // `--parent` in the same step is what creates a child rather than an
        // unrelated session that merely happens to be busy.
        assert!(
            prompt.contains("future session new --cwd <project-dir> --parent <this-session-id>")
        );
        // ...and `--cwd` rides on it: a create without a directory inherits the
        // caller's, which in a chat thread is the thread's scratch workspace —
        // a child left without it built its files where the user never looks.
        assert!(prompt.contains("`--cwd` is not decoration"));
        assert!(prompt.contains("~/.future/workspaces/chat/"));
        // ...and it is delegation's flag, not the shape of every session this
        // section creates: a session made for the user stays top-level. Naming
        // the flag without the default is what nested a project's own
        // conversation under the setup chat that spawned it.
        assert!(prompt.contains("Lineage is deliberate, not the default"));
        assert!(prompt.contains("stays top-level"));
        assert!(prompt.contains("future session new --cwd <dir> --name <name> --json"));
        // The one field the model has to read out of `--json`, named: it is
        // `sessionId`, while `session list` calls the same thing `id`, and
        // models guessed one or the other and lost a turn to a KeyError.
        assert!(prompt.contains("id comes back as `sessionId`"));
        // A wait that ends without an answer is a failure, not a blank success:
        // a delegated child once reported "done" without ever answering.
        assert!(prompt.contains("exits non-zero when the run ends without one"));
        assert!(prompt.contains("which is the child failing, not an empty answer"));
        // The lifecycle commands are named, and each for the thing it alone does.
        assert!(prompt.contains("future session abort <child>"));
        assert!(prompt.contains("future session delete <child>"));
        assert!(prompt.contains("future session approvals <child>"));
        assert!(prompt.contains("future session list --parent <this-session-id>"));
        // The three failure modes: a child with no shared history, a turn that
        // ends while a child runs, and a wait per spawn that serializes it.
        assert!(prompt.contains("cannot see this conversation"));
        assert!(prompt.contains("Do not leave a running child uncollected and unannounced"));
        assert!(prompt.contains("wait for it, abort it and say"));
        assert!(prompt.contains("say in your reply that it is still"));
        assert!(!prompt.contains("Never end your turn with one still running"));
        // Ending a turn with a child still running is the one failure mode with
        // an escape: a wait the shell tool cannot hold (600s cap), handed to the
        // child as an address to report back to. The address is this session's
        // own id, so a parent that offers it does not need to know the child's.
        assert!(prompt.contains("future run --session <this-session-id>`"));
        assert!(prompt.contains("give it this session's id to report back"));
        assert!(prompt.contains("spends credits, so it is for answers"));
        // The model and thinking level are the parent's to hand down — a fresh
        // session resolves from the global default, so a child that is not told
        // otherwise runs on something else than the work it continues. Stated as
        // a recommendation with its fallback, since the default is a legitimate
        // choice for work that does not need the parent's model.
        assert!(prompt.contains("--model <the Current model your environment block reports>"));
        assert!(prompt.contains("--thinking <the Thinking level it reports>"));
        assert!(prompt.contains("the agent's default model and `default` thinking"));
        assert!(prompt.contains("leave both off when the default is what you want"));
        // Tool permission is the one setting the parent cannot forget to pass
        // down: the agent copies it onto the child at creation, so delegating
        // can never widen access beyond the parent's own level.
        assert!(prompt.contains("the child inherits the level you are running with"));
        assert!(prompt.contains("more access than its parent"));
        assert!(!prompt.contains("at most three in flight"));
        assert!(prompt.contains("Avoid launching many blocking waits at once"));
        // It names its own commands instead of pointing at "the form above",
        // so the delegation paragraph is complete wherever the reference
        // paragraph sits — the ordering is then a readability choice rather
        // than something the wording depends on.
        assert!(prompt.contains("future run --no-wait --session <child> \"<prompt>\""));
        assert!(!prompt.contains("form above"));
        assert!(prompt.contains("future session wait <child> --run <run-id> --timeout <duration>"));
        assert!(prompt.contains("allow the shell call to outlast that wait"));
        assert!(prompt.contains("If the wait times out"));
        assert!(!prompt.contains("shell timeout above 240s"));
        // Observing a child is named, not left to be inferred from the reference
        // paragraph: after a --no-wait dispatch these are the only two windows
        // into a run that is still going, and "same as for a referenced
        // conversation" costs the model a substitution it can skip.
        assert!(prompt.contains("future session status <child>"));
        assert!(prompt.contains("future session transcript --session <child> --runs"));
        // `status`/`transcript` keep their own argument shapes, which differ from
        // `wait <child>`'s positional id — the forms are spelled out for that
        // reason and must not drift into one another.
        assert!(!prompt.contains("future session status --session"));
        // A child cannot delegate again: the model must not promise otherwise.
        assert!(prompt.contains("A child cannot start its own child"));
        // Delegation leads: the active half comes before the passive one, and
        // this pins it so a later edit cannot reverse it by accident.
        let delegation = prompt.find("Work can also be handed to").unwrap();
        let reference = prompt
            .find("A user message may reference another conversation")
            .unwrap();
        assert!(
            delegation < reference,
            "delegation must lead the reference paragraph"
        );

        // A sub-session is at the lineage limit, so the commands are withheld
        // and the rule is stated instead — the agent refuses a deeper chain, so
        // offering the commands would only invite a run that cannot succeed.
        let sub = build_prompt(&PromptOptions {
            tools: vec![crate::tools::shell_tool()],
            is_subsession: true,
            ..Default::default()
        });
        assert!(!sub.contains("future session new --cwd <project-dir> --parent"));
        assert!(!sub.contains("at most three in flight"));
        assert!(sub.contains("cannot start one of its own"));
        // Reading and messaging an existing conversation still works from a
        // child, so that half stays — and the send half is what makes a
        // report back possible when the parent left its id in the prompt.
        assert!(sub.contains("futureos://session/<session-id>"));
        assert!(sub.contains("future run --session <id>"));

        // Without a shell there is no way to run any of it.
        let read_only = build_prompt(&PromptOptions {
            tools: vec![crate::tools::read_tool()],
            ..Default::default()
        });
        assert!(!read_only.contains("future session new --cwd <project-dir> --parent"));
    }

    /// The session capabilities are their own top-level section, early in the
    /// prompt and out of the tool-rule bullet list, where they had been read as
    /// shell advice.
    #[test]
    fn sessions_are_a_section_of_their_own_before_the_project_context() {
        let prompt = build_prompt(&PromptOptions {
            tools: vec![crate::tools::shell_tool(), crate::tools::read_tool()],
            agent_content: "PROJECT_INSTRUCTION".into(),
            ..Default::default()
        });
        let sessions = prompt.find("# Sessions").expect("the section exists");
        let delegation = prompt.find("Work can also be handed to").unwrap();
        let reference = prompt
            .find("A user message may reference another conversation")
            .unwrap();
        let project = prompt.find("# Project Context").unwrap();
        // Both paragraphs are inside the section, which sits before the project
        // rules and after the identity/tool block.
        let execution = prompt.find("# Tool Execution").unwrap();
        assert!(execution < sessions && sessions < delegation && delegation < reference);
        assert!(reference < project);
        // Not in the tool bullet list: the section is the only place the
        // delegation paragraph appears.
        assert_eq!(prompt.matches("Work can also be handed to").count(), 1);
        assert_eq!(
            prompt
                .matches("A user message may reference another conversation")
                .count(),
            1
        );

        // Without a shell there is no way to run any of it, so the section is
        // absent rather than empty.
        let read_only = build_prompt(&PromptOptions {
            tools: vec![crate::tools::read_tool()],
            agent_content: "PROJECT_INSTRUCTION".into(),
            ..Default::default()
        });
        assert!(!read_only.contains("# Sessions"));
    }

    #[test]
    fn first_sentence_truncates_at_period() {
        assert_eq!(first_sentence("Hello world. Rest"), "Hello world.");
        assert_eq!(first_sentence("No period"), "No period");
    }

    #[test]
    fn escape_xml_escapes_all() {
        assert_eq!(
            escape_xml("<tag>\"quoted\"&'single'</tag>"),
            "&lt;tag&gt;&quot;quoted&quot;&amp;&apos;single&apos;&lt;/tag&gt;"
        );
    }

    #[test]
    fn dedup_removes_case_insensitive_duplicates() {
        let items = vec![
            "First".to_string(),
            "FIRST".to_string(),
            "first".to_string(),
            "second".to_string(),
        ];
        let result = dedup(items);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0], "First");
        assert_eq!(result[1], "second");
    }

    #[test]
    fn os_hint_covers_every_platform_arm() {
        // macOS: legacy-bash note present/absent.
        let mac_legacy = os_hint_for("macos", "bash", true, true);
        assert!(mac_legacy.contains("Host platform: macOS"));
        assert!(mac_legacy.contains("bash 3.2"));
        let mac_modern = os_hint_for("macos", "zsh", false, true);
        assert!(mac_modern.contains("Host platform: macOS"));
        assert!(!mac_modern.contains("bash 3.2"));
        // Windows: chaining guidance tracks pwsh vs Windows PowerShell 5.1.
        let win_pwsh = os_hint_for("windows", "PowerShell 7 (pwsh)", false, true);
        assert!(win_pwsh.contains("Host platform: Windows"));
        assert!(win_pwsh.contains("&&"));
        let win_legacy = os_hint_for("windows", "Windows PowerShell 5.1", false, false);
        assert!(win_legacy.contains("Host platform: Windows"));
        assert!(win_legacy.contains("if ($?)"));
        assert!(win_legacy.contains("never use `&&`"));
        // Linux: legacy-bash note present/absent.
        let linux_legacy = os_hint_for("linux", "bash", true, true);
        assert!(linux_legacy.contains("Host platform: Linux"));
        assert!(linux_legacy.contains("bash 3.x"));
        let linux_modern = os_hint_for("linux", "bash", false, true);
        assert!(linux_modern.contains("Host platform: Linux"));
        assert!(!linux_modern.contains("bash 3.x"));
        // Unknown OS: bare fallback.
        let other = os_hint_for("freebsd", "sh", false, true);
        assert!(other.starts_with("Host platform: freebsd."));
    }

    #[test]
    fn os_hint_returns_non_empty() {
        let hint = os_hint();
        assert!(!hint.is_empty());
        assert!(hint.contains("Host platform"));
    }

    #[test]
    fn format_skills_section_produces_xml() {
        let skill = crate::skills::Skill {
            name: "my-skill".to_string(),
            description: "Does things".to_string(),
            name_zh: None,
            description_zh: None,
            version: None,
            location: "/opt/somewhere/my-skill/SKILL.md".to_string(),
            disable_model_invocation: false,
        };
        let xml = format_skills_section(&[&skill]);
        assert!(xml.contains("<available_skills>"));
        assert!(xml.contains("my-skill"));
        assert!(xml.contains("Does things"));
        assert!(xml.contains("use app scope by default"));
        assert!(xml.contains("each skill lives in <name>/SKILL.md"));
    }

    #[test]
    fn skill_descriptions_are_bounded_and_one_line() {
        assert_eq!(compact_skill_description("  a\n b\tc  "), "a b c");
        let long = "x".repeat(SKILL_DESCRIPTION_MAX_CHARS + 40);
        let compact = compact_skill_description(&long);
        assert_eq!(
            compact,
            format!("{}…", "x".repeat(SKILL_DESCRIPTION_MAX_CHARS - 1))
        );
        let skill = crate::skills::Skill {
            name: "long-skill".to_string(),
            description: format!("First line.\n{}", "y".repeat(500)),
            name_zh: None,
            description_zh: None,
            version: None,
            location: "/opt/long-skill/SKILL.md".to_string(),
            disable_model_invocation: false,
        };
        let xml = format_skills_section(&[&skill]);
        assert!(!xml.contains("\nFirst line.\n"));
        let desc_line = xml
            .lines()
            .find(|line| line.contains("<description>"))
            .expect("description line");
        let inner = desc_line
            .trim()
            .trim_start_matches("<description>")
            .trim_end_matches("</description>");
        assert_eq!(inner.chars().count(), SKILL_DESCRIPTION_MAX_CHARS);
        assert!(inner.ends_with('…'));
    }

    /// A skill under a known scope is named by its path *inside* that scope, and
    /// the root is printed once — the absolute path repeated the same prefix for
    /// every skill. A skill from somewhere else keeps its absolute path, because
    /// no scope describes it.
    #[test]
    fn skill_locations_are_relative_to_their_named_scope() {
        // Both reads of `$HOME` this test makes — the roots here and the ones
        // `format_skills_section` resolves itself — have to agree. A parallel
        // test that redirects `$HOME` (any `TestHome`) takes this lock, so
        // holding it across both reads keeps the two consistent.
        let _home_guard = crate::test_support::home_env_lock();
        let roots = skill_scope_roots();
        let app = format!("{}/alpha/SKILL.md", roots[0].1);
        let shared = format!("{}/beta/SKILL.md", roots[1].1);
        let elsewhere = "/opt/vendor/gamma/SKILL.md".to_string();
        let skill = |name: &str, location: String| crate::skills::Skill {
            name: name.to_string(),
            description: "d".to_string(),
            name_zh: None,
            description_zh: None,
            version: None,
            location,
            disable_model_invocation: false,
        };
        let xml = format_skills_section(&[
            &skill("alpha", app),
            &skill("beta", shared),
            &skill("gamma", elsewhere),
        ]);
        // Each scope root appears exactly once, in the lead-in, not per skill.
        assert_eq!(xml.matches(roots[0].1.as_str()).count(), 1, "{xml}");
        assert_eq!(xml.matches(roots[1].1.as_str()).count(), 1, "{xml}");
        assert!(xml.contains("<location scope=\"app\">alpha/SKILL.md</location>"));
        assert!(xml.contains("<location scope=\"shared\">beta/SKILL.md</location>"));
        // An unknown location is not silently made relative to some scope.
        assert!(xml.contains("<location>/opt/vendor/gamma/SKILL.md</location>"));
        // The join rule is stated where the roots are, so the relative form is
        // usable without guessing.
        assert!(xml.contains("A `<location>` without a scope is already an absolute path."));

        // The split must also work for a location that uses backslashes (a skill
        // discovered on Windows) without losing its tail.
        let windows = format!("{}\\alpha\\SKILL.md", roots[0].1);
        assert_eq!(
            skill_scope_and_path(&windows, &roots),
            Some(("app", "alpha/SKILL.md".to_string()))
        );
        // The returned path is normalized too, so it can always be joined with a
        // root: a location is never a mix of separators.
        assert_eq!(
            skill_scope_and_path(&format!("{}/a/b/SKILL.md", roots[1].1), &roots),
            Some(("shared", "a/b/SKILL.md".to_string()))
        );
    }

    /// `skill_scope_roots()` and `format_skills_section()` each resolve `$HOME`
    /// on their own, so a caller that reads the roots and then formats them is
    /// reading `$HOME` twice. Under parallel tests those two reads can straddle
    /// a `TestHome` redirect — `skill_locations_are_relative_to_their_named_scope`
    /// failed that way in a full lib run while passing on its own — and the
    /// section then names one home while the skill paths came from another.
    ///
    /// Deterministic by construction, not by repetition: the helper thread parks
    /// on the very lock this test takes, so the redirect lands either before or
    /// after the whole read pair, never inside it. Remove the guard below and
    /// the redirect slides in between the two reads and this fails.
    ///
    /// The redirect is held only until the formatting is over — it waits for a
    /// signal instead of sleeping — so this test adds no `$HOME` window for the
    /// unlocked readers that are still out there.
    #[test]
    fn skill_roots_are_read_under_the_home_lock() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let home_guard = crate::test_support::home_env_lock();
        let roots = skill_scope_roots();
        let skill = crate::skills::Skill {
            name: "alpha".to_string(),
            description: "d".to_string(),
            name_zh: None,
            description_zh: None,
            version: None,
            location: format!("{}/alpha/SKILL.md", roots[0].1),
            disable_model_invocation: false,
        };

        // Blocks in `TestHome::new()` until this test releases the lock, then
        // sets `$HOME` aside and stays there until told the formatting is done.
        let redirected_early = std::sync::Arc::new(AtomicBool::new(false));
        let flag = redirected_early.clone();
        let (formatted, wait_for_format) = std::sync::mpsc::channel::<()>();
        let redirect = std::thread::spawn(move || {
            let _redirected = crate::test_support::TestHome::new();
            flag.store(true, Ordering::SeqCst);
            let _ = wait_for_format.recv_timeout(std::time::Duration::from_secs(5));
        });

        // Long enough that an unguarded helper has certainly taken the lock.
        std::thread::sleep(std::time::Duration::from_millis(100));
        let xml = format_skills_section(&[&skill]);
        assert!(
            !redirected_early.load(Ordering::SeqCst),
            "a concurrent TestHome moved `$HOME` while the roots were being \
             formatted, so the two reads straddled it:\n{xml}"
        );
        assert!(
            xml.contains("<location scope=\"app\">alpha/SKILL.md</location>"),
            "format_skills_section resolved a different home than the roots \
             captured above:\n{xml}"
        );
        assert_eq!(xml.matches(roots[0].1.as_str()).count(), 1, "{xml}");

        // Only now may the redirect start; it ends as soon as it is told.
        drop(home_guard);
        let _ = formatted.send(());
        redirect.join().expect("redirect thread");
    }

    #[test]
    fn build_dynamic_tool_guidelines_returns_vec() {
        let guidelines = build_dynamic_tool_guidelines(&["shell", "read", "write", "edit"]);
        assert!(!guidelines.is_empty());
        // Session semantics live in `# Sessions`, not here: in this list they
        // read as shell advice ("prefer write over `cat >`") and get skimmed
        // together with the rest of it.
        assert!(!guidelines.iter().any(|g| g.contains("futureos://session")));
        assert!(!guidelines.iter().any(|g| g.contains("sub-session")));
    }

    #[test]
    fn build_prompt_without_skills_or_tools() {
        let prompt = build_prompt(&PromptOptions::default());
        // Should still contain workspace memory and environment sections
        assert!(prompt.contains("# Workspace Memory"));
        assert!(prompt.contains("# Environment"));
    }

    /// The section is read mid-task, and it used to be two sentences of
    /// 2,000–4,000 characters each — the shape that let the model skim past
    /// "lineage is opt-in" and "the child needs `--cwd`". One thought per
    /// paragraph, and nothing long enough to read as a wall.
    #[test]
    fn sessions_section_paragraphs_stay_readable() {
        let section = build_sessions_section(false);
        let (longest, text) = section
            .split("\n\n")
            .map(|paragraph| (paragraph.chars().count(), paragraph))
            .max_by_key(|(len, _)| *len)
            .unwrap();
        assert!(
            longest <= 900,
            "a paragraph grew back to {longest} characters; split it into one thought per paragraph: {}",
            text.chars().take(80).collect::<String>()
        );
    }
}
