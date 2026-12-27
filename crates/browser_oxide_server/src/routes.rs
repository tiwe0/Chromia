//! Standardized REST API (`/health`, `/api/v1/...`) handlers and shared business logic.

use crate::error::{ApiError, ApiJson, ApiQuery};
use crate::presets::{resolve_preset, KNOWN_PRESETS};
use crate::types::{
    CreateInstanceApiRequest, CreateProfileRequest, DeleteProfileResponse, DestroyInstanceQuery,
    DestroyInstanceResponse, EvaluateRequest, EvaluateResponse, HealthResponse,
    ImportStateResponse, InstanceListResponse, InstanceView, NavigateRequest, NavigateResponse,
    ProfileListResponse, ProfileStateSavedResponse, ProfileView, QueryRequest, QueryResponse,
    SaveStateResponse, UpdateProfileRequest,
};
use crate::{AppState, SERVER_VERSION};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use browser_oxide::host::CreateInstanceRequest as EngineCreateInstanceRequest;
use browser_oxide::net::geo_probe::GeoProbeConfig;
use browser_oxide::net::proxy::ProxyConfig;
use browser_oxide::profile_store::{PersistedState, ProfileConfig};
use browser_oxide::stealth::generator::{GeneratedFingerprint, GeneratorConstraints};

/// Default navigation stabilization iterations when omitted by caller.
pub const DEFAULT_MAX_ITERATIONS: u8 = 5;

/// `GET /health`
pub async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let active_instances = state.instances.active_count().await;
    Json(HealthResponse {
        status: "ok".to_string(),
        version: SERVER_VERSION.to_string(),
        active_instances,
        max_instances: state.instances.max_instances(),
    })
}

/// Fallback handler returning uniform JSON `404` for unknown routes.
pub async fn not_found_fallback() -> ApiError {
    ApiError::not_found("not_found", "endpoint not found")
}

// ============================================================================
// Fingerprints helper
// ============================================================================

/// `POST /api/v1/fingerprints/generate`
pub async fn generate_fingerprint(
    State(state): State<AppState>,
    ApiJson(constraints): ApiJson<GeneratorConstraints>,
) -> Result<Json<GeneratedFingerprint>, ApiError> {
    let generator = state.generator.clone();
    let generated = tokio::task::spawn_blocking(move || generator.generate(&constraints))
        .await
        .map_err(|e| ApiError::internal(format!("generator task failed: {e}")))??;
    Ok(Json(generated))
}

// ============================================================================
// Profiles CRUD + Persisted State
// ============================================================================

/// `POST /api/v1/profiles`
pub async fn create_profile(
    State(state): State<AppState>,
    ApiJson(req): ApiJson<CreateProfileRequest>,
) -> Result<(StatusCode, Json<ProfileView>), ApiError> {
    let source_count = usize::from(req.generate.is_some())
        + usize::from(req.preset.is_some())
        + usize::from(req.fingerprint.is_some());
    if source_count > 1 {
        return Err(ApiError::bad_request(
            "conflicting_profile_sources",
            "provide at most one of 'generate', 'preset', or 'fingerprint'",
        ));
    }

    if let Some(name) = req.name.as_deref() {
        if name.trim().is_empty() {
            return Err(ApiError::bad_request(
                "invalid_config",
                "profile name cannot be empty",
            ));
        }
    }

    if let Some(proxy) = req.proxy.as_deref() {
        validate_proxy_url(proxy)?;
    }

    let generator = state.generator.clone();
    let store = state.store.clone();
    let created = tokio::task::spawn_blocking(move || -> Result<ProfileConfig, ApiError> {
        let mut config = if let Some(constraints) = req.generate {
            let gen = generator.generate(&constraints)?;
            let name = req
                .name
                .clone()
                .or_else(|| req.id.clone())
                .unwrap_or_else(|| format!("profile-{}", gen.seed));
            ProfileConfig::with_seed(name, gen.seed, gen.profile)
        } else if let Some(preset_name) = req.preset {
            let fp = resolve_preset(&preset_name).ok_or_else(|| {
                ApiError::bad_request(
                    "unknown_preset",
                    format!(
                        "unknown preset '{preset_name}'; valid presets include: {}",
                        KNOWN_PRESETS.join(", ")
                    ),
                )
            })?;
            let name = req
                .name
                .clone()
                .or_else(|| req.id.clone())
                .unwrap_or_else(|| preset_name.clone());
            ProfileConfig::from_stealth_profile(name, fp)
        } else if let Some(fp) = req.fingerprint {
            let name = req
                .name
                .clone()
                .or_else(|| req.id.clone())
                .unwrap_or_else(|| "custom-profile".to_string());
            ProfileConfig::from_stealth_profile(name, fp)
        } else {
            let gen = generator.generate(&GeneratorConstraints::default())?;
            let name = req
                .name
                .clone()
                .or_else(|| req.id.clone())
                .unwrap_or_else(|| format!("profile-{}", gen.seed));
            ProfileConfig::with_seed(name, gen.seed, gen.profile)
        };

        if let Some(id) = req.id {
            config = config.with_id(id);
        }
        if req.proxy.is_some() {
            config = config.with_proxy(req.proxy);
        }
        config = config.with_auto_calibrate_geo(req.auto_calibrate_geo);
        if req.notes.is_some() {
            config = config.with_notes(req.notes);
        }
        if !req.tags.is_empty() {
            config = config.with_tags(req.tags);
        }

        config.validate()?;
        let saved = store.create(&config)?;
        Ok(saved)
    })
    .await
    .map_err(|e| ApiError::internal(format!("profile creation task failed: {e}")))??;

    Ok((StatusCode::CREATED, Json(ProfileView::from(created))))
}

/// `GET /api/v1/profiles`
pub async fn list_profiles(
    State(state): State<AppState>,
) -> Result<Json<ProfileListResponse>, ApiError> {
    let store = state.store.clone();
    let profiles = tokio::task::spawn_blocking(move || store.list())
        .await
        .map_err(|e| ApiError::internal(format!("profile list task failed: {e}")))??;
    let views: Vec<ProfileView> = profiles.into_iter().map(ProfileView::from).collect();
    let total = views.len();
    Ok(Json(ProfileListResponse {
        profiles: views,
        total,
    }))
}

/// `GET /api/v1/profiles/{id}`
pub async fn get_profile(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ProfileView>, ApiError> {
    let store = state.store.clone();
    let profile = tokio::task::spawn_blocking(move || store.get(&id))
        .await
        .map_err(|e| ApiError::internal(format!("profile get task failed: {e}")))??;
    Ok(Json(ProfileView::from(profile)))
}

/// `PUT /api/v1/profiles/{id}`
pub async fn update_profile(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<UpdateProfileRequest>,
) -> Result<Json<ProfileView>, ApiError> {
    if let Some(Some(proxy)) = req.proxy.as_ref() {
        validate_proxy_url(proxy)?;
    }

    let store = state.store.clone();
    let updated = tokio::task::spawn_blocking(move || -> Result<ProfileConfig, ApiError> {
        let mut cfg = store.get(&id)?;
        if let Some(name) = req.name {
            if name.trim().is_empty() {
                return Err(ApiError::bad_request(
                    "invalid_config",
                    "profile name cannot be empty",
                ));
            }
            cfg.name = name;
        }
        if let Some(fp) = req.fingerprint {
            cfg.fingerprint = fp;
        }
        if let Some(proxy_opt) = req.proxy {
            cfg = cfg.with_proxy(proxy_opt);
        }
        if let Some(auto_cal) = req.auto_calibrate_geo {
            cfg.auto_calibrate_geo = auto_cal;
        }
        if let Some(notes_opt) = req.notes {
            cfg.notes = notes_opt;
        }
        if let Some(tags) = req.tags {
            cfg.tags = tags;
        }
        cfg.touch_updated_at();
        cfg.validate()?;
        let saved = store.update(&cfg)?;
        Ok(saved)
    })
    .await
    .map_err(|e| ApiError::internal(format!("profile update task failed: {e}")))??;

    Ok(Json(ProfileView::from(updated)))
}

/// `DELETE /api/v1/profiles/{id}`
pub async fn delete_profile(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DeleteProfileResponse>, ApiError> {
    let active = state.instances.list_instances().await;
    if active
        .iter()
        .any(|inst| inst.profile_id.as_deref() == Some(id.as_str()))
    {
        return Err(ApiError::conflict(
            "profile_in_use",
            format!("profile '{id}' is in use by an active instance; destroy the instance first"),
        ));
    }

    let store = state.store.clone();
    let profile_id = id.clone();
    tokio::task::spawn_blocking(move || store.delete(&profile_id))
        .await
        .map_err(|e| ApiError::internal(format!("profile delete task failed: {e}")))??;

    Ok(Json(DeleteProfileResponse {
        deleted: true,
        profile_id: id,
    }))
}

/// `GET /api/v1/profiles/{id}/state`
pub async fn get_profile_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PersistedState>, ApiError> {
    let store = state.store.clone();
    let persisted = tokio::task::spawn_blocking(move || store.load_state(&id))
        .await
        .map_err(|e| ApiError::internal(format!("profile load_state task failed: {e}")))??;
    Ok(Json(persisted))
}

/// `PUT /api/v1/profiles/{id}/state`
pub async fn put_profile_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(persisted): ApiJson<PersistedState>,
) -> Result<Json<ProfileStateSavedResponse>, ApiError> {
    let cookies = persisted.cookies.len();
    let local_storage_origins = persisted.local_storage.len();
    let indexed_db_origins = persisted.indexed_db.len();

    let store = state.store.clone();
    let profile_id = id.clone();
    tokio::task::spawn_blocking(move || store.save_state(&profile_id, &persisted))
        .await
        .map_err(|e| ApiError::internal(format!("profile save_state task failed: {e}")))??;

    Ok(Json(ProfileStateSavedResponse {
        saved: true,
        profile_id: id,
        cookies,
        local_storage_origins,
        indexed_db_origins,
    }))
}

// ============================================================================
// Instances Lifecycle & Page Control (also shared with WebSocket handlers)
// ============================================================================

/// Shared implementation for creating an instance (used by REST and WebSocket).
pub async fn create_instance_impl(
    state: &AppState,
    req: CreateInstanceApiRequest,
) -> Result<InstanceView, ApiError> {
    let source_count = usize::from(req.profile_id.is_some())
        + usize::from(req.generate.is_some())
        + usize::from(req.preset.is_some())
        + usize::from(req.fingerprint.is_some());
    if source_count > 1 {
        return Err(ApiError::bad_request(
            "conflicting_profile_sources",
            "provide at most one of 'profile_id', 'generate', 'preset', or 'fingerprint'",
        ));
    }

    if let Some(proxy) = req.proxy.as_deref() {
        validate_proxy_url(proxy)?;
    }

    let profile = if let Some(preset_name) = req.preset {
        let fp = resolve_preset(&preset_name).ok_or_else(|| {
            ApiError::bad_request(
                "unknown_preset",
                format!(
                    "unknown preset '{preset_name}'; valid presets include: {}",
                    KNOWN_PRESETS.join(", ")
                ),
            )
        })?;
        Some(fp)
    } else {
        req.fingerprint
    };

    let geo_probe = build_geo_probe_override(req.geo_probe_url, req.geo_probe_endpoints)?;

    let engine_req = EngineCreateInstanceRequest {
        instance_id: req.instance_id,
        profile_id: req.profile_id,
        profile,
        generate: req.generate,
        proxy: req.proxy,
        auto_calibrate_geo: req.auto_calibrate_geo,
        geo_probe,
        initial_state: req.initial_state,
    };

    let info = state.instances.create_instance(engine_req).await?;
    Ok(InstanceView::from(info))
}

/// Shared implementation for listing active instances.
pub async fn list_instances_impl(state: &AppState) -> InstanceListResponse {
    let list: Vec<InstanceView> = state
        .instances
        .list_instances()
        .await
        .into_iter()
        .map(InstanceView::from)
        .collect();
    let total = list.len();
    InstanceListResponse {
        instances: list,
        total,
    }
}

/// Shared implementation for fetching one instance's status/info.
pub async fn get_instance_impl(state: &AppState, id: &str) -> Result<InstanceView, ApiError> {
    let info = state.instances.instance_info(id).await?;
    Ok(InstanceView::from(info))
}

/// Shared implementation for navigating an instance.
pub async fn navigate_instance_impl(
    state: &AppState,
    id: &str,
    req: NavigateRequest,
) -> Result<NavigateResponse, ApiError> {
    let url = req.url.trim();
    if url.is_empty() {
        return Err(ApiError::bad_request("invalid_url", "url cannot be empty"));
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(ApiError::bad_request(
            "invalid_url",
            "url must start with 'http://' or 'https://'",
        ));
    }
    let max_iterations = match req.max_iterations {
        Some(0) => {
            return Err(ApiError::bad_request(
                "invalid_max_iterations",
                "max_iterations must be at least 1",
            ));
        }
        Some(n) => n,
        None => DEFAULT_MAX_ITERATIONS,
    };

    let snap = state.instances.navigate(id, url, max_iterations).await?;
    Ok(NavigateResponse::from(snap))
}

/// Shared implementation for evaluating JavaScript on an instance.
pub async fn evaluate_instance_impl(
    state: &AppState,
    id: &str,
    req: EvaluateRequest,
) -> Result<EvaluateResponse, ApiError> {
    let result = state.instances.evaluate(id, &req.script).await?;
    Ok(EvaluateResponse { result })
}

/// Shared implementation for querying a CSS selector on an instance.
pub async fn query_instance_impl(
    state: &AppState,
    id: &str,
    req: QueryRequest,
) -> Result<QueryResponse, ApiError> {
    let selector = req.selector.trim();
    if selector.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_selector",
            "selector cannot be empty",
        ));
    }
    let text = state.instances.query_text(id, selector).await?;
    Ok(QueryResponse { text })
}

/// Shared implementation for exporting live state from an instance.
pub async fn export_instance_state_impl(
    state: &AppState,
    id: &str,
) -> Result<PersistedState, ApiError> {
    let persisted = state.instances.export_state(id).await?;
    Ok(persisted)
}

/// Shared implementation for persisting live instance state to its bound profile.
pub async fn save_instance_state_impl(
    state: &AppState,
    id: &str,
) -> Result<SaveStateResponse, ApiError> {
    let info = state.instances.instance_info(id).await?;
    let profile_id = info.profile_id.ok_or_else(|| {
        ApiError::bad_request(
            "no_profile_bound",
            format!("instance '{id}' is not bound to a persistent profile"),
        )
    })?;
    let saved = state.instances.save_state(id).await?;
    Ok(SaveStateResponse {
        saved: true,
        instance_id: id.to_string(),
        profile_id,
        cookies: saved.cookies.len(),
        local_storage_origins: saved.local_storage.len(),
        indexed_db_origins: saved.indexed_db.len(),
    })
}

/// Shared implementation for importing state into a running instance.
pub async fn import_instance_state_impl(
    state: &AppState,
    id: &str,
    persisted: PersistedState,
) -> Result<ImportStateResponse, ApiError> {
    state.instances.import_state(id, persisted).await?;
    Ok(ImportStateResponse {
        imported: true,
        instance_id: id.to_string(),
    })
}

/// Shared implementation for destroying an instance with optional state persistence.
pub async fn destroy_instance_impl(
    state: &AppState,
    id: &str,
    save_state_opt: Option<bool>,
) -> Result<DestroyInstanceResponse, ApiError> {
    let info = state.instances.instance_info(id).await?;
    let has_profile = info.profile_id.is_some();
    let persist = save_state_opt.unwrap_or(true) && has_profile;
    state.instances.destroy_instance(id, persist).await?;
    Ok(DestroyInstanceResponse {
        destroyed: true,
        instance_id: id.to_string(),
        state_saved: persist,
    })
}

/// `POST /api/v1/instances`
pub async fn create_instance(
    State(state): State<AppState>,
    ApiJson(req): ApiJson<CreateInstanceApiRequest>,
) -> Result<(StatusCode, Json<InstanceView>), ApiError> {
    let view = create_instance_impl(&state, req).await?;
    Ok((StatusCode::CREATED, Json(view)))
}

/// `GET /api/v1/instances`
pub async fn list_instances(State(state): State<AppState>) -> Json<InstanceListResponse> {
    Json(list_instances_impl(&state).await)
}

/// `GET /api/v1/instances/{id}`
pub async fn get_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<InstanceView>, ApiError> {
    let view = get_instance_impl(&state, &id).await?;
    Ok(Json(view))
}

/// `POST /api/v1/instances/{id}/navigate`
pub async fn navigate_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<NavigateRequest>,
) -> Result<Json<NavigateResponse>, ApiError> {
    let resp = navigate_instance_impl(&state, &id, req).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/evaluate`
pub async fn evaluate_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<EvaluateRequest>,
) -> Result<Json<EvaluateResponse>, ApiError> {
    let resp = evaluate_instance_impl(&state, &id, req).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/query`
pub async fn query_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<QueryRequest>,
) -> Result<Json<QueryResponse>, ApiError> {
    let resp = query_instance_impl(&state, &id, req).await?;
    Ok(Json(resp))
}

/// `GET /api/v1/instances/{id}/state`
pub async fn export_instance_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PersistedState>, ApiError> {
    let resp = export_instance_state_impl(&state, &id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/state/save`
pub async fn save_instance_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<SaveStateResponse>, ApiError> {
    let resp = save_instance_state_impl(&state, &id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/state/import`
pub async fn import_instance_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(persisted): ApiJson<PersistedState>,
) -> Result<Json<ImportStateResponse>, ApiError> {
    let resp = import_instance_state_impl(&state, &id, persisted).await?;
    Ok(Json(resp))
}

/// `DELETE /api/v1/instances/{id}`
pub async fn destroy_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<DestroyInstanceQuery>,
) -> Result<Json<DestroyInstanceResponse>, ApiError> {
    let resp = destroy_instance_impl(&state, &id, query.save_state).await?;
    Ok(Json(resp))
}

// ============================================================================
// Validation helpers
// ============================================================================

fn validate_proxy_url(proxy: &str) -> Result<(), ApiError> {
    let trimmed = proxy.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_proxy",
            "proxy URL cannot be empty",
        ));
    }
    ProxyConfig::parse_optional(Some(trimmed))
        .map_err(|e| ApiError::bad_request("invalid_proxy", e.to_string()))?;
    Ok(())
}

fn build_geo_probe_override(
    geo_probe_url: Option<String>,
    geo_probe_endpoints: Option<Vec<String>>,
) -> Result<Option<GeoProbeConfig>, ApiError> {
    if let Some(endpoints) = geo_probe_endpoints {
        let cleaned: Vec<String> = endpoints
            .into_iter()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
            .collect();
        if cleaned.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_geo_probe_endpoints",
                "geo_probe_endpoints cannot be empty when specified",
            ));
        }
        for url in &cleaned {
            validate_http_url(url, "invalid_geo_probe_url")?;
        }
        let timeout = GeoProbeConfig::default().timeout;
        return Ok(Some(GeoProbeConfig::with_endpoints(cleaned, timeout)));
    }

    if let Some(url) = geo_probe_url {
        let trimmed = url.trim();
        validate_http_url(trimmed, "invalid_geo_probe_url")?;
        return Ok(Some(GeoProbeConfig::single(trimmed.to_string())));
    }

    Ok(None)
}

fn validate_http_url(url: &str, code: &'static str) -> Result<(), ApiError> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(ApiError::bad_request(
            code,
            format!("URL '{url}' must start with 'http://' or 'https://'"),
        ));
    }
    Ok(())
}
