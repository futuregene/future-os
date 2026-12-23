//! Which conversation a app modification continues.
//!
//! An app has one workspace conversation, bound to it by `threads.app_id`.
//! Every app shares the same workspace, so the app id — not the workspace
//! alone — picks the conversation. When its history grows past
//! [`MAX_CONTEXT_ENTRIES`] display rows, the caller opens a fresh conversation
//! in the same workspace instead of extending a context that is already long.

use serde::Serialize;

use crate::store;

/// Display rows a app conversation may hold before a modification starts a
/// fresh conversation in the same workspace.
///
/// Display rows are what the agent's history page counts: a row is a rendered
/// item (a user message, an answer, a tool call), not a raw token. Four hundred
/// rows is a conversation with dozens of turns — long enough that starting over
/// costs less than carrying it forward.
pub const MAX_CONTEXT_ENTRIES: u64 = 400;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppThreadContext {
    pub thread_id: String,
    /// Display rows in the agent session, when one exists and the agent answers.
    pub entries: Option<u64>,
    pub too_long: bool,
}

/// How full a conversation's context is. A thread with no agent session yet is
/// empty (`entries: None`, not too long). An unreachable agent is treated the
/// same way: a app modification should not be blocked by a probe.
pub async fn thread_context(thread_id: &str) -> Result<AppThreadContext, String> {
    let thread = store::get_thread(thread_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Conversation could not be loaded.".to_string())?;
    let mut entries = None;
    if let Some(session_id) = thread.agent_session_id.clone() {
        if let Ok(page) = crate::agent_bridge::get_session_entries_at_offset(session_id, 0, 1).await
        {
            entries = Some(page.total.unwrap_or(0).max(0) as u64);
        }
    }
    let too_long = entries.is_some_and(|count| count > MAX_CONTEXT_ENTRIES);
    Ok(AppThreadContext {
        thread_id: thread.id,
        entries,
        too_long,
    })
}
