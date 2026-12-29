//! Council proof is an exact, run-scoped byte sequence, not a filename, a
//! display excerpt, a successful process exit or an assertion of verification.
mod document;
pub(in crate::council) use document::document_text;
mod integrity;
mod raster;
mod source;
pub(super) use integrity::observe_inline;
pub(super) use source::html_report;
#[cfg(test)]
mod tests;

use super::{field, require_enabled, storage, Result, CONFLICT, INVALID, STORAGE};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use source::Sources;

const MAX_BYTES: usize = 64 * 1024;
const MAX_REPORT: usize = 256 * 1024;
const MAX_ANSWER: usize = MAX_REPORT + MAX_BYTES;

pub(super) fn init(db: &Connection) -> Result<()> {
    // bind() runs before ledger::apply. The deferred FK makes an orphaned
    // binding impossible even if a caller accidentally skips that second step.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_artifact_bindings(
            work TEXT NOT NULL, build TEXT NOT NULL, revision INTEGER NOT NULL,
            artifact TEXT NOT NULL, digest TEXT NOT NULL,
            PRIMARY KEY(work,build), UNIQUE(work,digest),
            FOREIGN KEY(work,revision) REFERENCES council_outcomes(work_id,revision)
                ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED);
         CREATE TABLE IF NOT EXISTS council_inline_checks(
            work TEXT NOT NULL, build TEXT NOT NULL, measured TEXT NOT NULL,
            PRIMARY KEY(work,build), FOREIGN KEY(work,build)
                REFERENCES council_artifact_bindings(work,build) ON DELETE CASCADE);",
    )
    .map_err(storage)
}

struct Work {
    id: String,
    session: String,
    run: String,
    request: String,
    build: Option<String>,
    binding: Option<(String, String)>,
    current: bool,
    failed: bool,
    can_write: bool,
}

// Reuse the authoritative join for handoff, receipt, active project and exact
// membership (including unassigned sessions), never a client-selected scope.
// A continuation reserves its parent's place even before its receipt arrives.
// Only work edges supersede: a result excerpt, feedback or independent work
// in the same session is not a successor. Failed attempts need a new run.
fn work(db: &Connection, req: &Value) -> Result<Option<Work>> {
    let id = field(req, "id")?;
    let revision = req["revision"].as_i64().filter(|n| *n > 0).ok_or(INVALID)?;
    db.prepare_cached(
        "SELECT b.session,b.run,b.request,e.build_id,a.artifact,a.digest,
           b.status IN ('accepted','delivered','verified','rework','failed')
           AND NOT EXISTS(SELECT 1 FROM council_receipts d WHERE d.run_id=b.run
               AND d.status='accepted' AND d.request_id<>b.request)
           AND NOT EXISTS(SELECT 1 FROM council_outcomes WHERE work_id=e.id AND outcome='failed')
           AND NOT EXISTS(SELECT 1 FROM council_entries child WHERE child.source_id=e.id AND child.kind='work')
           AND NOT EXISTS(SELECT 1 FROM council_entries sibling JOIN council_receipts r ON r.request_id=sibling.request_id
               WHERE sibling.source_id=e.source_id AND sibling.kind='work' AND sibling.id<>e.id AND r.status<>'rejected'),
           b.status='failed',
           EXISTS(SELECT 1 FROM council_turn_limits WHERE request=b.request AND read_only=0)
         FROM council_bound_runs b JOIN council_entries e ON b.work=e.id
         LEFT JOIN council_artifact_bindings a ON a.work=e.id AND a.build=e.build_id
         WHERE b.work=? AND b.revision=?",
    )
    .map_err(storage)?
    .query_row(params![id, revision], |r| {
        Ok(Work {
            id: id.into(),
            session: r.get(0)?,
            run: r.get(1)?,
            request: r.get(2)?,
            build: r.get(3)?,
            binding: r.get::<_, Option<String>>(4)?.zip(r.get(5)?),
            current: r.get(6)?,
            failed: r.get(7)?,
            can_write: r.get(8)?,
        })
    })
    .optional()
    .map_err(storage)
}

fn hash_fields(fields: &[&str]) -> String {
    let mut hash = Sha256::new();
    for field in fields {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

struct Artifact {
    kind: &'static str,
    id: String,
    title: String,
    digest: String,
    mime: &'static str,
    content: String,
}

impl Artifact {
    fn new(
        work: &Work,
        kind: &'static str,
        source: &str,
        title: String,
        content: String,
    ) -> Option<Self> {
        // Do not truncate or sanitize a different version into the same proof.
        // No rich text, HTML, SVG, embedded controls, or directional overrides.
        let unsafe_char = |c: char| matches!(c,'<'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}');
        if source.is_empty()
            || title.trim().is_empty()
            || title.chars().any(|c| unsafe_char(c) || c.is_control())
            || content.trim().is_empty()
            || content.len() > MAX_BYTES
            || content
                .chars()
                .any(|c| unsafe_char(c) || (c.is_control() && !matches!(c, '\t' | '\n' | '\r')))
        {
            return None;
        }
        let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
        Some(Self::from_parts(
            work,
            kind,
            source,
            title,
            content,
            digest,
            "text/plain",
        ))
    }

    // A fenced report page is shown as-is inside a sandboxed frame. Unlike
    // plain text it is markup, so '<' is allowed; the size bound is explicit.
    fn html(
        work: &Work,
        kind: &'static str,
        source: &str,
        title: String,
        content: String,
    ) -> Option<Self> {
        if source.is_empty()
            || title.trim().is_empty()
            || title.chars().any(|c| c.is_control())
            || content.trim().is_empty()
            || content.len() > MAX_REPORT
            || content
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        {
            return None;
        }
        let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
        Some(Self::from_parts(
            work,
            kind,
            source,
            title,
            content,
            digest,
            "text/html",
        ))
    }

    fn from_parts(
        work: &Work,
        kind: &'static str,
        source: &str,
        title: String,
        content: String,
        digest: String,
        mime: &'static str,
    ) -> Self {
        // IDs change when the store folds a new write into the same row. They
        // cannot select another work or be interpreted as an internal row ID.
        let id = hash_fields(&[
            "proof-v1",
            &work.id,
            &work.session,
            &work.run,
            kind,
            source,
            &title,
            &digest,
        ]);
        Self {
            kind,
            id,
            title,
            digest,
            mime,
            content,
        }
    }
}

fn is_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn token<'a>(req: &'a Value, name: &str) -> Result<&'a str> {
    let s = field(req, name)?;
    if !is_digest(s) {
        return Err(INVALID.into());
    }
    Ok(s)
}

pub(super) fn project(db: &Connection, view: &mut Value) -> Result<()> {
    require_enabled(db)?;
    let mut sources = None;
    for row in view["entries"].as_array_mut().ok_or(STORAGE)? {
        if row["kind"] != "work" || !row["runId"].is_string() {
            continue;
        }
        // Do not carry labels or a terminal observation across projections.
        if let Some(fields) = row.as_object_mut() {
            fields.remove("files");
            fields.remove("runStatus");
        }
        let Some(work) = work(db, row)? else {
            continue;
        };
        if row["sessionId"] != work.session || row["runId"] != work.run {
            continue;
        }
        // Preserve the original binding even if its source is now unavailable.
        // Never silently offer manual verification for a missing proof.
        if let Some((id, digest)) = &work.binding {
            row["artifactId"] = json!(id);
            row["artifactDigest"] = json!(digest);
        }
        let Some(output) = sources
            .get_or_insert_with(Sources::open)
            .projection(&work, row)
        else {
            continue;
        };
        let items: Vec<_> = output
            .candidates(&work)
            .into_iter()
            .map(|a| json!({"id":a.id,"title":a.title,"mime":a.mime}))
            .collect();
        if !items.is_empty() {
            row["artifacts"] = Value::Array(items);
        }
    }
    Ok(())
}

fn current(output: source::Output<'_>, work: &Work, id: &str) -> Result<Artifact> {
    output
        .candidates(work)
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| CONFLICT.into())
}

pub(super) fn preview(db: &Connection, req: &Value) -> Result<Value> {
    require_enabled(db)?;
    if req["op"] != "preview"
        || req.as_object().ok_or(INVALID)?.keys().any(|k| {
            !matches!(
                k.as_str(),
                "op" | "id" | "scopeId" | "revision" | "artifactId"
            )
        })
    {
        return Err(INVALID.into());
    }
    let id = token(req, "artifactId")?;
    let work = work(db, req)?.ok_or(CONFLICT)?;
    let sources = Sources::open();
    let a = current(sources.output(&work).ok_or(CONFLICT)?, &work, id)?;
    Ok(
        json!({"id":a.id,"title":a.title,"workId":work.id,"revision":req["revision"],
        "runId":work.run,"digest":a.digest,"mime":a.mime,"content":a.content}),
    )
}

pub(super) fn bind(tx: &Transaction<'_>, req: &Value) -> Result<()> {
    require_enabled(tx)?;
    if req["op"] != "resolveWork"
        || req.as_object().ok_or(INVALID)?.keys().any(|key| {
            !matches!(
                key.as_str(),
                "op" | "scopeId"
                    | "requestId"
                    | "nowMs"
                    | "id"
                    | "revision"
                    | "outcome"
                    | "buildId"
                    | "evidence"
                    | "artifactId"
                    | "artifactDigest"
            )
        })
    {
        return Err(INVALID.into());
    }
    let build = field(req, "buildId")?;
    let outcome = field(req, "outcome")?;
    let work = work(tx, req)?.ok_or(CONFLICT)?;
    let supplied = req.get("artifactId").is_some() || req.get("artifactDigest").is_some();
    if matches!(outcome, "rework" | "failed") && !supplied {
        // A missing or corrupt source must not prevent reporting a failure.
        // A known question must remain answerable and is not a trial result.
        if Sources::open().is_question(&work) {
            return Err(CONFLICT.into());
        }
        return Ok(());
    }
    if !matches!(outcome, "delivered" | "verified") {
        return Err(INVALID.into());
    }
    let same_build = work.build.as_deref() == Some(build);
    if outcome == "verified" && !same_build {
        return Err(CONFLICT.into());
    }
    let binding = work.binding.as_ref().filter(|_| same_build);
    if !same_build
        && tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM council_artifact_bindings WHERE work=? AND build=?)",
                params![work.id, build],
                |r| r.get::<_, bool>(0),
            )
            .map_err(storage)?
    {
        return Err(CONFLICT.into());
    }
    // The receipt alone proves admission, not a successful final response.
    // Use one read snapshot for this check and the optional byte binding.
    let sources = Sources::open();
    let output = sources.output(&work).ok_or(CONFLICT)?;
    if !supplied {
        return if binding.is_some() {
            Err(CONFLICT.into())
        } else {
            Ok(())
        };
    }
    let id = token(req, "artifactId")?;
    let digest = token(req, "artifactDigest")?;
    let artifact = current(output, &work, id)?;
    if artifact.digest != digest {
        return Err(CONFLICT.into());
    }
    if let Some((prior, hash)) = binding {
        return if prior == id && hash == digest {
            Ok(())
        } else {
            Err(CONFLICT.into())
        };
    }
    // First delivery fixes the mode for this build. A manual delivery cannot
    // acquire a different proof at verification, or vice versa. The unique
    // digest also prevents rebadging the same output under a different build.
    if outcome != "delivered"
        || tx
            .execute(
                "INSERT INTO council_artifact_bindings(work,build,revision,artifact,digest)
         SELECT ?1,?2,?3+1,?4,?5 WHERE NOT EXISTS(SELECT 1 FROM council_outcomes
         WHERE work_id=?1 AND build_id=?2 AND outcome='delivered') ON CONFLICT DO NOTHING",
                params![work.id, build, req["revision"].as_i64(), id, digest],
            )
            .map_err(storage)?
            != 1
    {
        return Err(CONFLICT.into());
    }
    integrity::measure(tx, &work, build, &artifact)
}
