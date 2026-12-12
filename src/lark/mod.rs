//! International Lark app bots. Transport details stay here; parent turns,
//! workers, approvals and the durable outbox use the existing runtime.
pub(crate) mod catchup;
pub mod client;
mod content;
mod files;
mod history;
pub mod ingress;
pub mod links;
mod peers;
mod socket;
pub(crate) use crate::config::lark::id;
pub use crate::config::lark::Settings;
pub(crate) use socket::receive;

pub(crate) fn secret(
    settings: &Settings,
    env: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<String> {
    secret_from_store(settings, env, &crate::secrets::NativeStore)
}
pub(crate) fn secret_from_store(
    settings: &Settings,
    env: impl Fn(&str) -> Option<String>,
    store: &dyn fridica_core::secret::SecretStore,
) -> anyhow::Result<String> {
    let value = env(&settings.app_secret_env);
    let secret = crate::secrets::resolve(
        store,
        &settings.app_secret_env,
        value.as_deref().map(std::ffi::OsStr::new),
        settings.app_secret.as_ref(),
    )?;
    crate::config::lark::validate_secret(&secret)?;
    Ok(secret)
}
