//! Provider and agent settings for applications embedding Mage without its UI.

use std::path::Path;

use crate::config::{self, ProviderConfig, Setting};
use crate::providers::catalog;
use crate::providers::registry::{provider_config, test_connection};
use crate::workspace::{Workspace, http_client};

pub use crate::providers::Effort;
pub use crate::providers::catalog::{Entry, Field, FieldSpec, Group, custom_fields};
pub use crate::providers::registry::ModelInfo;
pub use crate::tools::Agent;

pub const CHATGPT_PROVIDER: &str = "chatgpt";

fn is_custom(entry: &Entry) -> bool {
    entry.fields.iter().any(|spec| spec.field == Field::Name)
}

pub struct Settings {
    pub providers: Vec<Provider>,
    pub defaults: Defaults,
    pub chatgpt_account: Option<String>,
}

pub struct Provider {
    pub id: String,
    pub name: String,
    pub catalog: Entry,
    pub custom: bool,
    pub connected: bool,
    pub secret_present: bool,
    pub source: Option<String>,
    pub note: Option<String>,
    pub values: ProviderValues,
    pub models: Vec<ModelInfo>,
}

#[derive(Default)]
pub struct ProviderValues {
    pub name: Option<String>,
    pub base_url: Option<String>,
    pub region: Option<String>,
    pub project: Option<String>,
    pub profile: Option<String>,
    pub models: Vec<String>,
}

#[derive(Default)]
pub struct ProviderEdit {
    pub values: ProviderValues,
    /// `None` leaves the stored key alone.
    pub api_key: Option<String>,
}

#[derive(Clone)]
pub struct Defaults {
    pub model: Option<String>,
    pub agent: Agent,
    pub effort: Effort,
}

pub fn load(cwd: &Path) -> anyhow::Result<Settings> {
    Ok(snapshot(Workspace::load(cwd)?))
}

pub async fn discover(cwd: &Path) -> anyhow::Result<Settings> {
    let mut workspace = Workspace::load(cwd)?;
    workspace.registry.discover(&http_client()?).await;
    Ok(snapshot(workspace))
}

fn snapshot(workspace: Workspace) -> Settings {
    let selection = workspace.default_selection();
    let providers = workspace
        .registry
        .providers
        .into_iter()
        .map(|info| {
            let cfg = provider_config(&workspace.config, &info.id);
            let definition = catalog::entry(&info.id);
            let custom = is_custom(&definition);
            let values = ProviderValues {
                name: cfg.name.or_else(|| custom.then(|| info.name.clone())),
                base_url: cfg.base_url,
                region: cfg.region,
                project: cfg.project,
                profile: cfg.profile,
                models: cfg.models,
            };
            Provider {
                id: info.id,
                name: info.name,
                catalog: definition,
                custom,
                connected: info.available,
                secret_present: cfg.api_key.as_ref().is_some_and(|key| !key.is_empty()),
                source: info.source,
                note: info.note,
                values,
                models: info.models,
            }
        })
        .collect();
    Settings {
        providers,
        defaults: Defaults {
            model: workspace.config.model,
            agent: selection.agent,
            effort: selection.effort,
        },
        #[cfg(feature = "cloud")]
        chatgpt_account: crate::chatgpt::signed_in(),
        #[cfg(not(feature = "cloud"))]
        chatgpt_account: None,
    }
}

pub fn set_defaults(defaults: &Defaults) -> anyhow::Result<()> {
    config::set_user_top_values([
        (
            "model",
            defaults.model.as_deref().map(toml_edit::Value::from),
        ),
        (
            "agent",
            Some(defaults.agent.name().to_ascii_lowercase().into()),
        ),
        ("effort", Some(defaults.effort.as_str().into())),
    ])?;
    Ok(())
}

fn custom_id(workspace: &Workspace, name: &str) -> String {
    let slug: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.is_empty() { "server" } else { &slug };
    let base = format!("local-custom-{slug}");
    let mut id = base.clone();
    let mut n = 2;
    while workspace.registry.find(&id).is_some() || workspace.config.provider.contains_key(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

fn config_for_edit(
    workspace: &Workspace,
    id: Option<&str>,
    edit: &ProviderEdit,
) -> anyhow::Result<(String, ProviderConfig, Vec<FieldSpec>)> {
    let fields = id.map_or_else(custom_fields, |id| catalog::entry(id).fields);
    let (id, mut cfg) = if let Some(id) = id {
        anyhow::ensure!(
            workspace.registry.find(id).is_some(),
            "Unknown provider: {id}"
        );
        (id.to_owned(), provider_config(&workspace.config, id))
    } else {
        let name = edit.values.name.as_deref().unwrap_or("OpenAI-compatible");
        (
            custom_id(workspace, name),
            ProviderConfig {
                kind: Some("openai".into()),
                name: Some(name.into()),
                discover: Some(true),
                ..Default::default()
            },
        )
    };
    let builtin = provider_config(&config::Config::default(), &id);
    for spec in &fields {
        let values = &edit.values;
        match spec.field {
            Field::ApiKey => {
                if let Some(key) = &edit.api_key {
                    cfg.api_key = Some(key.clone());
                    if cfg.auth.as_deref() == Some("none") {
                        cfg.auth = None;
                    }
                }
            }
            Field::BaseUrl => {
                cfg.base_url = values.base_url.clone().or_else(|| builtin.base_url.clone())
            }
            Field::Region => cfg.region = values.region.clone().or_else(|| builtin.region.clone()),
            Field::Project => {
                cfg.project = values.project.clone().or_else(|| builtin.project.clone())
            }
            Field::Profile => cfg.profile = values.profile.clone(),
            Field::Name => {
                if values.name.is_some() {
                    cfg.name = values.name.clone();
                }
            }
            Field::Models => cfg.models.clone_from(&values.models),
        }
    }
    if fields.iter().any(|spec| spec.field == Field::Name) {
        let url = cfg
            .base_url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("Enter the server's base URL."))?;
        let url =
            reqwest::Url::parse(url).map_err(|_| anyhow::anyhow!("Enter a valid base URL."))?;
        anyhow::ensure!(
            matches!(url.scheme(), "http" | "https"),
            "Use an HTTP or HTTPS base URL."
        );
        anyhow::ensure!(
            url.username().is_empty() && url.password().is_none(),
            "Use the API key field instead of putting credentials in the URL."
        );
        if cfg.api_key.is_none() {
            cfg.auth = Some("none".into());
        }
    }
    Ok((id, cfg, fields))
}

pub fn save_provider(cwd: &Path, id: Option<&str>, edit: &ProviderEdit) -> anyhow::Result<String> {
    let workspace = Workspace::load(cwd)?;
    let (provider, cfg, fields) = config_for_edit(&workspace, id, edit)?;
    let builtin = provider_config(&config::Config::default(), &provider);
    let mut values = Vec::new();
    for spec in fields {
        let setting = match spec.field {
            Field::ApiKey => continue,
            Field::BaseUrl if cfg.base_url == builtin.base_url => Setting::Text(None),
            Field::BaseUrl => Setting::Text(cfg.base_url.clone()),
            Field::Name => Setting::Text(cfg.name.clone()),
            Field::Region if cfg.region == builtin.region => Setting::Text(None),
            Field::Region => Setting::Text(cfg.region.clone()),
            Field::Project if cfg.project == builtin.project => Setting::Text(None),
            Field::Project => Setting::Text(cfg.project.clone()),
            Field::Profile => Setting::Text(cfg.profile.clone()),
            Field::Models => Setting::List(cfg.models.clone()),
        };
        values.push((spec.field.key(), setting));
    }
    if id.is_none() {
        values.push(("kind", Setting::Text(cfg.kind)));
    }
    if id.is_none() || is_custom(&catalog::entry(&provider)) {
        values.push(("auth", Setting::Text(cfg.auth)));
    }
    config::save_provider(&provider, &values, edit.api_key.as_deref())?;
    Ok(provider)
}

pub async fn test_provider(
    cwd: &Path,
    id: Option<&str>,
    edit: &ProviderEdit,
) -> anyhow::Result<String> {
    let workspace = Workspace::load(cwd)?;
    let (id, cfg, _) = config_for_edit(&workspace, id, edit)?;
    let model = cfg.models.first().map(String::as_str);
    test_connection(&id, &cfg, model, &http_client()?).await
}

pub fn disconnect_provider(id: &str) -> anyhow::Result<()> {
    #[cfg(feature = "cloud")]
    if id == CHATGPT_PROVIDER
        && let Some(ended) = crate::chatgpt::forget()?
    {
        let http = http_client()?;
        crate::runtime::spawn(async move { ended.revoke(&http).await });
    }
    config::forget_provider(id)?;
    Ok(())
}

#[cfg(feature = "cloud")]
pub async fn sign_in_chatgpt(
    open: impl FnOnce(&str) -> std::io::Result<()>,
) -> anyhow::Result<String> {
    crate::chatgpt::sign_in_with_browser(&http_client()?, open).await
}

pub async fn sign_in_cloud(id: &str, profile: Option<&str>) -> anyhow::Result<()> {
    let sign = catalog::entry(id)
        .sign_in
        .ok_or_else(|| anyhow::anyhow!("This provider does not have a sign-in command."))?;
    anyhow::ensure!(id != CHATGPT_PROVIDER, "Use the ChatGPT account sign-in.");
    let (bin, args) = sign
        .command
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("Missing sign-in command."))?;
    let mut command = crate::procs::tokio_command(bin);
    command.args(args);
    if id == "bedrock"
        && let Some(profile) = profile
    {
        command.args(["--profile", profile]);
    }
    let status = command.status().await?;
    anyhow::ensure!(status.success(), "Sign-in exited with {status}.");
    Ok(())
}
