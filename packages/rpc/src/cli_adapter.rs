//! Shared client-side contract for the Agent's host CLI adapters. The Agent
//! owns discovery and decides which IDs are in the current catalogue.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliAdapter {
    Codex,
    OpenCode,
    Agy,
}

impl CliAdapter {
    pub fn command(self) -> &'static str {
        match self {
            Self::Codex => "codex_adapter",
            Self::OpenCode => "opencode_adapter",
            Self::Agy => "agy_adapter",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Agy => "Antigravity",
        }
    }

    /// Validate *before* converting to protobuf: a repeated field by itself
    /// cannot distinguish a missing selection from an explicit empty one.
    pub fn validate(self, action: &str, model_ids: Option<&[String]>) -> Result<(), String> {
        match (action, model_ids) {
            ("status" | "enable" | "disable" | "recheck" | "all_models", None) => Ok(()),
            ("set_models", Some(ids)) => {
                let mut seen = std::collections::HashSet::new();
                if ids.len() > 1024 || ids.iter().any(|id| !self.valid_id(id) || !seen.insert(id)) {
                    return Err(format!("Invalid {} adapter model IDs.", self.name()));
                }
                Ok(())
            }
            _ => Err(format!("Invalid {} adapter action.", self.name())),
        }
    }

    fn valid_id(self, id: &str) -> bool {
        if id.len() > 256 {
            return false;
        }
        let slug = match self {
            Self::Codex | Self::Agy => id,
            Self::OpenCode => match id.split_once('/') {
                Some(("opencode" | "opencode-go", slug)) => slug,
                _ => return false,
            },
        };
        !slug.is_empty()
            && !slug.starts_with('-')
            && !matches!(slug, "." | "..")
            && slug
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-:+".contains(&c))
    }

    /// CLI and TUI both take `set_models [ID ...]`; zero operands means none.
    pub fn parse_args<'a>(
        self,
        mut args: impl Iterator<Item = &'a str>,
    ) -> Result<(&'a str, Vec<String>), String> {
        let action = args.next().unwrap_or("status");
        let ids: Vec<_> = args.map(str::to_owned).collect();
        let supplied = action == "set_models" || !ids.is_empty();
        self.validate(action, supplied.then_some(ids.as_slice()))?;
        Ok((action, ids))
    }
}

#[cfg(test)]
mod tests {
    use super::CliAdapter::*;

    #[test]
    fn only_set_models_takes_ids_and_requires_an_explicit_selection() {
        for adapter in [Codex, OpenCode, Agy] {
            for action in ["status", "enable", "disable", "recheck", "all_models"] {
                adapter.validate(action, None).unwrap();
                assert!(adapter.validate(action, Some(&[])).is_err());
            }
            assert!(adapter.validate("set_models", None).is_err());
            adapter.validate("set_models", Some(&[])).unwrap();
            assert!(adapter.validate("toggle", None).is_err());
            assert!(adapter
                .parse_args(["disable", "extra"].into_iter())
                .is_err());
        }
    }

    #[test]
    fn ids_are_adapter_local_and_bounded() {
        Codex
            .parse_args(["set_models", "gpt-5.4"].into_iter())
            .unwrap();
        OpenCode
            .parse_args(["set_models", "opencode/foo-free", "opencode-go/foo"].into_iter())
            .unwrap();
        for id in [
            "",
            "codex-cli/a",
            "opencode-cli/opencode/foo",
            "opencode/",
            "opencode/../x",
            "-x",
            "x y",
            "a\nb",
            &"a".repeat(257),
        ] {
            for adapter in [Codex, OpenCode, Agy] {
                assert!(adapter.parse_args(["set_models", id].into_iter()).is_err());
            }
        }
        assert!(Codex
            .parse_args(["set_models", "x", "x"].into_iter())
            .is_err());
    }
}
