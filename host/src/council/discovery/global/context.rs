//! Optional evidence from confirmed members. Reuse the ordinary history pass:
//! no second history query, no extra model call and no new stored transcript.
use super::*;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const LIMIT: usize = 2;

#[derive(Clone, PartialEq, Serialize)]
struct Owner {
    project: String,
    epoch: i64,
}

// Only this inner type is ever serialized to the provider.
#[derive(Clone, PartialEq, Serialize)]
struct Sample {
    title: String,
    user_excerpt: String,
}

#[derive(Clone, PartialEq, Serialize)]
struct Member {
    id: String,
    owner: Owner,
    version: String,
    sample: Sample,
}

impl Member {
    fn subject(&self) -> String {
        self.sample
            .user_excerpt
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    }

    // Prefer informative openings, not necessarily the longest transcript.
    // Break ties on evidence, never on read order or recent activity.
    fn rank(&self) -> impl Ord + '_ {
        (
            std::cmp::Reverse(self.subject().chars().count().min(32)),
            self.sample.title.is_empty(),
            &self.sample.user_excerpt,
            &self.sample.title,
            &self.id,
        )
    }
}

#[derive(Default)]
pub(in crate::council::discovery) struct Sampler {
    owners: HashMap<String, Owner>,
    selected: HashMap<String, Vec<Member>>,
}

impl Sampler {
    pub(in crate::council::discovery) fn read(db: &Connection) -> Result<Self> {
        let catalog = Catalog::read(db)?;
        let eligible: HashSet<_> = catalog.ids.into_values().collect();
        let mut q = db.prepare("SELECT m.session_id,m.project_id,coalesce(e.epoch,0)
            FROM council_memberships m LEFT JOIN council_binding_epochs e ON e.session=m.session_id
            WHERE NOT EXISTS (SELECT 1 FROM council_ignored_suggestions i WHERE i.session=m.session_id)")
            .map_err(storage)?;
        let mut rows = q.query([]).map_err(storage)?;
        let mut pool = Self::default();
        while let Some(row) = rows.next().map_err(storage)? {
            let project: String = row.get(1).map_err(storage)?;
            if eligible.contains(&project) {
                pool.owners.insert(
                    row.get(0).map_err(storage)?,
                    Owner {
                        project,
                        epoch: row.get(2).map_err(storage)?,
                    },
                );
            }
        }
        Ok(pool)
    }

    pub(in crate::council::discovery) fn consider(&mut self, id: &str, row: &history::Read) {
        let Some(owner) = self.owners.remove(id) else {
            return;
        };
        if row.assign.is_none() {
            return;
        }
        let (doc, _) = planner::Input::overview(id.to_owned(), row);
        let Some(turn) = openings(&doc).into_iter().next() else {
            return;
        };
        let sample = Sample {
            title: heading(&doc).chars().take(32).collect(),
            user_excerpt: turn.chars().take(80).collect(),
        };
        let best = self.selected.entry(owner.project.clone()).or_default();
        let member = Member {
            id: id.to_owned(),
            owner,
            version: row.version.clone(),
            sample,
        };
        let subject = member.subject();
        if subject.is_empty() {
            return;
        }
        if let Some(i) = best.iter().position(|m| m.subject() == subject) {
            if best[i].rank() <= member.rank() {
                return;
            }
            best.remove(i);
        }
        best.push(member);
        best.sort_by(|a, b| a.rank().cmp(&b.rank()));
        // Keep a bounded second choice for each slot until all projects are known.
        best.truncate(LIMIT * 2);
    }

    pub(in crate::council::discovery) fn finish(mut self, catalog: &mut Catalog) {
        // A repeated request across projects (e.g. a status-report template)
        // provides little evidence of the destination. Prefer distinct work
        // when we have alternatives, but don't discard the only available hints.
        let mut counts = HashMap::new();
        for member in catalog
            .ids
            .values()
            .filter_map(|id| self.selected.get(id))
            .flatten()
        {
            *counts.entry(member.subject()).or_insert(0usize) += 1;
        }
        for (name, id) in &catalog.ids {
            if let Some(mut group) = self.selected.remove(id).filter(|g| !g.is_empty()) {
                if group.len() > LIMIT {
                    group.sort_by_cached_key(|m| counts[&m.subject()]);
                    group.truncate(LIMIT);
                }
                catalog.examples.0.insert(name.clone(), group);
            }
        }
    }
}

// Part of the local reuse fingerprint. Never give the model the map keys,
// real project/session IDs, versions or membership epochs.
#[derive(Clone, Default, PartialEq, Serialize)]
pub(in crate::council::discovery) struct Examples(BTreeMap<String, Vec<Member>>);

impl Examples {
    pub(in crate::council::discovery) fn validate(
        &self,
        db: &Connection,
        catalog: &Catalog,
    ) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut q = db
            .prepare(
                "SELECT m.project_id,coalesce(e.epoch,0) FROM council_memberships m
            LEFT JOIN council_binding_epochs e ON e.session=m.session_id WHERE m.session_id=?1
            AND NOT EXISTS(SELECT 1 FROM council_ignored_suggestions WHERE session=?1)",
            )
            .map_err(storage)?;
        for (name, group) in &self.0 {
            for source in group {
                let live = q
                    .query_row([&source.id], |r| {
                        Ok(Owner {
                            project: r.get(0)?,
                            epoch: r.get(1)?,
                        })
                    })
                    .optional()
                    .map_err(storage)?;
                if live.as_ref() != Some(&source.owner)
                    || catalog.ids.get(name) != Some(&source.owner.project)
                {
                    return Err(CONFLICT.into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn check(&self, db: &Connection) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        self.validate(db, &Catalog::read(db)?)
    }

    // Sessions and names have priority. Reduce the optional sample count for
    // every project together, never drop part of the assignment inventory.
    pub(super) fn append(&self, input: &mut String, existing: &[planner::Target]) {
        if self.0.is_empty() {
            return;
        }
        let base = input.len();
        for limit in (1..=LIMIT).rev() {
            let mut first = true;
            for (i, p) in existing.iter().enumerate() {
                let Some(group) = self.0.get(&p.name) else {
                    continue;
                };
                if first {
                    input.push_str(",\"project_context\":{");
                    first = false;
                } else {
                    input.push(',');
                }
                let history = group
                    .iter()
                    .take(limit)
                    .map(|m| &m.sample)
                    .collect::<Vec<_>>();
                input.push_str(&format!("\"-{}\":{}", i + 1, json!({"history":history})));
                if input.len() + 2 > MAX_INPUT {
                    break;
                }
            }
            if !first && input.len() + 2 <= MAX_INPUT {
                input.push('}');
                return;
            }
            input.truncate(base);
        }
    }
}
