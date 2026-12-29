use super::*;
use futures::{stream, StreamExt, TryStreamExt};

pub(in crate::council) async fn probe(
    ids: &[String],
    selection: Option<&Selection<'_>>,
) -> Result<Vec<Value>> {
    let Some(selection) = selection else {
        return gateway::sessions_for(ids).await;
    };
    // Keep the same tracked order across catalogue pages. Each page can
    // hold at least one batch of tracked rows; unrelated recent sessions
    // and active runs have separate budgets. Never substitute those rows.
    let mut pending: HashSet<_> = ids.iter().map(String::as_str).collect();
    let mut rows = Vec::with_capacity(ids.len());
    for page in 0..ids.len().div_ceil(MAX_MEMBERS) {
        let page = gateway::sessions_page(ids, page).await?;
        rows.extend(
            page.into_iter()
                .filter(|row| row["id"].as_str().is_some_and(|id| pending.remove(id))),
        );
        if pending.is_empty() {
            break;
        }
    }
    // File-only stamps are for generation-bound filing, never continuation.
    // Recheck their tails and permissions without publishing these versions
    // in the live session list or serializing a whole topic's history reads.
    if selection.generation.is_some() {
        let filing: HashSet<_> = selection
            .members()
            .filter_map(|(id, stamp)| stamp.starts_with("file_").then_some(id))
            .collect();
        let checks: Vec<_> = rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let id = row["id"].as_str()?;
                (row["submitStamp"].is_null() && filing.contains(id))
                    .then(|| (index, id.to_owned()))
            })
            .collect();
        let mut reads = stream::iter(checks)
            .map(|(index, id)| async move {
                gateway::history::verify(&id)
                    .await
                    .map(|verified| (index, verified))
            })
            .buffer_unordered(4);
        while let Some((index, verified)) = reads.try_next().await? {
            if let Some((_, Some(stamp), _, _)) = verified {
                rows[index]["submitStamp"] = stamp.into();
            }
        }
    }
    Ok(rows)
}
