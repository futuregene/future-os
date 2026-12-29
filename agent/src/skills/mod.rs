//! Skills discovery — 1:1 compatible with Go internal/skills/

pub mod manager;
pub(crate) mod registry;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub name_zh: Option<String>,
    pub description_zh: Option<String>,
    pub version: Option<String>,
    pub location: String,
    #[serde(rename = "disableModelInvocation", default)]
    pub disable_model_invocation: bool,
}

/// Predefined skill directories (matching Go internal/skills/skills.go).
/// Both are global, user-level locations — project/cwd-relative skill
/// directories are intentionally not supported (see `global_skill_dirs`).
pub const APP_SKILLS_DIR: &str = "~/.future/agent/skills/";
pub const AGENTS_SKILLS_DIR: &str = "~/.agents/skills/";

/// DiscoverSkills finds all skills in the given directories.
/// Earlier directories take priority; duplicates (by name) are skipped.
pub fn discover_skills(dirs: &[String]) -> Result<Vec<Skill>> {
    discover_skills_in(&resolve_skill_dirs(dirs))
}

/// The configured spellings resolved against the *current* environment: `~`
/// goes through `$HOME`/`FUTURE_HOME`, so the same strings name different
/// directories in a process whose home can be redirected (a second instance, a
/// test fixture). Everything below uses these resolved roots as the identity of
/// a discovery, which is also what makes the cache correct.
fn resolve_skill_dirs(dirs: &[String]) -> Vec<PathBuf> {
    dirs.iter().map(|dir| expand_tilde(dir)).collect()
}

fn discover_skills_in(roots: &[PathBuf]) -> Result<Vec<Skill>> {
    let mut skills = vec![];
    let mut seen = std::collections::HashSet::new();
    for path in roots {
        if !path.exists() {
            continue;
        }
        for entry in WalkDir::new(path)
            .max_depth(2)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            let entry_path = entry.path();
            if entry_path.is_dir() {
                let skill_md = entry_path.join("SKILL.md");
                if skill_md.exists() {
                    let skill = match parse_skill(&skill_md) {
                        Ok(skill) => skill,
                        Err(error) => {
                            tracing::warn!(path = %skill_md.display(), %error, "Skipping unreadable skill");
                            continue;
                        }
                    };
                    // Older installs still contain the former built-in. Leave shared user skills alone.
                    if skill.name == "future-goal" && path == &expand_tilde(APP_SKILLS_DIR) {
                        continue;
                    }
                    if seen.insert(skill.name.clone()) {
                        skills.push(skill);
                    }
                }
            }
        }
    }
    Ok(skills)
}

/// The global (user-level) skill directories. Project/cwd-relative skill
/// dirs are intentionally NOT scanned: every caller must see the same skill
/// set regardless of the session's working directory, which also keeps the
/// `discover_skills_cached` cache key stable across call sites.
pub fn global_skill_dirs() -> Vec<String> {
    vec![APP_SKILLS_DIR.to_string(), AGENTS_SKILLS_DIR.to_string()]
}

/// Expand a leading `~` to the user's home directory.
///
/// Resolved through [`crate::utils::home_dir`] (`HOME`, then `USERPROFILE`)
/// rather than the `shellexpand` crate's `tilde()`, which uses `dirs::home_dir()`: on
/// Windows that reads the token profile and ignores a redirected `HOME`, so
/// skills were discovered in a different home than sessions/config use — and
/// than the CLI installs them into.
///
/// `~/.future/...` (the app skill directory) resolves against the FutureOS home
/// instead, so an instance running with `FUTURE_HOME`
/// discovers the skills that live in its own root. The shared `~/.agents/skills`
/// scope deliberately stays on the real user home.
pub(crate) fn expand_tilde(dir: &str) -> PathBuf {
    let Some(rest) = dir.strip_prefix('~') else {
        return PathBuf::from(dir);
    };
    let rest = rest.trim_start_matches(['/', '\\']);
    let rest_path = Path::new(rest);
    if rest_path == Path::new(".future") {
        return crate::utils::future_home();
    }
    if let Ok(inside_future) = rest_path.strip_prefix(".future") {
        return crate::utils::future_home().join(inside_future);
    }
    let home = crate::utils::home_dir();
    if rest.is_empty() {
        home
    } else {
        home.join(rest)
    }
}

// ─── Cached skills discovery ──────────────────────────────────────────────

/// How long the cached skills list stays fresh before a refresh is triggered.
const SKILLS_CACHE_TTL_SECS: u64 = 60;

/// A cached discovery, together with the resolved roots it was built from.
/// The roots are part of the identity: `~` resolves through `$HOME` /
/// `FUTURE_HOME`, so an entry built under one home must never answer a read
/// made under another.
struct SkillsCacheEntry {
    refreshed_at: std::time::Instant,
    roots: Vec<PathBuf>,
    skills: Vec<Skill>,
}

/// Global cached skills list, refreshed lazily on access.
static SKILLS_CACHE: std::sync::RwLock<Option<SkillsCacheEntry>> = std::sync::RwLock::new(None);

/// Serialises cache refreshes so only one thread does the I/O work.
static REFRESH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn hold_refresh_lock_for_test() -> std::sync::MutexGuard<'static, ()> {
    REFRESH_LOCK.lock().unwrap()
}

/// The cached skills for `roots`, if the entry was built from those same roots
/// and is still within its TTL.
fn fresh_cached_skills(roots: &[PathBuf]) -> Option<Vec<Skill>> {
    let cache = SKILLS_CACHE.read().unwrap();
    match cache.as_ref() {
        Some(entry)
            if entry.roots == roots
                && entry.refreshed_at.elapsed().as_secs() < SKILLS_CACHE_TTL_SECS =>
        {
            Some(entry.skills.clone())
        }
        _ => None,
    }
}

/// Returns a cached skills list, refreshing when older than
/// SKILLS_CACHE_TTL_SECS. Fast path is lock-free for concurrent readers;
/// slow path serialises file I/O with a dedicated refresh mutex so multiple
/// concurrent prompts never block each other on the write lock.
///
/// The cache keys on the *resolved* directories: call sites pass
/// `global_skill_dirs()`, whose `~` prefix resolves through `$HOME` and
/// `FUTURE_HOME`. Two different homes therefore have two different keys, and a
/// process whose home moved (a second instance, a redirected test home) never
/// serves skills discovered under the previous one.
pub fn discover_skills_cached(dirs: &[String]) -> Vec<Skill> {
    let roots = resolve_skill_dirs(dirs);
    // Fast path: read lock, check TTL — multiple readers OK.
    if let Some(skills) = fresh_cached_skills(&roots) {
        return skills;
    }
    // Slow path: one thread refreshes; others wait on the refresh lock
    // then double-check (the first thread may have already refreshed).
    let _refresh = REFRESH_LOCK.lock().unwrap();
    if let Some(skills) = fresh_cached_skills(&roots) {
        return skills;
    }
    // File I/O outside any lock — only one thread reaches here, and it reads
    // exactly the roots it has just keyed on.
    let skills = discover_skills_in(&roots).unwrap_or_default();
    *SKILLS_CACHE.write().unwrap() = Some(SkillsCacheEntry {
        refreshed_at: std::time::Instant::now(),
        roots,
        skills: skills.clone(),
    });
    skills
}

/// Invalidate the skills cache so the next access triggers a refresh.
pub fn invalidate_skills_cache() {
    *SKILLS_CACHE.write().unwrap() = None;
}

fn parse_skill(skill_md: &Path) -> Result<Skill> {
    let content = std::fs::read_to_string(skill_md)?;
    let name = extract_name(&content, skill_md)?;
    let description = extract_description(&content);
    let name_zh = extract_frontmatter_field(&content, "name_zh");
    let description_zh = extract_frontmatter_field(&content, "description_zh");
    let version = extract_package_version(&content);
    // Normalize to forward slashes so the path survives transport through
    // the system prompt without backslash escape-sequence corruption
    // (e.g. \f, \a interpreted by the model on non-Windows hosts).
    let location = skill_md
        .to_string_lossy()
        .replace('\\', "/")
        // Strip the Windows extended-length prefix (\\?\) if present.
        .trim_start_matches("//?/")
        .to_string();
    let disable = extract_invocation_disabled(&content);

    Ok(Skill {
        name,
        description,
        name_zh,
        description_zh,
        version,
        location,
        disable_model_invocation: disable,
    })
}

/// Invocation policy is a top-level boolean, never a keyword in prose/examples.
/// Keep historical casing aliases and accept the standard kebab-case spelling.
fn extract_invocation_disabled(content: &str) -> bool {
    let Some(header) = frontmatter(content) else {
        return false;
    };
    for line in header.lines() {
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !matches!(
            key.trim(),
            "disableModelInvocation" | "disable_model_invocation" | "disable-model-invocation"
        ) {
            continue;
        }
        let value = value.split(" #").next().unwrap_or_default().trim();
        if value.eq_ignore_ascii_case("true") {
            return true;
        }
        if !value.eq_ignore_ascii_case("false") {
            tracing::warn!(field = key, "Ignoring non-boolean skill invocation policy");
        }
        return false;
    }
    false
}

fn extract_name(content: &str, path: &Path) -> Result<String> {
    // Delegate to extract_frontmatter_field which handles block scalars (>, |).
    if let Some(name) = extract_frontmatter_field(content, "name") {
        return Ok(name);
    }
    // Fallback to the skill directory — the skill's install id. The entry file
    // is always `SKILL.md`, so falling back to the file name names *every*
    // unnamed skill "SKILL": discovery then collapses them into a single entry
    // (duplicates by name are skipped), and the desktop's installed list — which
    // deletes by name — can never remove the directory it actually comes from.
    Ok(path
        .parent()
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy()
        .to_string())
}

fn extract_yaml_value(line: &str, key: &str) -> Option<String> {
    let prefix = format!("{}:", key);
    if !line.starts_with(&prefix) && !line.trim_start().starts_with(&prefix) {
        return None;
    }

    // Find the colon
    let colon_idx = line.find(':')?;
    let value = line[colon_idx + 1..].trim();

    // Handle quoted values
    if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
        return Some(value[1..value.len() - 1].to_string());
    }
    if value.starts_with('\'') && value.ends_with('\'') && value.len() >= 2 {
        return Some(value[1..value.len() - 1].to_string());
    }

    // Unquoted value
    Some(value.to_string())
}

fn extract_description(content: &str) -> String {
    extract_frontmatter_field(content, "description").unwrap_or_default()
}

/// Returns the declared package version, preferring the top-level field.
///
/// Some third-party skills put their version in `metadata.version`. That is a
/// compatibility fallback only: a valid top-level `version` remains
/// authoritative, including when it does not match the requested version.
pub(super) fn extract_package_version(content: &str) -> Option<String> {
    extract_frontmatter_field(content, "version")
        .filter(|version| valid_package_version(version))
        .or_else(|| {
            extract_metadata_version(content).filter(|version| valid_package_version(version))
        })
}

fn valid_package_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.contains("..")
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

fn extract_metadata_version(content: &str) -> Option<String> {
    let frontmatter = frontmatter(content)?;
    let lines: Vec<&str> = frontmatter.lines().collect();

    for (index, line) in lines.iter().enumerate() {
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let metadata = match extract_yaml_value(line.trim(), "metadata") {
            Some(metadata) => metadata,
            None => continue,
        };

        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&metadata) {
            return value
                .get("version")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
        }

        if metadata.is_empty() {
            let metadata_indent = leading_spaces(line);
            for nested in &lines[index + 1..] {
                if nested.trim().is_empty() {
                    continue;
                }
                if leading_spaces(nested) <= metadata_indent {
                    break;
                }
                if let Some(version) = extract_yaml_value(nested.trim(), "version") {
                    return Some(version);
                }
            }
        }
    }

    None
}

fn extract_frontmatter_field(content: &str, key: &str) -> Option<String> {
    let frontmatter = frontmatter(content)?;
    let lines: Vec<&str> = frontmatter.lines().collect();

    for (index, line) in lines.iter().enumerate() {
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let trimmed_line = line.trim();
        if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
            continue;
        }

        if let Some(val) = extract_yaml_value(trimmed_line, key) {
            if let Some(style) = yaml_block_scalar_style(&val) {
                return Some(extract_yaml_block_scalar(&lines[index + 1..], line, style));
            }
            return Some(val);
        }
    }

    None
}

fn frontmatter(content: &str) -> Option<&str> {
    let trimmed = content.trim_start_matches(['\r', '\n']);
    if !trimmed.starts_with("---") {
        return None;
    }

    let rest = &trimmed[3..];
    let end_idx = rest.find("\n---").or_else(|| rest.find("---"))?;
    Some(&rest[..end_idx])
}

fn yaml_block_scalar_style(value: &str) -> Option<char> {
    let value = value.trim();
    let mut chars = value.chars();
    let style = chars.next()?;
    if !matches!(style, '>' | '|') {
        return None;
    }
    let modifiers = chars.as_str().trim();
    if modifiers
        .chars()
        .all(|ch| matches!(ch, '+' | '-') || ch.is_ascii_digit())
    {
        Some(style)
    } else {
        None
    }
}

fn extract_yaml_block_scalar(lines: &[&str], parent_line: &str, style: char) -> String {
    let parent_indent = leading_spaces(parent_line);
    let mut block_lines = Vec::new();

    for line in lines {
        if line.trim().is_empty() {
            block_lines.push(*line);
            continue;
        }
        if leading_spaces(line) <= parent_indent {
            break;
        }
        block_lines.push(*line);
    }

    let content_indent = block_lines
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| leading_spaces(line))
        .min()
        .unwrap_or(parent_indent + 1);

    let stripped: Vec<String> = block_lines
        .into_iter()
        .map(|line| strip_indent(line, content_indent).to_string())
        .collect();

    if style == '|' {
        return stripped.join("\n").trim().to_string();
    }

    fold_yaml_block_lines(&stripped).trim().to_string()
}

fn fold_yaml_block_lines(lines: &[String]) -> String {
    let mut result = String::new();
    for line in lines {
        if line.trim().is_empty() {
            if !result.ends_with('\n') {
                result.push('\n');
            }
            result.push('\n');
            continue;
        }
        if !result.is_empty() && !result.ends_with('\n') {
            result.push(' ');
        }
        result.push_str(line.trim_end());
    }
    result
}

fn strip_indent(line: &str, indent: usize) -> &str {
    let mut byte_index = 0;
    for (count, (index, ch)) in line.char_indices().enumerate() {
        if count >= indent || ch != ' ' {
            byte_index = index;
            break;
        }
        byte_index = index + ch.len_utf8();
    }
    if indent == 0 {
        line
    } else if byte_index >= line.len() {
        ""
    } else {
        &line[byte_index..]
    }
}

fn leading_spaces(line: &str) -> usize {
    line.chars().take_while(|ch| *ch == ' ').count()
}

/// ResolveCollisionsWithDiagnostics resolves skill name collisions.
pub fn resolve_collisions(skills: Vec<Skill>) -> Vec<Skill> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut result = vec![];

    for mut skill in skills {
        let count = seen.entry(skill.name.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            skill.name = format!("{}_{}", skill.name, count);
        }
        result.push(skill);
    }
    result
}

use std::collections::HashMap;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_folded_description_from_frontmatter() {
        let content = r#"---
name: future-deep-research
version: 2.5.0
description: >
  Research across the web,
  papers, and local documents.
  Produce a cited report.
metadata:
  requires:
    bins: ["future"]
---

# Body
"#;

        assert_eq!(
            extract_frontmatter_field(content, "description").as_deref(),
            Some("Research across the web, papers, and local documents. Produce a cited report.")
        );
        assert_eq!(
            extract_frontmatter_field(content, "version").as_deref(),
            Some("2.5.0")
        );
    }

    #[test]
    fn extracts_literal_block_description_from_frontmatter() {
        let content = r#"---
name: docs
description: |
  First line.
  Second line.
version: "1.0.0"
---
"#;

        assert_eq!(
            extract_frontmatter_field(content, "description").as_deref(),
            Some("First line.\nSecond line.")
        );
    }

    #[test]
    fn nested_frontmatter_keys_do_not_shadow_top_level_fields() {
        let content =
            "---\nmetadata:\n  name: nested\n  version: 0\nname: actual\nversion: 2\n---\n";
        assert_eq!(
            extract_frontmatter_field(content, "name").as_deref(),
            Some("actual")
        );
        assert_eq!(
            extract_frontmatter_field(content, "version").as_deref(),
            Some("2")
        );
    }

    #[test]
    fn extract_name_falls_back_to_the_skill_directory() {
        let content = "---\nother: value\n---\n# Body";
        let path = std::path::Path::new("/path/to/my-skill/SKILL.md");
        assert_eq!(extract_name(content, path).unwrap(), "my-skill");
    }

    #[test]
    fn unnamed_skills_keep_distinct_names() {
        // Distinct directories must not collapse into one "SKILL" entry.
        let content = "---\nversion: 0.9\n---\n";
        let a = std::env::temp_dir().join("future-unnamed-a/SKILL.md");
        let b = std::env::temp_dir().join("future-unnamed-b/SKILL.md");
        assert_eq!(extract_name(content, &a).unwrap(), "future-unnamed-a");
        assert_eq!(extract_name(content, &b).unwrap(), "future-unnamed-b");
    }

    #[test]
    fn expand_tilde_follows_the_redirected_home() {
        let home = crate::test_support::TestHome::new();
        assert_eq!(
            expand_tilde("~/.future/agent/skills/"),
            home.path().join(".future/agent/skills/")
        );
        assert_eq!(expand_tilde("~"), home.path());
        // Absolute (and relative) paths are passed through untouched.
        assert_eq!(expand_tilde("/tmp/skills"), PathBuf::from("/tmp/skills"));
        assert_eq!(expand_tilde("skills"), PathBuf::from("skills"));
    }

    /// An instance with its own FutureOS home discovers the skills under that
    /// root, while the shared user-level scope (`~/.agents/skills`) keeps
    /// pointing at the real home.
    #[test]
    fn expand_tilde_follows_a_redirected_future_home() {
        let _home = crate::test_support::TestHome::new();
        let isolated = std::env::temp_dir().join("futureos-skills-instance-b");
        let _redirect =
            crate::test_support::EnvVar::set(future_rpc::home::FUTURE_HOME_ENV, &isolated);

        assert_eq!(
            expand_tilde("~/.future/agent/skills/"),
            isolated.join("agent/skills/")
        );
        assert_eq!(expand_tilde("~/.future"), isolated);
        assert_eq!(
            expand_tilde("~/.agents/skills/"),
            crate::utils::home_dir().join(".agents/skills/")
        );
    }

    #[test]
    fn extract_yaml_value_quoted_strings() {
        assert_eq!(
            extract_yaml_value("name: \"quoted value\"", "name").as_deref(),
            Some("quoted value")
        );
        assert_eq!(
            extract_yaml_value("name: 'single quoted'", "name").as_deref(),
            Some("single quoted")
        );
    }

    #[test]
    fn extract_yaml_value_no_colon_returns_none() {
        assert!(extract_yaml_value("nocolon", "name").is_none());
    }

    #[test]
    fn frontmatter_with_newline_separator() {
        let content = "---\nname: skill\ndescription: desc\n---\n# Body";
        let fm = frontmatter(content).unwrap();
        assert!(fm.contains("name: skill"));
    }

    #[test]
    fn frontmatter_without_newline_separator() {
        let content = "---name: skill---";
        let fm = frontmatter(content).unwrap();
        assert_eq!(fm, "name: skill");
    }

    #[test]
    fn frontmatter_no_separator_returns_none() {
        assert!(frontmatter("no frontmatter here").is_none());
    }

    /// A skill file without frontmatter is still a skill: the name falls back to
    /// the install directory (so the desktop's delete-by-name targets the right
    /// folder) and the invocation policy is "not disabled" rather than an error.
    #[test]
    fn a_skill_without_frontmatter_is_named_by_its_directory_and_stays_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir.path().join("my-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let entry = skill_dir.join("SKILL.md");
        std::fs::write(&entry, "# Just a body\n\nNo frontmatter at all.\n").unwrap();
        let skill = parse_skill(&entry).unwrap();
        assert_eq!(skill.name, "my-skill");
        assert!(!skill.disable_model_invocation);
        assert!(!skill.location.contains('\\'), "{}", skill.location);
    }

    /// A block-style `metadata:` map is scanned only while it stays indented:
    /// blank lines inside it are skipped, and the first line that dedents ends
    /// the block — so a nested `version` is found, a top-level one is not.
    #[test]
    fn metadata_block_scan_skips_blanks_and_stops_at_the_first_dedent() {
        assert_eq!(
            extract_metadata_version("---\nmetadata:\n\n  version: 2.1\nname: x\n---\n"),
            Some("2.1".to_string()),
            "a blank line inside the block is skipped"
        );
        assert_eq!(
            extract_metadata_version("---\nmetadata:\n\nversion: 9\n---\n"),
            None,
            "the scan stops at the first line that dedents out of the block"
        );
        // The block can also simply run out of lines: a nested note with no
        // version at all is a miss, and the scan must finish rather than fall
        // through into the next key.
        assert_eq!(
            extract_metadata_version("---\nmetadata:\n\n  note: nothing\n---\n"),
            None,
            "a block that ends without a nested version is a miss, not a panic"
        );
    }

    /// A `metadata:` value that is neither empty nor JSON is a plain scalar,
    /// and a scalar has no nested map to scan: `metadata: classic` cannot
    /// declare a version, and an indented `version:` under it is not one. The
    /// top-level `version` field stays authoritative next to it.
    #[test]
    fn a_scalar_metadata_value_is_not_scanned_for_a_nested_version() {
        assert_eq!(
            extract_metadata_version("---\nmetadata: classic\n  version: 9.9.9\n---\n"),
            None,
            "a non-empty scalar metadata value has no nested map to scan"
        );
        assert_eq!(
            extract_package_version("---\nmetadata: classic\nname: x\n---\n"),
            None,
            "a scalar metadata value declares no version"
        );
        assert_eq!(
            extract_package_version("---\nmetadata: classic\nversion: 3.4.5\n---\n"),
            Some("3.4.5".to_string()),
            "a top-level version beside a scalar metadata value still wins"
        );
    }

    #[test]
    fn yaml_block_scalar_style_literal() {
        assert_eq!(yaml_block_scalar_style("|  "), Some('|'));
        assert_eq!(yaml_block_scalar_style(">  "), Some('>'));
        assert_eq!(yaml_block_scalar_style("|"), Some('|'));
        assert!(yaml_block_scalar_style("plain").is_none());
        assert!(yaml_block_scalar_style("").is_none());
    }

    #[test]
    fn yaml_block_scalar_with_modifiers() {
        assert_eq!(yaml_block_scalar_style("|2"), Some('|'));
        assert_eq!(yaml_block_scalar_style(">-"), Some('>'));
        assert_eq!(yaml_block_scalar_style("|+"), Some('|'));
        assert!(yaml_block_scalar_style("|x").is_none());
    }

    #[test]
    fn extract_yaml_block_scalar_literal() {
        // Lines must have MORE leading spaces than parent (parent has 2, lines have 4)
        let lines = ["    line one", "    line two", "  stop"];
        let result = extract_yaml_block_scalar(&lines, "  description: |", '|');
        assert_eq!(result, "line one\nline two");
    }

    #[test]
    fn extract_yaml_block_scalar_folded() {
        // Lines with more indent than parent
        let lines = [
            "    line one",
            "    line two",
            "    ",
            "    line three",
            "  stop",
        ];
        let result = extract_yaml_block_scalar(&lines, "  description: >", '>');
        assert_eq!(result, "line one line two\n\nline three");
    }

    #[test]
    fn fold_yaml_block_lines_joins_consecutive() {
        let lines: Vec<String> = vec![
            "first line".to_string(),
            "continued".to_string(),
            "".to_string(),
            "new paragraph".to_string(),
        ];
        let result = fold_yaml_block_lines(&lines);
        assert!(result.contains("first line continued"));
        assert!(result.contains("\n\nnew paragraph"));
    }

    #[test]
    fn strip_indent_basic() {
        assert_eq!(strip_indent("    indented", 4), "indented");
        assert_eq!(strip_indent("noindent", 0), "noindent");
        assert_eq!(strip_indent("  ", 2), "");
    }

    #[test]
    fn leading_spaces_counts_correctly() {
        assert_eq!(leading_spaces("  two"), 2);
        assert_eq!(leading_spaces("zero"), 0);
    }

    #[test]
    fn resolve_collisions_renames_duplicates() {
        let skills = vec![
            Skill {
                name: "my-skill".to_string(),
                description: "first".to_string(),
                name_zh: None,
                description_zh: None,
                version: Some("1.0".to_string()),
                location: "/a".to_string(),
                disable_model_invocation: false,
            },
            Skill {
                name: "my-skill".to_string(),
                description: "second".to_string(),
                name_zh: None,
                description_zh: None,
                version: Some("2.0".to_string()),
                location: "/b".to_string(),
                disable_model_invocation: false,
            },
            Skill {
                name: "other".to_string(),
                description: "unique".to_string(),
                name_zh: None,
                description_zh: None,
                version: None,
                location: "/c".to_string(),
                disable_model_invocation: false,
            },
        ];
        let resolved = resolve_collisions(skills);
        assert_eq!(resolved.len(), 3);
        assert_eq!(resolved[0].name, "my-skill");
        assert_eq!(resolved[1].name, "my-skill_2");
        assert_eq!(resolved[2].name, "other");
    }

    #[test]
    fn invocation_policy_only_reads_top_level_boolean_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        for key in [
            "disableModelInvocation",
            "disable_model_invocation",
            "disable-model-invocation",
        ] {
            for (value, expected) in [
                ("true", true),
                ("false", false),
                ("TRUE # comment", true),
                ("false # comment", false),
                ("\"true\"", false),
                ("not-a-bool", false),
            ] {
                std::fs::write(
                    &path,
                    format!("---\nname: example\n{key}: {value}\n---\nbody"),
                )
                .unwrap();
                assert_eq!(
                    parse_skill(&path).unwrap().disable_model_invocation,
                    expected,
                    "{key}: {value}"
                );
            }
        }
        for content in [
            "---\nname: example\n---\nExample: disableModelInvocation: true",
            "---\nname: example\nmetadata:\n  disable_model_invocation: true\n---\n",
            "---\nname: example\ndescription: |\n  disableModelInvocation: true\n---\n",
            "---\nname: example\n# disableModelInvocation: true\n---\n",
        ] {
            std::fs::write(&path, content).unwrap();
            assert!(!parse_skill(&path).unwrap().disable_model_invocation);
        }
    }

    #[test]
    fn parse_skill_reads_file() {
        let dir = std::env::temp_dir().join(format!(
            "future_skill_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let skill_md = dir.join("SKILL.md");
        let content = r#"---
name: test-skill
description: A test skill for unit tests
version: "1.0.0"
disable_model_invocation: true
---

# Test Skill
This is a test skill body.
"#;
        std::fs::write(&skill_md, content).unwrap();

        let skill = parse_skill(&skill_md).unwrap();
        assert_eq!(skill.name, "test-skill");
        assert_eq!(skill.description, "A test skill for unit tests");
        assert_eq!(skill.version.as_deref(), Some("1.0.0"));
        assert!(skill.disable_model_invocation);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn discover_skills_finds_and_parses() {
        let dir = std::env::temp_dir().join(format!(
            "future_skills_discover_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let skills_subdir = dir.join("test-skill");
        std::fs::create_dir_all(&skills_subdir).unwrap();
        std::fs::write(
            skills_subdir.join("SKILL.md"),
            "---\nname: discovered-skill\ndescription: Found via discovery\n---\n# Body\n",
        )
        .unwrap();

        let discovered = discover_skills(&[dir.to_string_lossy().to_string()]).unwrap();
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].name, "discovered-skill");
        assert_eq!(discovered[0].description, "Found via discovery");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unreadable_skill_does_not_hide_other_skills() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good");
        let bad = dir.path().join("bad");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(
            good.join("SKILL.md"),
            "---\nname: good\ndescription: usable\n---\n",
        )
        .unwrap();
        std::fs::write(bad.join("SKILL.md"), [0xff, 0xfe]).unwrap();
        let dirs = [dir.path().to_string_lossy().into_owned()];
        let found = discover_skills(&dirs).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "good");
        std::fs::write(bad.join("SKILL.md"), "---\nname: repaired\n---\n").unwrap();
        assert_eq!(discover_skills(&dirs).unwrap().len(), 2);
    }

    #[test]
    fn discover_skills_empty_nonexistent_dir() {
        let discovered = discover_skills(&["/no/such/dir/skills".to_string()]).unwrap();
        assert!(discovered.is_empty());
    }

    #[test]
    fn discover_skills_skips_duplicate_names() {
        let dir = std::env::temp_dir().join(format!(
            "future_skills_dup_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // Two skills with the SAME name in one directory: the first wins,
        // the duplicate is skipped (seen.insert returns false).
        for sub in ["skill-a", "skill-b"] {
            let subdir = dir.join(sub);
            std::fs::create_dir_all(&subdir).unwrap();
            std::fs::write(
                subdir.join("SKILL.md"),
                "---\nname: dup-skill\ndescription: duplicate\n---\n# Body\n",
            )
            .unwrap();
        }

        let discovered = discover_skills(&[dir.to_string_lossy().to_string()]).unwrap();
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].name, "dup-skill");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Serialises the two global-cache tests below against each other (other
    /// suites that touch the skills cache re-invalidate after themselves).
    static SKILLS_CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn skills_cache_test_lock() -> std::sync::MutexGuard<'static, ()> {
        SKILLS_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    #[test]
    fn cached_discovery_refreshes_stale_cache() {
        let _guard = skills_cache_test_lock();
        // Seed a STALE entry: the fast path must skip it (TTL exceeded) and
        // fall through to a real refresh.
        let stale_ts = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(SKILLS_CACHE_TTL_SECS + 1))
            .expect("uptime exceeds skills cache TTL");
        *SKILLS_CACHE.write().unwrap() = Some(SkillsCacheEntry {
            refreshed_at: stale_ts,
            // Same key as the read below (an empty dir list resolves to no
            // roots), so only the TTL can reject this entry.
            roots: resolve_skill_dirs(&[]),
            skills: vec![Skill {
                name: "stale-marker".to_string(),
                description: String::new(),
                name_zh: None,
                description_zh: None,
                version: None,
                location: String::new(),
                disable_model_invocation: false,
            }],
        });

        // Empty dir list: a refresh returns no skills, proving the stale
        // marker was NOT served from the fast path.
        let skills = discover_skills_cached(&[]);
        assert!(skills.is_empty());
        invalidate_skills_cache();
    }

    #[test]
    fn cached_discovery_double_check_serves_fresh_cache() {
        let _guard = skills_cache_test_lock();
        invalidate_skills_cache();
        // Hold the refresh lock so the worker thread blocks AFTER its
        // fast-path miss; then warm the cache — the worker's post-lock
        // double-check must serve the fresh entry instead of doing I/O.
        let refresh_guard = REFRESH_LOCK.lock().unwrap();
        let worker = std::thread::spawn(|| discover_skills_cached(&[]));
        // Give the worker a moment to reach the refresh-lock wait.
        std::thread::sleep(std::time::Duration::from_millis(100));
        *SKILLS_CACHE.write().unwrap() = Some(SkillsCacheEntry {
            refreshed_at: std::time::Instant::now(),
            // The key the blocked worker is waiting on, so its post-lock
            // double-check can serve this entry.
            roots: resolve_skill_dirs(&[]),
            skills: vec![Skill {
                name: "double-check-marker".to_string(),
                description: String::new(),
                name_zh: None,
                description_zh: None,
                version: None,
                location: String::new(),
                disable_model_invocation: false,
            }],
        });
        drop(refresh_guard);

        let skills = worker.join().unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "double-check-marker");
        invalidate_skills_cache();
    }

    /// The cache is process-global while `$HOME` (and with it `FUTURE_HOME`) is
    /// process-wide mutable state: tests redirect it to install fake skills.
    /// A cached entry therefore may only answer reads for the *same* resolved
    /// skill roots — serving one home's skills under another home's prompt is
    /// what made a run's system prompt disagree with the one rebuilt right
    /// after it (`# Available Skills` present in one, gone in the other).
    #[test]
    fn cached_discovery_does_not_serve_another_home() {
        let _guard = skills_cache_test_lock();
        invalidate_skills_cache();
        let dirs = global_skill_dirs();

        let home_with_skill = crate::test_support::TestHome::new();
        let skill_dir = home_with_skill.path().join(".agents/skills/pinned-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: pinned-skill\ndescription: home fixture\n---\n# body\n",
        )
        .unwrap();
        let found = discover_skills_cached(&dirs);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].name, "pinned-skill");
        drop(home_with_skill);

        // A home with no skills must not inherit the previous home's entry just
        // because it is still inside the TTL.
        let home_without_skills = crate::test_support::TestHome::new();
        let found = discover_skills_cached(&dirs);
        assert!(
            found.is_empty(),
            "cached discovery leaked another home's skills: {found:?}"
        );
        drop(home_without_skills);
        invalidate_skills_cache();
    }
}
