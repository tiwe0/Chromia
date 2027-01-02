//! Standardized HTTP REST, WebSocket, and Chrome DevTools Protocol (CDP)
//! control plane server for Chromia.
//!
//! Exposes a clean, versioned `/api/v1` REST API, `/ws` / `/ws/instances/{id}`
//! WebSocket JSON-RPC protocol, and browser-level multiplexed CDP endpoints
//! (`/json/*`, `/devtools/browser`, `/devtools/page/{target_id}`, and
//! `/cdp/instances/{id}`) backed by [`FsProfileStore`], [`FingerprintGenerator`],
//! and [`InstanceManager`].

pub mod auth;
pub mod cdp;
pub mod config;
#[cfg(feature = "debug")]
pub mod debug_ui;
pub mod error;
pub mod presets;
pub mod routes;
pub mod types;
pub mod types_locator;
pub mod ws;
mod ws_files;
mod ws_frames;
mod ws_interact;
mod ws_locator;
mod ws_network;

use crate::auth::{AuthConfig, require_bearer_auth};
pub use crate::config::{CliAction, ConfigError, ServerConfig};
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware;
use axum::routing::{delete, get, post};
use axum::serve::ListenerExt;
use chromia::host::InstanceManager;
use chromia::net::geo_probe::GeoProbeConfig;
use chromia::net::proxy::ProxyConfig;
use chromia::profile_store::{FsProfileStore, ProfileStoreError};
use chromia::stealth::generator::FingerprintGenerator;
use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::future::Future;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;

/// Crate package version exposed by `GET /health` and WebSocket `ping`.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Startup and runtime errors returned by [`AppState::from_config`] and [`serve`].
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("failed to initialize profile store: {0}")]
    ProfileStore(#[from] ProfileStoreError),
    #[error("server I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Shared control-plane state cloned across axum request and WebSocket handlers.
#[derive(Clone)]
pub struct AppState {
    pub store: Arc<FsProfileStore>,
    pub instances: InstanceManager,
    pub generator: Arc<FingerprintGenerator>,
    pub auth: AuthConfig,
    pub config: Arc<ServerConfig>,
    cdp_browser_id: Arc<str>,
    cdp_private_instances: Arc<RwLock<HashSet<String>>>,
    shutdown_tx: Arc<watch::Sender<bool>>,
}

static CDP_BROWSER_ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn generate_cdp_browser_id() -> Arc<str> {
    let seq = CDP_BROWSER_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut h1 = RandomState::new().build_hasher();
    h1.write_u64(seq);
    h1.write_u64(nanos);
    let hi = h1.finish();
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(hi ^ 0x9e37_79b9_7f4a_7c15);
    h2.write_u64(std::process::id() as u64);
    let lo = h2.finish();
    Arc::from(format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        (hi >> 32) as u32,
        ((hi >> 16) & 0xffff) as u16,
        (hi & 0x0fff) as u16,
        (((lo >> 48) & 0x3fff) | 0x8000) as u16,
        lo & 0x0000_ffff_ffff_ffff,
    ))
}

impl AppState {
    /// Initializes [`AppState`] from a [`ServerConfig`], opening the on-disk
    /// [`FsProfileStore`], configuring [`InstanceManager`], and preparing the
    /// default Bayesian [`FingerprintGenerator`].
    pub fn from_config(config: ServerConfig) -> Result<Self, ServerError> {
        let store = FsProfileStore::open(&config.data_dir)?;
        let mut instances = InstanceManager::with_fs_store(config.max_instances, store.clone());
        if !config.geo_probe_endpoints.is_empty() {
            let timeout = GeoProbeConfig::default().timeout;
            instances = instances.with_default_geo_probe(GeoProbeConfig::with_endpoints(
                config.geo_probe_endpoints.clone(),
                timeout,
            ));
        }

        let auth = AuthConfig::new(config.api_token.clone());
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);

        Ok(Self {
            store: Arc::new(store),
            instances,
            generator: Arc::new(FingerprintGenerator::default_bayesian()),
            auth,
            config: Arc::new(config),
            cdp_browser_id: generate_cdp_browser_id(),
            cdp_private_instances: Arc::new(RwLock::new(HashSet::new())),
            shutdown_tx: Arc::new(shutdown_tx),
        })
    }

    /// Stable synthetic browser target ID exposed by `/json/version` and
    /// `Target.getTargetInfo` for this server instance.
    pub fn cdp_browser_id(&self) -> &str {
        &self.cdp_browser_id
    }

    pub(crate) fn mark_cdp_private_instance(&self, instance_id: &str) {
        self.cdp_private_instances
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(instance_id.to_string());
    }

    pub(crate) fn unmark_cdp_private_instance(&self, instance_id: &str) {
        self.cdp_private_instances
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(instance_id);
    }

    pub(crate) fn is_cdp_private_instance(&self, instance_id: &str) -> bool {
        self.cdp_private_instances
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(instance_id)
    }

    /// Returns the optional server-wide default proxy configured via CLI/env/system.
    pub fn default_proxy(&self) -> Option<&ProxyConfig> {
        self.config.default_proxy.as_ref()
    }

    /// Subscribes to server shutdown notifications (used by WebSocket tasks to close cleanly).
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Signals all connected WebSocket sessions to close and destroys/persists active instances.
    pub async fn shutdown(&self) -> usize {
        let _ = self.shutdown_tx.send(true);
        self.instances.destroy_all(true).await
    }
}

/// Builds the full [`axum::Router`] with REST routes, WebSocket routes, optional Bearer
/// authentication middleware, CORS headers, request tracing, and uniform JSON 404 fallback.
pub fn build_router(state: AppState) -> Router {
    let public_routes = Router::new().route("/health", get(routes::health));

    #[cfg(feature = "debug")]
    let public_routes = public_routes
        .route("/ui", get(debug_ui::serve_index))
        .route("/ui/", get(debug_ui::serve_index))
        .route("/ui/assets/{file}", get(debug_ui::serve_asset));

    let protected_routes = Router::new()
        // Fingerprints helper
        .route(
            "/api/v1/fingerprints/generate",
            post(routes::generate_fingerprint),
        )
        // Profiles CRUD & state
        .route(
            "/api/v1/profiles",
            post(routes::create_profile).get(routes::list_profiles),
        )
        .route(
            "/api/v1/profiles/{id}",
            get(routes::get_profile)
                .put(routes::update_profile)
                .delete(routes::delete_profile),
        )
        .route(
            "/api/v1/profiles/{id}/state",
            get(routes::get_profile_state).put(routes::put_profile_state),
        )
        // Instances lifecycle & page control
        .route(
            "/api/v1/instances",
            post(routes::create_instance).get(routes::list_instances),
        )
        .route(
            "/api/v1/instances/{id}",
            get(routes::get_instance).delete(routes::destroy_instance),
        )
        .route(
            "/api/v1/instances/{id}/navigate",
            post(routes::navigate_instance),
        )
        .route(
            "/api/v1/instances/{id}/evaluate",
            post(routes::evaluate_instance),
        )
        .route("/api/v1/instances/{id}/query", post(routes::query_instance))
        .route("/api/v1/instances/{id}/click", post(routes::click_instance))
        .route("/api/v1/instances/{id}/type", post(routes::type_instance))
        .route(
            "/api/v1/instances/{id}/scroll",
            post(routes::scroll_instance),
        )
        .route(
            "/api/v1/instances/{id}/wait_for",
            post(routes::wait_for_instance),
        )
        .route("/api/v1/instances/{id}/hover", post(routes::hover_instance))
        .route("/api/v1/instances/{id}/press", post(routes::press_instance))
        .route(
            "/api/v1/instances/{id}/select_option",
            post(routes::select_option_instance),
        )
        .route(
            "/api/v1/instances/{id}/set_input_files",
            post(routes::set_input_files_instance).layer(DefaultBodyLimit::max(
                routes::MAX_SET_INPUT_FILES_HTTP_BODY_BYTES,
            )),
        )
        .route(
            "/api/v1/instances/{id}/downloads",
            get(routes::list_downloads).delete(routes::clear_downloads),
        )
        .route(
            "/api/v1/instances/{id}/wait_for_download",
            post(routes::wait_for_download),
        )
        .route(
            "/api/v1/instances/{id}/frames",
            get(routes::list_frames_instance),
        )
        .route(
            "/api/v1/instances/{id}/network/rules",
            get(routes::get_network_rules).put(routes::set_network_rules),
        )
        .route(
            "/api/v1/instances/{id}/network/captured",
            get(routes::get_captured_responses),
        )
        .route(
            "/api/v1/instances/{id}/wait_for_response",
            post(routes::wait_for_response),
        )
        .route(
            "/api/v1/instances/{id}/network/ws/captured",
            get(routes::get_captured_ws_frames),
        )
        .route(
            "/api/v1/instances/{id}/wait_for_ws_frame",
            post(routes::wait_for_ws_frame),
        )
        .route(
            "/api/v1/instances/{id}/network/stats",
            get(routes::get_network_stats),
        )
        .route(
            "/api/v1/instances/{id}/network/cache",
            delete(routes::clear_network_cache),
        )
        .route(
            "/api/v1/instances/{id}/request",
            post(routes::api_request_instance),
        )
        .route(
            "/api/v1/instances/{id}/state",
            get(routes::export_instance_state),
        )
        .route(
            "/api/v1/instances/{id}/state/save",
            post(routes::save_instance_state),
        )
        .route(
            "/api/v1/instances/{id}/state/import",
            post(routes::import_instance_state),
        )
        // Multi-tab lifecycle & tab-scoped page control
        .route(
            "/api/v1/instances/{id}/tabs",
            get(routes::list_tabs).post(routes::create_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}",
            get(routes::get_tab).delete(routes::close_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/activate",
            post(routes::activate_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/navigate",
            post(routes::navigate_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/evaluate",
            post(routes::evaluate_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/query",
            post(routes::query_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/click",
            post(routes::click_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/type",
            post(routes::type_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/scroll",
            post(routes::scroll_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/wait_for",
            post(routes::wait_for_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/hover",
            post(routes::hover_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/press",
            post(routes::press_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/select_option",
            post(routes::select_option_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/set_input_files",
            post(routes::set_input_files_tab).layer(DefaultBodyLimit::max(
                routes::MAX_SET_INPUT_FILES_HTTP_BODY_BYTES,
            )),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/frames",
            get(routes::list_frames_tab),
        );

    let protected_routes = routes::locator::mount_locator_routes(protected_routes);

    #[cfg(feature = "debug")]
    let protected_routes = protected_routes
        .route(
            "/api/v1/instances/{id}/diagnostics",
            get(routes::debug::get_instance_diagnostics),
        )
        .route(
            "/api/v1/instances/{id}/preview",
            get(routes::debug::get_instance_preview),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/diagnostics",
            get(routes::debug::get_tab_diagnostics),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/preview",
            get(routes::debug::get_tab_preview),
        );

    let protected_routes = protected_routes
        // WebSocket control protocol
        .route("/ws", get(ws::ws_multiplex_handler))
        .route("/ws/instances/{id}", get(ws::ws_instance_handler))
        // Chrome DevTools Protocol (CDP) HTTP discovery & WebSocket endpoints
        .route("/json", get(cdp::http_json_list))
        .route("/json/", get(cdp::http_json_list))
        .route("/json/list", get(cdp::http_json_list))
        .route("/json/list/", get(cdp::http_json_list))
        .route("/json/version", get(cdp::http_json_version))
        .route("/json/version/", get(cdp::http_json_version))
        .route("/json/new", get(cdp::http_json_new).put(cdp::http_json_new))
        .route("/json/close/{target_id}", get(cdp::http_json_close))
        .route("/json/activate/{target_id}", get(cdp::http_json_activate))
        .route("/devtools/browser", get(cdp::ws_browser_handler))
        .route("/devtools/browser/{id}", get(cdp::ws_browser_handler))
        .route("/devtools/page/{target_id}", get(cdp::ws_page_handler))
        .route("/cdp/instances/{id}", get(cdp::ws_instance_cdp_handler))
        .route_layer(middleware::from_fn_with_state(
            state.auth.clone(),
            require_bearer_auth,
        ));

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let trace_layer = TraceLayer::new_for_http().make_span_with(|req: &axum::http::Request<_>| {
        // Log only method + path (never query string) so WS `?token=<secret>`
        // credentials cannot leak into server logs.
        tracing::info_span!(
            "http_request",
            method = %req.method(),
            path = %req.uri().path(),
            version = ?req.version(),
        )
    });

    Router::new()
        .merge(public_routes)
        .merge(protected_routes)
        .fallback(routes::not_found_fallback)
        .layer(trace_layer)
        .layer(cors)
        .with_state(state)
}

/// Binds `config.bind_addr` and runs the server until Ctrl-C / SIGTERM, auto-persisting
/// and destroying all active browser instances on shutdown.
pub async fn serve(config: ServerConfig) -> Result<(), ServerError> {
    let bind_addr = config.bind_addr;
    let state = AppState::from_config(config)?;
    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let proxy_log = state
        .default_proxy()
        .map(ProxyConfig::redacted_url)
        .unwrap_or_else(|| "none".to_string());
    tracing::info!(
        "chromia-manager v{} listening on http://{} (data_dir={}, max_instances={}, nav_timeout_ms={:?}, default_proxy={}, auth={})",
        SERVER_VERSION,
        local_addr,
        state.config.data_dir.display(),
        state.config.max_instances,
        state.config.default_nav_timeout_ms,
        proxy_log,
        if state.auth.is_enabled() {
            "bearer"
        } else {
            "disabled"
        }
    );
    serve_on_listener(listener, state, shutdown_signal()).await
}

/// Serves the control plane on a pre-bound [`TcpListener`] with a caller-supplied shutdown future.
///
/// Automatically signals open WebSocket sessions to close and persists/destroys all active
/// browser instances once the shutdown future resolves.
pub async fn serve_on_listener<F>(
    listener: TcpListener,
    state: AppState,
    shutdown: F,
) -> Result<(), ServerError>
where
    F: Future<Output = ()> + Send + 'static,
{
    let router = build_router(state.clone());
    let shutdown_tx = state.shutdown_tx.clone();
    let graceful = async move {
        shutdown.await;
        tracing::info!("shutdown signal received; closing WebSocket sessions");
        let _ = shutdown_tx.send(true);
    };

    // The system would hold small messages back until the client has confirmed the
    // one before. On Linux that took 80 ms for each navigation over CDP.
    let listener = listener.tap_io(|stream| {
        if let Err(error) = stream.set_nodelay(true) {
            tracing::debug!("small messages may be held back: {error}");
        }
    });
    let serve_result = axum::serve(listener, router)
        .with_graceful_shutdown(graceful)
        .await;

    let destroyed = state.shutdown().await;
    tracing::info!(
        "graceful shutdown complete; persisted and destroyed {} active instance(s)",
        destroyed
    );

    serve_result?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!("failed to install Ctrl-C handler: {err}");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(err) => {
                tracing::error!("failed to install SIGTERM handler: {err}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
