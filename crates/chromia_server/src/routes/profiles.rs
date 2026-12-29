//! Profile CRUD and persisted-state REST handlers (`/api/v1/profiles/...`).

use crate::AppState;
use crate::error::{ApiError, ApiJson};
use crate::presets::{KNOWN_PRESETS, resolve_preset};
use crate::routes::validate_proxy_url;
use crate::types::{
    CreateProfileRequest, DeleteProfileResponse, ProfileListResponse, ProfileStateSavedResponse,
    ProfileView, UpdateProfileRequest,
};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chromia::profile_store::{PersistedState, ProfileConfig};
use chromia::stealth::generator::GeneratorConstraints;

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

    if let Some(name) = req.name.as_deref()
        && name.trim().is_empty()
    {
        return Err(ApiError::bad_request(
            "invalid_config",
            "profile name cannot be empty",
        ));
    }

    if let Some(proxy) = req.proxy.as_deref() {
        validate_proxy_url(proxy)?;
    }

    let generator = state.generator.clone();
    let store = state.store.clone();
    let created = tokio::task::spawn_blocking(move || -> Result<ProfileConfig, ApiError> {
        let mut config = if let Some(constraints) = req.generate {
            let generated = generator.generate(&constraints)?;
            let name = req
                .name
                .clone()
                .or_else(|| req.id.clone())
                .unwrap_or_else(|| format!("profile-{}", generated.seed));
            ProfileConfig::with_seed(name, generated.seed, generated.profile)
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
            let generated = generator.generate(&GeneratorConstraints::default())?;
            let name = req
                .name
                .clone()
                .or_else(|| req.id.clone())
                .unwrap_or_else(|| format!("profile-{}", generated.seed));
            ProfileConfig::with_seed(name, generated.seed, generated.profile)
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
    if let Some(name) = req.name.as_deref()
        && name.trim().is_empty()
    {
        return Err(ApiError::bad_request(
            "invalid_config",
            "profile name cannot be empty",
        ));
    }
    if let Some(Some(proxy)) = req.proxy.as_ref() {
        validate_proxy_url(proxy)?;
    }

    let store = state.store.clone();
    let updated = tokio::task::spawn_blocking(move || -> Result<ProfileConfig, ApiError> {
        let saved = store.update_with(&id, |cfg| {
            if let Some(name) = req.name {
                cfg.name = name;
            }
            if let Some(mut fp) = req.fingerprint {
                if req.proxy.is_none() {
                    // Preserve the stored unredacted proxy when `proxy` is omitted so
                    // echoing a redacted `ProfileView` never clobbers `fingerprint.proxy`
                    // with literal `"***"`.
                    fp.proxy = cfg.proxy.clone();
                }
                cfg.fingerprint = fp;
            }
            if let Some(proxy_opt) = req.proxy {
                cfg.fingerprint.proxy = proxy_opt.clone();
                cfg.proxy = proxy_opt;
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
            Ok(())
        })?;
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
    if state.instances.is_profile_in_use(&id).await {
        return Err(ApiError::conflict(
            "profile_in_use",
            format!(
                "profile '{id}' is in use by an active or launching instance; destroy the instance first"
            ),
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
