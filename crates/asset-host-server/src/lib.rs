//! The asset host's HTTP service: public reads, uploads, sign-in and the remote MCP server.

mod assets;
mod http;
mod mcp;
mod pages;
mod signin;
mod waiting;

use std::{error::Error, net::SocketAddr, sync::Arc, time::Duration};

use asset_host_core::Limits;
use axum::{
    Router,
    extract::ConnectInfo,
    http::{HeaderName, StatusCode, request::Parts},
};
use mbr_auth_axum::{AuthState, AuthStateBuilder, RoutePaths};
use mbr_auth_core::MemoryAuthStore;
use mbr_auth_server::{AuthorizationServer, mcp::McpApp};
use mbr_auth_store_postgres::PgGrantStore;
use mbr_blob_core::BlobStoreDyn;
use mbr_mcp_http::HttpConfig;
use mbr_server_layers::{Hardening, Key, KeyExtractor, RateLimitConfig, RateLimitLayer, SameOriginForMutations};
use mbr_store_postgres::{Migrator, migrate};
use sqlx::PgPool;
use tower_http::{limit::RequestBodyLimitLayer, timeout::TimeoutLayer};
use url::Url;

pub use assets::{About, Asset, Assets, Generated, Person, Problem};

/// The tables for assets. The sign-in grants bring their own.
pub static MIGRATOR: Migrator = migrate!();

const READ: &str = "assets:read";
const WRITE: &str = "assets:write";

/// Requests without a file are small and quick.
const LARGEST_REQUEST: usize = 1024 * 1024;
const LONGEST_REQUEST: Duration = Duration::from_secs(30);
/// Uploads also have a limit on each pause.
const LONGEST_UPLOAD: Duration = Duration::from_secs(600);
/// For what anyone can ask without having signed in. Many people can share one address.
const KNOCKS: RateLimitConfig = RateLimitConfig::new(2.0, 60);
const SWEEP_EVERY: Duration = Duration::from_secs(900);

#[derive(Debug, Clone)]
pub struct Settings {
    /// Where people reach the host, for instance `https://assets.example.org`.
    pub origin: Url,
    pub limits: Limits,
    /// The header in which a trusted proxy gives the caller's address.
    pub caller_header: Option<HeaderName>,
}

pub struct Service {
    pub router: Router,
    pub auth: AuthState,
    authz: Arc<AuthorizationServer>,
}

impl Service {
    /// Clears out what's left of sign-ins and grants that have ended, for as long as it runs.
    pub fn keep_tidy(&self) -> impl Future<Output = ()> + Send + 'static {
        let authz = self.authz.clone();
        async move {
            let mut every = tokio::time::interval(SWEEP_EVERY);
            loop {
                every.tick().await;
                if let Err(e) = authz.sweep().await {
                    tracing::warn!(error = %e, "couldn't clear out old grants");
                }
            }
        }
    }
}

/// Puts the service together. `sign_in` has the providers people can sign in with.
pub async fn build(
    settings: Settings,
    pool: PgPool,
    blobs: Arc<dyn BlobStoreDyn>,
    sign_in: AuthStateBuilder,
) -> Result<Service, Box<dyn Error + Send + Sync>> {
    let Settings { origin, limits, caller_header } = settings;
    let host = origin.host_str().ok_or("the origin needs a host")?.to_owned();
    let grants = PgGrantStore::new(pool.clone());
    grants.migrate().await?;

    let api = origin.join("/api")?;
    let authz = Arc::new(
        AuthorizationServer::builder(origin.clone(), origin.join("/mcp")?)
            .resource(api.clone())
            .default_scope(READ, "See your assets")
            .scope(WRITE, "Upload assets for you, and change or delete the ones you have")
            .includes([READ])
            .consent(pages::Ask(origin.clone()))
            .store(grants)
            .finish()?,
    );
    let auth = sign_in
        .stores(
            Arc::new(MemoryAuthStore::new()).into(),
            Arc::new(MemoryAuthStore::new()).into(),
            Arc::new(waiting::Waiting::default()).into(),
        )
        .routes(RoutePaths::new("/auth").post_logout_redirect("/"))
        .finish()?;

    let assets = Assets::new(pool, blobs, origin.clone(), limits);
    let desk = assets.clone();
    let mcp = McpApp::builder(&authz)
        .server("/mcp", move || mcp::Desk::new(desk.clone()))
        .http_config(
            HttpConfig::default().allowed_hosts([host]).allowed_origins([origin.origin().ascii_serialization()]),
        )
        .finish()?;

    let small = Router::new()
        .merge(http::listing(assets.clone()).route_layer(authz.require_scope(READ)).route_layer(authz.bearer(&api)))
        .merge(http::changes(assets.clone()).route_layer(authz.require_scope(WRITE)).route_layer(authz.bearer(&api)))
        .merge(mcp)
        .merge(signin::sign_in(auth.clone(), &origin))
        .merge(pages::pages(auth.clone(), authz.clone()))
        .merge(http::public(assets.clone()))
        .layer(RequestBodyLimitLayer::new(LARGEST_REQUEST))
        .layer(TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, LONGEST_REQUEST));
    let router = small
        .merge(http::upload(assets.clone()).route_layer(authz.require_scope(WRITE)).route_layer(authz.bearer(&api)))
        .merge(http::by_ticket(assets))
        .layer(RateLimitLayer::new(KNOCKS).with_key(Stranger(caller_header)));
    let router = Hardening::new()
        .body_limit(None)
        .timeout(Some(LONGEST_UPLOAD))
        .cors(None)
        .origin_policy(Some(Arc::new(SameOriginForMutations { require_json: false, exempt_paths: Vec::new() })))
        .apply(router);
    Ok(Service { router, auth, authz })
}

/// Who asks for something that doesn't need a token. Everything else has no limit here.
#[derive(Clone)]
struct Stranger(Option<HeaderName>);

impl KeyExtractor for Stranger {
    fn key(&self, parts: &Parts) -> Option<Key> {
        let path = parts.uri.path();
        let open = ["/auth/", "/oauth/register", "/oauth/authorize", "/u/"].iter().any(|p| path.starts_with(p));
        if !open {
            return None;
        }
        if let Some(name) = &self.0 {
            return Some(parts.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("unknown").into());
        }
        let ConnectInfo(address) = parts.extensions.get::<ConnectInfo<SocketAddr>>()?;
        Some(address.ip().to_string().into())
    }
}
