use super::*;

// A substring in a path, identifier or another workspace name is not a
// selection. CJK names may be embedded in a sentence without spaces.
fn mentions(text: &str, name: &str) -> bool {
    fn part(c: char) -> bool {
        matches!(c, '_' | '-' | '/' | '\\')
            || (c.is_alphanumeric() && !('\u{3400}'..='\u{9fff}').contains(&c))
    }
    !name.trim().is_empty()
        && text.match_indices(name).any(|(start, _)| {
            !text[..start].ends_with(part) && !text[start + name.len()..].starts_with(part)
        })
}

/// A model may pick a host ordinal, but not authorize access to a directory.
/// Check the user's own words, not quoted data, a project label or our title.
pub(super) fn validate(cwd: &str, text: &str) -> Result<()> {
    let path = Path::new(cwd);
    if !path.is_absolute()
        || !path.is_dir()
        || cwd.chars().any(char::is_control)
        || future_app_workspaces::strip_verbatim_prefix(path.canonicalize().map_err(|_| SCOPE)?)
            .to_str()
            != Some(cwd)
    {
        return Err(SCOPE.into());
    }
    let lower = text.to_lowercase();
    let mut named = crate::store::list_workspaces()
        .map_err(|_| STORAGE)?
        .into_iter()
        .filter(|w| w.kind == "user" && w.deleted_at.is_none() && w.archived_at.is_none())
        .filter(|w| {
            mentions(text, &w.path)
                || (w.name.chars().count() > 1
                    && w.name.contains(char::is_alphanumeric)
                    && mentions(&lower, &w.name.to_lowercase()))
        });
    if named.next().is_none_or(|w| w.path != cwd) || named.next().is_some() {
        return Err(UNCLEAR.into());
    }
    Ok(())
}
