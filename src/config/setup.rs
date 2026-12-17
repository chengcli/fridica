//! Initial setup deliberately accepts incomplete configuration. It edits only
//! Slack identity fields and never opens state or certifies launch readiness.
use super::{editor, loader, LoadContext};
use anyhow::{bail, Context, Result};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use toml_edit::{Array, DocumentMut, Item, Table, Value};

pub const TEMPLATE: &str = include_str!("template.toml");
pub const MANIFEST: &str = include_str!("../../assets/slack-manifest.yaml");
pub fn path(requested: Option<&Path>, context: &LoadContext) -> Result<PathBuf> {
    loader::resolve_path(
        requested.unwrap_or(&context.default_config()),
        &std::env::current_dir()?,
        &context.home,
    )
}
fn create(path: &Path, source: &str, preserve_existing: bool) -> Result<()> {
    let mut file = tempfile::Builder::new()
        .prefix(".fridica-init-")
        .tempfile_in(path.parent().context("setup path has no directory")?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(source.as_bytes())?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(path) {
        Ok(_) => (),
        Err(error)
            if preserve_existing && error.error.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            return Ok(())
        }
        Err(error) => return Err(error.into()),
    }
    editor::sync_directory(path)
}
pub fn init(path: &Path) -> Result<()> {
    init_with(path, || TEMPLATE.to_owned())
}

pub fn init_with(path: &Path, starter: impl FnOnce() -> String) -> Result<()> {
    if path.file_name().is_some_and(|name| {
        name == "contract.md" || name == "manifest.yaml" || name == "secrets.yml"
    }) {
        bail!("configuration filename conflicts with a companion asset");
    }
    if fs::symlink_metadata(path).is_ok() {
        bail!("configuration already exists; nothing changed");
    }
    let parent = path.parent().context("setup path has no directory")?;
    let mut directory = fs::DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(parent)?;
    // Publish config last. A failed attempt can be retried while preserving
    // any owner files or already completed companion assets.
    for (name, content) in [
        ("contract.md", super::contract::DEFAULT),
        ("manifest.yaml", MANIFEST),
        ("secrets.yml", include_str!("../../assets/secrets.yml")),
    ] {
        let target = parent.join(name);
        if fs::symlink_metadata(&target).is_err() {
            create(&target, content, true)?;
        }
    }
    create(path, &starter(), false)
}
/// Section, standard worker environment variable and dedicated Fridica keyring entry.
pub(crate) const MCP_TOKENS: [(&str, &str, &str); 5] = [
    ("github.mcp", "GH_TOKEN", "fridica/github/mcp-token"),
    ("jira", super::jira::TOKEN_ENV, super::jira::TOKEN_ENTRY),
    ("alphaxiv", "ALPHAXIV_TOKEN", "fridica/alphaxiv/token"),
    ("scix", "ADS_TOKEN", "fridica/ads/token"),
    (
        "overleaf",
        "OVERLEAF_GIT_TOKEN",
        "fridica/overleaf/git-token",
    ),
];

pub(crate) fn starter_with(
    names: &[String],
    has_env: impl Fn(&str) -> bool,
    gh_login: impl Fn() -> bool,
) -> String {
    let mut starter = TEMPLATE.to_owned();
    if names.iter().any(|name| name == "fridica/github/read-prs") {
        starter = starter.replace(
            "# token = \"keyring://github/read-prs\"",
            "token = \"keyring://github/read-prs\"",
        );
    }
    for (section, variable, entry) in MCP_TOKENS {
        let available = has_env(variable)
            || names.iter().any(|name| name == entry)
            || (section == "github.mcp" && (has_env("GITHUB_TOKEN") || gh_login()));
        if available {
            let header = format!("[{section}]\nenabled = ");
            starter = starter.replace(&format!("{header}false"), &format!("{header}true"));
        }
    }
    starter
}
#[derive(Default, Clone)]
pub struct Identity {
    pub owner: Option<String>,
    pub workspace: Option<String>,
    pub channels: Vec<String>,
}
impl Identity {
    pub fn validate(&self) -> Result<()> {
        if self
            .owner
            .as_ref()
            .is_some_and(|s| !loader::slack_id(s, "UW"))
        {
            bail!("--owner-id must be a Slack member ID");
        }
        if self
            .workspace
            .as_ref()
            .is_some_and(|s| !loader::slack_id(s, "T"))
        {
            bail!("--workspace-id must be a Slack team ID");
        }
        if self.channels.iter().any(|s| !loader::slack_id(s, "CG")) {
            bail!("--channel-id values must be Slack channel IDs");
        }
        if self.owner.is_none() && self.workspace.is_none() && self.channels.is_empty() {
            bail!("nothing to change; pass --detect or IDs");
        }
        Ok(())
    }
}
/// Snapshot before discovery/selection: a changed file must not be overwritten.
pub struct Draft {
    path: PathBuf,
    document: DocumentMut,
    fingerprint: String,
}
impl Draft {
    pub fn lark(&self) -> Result<Option<super::lark::Settings>> {
        if self.document.contains_key("lark") && self.document.contains_key("slack") {
            bail!("configure either Slack or Lark");
        }
        self.document
            .get("lark")
            .map(|v| loader::decode(Some(v)))
            .transpose()
    }
    pub fn open(path: PathBuf) -> Result<Self> {
        let source = editor::read(&path)?;
        let document = source
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid TOML configuration"))?;
        Ok(Self {
            path,
            document,
            fingerprint: editor::fingerprint(&source),
        })
    }
    pub fn user_token_ref(&self) -> Result<Option<fridica_core::secret::KeyringRef>> {
        self.document
            .get("slack")
            .and_then(|s| s.get("user_token"))
            .map(|v| {
                v.as_str()
                    .context("slack.user_token must be a keyring reference")?
                    .to_owned()
                    .try_into()
            })
            .transpose()
    }
    pub fn token_variable(&self) -> Result<String> {
        let variable = match self.document.get("slack") {
            None => "SLACK_USER_TOKEN",
            Some(table) => match table
                .as_table_like()
                .context("slack must be a table")?
                .get("user_token_env")
            {
                None => "SLACK_USER_TOKEN",
                Some(item) => item
                    .as_str()
                    .context("slack.user_token_env must name an environment variable")?,
            },
        };
        if !loader::env_name(variable) {
            bail!("slack.user_token_env must name an environment variable");
        }
        Ok(variable.into())
    }
    pub fn apply(mut self, identity: Identity) -> Result<()> {
        if let Some(mut settings) = self.lark()? {
            if identity.owner.is_none()
                && identity.workspace.is_none()
                && identity.channels.is_empty()
            {
                bail!("nothing to change; pass --detect or IDs");
            }
            if let Some(owner) = &identity.owner {
                settings.admin_open_id = Some(owner.clone());
            }
            if let Some(app) = &identity.workspace {
                settings.app_id = app.clone();
            }
            if !identity.channels.is_empty() {
                settings.chats = identity.channels.clone();
            }
            settings.validate()?;
            if let Some(owner) = identity.owner {
                self.set("lark", "admin_open_id", owner.into())?;
            }
            if let Some(app) = identity.workspace {
                self.set("lark", "app_id", app.into())?;
            }
            if !identity.channels.is_empty() {
                self.set(
                    "lark",
                    "chats",
                    Value::Array(identity.channels.iter().map(String::as_str).collect()),
                )?;
            }
            return editor::replace(&self.path, &self.fingerprint, &self.document.to_string());
        }
        identity.validate()?;
        if let Some(owner) = identity.owner {
            self.set("owner", "slack_user", owner.into())?;
        }
        if let Some(workspace) = identity.workspace {
            self.set("slack", "workspace", workspace.into())?;
        }
        if !identity.channels.is_empty() {
            let mut unique = Vec::new();
            for id in identity.channels {
                if !unique.contains(&id) {
                    unique.push(id);
                }
            }
            let channels: Array = unique.iter().map(String::as_str).collect();
            self.set("slack", "channels", Value::Array(channels))?;
        }
        editor::replace(&self.path, &self.fingerprint, &self.document.to_string())
    }
    fn set(&mut self, section: &str, key: &str, mut value: Value) -> Result<()> {
        if self.document.get(section).is_none() {
            self.document[section] = Item::Table(Table::new());
        }
        let table = self.document[section]
            .as_table_like_mut()
            .context("identity section must be a table")?;
        if let Some(old) = table.get(key).and_then(Item::as_value) {
            *value.decor_mut() = old.decor().clone();
        }
        table.insert(key, Item::Value(value));
        Ok(())
    }
}

#[cfg(test)]
mod credential_tests {
    use super::*;

    #[test]
    fn starter_enables_only_services_with_worker_credentials() {
        let starter = starter_with(
            &["fridica/ads/token".into(), "fridica/github/read-prs".into()],
            |name| name == "OVERLEAF_GIT_TOKEN",
            || false,
        );
        let doc = starter.parse::<DocumentMut>().unwrap();
        assert_eq!(doc["scix"]["enabled"].as_bool(), Some(true));
        assert_eq!(doc["overleaf"]["enabled"].as_bool(), Some(true));
        assert_eq!(doc["alphaxiv"]["enabled"].as_bool(), Some(false));
        assert_eq!(doc["github"]["mcp"]["enabled"].as_bool(), Some(false));
        assert!(starter_with(&[], |_| false, || true).contains("[github.mcp]\nenabled = true"));
    }

    #[test]
    fn jira_starter_uses_only_the_single_api_token_or_keyring_entry() {
        let enabled = "[jira]\nenabled = true";
        assert!(starter_with(&[], |key| key == "JIRA_API_TOKEN", || false).contains(enabled));
        assert!(
            starter_with(&["fridica/jira/token".into()], |_| false, || false).contains(enabled)
        );
        assert!(!starter_with(
            &["fridica/jira/read-token".into()],
            |key| key.starts_with("ATLASSIAN_"),
            || false
        )
        .contains(enabled));
    }

    #[test]
    fn starter_selects_existing_reader_and_omits_slack_credential_overrides() {
        let stored = starter_with(&["fridica/github/read-prs".into()], |_| false, || false);
        let (slack, github) = loader::credential_settings(&stored).unwrap();
        assert_eq!(github.token.unwrap().name(), "fridica/github/read-prs");
        assert!(slack.app_token.is_none() && slack.user_token.is_none());
        let doc = stored.parse::<DocumentMut>().unwrap();
        for field in ["app_token", "user_token", "app_token_env", "user_token_env"] {
            assert!(doc["slack"].get(field).is_none());
        }
        assert_eq!(starter_with(&[], |_| false, || false), TEMPLATE);
    }
}
