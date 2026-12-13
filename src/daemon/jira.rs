//! One best-effort Jira setup pass on the active host. Workers never need field administration.
use crate::{
    config::{
        jira::{StoryPoints, ACTUAL_FIELD_NAME, ADMIN_TOKEN, API_TOKEN_ENV},
        Config,
    },
    core::secret::SecretStore,
    research::Service,
    secrets::NativeStore,
};
use anyhow::{bail, ensure, Context, Result};
use fridica_agent::jira::{EMAIL_ENV, TOKEN_ENV};
use reqwest::{Client, Method, RequestBuilder};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    time::Duration,
};

type Environment = BTreeMap<OsString, OsString>;

fn enabled(config: &Config) -> bool {
    config.jira.enabled
        && config.jira.story_points.actual == ACTUAL_FIELD_NAME
        && config.machines.machines.iter().any(|m| {
            m.workspaces
                .iter()
                .any(|w| w.writable() && Service::Jira.available(config, &m.name, &w.policy))
        })
}

// Remove host-only credentials before building the parent and worker adapters,
// including when setup is skipped. Organization API keys cannot administer Jira fields.
fn take_api_token(env: &mut Environment) -> Option<OsString> {
    env.remove(OsStr::new("ATLASSIAN_ADMIN_TOKEN"));
    env.remove(OsStr::new(API_TOKEN_ENV))
        .filter(|v| !v.is_empty())
}

pub(super) async fn provision(config: &Config, env: &mut Environment) {
    let admin = take_api_token(env);
    if !enabled(config) {
        return;
    }
    let setup = async {
        let token = env.get(OsStr::new(TOKEN_ENV)).cloned();
        let token = tokio::task::spawn_blocking(move || -> Result<String> {
            if let Some(admin) = admin {
                return admin
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("invalid Jira token encoding"));
            }
            if let Ok(Some(admin)) = NativeStore.get(ADMIN_TOKEN) {
                return Ok(String::from_utf8(admin)?);
            }
            crate::secrets::resolve(
                &NativeStore,
                TOKEN_ENV,
                token.as_deref().filter(|v| !v.is_empty()),
                Some(&crate::core::secret::KeyringRef::named("jira/token")?),
            )
        })
        .await??;
        ensure!(!token.trim().is_empty(), "empty Jira credential");
        let email = env
            .get(OsStr::new(EMAIL_ENV))
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        let fields = &config.jira.story_points;
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        // Resolve the configured site without credentials. Authenticate only to Atlassian's gateway.
        #[derive(Deserialize)]
        struct Tenant {
            #[serde(rename = "cloudId")]
            id: String,
        }
        let tenant: Tenant = client
            .get(format!("{}/_edge/tenant_info", fields.site))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let api = Api {
            client,
            base: format!(
                "https://api.atlassian.com/ex/jira/{}/rest/api/3",
                uuid::Uuid::parse_str(&tenant.id)?
            ),
            email,
            token: &token,
        };
        api.ensure_field(fields).await
    };
    // Never include tokens, HTTP bodies or raw errors in the daemon log.
    let message = match tokio::time::timeout(Duration::from_secs(15), setup).await {
        Ok(Ok(())) => return,
        Ok(Err(_)) => "Could not verify Actual Story Points. Check the numeric field, project layout and Jira admin permissions. Measurements can still use issue comments.",
        Err(_) => "Actual Story Points setup timed out. Check Jira before retrying. Measurements can still use issue comments.",
    };
    super::log::line("WARN", "jira", message);
}

struct Api<'a> {
    client: Client,
    base: String,
    email: &'a str,
    token: &'a str,
}

#[derive(Deserialize)]
struct Field {
    id: String,
    name: String,
    schema: Option<Value>,
    scope: Option<Value>,
}

impl Api<'_> {
    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let req = self.client.request(method, format!("{}/{path}", self.base));
        if self.email.is_empty() {
            req.bearer_auth(self.token)
        } else {
            req.basic_auth(self.email, Some(self.token))
        }
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        Ok(self
            .request(Method::GET, path)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    async fn ensure_field(&self, fields: &StoryPoints) -> Result<()> {
        let project: Value = self.get(&format!("project/{}", fields.project)).await?;
        ensure!(project["key"] == fields.project, "project mismatch");
        let id = project["id"].as_str().context("missing project ID")?;
        let project_id: u64 = id.parse()?;
        let mut candidates: Vec<Field> = self.get("field").await?;
        candidates.retain(|f| f.name.trim().eq_ignore_ascii_case(ACTUAL_FIELD_NAME));
        // Include global fields not yet available to any issue layout. The paginated
        // search alone omits team-managed fields.
        #[derive(Deserialize)]
        struct Page {
            #[serde(rename = "isLast")]
            last: bool,
            values: Vec<Field>,
        }
        let page: Page = self
            .get("field/search?type=custom&query=Actual%20Story%20Points")
            .await?;
        ensure!(page.last, "incomplete field search");
        for field in page.values {
            if field.name.trim().eq_ignore_ascii_case(ACTUAL_FIELD_NAME)
                && !candidates.iter().any(|f| f.id == field.id)
            {
                candidates.push(field);
            }
        }
        let field = match candidates.len() {
            0 => {
                // Do not retry a POST on an ambiguous response. The next startup rechecks both catalogs.
                let body = json!({
                    "name":ACTUAL_FIELD_NAME,
                    "description":"Measured workload in story points, recorded separately from the original estimate.",
                    "type":"com.atlassian.jira.plugin.system.customfieldtypes:float",
                    "searcherKey":"com.atlassian.jira.plugin.system.customfieldtypes:exactnumber"
                });
                self.request(Method::POST, "field")
                    .json(&body)
                    .send()
                    .await?
                    .error_for_status()?
                    .json::<Field>()
                    .await?
            }
            1 => candidates.remove(0),
            _ => bail!("ambiguous actual field"),
        };
        ensure!(
            field.name == ACTUAL_FIELD_NAME
                && field.id != fields.estimate
                && field
                    .id
                    .strip_prefix("customfield_")
                    .is_some_and(|s| s.parse::<u64>().is_ok())
                && field.schema.is_some_and(|s| s["type"] == "number")
                && field
                    .scope
                    .is_none_or(|s| s["type"] == "GLOBAL" || s["project"]["id"] == id),
            "incompatible actual field"
        );
        // Company-managed projects can share field configurations. Never modify a shared layout.
        if project["style"] != "next-gen" {
            return Ok(());
        }
        let types = project["issueTypes"]
            .as_array()
            .context("missing work types")?;
        let mut paths = Vec::new();
        for kind in types
            .iter()
            .filter(|t| matches!(t["name"].as_str(), Some("Task" | "Epic")))
        {
            let work_type: u64 = kind["id"]
                .as_str()
                .context("missing work type ID")?
                .parse()?;
            paths.push(format!(
                "projects/fields?projectId={project_id}&workTypeId={work_type}&fieldId={}",
                field.id
            ));
        }
        ensure!(!paths.is_empty(), "missing Task and Epic types");
        if !self.available(&paths, &field.id).await? {
            let response = self
                .request(Method::PUT, "field/association")
                .json(&json!({
                    "associationContexts":[{"identifier":project_id,"type":"PROJECT_ID"}],
                    "fields":[{"identifier":field.id,"type":"FIELD_ID"}]
                }))
                .send()
                .await?;
            ensure!(response.status().is_success(), "field association failed");
            // A 204 can precede visibility in the field catalog. Retry only the reads.
            for delay in [0, 500, 1500] {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                if self.available(&paths, &field.id).await? {
                    return Ok(());
                }
            }
            bail!("unverified association");
        }
        Ok(())
    }

    async fn available(&self, paths: &[String], field: &str) -> Result<bool> {
        for path in paths {
            let page: Value = self.get(path).await?;
            let rows = page["values"].as_array().context("missing fields")?;
            if !rows.iter().any(|row| row["fieldId"] == field) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
