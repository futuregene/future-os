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

#[test]
fn markdown_answers_with_code_fences_are_delivered() {
    for valid in [
        "现在时间是 **21:43**。",
        "```markdown\n# 标题\n\n**加粗**\n\n- 列表\n```",
        "样例：\n\n```md\n| 列 | 值 |\n| --- | --- |\n| a | 1 |\n```\n\n以上为 Markdown 示例。",
        "```\n# 不带语言标记的 Markdown 样例\n```",
    ] {
        match answer(valid) {
            Ok(Decision::Answer(text, false)) => assert_eq!(text, valid.trim()),
            _ => panic!("rejected markdown answer: {valid}"),
        }
    }
}
