//! Reads the settings, connects to Postgres, S3 and the sign-in provider, and serves.

use std::sync::Arc;

use asset_host_core::Limits;
use asset_host_server::{MIGRATOR, Settings, build};
use axum::http::HeaderName;
use clap::Parser;
use mbr_auth_axum::AuthState;
use mbr_auth_providers::{ProviderLoadError, auth_providers};
use mbr_blob_s3::{S3BlobStore, S3Config};
use mbr_config::{
    ConfigError, Exit, Lookup, ProcessEnv, StartError, StartResult,
    args::{DatabaseArgs, ListenArgs},
};
use mbr_health::HealthChecks;
use mbr_server::{HealthRoutes, ServeOptions, serve_with, shutdown_signal};
use mbr_store_postgres::{PgStore, StoreError};
use mbr_telemetry::TelemetryConfig;
use tokio::net::TcpListener;
use url::Url;

const ROLE: &str = "OIDC_ROLE_REQUIRED";

/// Stores pictures and serves them publicly. The sign-in provider (`OIDC_*`) and the storage
/// (`S3_*`) are set in the environment; see docs/guides/self-hosting.md.
#[derive(Parser)]
#[command(name = "asset-host", version, about)]
struct Cli {
    #[command(flatten)]
    listen: ListenArgs,
    #[command(flatten)]
    database: DatabaseArgs,
    /// Where people reach this host, for instance https://assets.example.org
    #[arg(long, env = "PUBLIC_ORIGIN", value_name = "URL")]
    public_origin: Url,
    /// Let anyone who can sign in upload, when no role is required
    #[arg(long, env = "ANYONE_MAY_UPLOAD", default_value_t = false, action = clap::ArgAction::Set)]
    anyone_may_upload: bool,
    /// Allow a connection to a database on another machine without TLS
    #[arg(long, env = "DATABASE_ALLOW_PLAINTEXT", default_value_t = false, action = clap::ArgAction::Set)]
    database_allow_plaintext: bool,
    /// The largest file, in MiB
    #[arg(long, env = "MAX_UPLOAD_MIB", default_value_t = 50, value_parser = clap::value_parser!(u64).range(1..=1024))]
    max_upload_mib: u64,
    /// The largest picture, in millions of pixels. Checking one takes 4 bytes for each pixel
    #[arg(long, env = "MAX_MEGAPIXELS", default_value_t = 100, value_parser = clap::value_parser!(u64).range(1..=1000))]
    max_megapixels: u64,
    /// The header in which your proxy gives the caller's address, for instance cf-connecting-ip.
    /// Only set it when every request comes through that proxy
    #[arg(long, env = "CLIENT_IP_HEADER", value_name = "NAME")]
    client_ip_header: Option<HeaderName>,
}

#[auth_providers(oidc(preset = generic))]
struct Providers;

#[tokio::main]
async fn main() -> Exit {
    run(Cli::parse(), &ProcessEnv).await.into()
}

/// Many providers let anyone make an account, so who may upload has to be a decision.
fn decided_who_uploads(anyone: bool, role: Option<&str>) -> Result<(), ConfigError> {
    if anyone || role.is_some_and(|r| !r.trim().is_empty()) {
        return Ok(());
    }
    Err(ConfigError::invalid(ROLE, "set the role that may upload, or ANYONE_MAY_UPLOAD=true"))
}

async fn run(cli: Cli, env: &ProcessEnv) -> StartResult {
    decided_who_uploads(cli.anyone_may_upload, env.get(ROLE).as_deref())?;
    let telemetry = TelemetryConfig::from_env("ASSET_HOST")
        .into_builder()
        .service_name(env!("CARGO_PKG_NAME"))
        .service_version(env!("CARGO_PKG_VERSION"))
        .finish();
    let guard = mbr_telemetry::init(telemetry);

    let database = PgStore::builder(cli.database.into_config()?)
        .migrator(&MIGRATOR)
        .danger_plaintext(cli.database_allow_plaintext)
        .connect()
        .await
        .map_err(|e| match e {
            StoreError::Config(_) | StoreError::MigrationDrift { .. } => StartError::other(e),
            e => StartError::dependency("postgres", e),
        })?;
    let blobs = S3Config::from_env().and_then(S3BlobStore::connect).map_err(StartError::other)?;
    let providers = Providers::from_lookup(env, &cli.public_origin).await.map_err(|e| match e {
        ProviderLoadError::Discovery { .. } => StartError::dependency("sign-in provider", e),
        e => StartError::other(e),
    })?;

    let settings = Settings {
        origin: cli.public_origin.clone(),
        limits: Limits { bytes: cli.max_upload_mib * 1024 * 1024, pixels: cli.max_megapixels * 1_000_000 },
        caller_header: cli.client_ip_header,
    };
    let sign_in = AuthState::builder(cli.public_origin).providers(providers);
    let service =
        build(settings, database.pool().clone(), Arc::new(blobs.clone()), sign_in).await.map_err(StartError::Other)?;
    tokio::spawn(service.keep_tidy());

    let address = cli.listen.socket_addr();
    let listener =
        TcpListener::bind(address).await.map_err(|e| StartError::dependency(format!("address {address}"), e))?;
    tracing::info!(%address, "listening");
    let checks = HealthChecks::new().hard("postgres", database).hard("s3", blobs);
    let auth = service.auth;
    let options = ServeOptions::from_env()?
        .health(HealthRoutes::new(checks))
        .telemetry(guard)
        .on_shutdown(move || auth.shutdown());
    serve_with(listener, service.router, shutdown_signal(), options).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::decided_who_uploads;

    #[test]
    fn who_may_upload_has_to_be_decided() {
        assert!(decided_who_uploads(false, None).is_err());
        assert!(decided_who_uploads(false, Some(" ")).is_err());
        assert!(decided_who_uploads(false, Some("uploader")).is_ok());
        assert!(decided_who_uploads(true, None).is_ok());
    }
}
