//! agy limits a single assembled user message to ~192,000 bytes. A private
//! PreInvocation hook can commit user steps without generating a model answer.
//! All transcript bytes remain user input; never promote them to instructions.
use anyhow::{ensure, Result};
use serde_json::json;
use std::path::{Path, PathBuf};

pub(super) const STEP_BYTES: usize = 156_000;
// Before a real model usage measurement agy can evict early staged steps
// (observed around 750KB in ACP, 1.5MB in print mode). Fail rather than
// claiming to have restored a much larger history. Live turns are incremental.
const ACP_BUDGET: usize = 560_000;
const TEXT_BUDGET: usize = 1_120_000;

pub(super) fn parts(input: &str, acp: bool, media: usize) -> Result<Vec<&str>> {
    let max = if acp { ACP_BUDGET } else { TEXT_BUDGET };
    let reserve = media.saturating_mul(1024);
    ensure!(input.len().saturating_add(reserve)<=max,"agy cannot safely restore this much context in one request ({} UTF-8 bytes; safe limit {max}). Compact the conversation or split the input; nothing was sent",input.len());
    let mut rest = input;
    let mut items = vec![];
    while rest.len() > STEP_BYTES {
        let boundary = rest.floor_char_boundary(STEP_BYTES);
        // Prefer complete rows or words to splitting an identifier.
        let boundary = rest[..boundary]
            .rfind([' ', '\n', ','])
            .filter(|&at| at > STEP_BYTES - 4096)
            .map_or(boundary, |at| at + 1);
        let (part, tail) = rest.split_at(boundary);
        items.push(part);
        rest = tail;
    }
    items.push(rest);
    Ok(items)
}

/// The command is constant. Neither paths nor user data are interpolated into
/// shell source. The hook can only consume a private one-turn control file.
#[cfg(unix)]
const HOOK: &str = r#"if test -f "$FUTURE_AGY_STAGE"; then /bin/mv "$FUTURE_AGY_STAGE" "$FUTURE_AGY_STAGE.ok" && printf '%s' '{"terminationBehavior":"terminate"}'; else printf '{}'; fi"#;
#[cfg(windows)]
const HOOK: &str = r#"powershell.exe -NoProfile -NonInteractive -Command "if (Test-Path -LiteralPath $env:FUTURE_AGY_STAGE) { Move-Item -LiteralPath $env:FUTURE_AGY_STAGE -Destination ($env:FUTURE_AGY_STAGE+'.ok') -ErrorAction Stop; @{terminationBehavior='terminate'} | ConvertTo-Json -Compress } else { '{}' }""#;

pub(super) fn install(dir: &Path) -> Result<()> {
    let config = json!({"hooks":{"PreInvocation":[{"type":"command","command":HOOK}]}});
    std::fs::write(dir.join(".agents/hooks.json"), serde_json::to_vec(&config)?)?;
    Ok(())
}
pub(super) fn path(dir: &Path) -> PathBuf {
    dir.join("stage")
}
pub(super) fn arm(dir: &Path) -> Result<()> {
    let file = path(dir);
    ensure!(
        !file.with_extension("ok").exists(),
        "stale agy staging receipt"
    );
    std::fs::File::create_new(file)?;
    Ok(())
}
pub(super) fn confirm(dir: &Path) -> Result<()> {
    std::fs::remove_file(path(dir).with_extension("ok"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragments_preserve_exact_utf8_and_reject_oversize_replay() {
        let msg = format!("AB{}Z", "汉".repeat(160_000));
        let slices = parts(&msg, true, 1).unwrap();
        assert!(slices.iter().all(|s| s.len() <= STEP_BYTES));
        assert_eq!(slices.concat(), msg);
        assert!(parts(&msg.repeat(2), true, 0).is_err());
        assert!(parts(&msg.repeat(2), false, 0).is_ok());
        assert!(parts(&msg.repeat(3), false, 0).is_err());
    }
}
