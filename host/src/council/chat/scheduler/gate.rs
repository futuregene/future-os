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

pub(super) async fn suggest(who: &Account, turn: &Turn, input: &mut Value) {
    let Some(revision) = turn.decider_revision else {
        return;
    };
    if input["dispatchAvailable"] != true {
        return;
    }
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
    let Ok(Some(answer)) = decider::timely(
        decider::deadline(),
        who,
        revision,
        &state(input),
        &[question],
    )
    .await
    else {
        return;
    };
    let hint = match answer.as_slice() {
        [Some(0)] => "reply",
        [Some(1)] => "lookup",
        [Some(2)] => "work",
        [Some(3)] => "hold",
        _ => return,
    };
    input["routeHint"] = hint.into();
    // Board reads cannot fetch live sources. Keep the existing handoff
    // available for the lead to verify the request, never start one here.
    if matches!(hint, "reply" | "hold") {
        input["dispatchAvailable"] = false.into();
    }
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
