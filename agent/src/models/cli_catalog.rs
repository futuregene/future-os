//! Process-local CLI discovery. In particular, Antigravity binds the account
//! during discovery; a list_models response from another process is not enough.
use super::{codex::Status, CliAdapter, CliAdapterExt, Model, Registry};
use crate::{AuthStore, Settings};
use anyhow::{Context, Result};
use std::path::Path;

type Probes = [(CliAdapter, (Status, Vec<Model>)); 3];

/// Independent opt-ins. Don't serialize the three CLI startup timeouts.
pub(crate) async fn probe_adapters(settings: &Settings) -> Probes {
    let probe = |adapter: CliAdapter, enabled: bool| async move {
        if enabled {
            adapter.discover().await
        } else {
            Default::default()
        }
    };
    let (codex, opencode, agy) = tokio::join!(
        probe(CliAdapter::Codex, settings.codex_adapter_enabled),
        probe(CliAdapter::OpenCode, settings.opencode_adapter_enabled),
        probe(CliAdapter::Agy, settings.agy_adapter_enabled),
    );
    [
        (CliAdapter::Codex, codex),
        (CliAdapter::OpenCode, opencode),
        (CliAdapter::Agy, agy),
    ]
}

/// A standalone inference host needs neither the Agent database nor the
/// platform catalogue. Never serialize the internal models as an API response.
pub struct CliCatalog {
    pub models: Vec<Model>,
    pub states: Vec<(&'static str, &'static str)>,
}

impl CliCatalog {
    pub async fn discover() -> Result<Self> {
        let settings = crate::load_settings(Path::new(&super::settings_path()))?;
        let path = super::user_models_path();
        let user = if Path::new(&path).try_exists()? {
            super::load_user_models_with_overrides(&path)
                .map_err(anyhow::Error::msg)
                .context("read model overrides")?
                .0
        } else {
            Vec::new()
        };
        let probes = probe_adapters(&settings).await;
        Ok(Self::from_probes(
            &settings,
            probes,
            user,
            AuthStore::load(),
        ))
    }

    fn from_probes(
        settings: &Settings,
        probes: Probes,
        user: Vec<Model>,
        auth_store: AuthStore,
    ) -> Self {
        let mut registry = Registry {
            builtin: Default::default(),
            user: user.into_iter().filter(Model::is_cli).collect(),
            provider_overrides: Default::default(),
            auth_store,
        };
        let control = crate::rpc::ControlPlane::default();
        let mut states = Vec::new();
        for (adapter, discovery) in probes {
            control.restore_adapter(adapter, settings, &mut registry, discovery);
            states.push((adapter.provider(), control.adapter(adapter).lock().state));
        }
        let models = registry
            .all_models()
            .into_iter()
            .filter_map(|m| {
                let (mut model, _) =
                    registry.resolve_for_request(&format!("{}/{}", m.provider, m.id))?;
                model.api_key.clear();
                model.headers.clear();
                Some(model)
            })
            .collect();
        Self { models, states }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_implicit_opt_in_or_static_routes() {
        let settings = Settings::default();
        let catalog = CliCatalog::from_probes(
            &settings,
            probe_adapters(&settings).await,
            vec![
                model(CliAdapter::Codex, "stale"),
                Model {
                    provider: "local".into(),
                    id: "other".into(),
                    ..Default::default()
                },
            ],
            AuthStore::default(),
        );
        assert!(catalog.models.is_empty());
        assert_eq!(catalog.states.len(), 3);
        assert!(catalog.states.iter().all(|(_, state)| *state == "disabled"));
    }

    fn model(adapter: CliAdapter, id: &str) -> Model {
        Model {
            provider: adapter.provider().into(),
            id: id.into(),
            base_url: adapter.endpoint().into(),
            ..Default::default()
        }
    }

    #[test]
    fn selected_live_routes_only_with_overrides_and_conflicts() {
        use CliAdapter::*;
        let settings = Settings {
            codex_adapter_models: Some(vec!["yes".into(), "hidden".into()]),
            agy_adapter_models: Some(vec!["gemini-high".into()]),
            ..Default::default()
        };
        let ready = || Status::checked("ready", None);
        let catalog = CliCatalog::from_probes(
            &settings,
            [
                (
                    Codex,
                    (
                        ready(),
                        vec![
                            model(Codex, "yes"),
                            model(Codex, "hidden"),
                            model(Codex, "no"),
                        ],
                    ),
                ),
                (
                    OpenCode,
                    (ready(), vec![model(OpenCode, "opencode-go/demo")]),
                ),
                (Agy, (ready(), vec![model(Agy, "gemini")])),
            ],
            vec![
                Model {
                    api_key: "not-for-export".into(),
                    context_window: 42,
                    codex_window: super::super::CodexWindow {
                        explicit: true,
                        ..Default::default()
                    },
                    ..model(Codex, "yes")
                },
                Model {
                    hide: true,
                    ..model(Codex, "hidden")
                },
            ],
            AuthStore::from_json(r#"{"opencode-cli":{"type":"api_key","key":"existing"}}"#)
                .unwrap(),
        );
        assert_eq!(catalog.states[1], ("opencode-cli", "conflict"));
        assert_eq!(
            catalog
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["yes", "gemini"]
        );
        assert_eq!(catalog.models[0].context_window, 42);
        assert!(catalog.models[0].api_key.is_empty());
    }
}
