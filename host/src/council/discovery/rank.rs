//! Ordinal confidence, not a probability. Prepare the text evidence before
//! taking the write lock; count only members still eligible at publication.
use super::{cluster, global, matching, planner, HashMap};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Confidence {
    Repetition,
    Related,
    Corroborated,
    Clear,
}

struct Signal {
    opening: String,
    direct: bool,
    backed: bool,
}

fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Default)]
pub(super) struct Evidence(HashMap<String, Signal>);

impl Evidence {
    pub fn new(docs: &[planner::Input], groups: &[cluster::Group], model: bool) -> Self {
        let mut inputs: HashMap<_, _> = docs.iter().map(|d| (d.id.as_str(), d)).collect();
        let mut signals = HashMap::new();
        for group in groups {
            let key = cluster::product_key(&group.name);
            let name = normalize(&group.name);
            for id in &group.ids {
                let Some(doc) = inputs.remove(id.as_str()) else {
                    continue;
                };
                // Use only the excerpts actually available to the planner.
                let row = if model {
                    global::document(doc)
                } else {
                    matching::offline(doc)
                };
                let opening = normalize(&row.user);
                if opening.is_empty() {
                    continue;
                }
                let workspace = cluster::product_key(&row.cwd) == key;
                let titled = cluster::product_key(&row.title) == key;
                // A title that just echoes the opening isn't independent
                // evidence. A model vote must also have user support.
                let context = opening != name && (workspace || row.cwd.is_empty());
                let marker =
                    row.user.contains("项目") || row.user.to_ascii_lowercase().contains("project");
                let subject = if marker || (context && (model || titled)) {
                    cluster::user_subject(&row, &group.name)
                } else {
                    None
                };
                let direct = matches!(subject, Some(cluster::Subject::Declared))
                    || (model && context && subject.is_some());
                let backed = workspace || (titled && context && subject.is_some());
                signals.insert(
                    id.clone(),
                    Signal {
                        opening,
                        direct,
                        backed,
                    },
                );
            }
        }
        Self(signals)
    }

    pub fn confidence(
        &self,
        group: &cluster::Group,
        registered: &HashMap<String, String>,
    ) -> Confidence {
        let key = cluster::product_key(&group.name);
        let mut direct = 0;
        let mut backed = 0;
        let mut first = None;
        let mut varied = false;
        for id in &group.ids {
            if registered
                .get(id)
                .is_some_and(|w| cluster::product_key(w) == key)
            {
                direct += 1;
                continue;
            }
            if let Some(signal) = self.0.get(id) {
                varied |= *first.get_or_insert(&signal.opening) != &signal.opening;
                if signal.direct {
                    direct += 1;
                } else if signal.backed {
                    backed += 1;
                }
            }
        }
        let n = group.ids.len();
        if n > 0 && direct == n {
            Confidence::Clear
        } else if direct + backed > n / 2 {
            Confidence::Corroborated
        } else if varied {
            Confidence::Related
        } else {
            Confidence::Repetition
        }
    }
}
