use super::*;

#[test]
fn only_an_explicit_routing_question_can_mark_a_clarification() {
    assert!(matches!(
        answer("Which edition?"),
        Ok(Decision::Answer(_, false))
    ));
    assert!(matches!(
        answer(r#"{"clarify":"Which edition?"}"#),
        Ok(Decision::Answer(_, true))
    ));
    for invalid in [
        r#"{"start":{"project":0}}"#,
        r#"{"clarify":"Which?","dispatch":"go"}"#,
        "<think>internal</think>",
        "```json\n{}\n```",
    ] {
        assert!(answer(invalid).is_err());
    }
}
