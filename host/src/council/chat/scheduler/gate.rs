//! Optional four-way advice, never an execution grant. The lead already has
//! the authorized context and is the fallback; do not ask it to classify again.
use super::*;
use gateway::history::{clean_label, clean_turn};

pub(in crate::council::chat) fn eligible_text(text: &str) -> bool {
    // Do not classify a prefix that may be missing a restriction or the
    // object of the request. Rich inputs stay with the selected lead only.
    text.chars().count() <= 1024
        && clean_turn(text)
            .split_whitespace()
            .eq(text.split_whitespace())
}

fn state(input: &Value) -> Value {
    // Use only the scoped catalogue. Never send its handles, excerpts,
    // decisions, files, project memory or other messages to System One.
    let candidates: Vec<_> = input["recentWork"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["kind"] == "session")
        .filter_map(|item| {
            let title = clean_label(item["title"].as_str()?);
            (!title.is_empty())
                .then(|| json!({"title":title,"phase":item["phase"],"action":item["action"]}))
        })
        .collect();
    json!({"dispatchAvailable":true, "candidateWork":candidates, "text":clean_turn(input["text"].as_str().unwrap_or_default())})
}

// Capture only the sanitized fields before moving the full input to the lead.
pub(super) fn restriction<'a>(
    who: &'a Account,
    turn: &Turn,
    input: &Value,
) -> impl std::future::Future<Output = bool> + 'a {
    let request = turn
        .decider_revision
        .filter(|_| input["dispatchAvailable"] == true)
        .map(|revision| (revision, state(input)));
    async move {
        match request {
            Some((revision, data)) => blocks_action(who, revision, data).await,
            None => false,
        }
    }
}

async fn blocks_action(who: &Account, revision: i64, data: Value) -> bool {
    let question = decider::Question {
        instruction: include_str!("intent.txt").trim().to_owned(),
        options: [
            "answer or read existing board data in chat",
            "check a current public source, including news and live feeds",
            "route to a worker now, including a decision-first job",
            "hold for missing input, refuse or request confirmation, without any work",
        ]
        .map(str::to_owned)
        .into(),
    };
    matches!(
        decider::timely(decider::deadline(), who, revision, &data, &[question]).await,
        Ok(Some(answer)) if matches!(answer.as_slice(), [Some(0 | 3)])
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_short_complete_requests_and_safe_candidate_labels_go_to_decider() {
        for text in [
            "continue",
            "Review /private/path",
            "Compare GH_TOKEN=private",
            "Write it\n```\nbut wait",
            &"a".repeat(1025),
        ] {
            assert!(!eligible_text(text), "{text}");
        }
        assert!(eligible_text("Compare  the two drafts"));
        let input = json!({"text":"Compare the two drafts", "recent":["private material"],
          "recentWork":{"items":[{"kind":"session","id":"C1","title":"Cover","phase":"ended","action":"continue","unverifiedExcerpt":"private reply","confirmedUserChoices":["private"]},
          {"kind":"session","title":"/private/path"},{"kind":"workspace","title":"private"}]}});
        assert_eq!(
            state(&input),
            json!({"dispatchAvailable":true,"candidateWork":[{"title":"Cover","phase":"ended","action":"continue"}],"text":"Compare the two drafts"})
        );
    }
}
