//! `/specialists`: create post-trained specialist models, assign chats to them, and train
//! versions. The registry, dataset builder and trainer live in `biorouter::specialists`.
//!
//! # Who may do what
//!
//! - **Every write needs the user-action proof.** Assigning chats chooses what leaves for a
//!   trainer, and starting a run spends money once a live backend exists, so neither is
//!   something a model with the daemon secret may do on the person's behalf.
//! - **Assigning a chat asks [`session_reach`] first**, because the request names the chat, and
//!   then refuses anything that is not a public chat the person had. Specialists are trained and
//!   served on Baseten, a public host, so a private chat may never be assigned. The dataset
//!   builder checks the tier again when a run freezes its chats, since a chat can become private
//!   after it was assigned.
//! - **Reads list chats through [`HttpCaller::lists_session`]**: a chat that has become private
//!   is shown as private, without its name, to a caller that could not open it.

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
    Json, Router,
};
use biorouter::privacy::SessionClassification;
use biorouter::session::{SessionManager, SessionType};
use biorouter::specialists::serving::{self, SpecialistBinding};
use biorouter::specialists::{
    self, AssignedSession, Specialist, SpecialistError, SpecialistVersion, TrainingBackend,
    TrainingConfig,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::routes::errors::ErrorResponse;
use crate::routes::session_reach::{self, HttpCaller};
use crate::state::AppState;
use biorouter_server::auth::{user_action_proof, UserActionProof};

const NEEDS_PERSON: &str =
    "Only you can change a specialist, from the Biorouter app on this computer.";

fn require_person(headers: &HeaderMap) -> Result<(), ErrorResponse> {
    if user_action_proof(headers) == UserActionProof::Proven {
        Ok(())
    } else {
        Err(ErrorResponse {
            message: NEEDS_PERSON.into(),
            status: StatusCode::FORBIDDEN,
        })
    }
}

impl From<SpecialistError> for ErrorResponse {
    fn from(error: SpecialistError) -> Self {
        let status = match error {
            SpecialistError::NotFound | SpecialistError::VersionNotFound(_) => {
                StatusCode::NOT_FOUND
            }
            SpecialistError::Invalid(_) => StatusCode::BAD_REQUEST,
            SpecialistError::Conflict(_) => StatusCode::CONFLICT,
            SpecialistError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self {
            message: error.to_string(),
            status,
        }
    }
}

/// Whether an assigned chat can still train this specialist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssignedChatState {
    /// A public chat the person had: it will be used.
    Usable,
    /// The chat became private after it was assigned. It will be left out.
    Private,
    /// The chat was deleted.
    Missing,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AssignedChat {
    pub session_id: String,
    pub added_at: DateTime<Utc>,
    pub state: AssignedChatState,
    /// Withheld for a private chat the caller could not open.
    pub name: Option<String>,
    pub message_count: Option<usize>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SpecialistView {
    #[serde(flatten)]
    pub specialist: Specialist,
    pub chats: Vec<AssignedChat>,
    /// The chats a run started now would freeze, after leaving out private and deleted ones.
    pub usable_chats: usize,
    pub recommended_min_chats: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SpecialistOptions {
    pub base_models: Vec<String>,
    pub default_base_model: String,
    pub backends: Vec<BackendOption>,
    pub default_config: TrainingConfig,
    pub recommended_min_chats: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BackendOption {
    pub id: TrainingBackend,
    pub label: String,
    pub available: bool,
    /// Why the backend cannot be chosen, when it cannot.
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateSpecialistRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub base_model: Option<String>,
    /// Chats to assign at once (optional).
    #[serde(default)]
    pub session_ids: Vec<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateSpecialistRequest {
    pub name: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetSpecialistChatsRequest {
    pub session_ids: Vec<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct StartSpecialistChatRequest {
    /// A new, empty chat (from `POST /agent/start`) to make a specialist chat.
    pub session_id: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct StartTrainingRequest {
    pub backend: Option<TrainingBackend>,
    pub config: Option<TrainingConfig>,
}

async fn view(
    manager: &SessionManager,
    caller: &HttpCaller,
    specialist: Specialist,
) -> SpecialistView {
    let mut chats = Vec::with_capacity(specialist.sessions.len());
    for AssignedSession {
        session_id,
        added_at,
    } in &specialist.sessions
    {
        let chat = match manager.get_session(session_id, false).await {
            Ok(session) => {
                let private = session.privacy_tier != SessionClassification::Public;
                let visible = caller.lists_session(session.privacy_tier);
                AssignedChat {
                    session_id: session_id.clone(),
                    added_at: *added_at,
                    state: if private {
                        AssignedChatState::Private
                    } else {
                        AssignedChatState::Usable
                    },
                    name: visible.then(|| session.name.clone()),
                    message_count: visible.then_some(session.message_count),
                    updated_at: visible.then_some(session.updated_at),
                }
            }
            Err(_) => AssignedChat {
                session_id: session_id.clone(),
                added_at: *added_at,
                state: AssignedChatState::Missing,
                name: None,
                message_count: None,
                updated_at: None,
            },
        };
        chats.push(chat);
    }
    let usable_chats = chats
        .iter()
        .filter(|c| c.state == AssignedChatState::Usable)
        .count();
    SpecialistView {
        specialist,
        chats,
        usable_chats,
        recommended_min_chats: specialists::RECOMMENDED_MIN_SESSIONS,
    }
}

/// Check the chats being newly assigned: the reach gate on each, then public and the person's.
/// Chats already assigned are not re-checked here; the run's dataset builder does that.
async fn admit_chats(
    manager: &SessionManager,
    headers: &HeaderMap,
    already: &[AssignedSession],
    requested: &[String],
) -> Result<(), ErrorResponse> {
    for id in requested {
        if already.iter().any(|s| &s.session_id == id) {
            continue;
        }
        session_reach::session_reach(manager, id, headers).await?;
        let session = manager
            .get_session(id, false)
            .await
            .map_err(|_| ErrorResponse {
                message: "One of those chats no longer exists.".into(),
                status: StatusCode::NOT_FOUND,
            })?;
        if session.privacy_tier != SessionClassification::Public {
            return Err(ErrorResponse {
                message: format!(
                    "\u{201c}{}\u{201d} is private, and specialists train on Baseten, a public \
                     host. Only public chats can be assigned.",
                    session.name
                ),
                status: StatusCode::CONFLICT,
            });
        }
        if session.session_type != SessionType::User {
            return Err(ErrorResponse {
                message: "Only chats you had can train a specialist.".into(),
                status: StatusCode::CONFLICT,
            });
        }
    }
    Ok(())
}

#[utoipa::path(
    get,
    path = "/specialists/options",
    responses((status = 200, description = "OK", body = SpecialistOptions))
)]
pub async fn specialist_options() -> Json<SpecialistOptions> {
    Json(SpecialistOptions {
        base_models: specialists::BASE_MODELS
            .iter()
            .map(|m| m.to_string())
            .collect(),
        default_base_model: specialists::DEFAULT_BASE_MODEL.into(),
        backends: vec![
            BackendOption {
                id: TrainingBackend::Simulated,
                label: "Simulated (this computer)".into(),
                available: true,
                unavailable_reason: None,
            },
            BackendOption {
                id: TrainingBackend::BasetenLoops,
                label: "Baseten Loops".into(),
                available: false,
                unavailable_reason: Some(
                    "Live training on Baseten Loops is not connected in this build.".into(),
                ),
            },
        ],
        default_config: TrainingConfig::default(),
        recommended_min_chats: specialists::RECOMMENDED_MIN_SESSIONS,
    })
}

#[utoipa::path(
    get,
    path = "/specialists",
    responses((status = 200, description = "OK", body = Vec<SpecialistView>))
)]
pub async fn list_specialists(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Json<Vec<SpecialistView>> {
    let caller = session_reach::http_caller(&headers).await;
    let manager = state.session_manager();
    let mut out = Vec::new();
    for specialist in specialists::store().list() {
        out.push(view(manager, &caller, specialist).await);
    }
    Json(out)
}

#[utoipa::path(
    get,
    path = "/specialists/{id}",
    params(("id" = String, Path, description = "The specialist id")),
    responses((status = 200, description = "OK", body = SpecialistView), (status = 404, description = "Not found"))
)]
pub async fn get_specialist(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<SpecialistView>, ErrorResponse> {
    let caller = session_reach::http_caller(&headers).await;
    let specialist = specialists::store().get(&id)?;
    Ok(Json(
        view(state.session_manager(), &caller, specialist).await,
    ))
}

#[utoipa::path(
    post,
    path = "/specialists",
    request_body = CreateSpecialistRequest,
    responses((status = 200, description = "OK", body = SpecialistView), (status = 400, description = "Invalid request"), (status = 403, description = "Needs the person, or the chat is out of reach"), (status = 409, description = "Conflict"))
)]
pub async fn create_specialist(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<CreateSpecialistRequest>,
) -> Result<Json<SpecialistView>, ErrorResponse> {
    require_person(&headers)?;
    let manager = state.session_manager();
    admit_chats(manager, &headers, &[], &request.session_ids).await?;
    let store = specialists::store();
    let mut specialist = store.create(
        &request.name,
        &request.description,
        request.base_model.as_deref(),
    )?;
    if !request.session_ids.is_empty() {
        specialist = store.set_sessions(&specialist.id, &request.session_ids)?;
    }
    let caller = session_reach::http_caller(&headers).await;
    Ok(Json(view(manager, &caller, specialist).await))
}

#[utoipa::path(
    patch,
    path = "/specialists/{id}",
    params(("id" = String, Path, description = "The specialist id")),
    request_body = UpdateSpecialistRequest,
    responses((status = 200, description = "OK", body = SpecialistView), (status = 403, description = "Needs the person, or the chat is out of reach"), (status = 404, description = "Not found"), (status = 409, description = "Conflict"))
)]
pub async fn update_specialist(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<UpdateSpecialistRequest>,
) -> Result<Json<SpecialistView>, ErrorResponse> {
    require_person(&headers)?;
    let specialist = specialists::store().rename(
        &id,
        request.name.as_deref(),
        request.description.as_deref(),
    )?;
    let caller = session_reach::http_caller(&headers).await;
    Ok(Json(
        view(state.session_manager(), &caller, specialist).await,
    ))
}

#[utoipa::path(
    delete,
    path = "/specialists/{id}",
    params(("id" = String, Path, description = "The specialist id")),
    responses((status = 204, description = "Deleted"), (status = 403, description = "Needs the person, or the chat is out of reach"), (status = 404, description = "Not found"), (status = 409, description = "Conflict"))
)]
pub async fn delete_specialist(
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ErrorResponse> {
    require_person(&headers)?;
    specialists::store().delete(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    put,
    path = "/specialists/{id}/chats",
    params(("id" = String, Path, description = "The specialist id")),
    request_body = SetSpecialistChatsRequest,
    responses((status = 200, description = "OK", body = SpecialistView), (status = 403, description = "Needs the person, or the chat is out of reach"), (status = 404, description = "Not found"), (status = 409, description = "Conflict"))
)]
pub async fn set_specialist_chats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<SetSpecialistChatsRequest>,
) -> Result<Json<SpecialistView>, ErrorResponse> {
    require_person(&headers)?;
    let store = specialists::store();
    let current = store.get(&id)?;
    let manager = state.session_manager();
    admit_chats(manager, &headers, &current.sessions, &request.session_ids).await?;
    let specialist = store.set_sessions(&id, &request.session_ids)?;
    let caller = session_reach::http_caller(&headers).await;
    Ok(Json(view(manager, &caller, specialist).await))
}

#[utoipa::path(
    post,
    path = "/specialists/{id}/train",
    params(("id" = String, Path, description = "The specialist id")),
    request_body = StartTrainingRequest,
    responses((status = 200, description = "OK", body = SpecialistVersion), (status = 400, description = "Invalid request"), (status = 403, description = "Needs the person, or the chat is out of reach"), (status = 404, description = "Not found"), (status = 409, description = "Conflict"))
)]
pub async fn start_specialist_training(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<StartTrainingRequest>,
) -> Result<Json<SpecialistVersion>, ErrorResponse> {
    require_person(&headers)?;
    let store = specialists::store();
    let version = store.queue_version(
        &id,
        request.backend.unwrap_or(TrainingBackend::Simulated),
        request.config.unwrap_or_default(),
    )?;
    specialists::trainer::spawn(store, state.session_manager().clone(), id, version.version);
    Ok(Json(version))
}

#[utoipa::path(
    post,
    path = "/specialists/{id}/versions/{version}/cancel",
    params(("id" = String, Path, description = "The specialist id"), ("version" = u32, Path, description = "The version number")),
    responses((status = 200, description = "OK", body = SpecialistVersion), (status = 403, description = "Needs the person, or the chat is out of reach"), (status = 404, description = "Not found"))
)]
pub async fn cancel_specialist_training(
    headers: HeaderMap,
    Path((id, version)): Path<(String, u32)>,
) -> Result<Json<SpecialistVersion>, ErrorResponse> {
    require_person(&headers)?;
    Ok(Json(specialists::store().cancel(&id, version)?))
}

#[utoipa::path(
    post,
    path = "/specialists/{id}/versions/{version}/chat",
    params(("id" = String, Path, description = "The specialist id"), ("version" = u32, Path, description = "The version number")),
    request_body = StartSpecialistChatRequest,
    responses(
        (status = 200, description = "The chat now talks to this version through the stand-in", body = SpecialistBinding),
        (status = 400, description = "The version is not ready, or the chat is not empty"),
        (status = 403, description = "Needs the person, or the chat is out of reach"),
        (status = 404, description = "Not found")
    )
)]
/// Make a new, empty chat a specialist chat: freeze the stand-in block (examples from the
/// version's chats that are public now) onto it. The chat keeps the model it was started on.
pub async fn start_specialist_chat(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, version)): Path<(String, u32)>,
    Json(request): Json<StartSpecialistChatRequest>,
) -> Result<Json<SpecialistBinding>, ErrorResponse> {
    require_person(&headers)?;
    let manager = state.session_manager();
    session_reach::session_reach(manager, &request.session_id, &headers).await?;
    let specialist = specialists::store().get(&id)?;
    let bad_request = |error: anyhow::Error| ErrorResponse {
        message: error.to_string(),
        status: StatusCode::BAD_REQUEST,
    };
    let binding = serving::build_binding(manager, &specialist, version)
        .await
        .map_err(bad_request)?;
    serving::bind(manager, &request.session_id, &binding)
        .await
        .map_err(bad_request)?;
    Ok(Json(binding))
}

pub fn routes(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/specialists/options", get(specialist_options))
        .route(
            "/specialists",
            get(list_specialists).post(create_specialist),
        )
        .route(
            "/specialists/{id}",
            get(get_specialist)
                .patch(update_specialist)
                .delete(delete_specialist),
        )
        .route("/specialists/{id}/chats", put(set_specialist_chats))
        .route("/specialists/{id}/train", post(start_specialist_training))
        .route(
            "/specialists/{id}/versions/{version}/cancel",
            post(cancel_specialist_training),
        )
        .route(
            "/specialists/{id}/versions/{version}/chat",
            post(start_specialist_chat),
        )
        .with_state(state)
}
