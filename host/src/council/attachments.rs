//! Only the local submit boundary accepts paths. Preserve the original wire
//! request for deduplication; durable paths belong only to the Agent prompt.
use super::{Account, Result, INVALID, STORAGE};
use crate::{agent_commands::AttachmentInput, files};
use future_agent::{rpc::council::valid_submit_attachments, types::Attachment};
use serde_json::Value;
use std::{fs, path::Path};

#[derive(Default)]
pub(super) struct Batch {
    pub inputs: Vec<AttachmentInput>,
    pub staged: Option<tempfile::TempDir>,
}

pub(super) async fn prepare(who: &Account, req: &Value) -> Result<Batch> {
    let Some(rows) = req.get("attachments") else {
        return Ok(Batch::default());
    };
    let rows = rows.as_array().ok_or(INVALID)?.clone();
    let who = who.clone();
    crate::runtime::run_blocking(move || {
        who.check()?;
        stage(&rows, &who.path.with_extension("attachments"))
    })
    .await
    .map_err(|_| STORAGE)?
}

fn stage(rows: &[Value], root: &Path) -> Result<Batch> {
    let mut attachments = Vec::new();
    for row in rows {
        if row.as_object().is_none_or(|obj| {
            obj.keys()
                .any(|k| !matches!(k.as_str(), "path" | "name" | "kind" | "temporary"))
        }) || row.get("temporary").is_some_and(|v| !v.is_boolean())
        {
            return Err(INVALID.into());
        }
        let item: Attachment = serde_json::from_value(row.clone()).map_err(|_| INVALID)?;
        files::ensure_path_allowed(Path::new(&item.path)).map_err(|_| INVALID)?;
        attachments.push(item);
    }
    if !valid_submit_attachments(&attachments) {
        return Err(INVALID.into());
    }
    let mut batch = Batch::default();
    for (index, (row, mut item)) in rows.iter().zip(attachments).enumerate() {
        if row["temporary"] == true {
            // Council sessions may have no GUI thread, so a synthetic thread
            // image root would be reclaimed as an orphan by store cleanup.
            let source = Path::new(&item.path);
            let base = std::env::temp_dir().join("futureos-attachments");
            if source.is_symlink()
                || base.is_symlink()
                || source.canonicalize().map_err(|_| INVALID)?.parent()
                    != Some(base.canonicalize().map_err(|_| INVALID)?.as_path())
            {
                return Err(INVALID.into());
            }
            let limit = if item.kind == "image" { 25 } else { 10 } * 1024 * 1024;
            if source.metadata().map_err(|_| INVALID)?.len() > limit {
                return Err(INVALID.into());
            }
            if batch.staged.is_none() {
                if root.is_symlink() {
                    return Err(STORAGE.into());
                }
                fs::create_dir_all(root).map_err(|_| STORAGE)?;
                batch.staged = Some(tempfile::tempdir_in(root).map_err(|_| STORAGE)?);
            }
            let dir = batch
                .staged
                .as_ref()
                .ok_or(STORAGE)?
                .path()
                .join(index.to_string());
            fs::create_dir(&dir).map_err(|_| STORAGE)?;
            let target = dir.join(source.file_name().ok_or(INVALID)?);
            fs::copy(source, &target).map_err(|_| STORAGE)?;
            item.path = target.to_str().ok_or(STORAGE)?.to_owned();
        }
        if item.kind == "image" {
            files::validate_image_attachment(item.path.clone()).map_err(|_| INVALID)?;
        }
        batch.inputs.push(AttachmentInput {
            path: item.path,
            name: item.name,
            kind: item.kind,
            thumbnail: None,
        });
    }
    Ok(batch)
}
