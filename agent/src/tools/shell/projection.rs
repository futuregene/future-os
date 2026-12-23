use super::*;

pub(super) fn text(result: &ShellResult) -> String {
    let mut text = future_rpc::shell_result::model_summary(result);
    // Inline Python checks often omit the assertion expression. A blind
    // environment probe or an identical rerun won't recover the missing values.
    // This is advice only; stdout never changes the recorded verdict.
    if result.status == ShellStatus::Exited
        && result.is_error
        && result.exit_code == Some(1)
        && result.attempts.last().is_some_and(|attempt| {
            let tail = attempt.output.trim_end();
            tail.ends_with("\nAssertionError")
                && tail.lines().rev().nth(1).is_some_and(|frame| {
                    let frame = frame.trim_start();
                    frame.starts_with("File \"<stdin>\", line ")
                        || frame.starts_with("File \"<string>\", line ")
                })
        })
    {
        text.push_str("[Inline assertion failed. Check the expected value against the spec. If a rerun is needed, include the input, expected and actual values for all failures; do not weaken the checks.]\n");
    }
    text
}
