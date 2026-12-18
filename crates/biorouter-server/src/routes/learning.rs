//! Continuous learning for one chat (docs/design/baseten-loops/).
//!
//! | Route | Gate |
//! |---|---|
//! | `GET /sessions/{id}/learning` | [`session_reach`] |
//! | `PUT /sessions/{id}/learning` | [`session_reach`], then the user-action proof, then "not a subagent" |
//! | `POST /sessions/{id}/learning/actions` | the same as `PUT` |
//!
//! Turning learning on makes a chat a training source, which is the person's
//! decision, never an agent's: the writes take the same proof the decision
//! settings do. Learning is off for every chat until a write turns it on.
//!
//! [`session_reach`]: crate::routes::session_reach::session_reach

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use biorouter::learning::{coordinator, LearningStore, LearningView};
use biorouter::session::{Session, SessionType};
use biorouter_server::auth::{user_action_proof, UserActionProof};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::state::AppState;

pub const LEARNING_NEEDS_USER: &str = "Turning continuous learning on or off, or operating it, \
     is the user's decision: it makes this chat's turns training data. This request carried no \
     proof that it came from the person at the keyboard, so nothing was changed. Ask the user \
     to do it from the chat's Learning panel.";
pub const LEARNING_KEY_MISSING: &str = "Biorouter cannot confirm that this change came from you: \
     the app that started it was meant to hand it a key for that, and none arrived. Nothing was \
     changed. Restarting Biorouter repairs this.";
pub const LEARNING_NOT_FOR_SUBAGENTS: &str = "Continuous learning is for chats a person drives; \
     a subagent's chat cannot be a training source.";

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LearningSettingsRequest {
    pub enabled: bool,
    pub paused: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LearningAction {
    /// Settle uncertain steps as failed; they are never replayed.
    ReconcileUncertain,
    /// Requeue failed steps that failed before anything could have trained.
    RetryFailed,
    /// Test control: the next step runs a deliberately invalid objective.
    ArmInvalidObjective,
    DisarmInvalidObjective,
    /// Deactivate every remote resource this feature owns for the chat.
    StopRemoteResources,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LearningActionRequest {
    pub action: LearningAction,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningActionResponse {
    /// One sentence saying what the action did.
    pub message: String,
    pub view: LearningView,
}

fn plain(status: StatusCode, message: impl Into<String>) -> Response {
    (status, message.into()).into_response()
}

fn internal(error: anyhow::Error) -> Response {
    tracing::warn!("learning route failed: {error:#}");
    plain(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The learning store could not be read or written.",
    )
}

/// The reach gate first, before anything about the chat is read.
async fn reach_chat(
    state: &AppState,
    session_id: &str,
    headers: &HeaderMap,
) -> Result<Session, Response> {
    if !crate::routes::session::is_valid_session_id(session_id) {
        return Err(plain(
            StatusCode::BAD_REQUEST,
            "That is not a chat id: it must be 1 to 128 letters, digits, `-` or `_`.",
        ));
    }
    let manager = state.session_manager();
    crate::routes::session_reach::session_reach(manager, session_id, headers)
        .await
        .map_err(IntoResponse::into_response)?;
    match manager.get_session(session_id, false).await {
        Ok(session) => Ok(session),
        Err(error) if error.to_string().contains("not found") => Err(plain(
            StatusCode::NOT_FOUND,
            "There is no chat with that id.",
        )),
        Err(error) => Err(internal(error)),
    }
}

fn write_refusal(session: &Session, headers: &HeaderMap) -> Option<Response> {
    match user_action_proof(headers) {
        UserActionProof::Proven => {}
        UserActionProof::Unproven => {
            return Some(plain(StatusCode::FORBIDDEN, LEARNING_NEEDS_USER))
        }
        UserActionProof::NoKeyInstalled
            if biorouter_server::launch::expected_a_user_action_key() =>
        {
            return Some(plain(StatusCode::FORBIDDEN, LEARNING_KEY_MISSING))
        }
        UserActionProof::NoKeyInstalled => {}
    }
    (session.session_type == SessionType::SubAgent)
        .then(|| plain(StatusCode::FORBIDDEN, LEARNING_NOT_FOR_SUBAGENTS))
}

fn driver_label(session: &Session) -> String {
    match (&session.provider_name, &session.model_config) {
        (Some(provider), Some(model)) => format!("{provider}/{}", model.model_name),
        (Some(provider), None) => provider.clone(),
        (None, Some(model)) => model.model_name.clone(),
        (None, None) => String::new(),
    }
}

async fn view(state: &AppState, session_id: &str) -> Result<LearningView, Response> {
    LearningStore::new(state.session_manager())
        .view(session_id, coordinator::backend_info().await)
        .await
        .map_err(internal)
}

#[utoipa::path(
    get,
    path = "/sessions/{session_id}/learning",
    tag = "learning",
    params(("session_id" = String, Path, description = "The chat whose learning state to read")),
    responses(
        (status = 200, description = "The chat's learning state: settings, jobs, lineages, routes", body = LearningView),
        (status = 400, description = "Invalid session id (plain text)"),
        (status = 401, description = "Unauthorized - Invalid or missing API key"),
        (status = 403, description = "Refused by a privacy boundary (plain text)"),
        (status = 404, description = "Session not found (plain text)"),
        (status = 500, description = "Internal server error")
    ),
    security(("api_key" = []))
)]
pub async fn get_learning(
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(refusal) = reach_chat(&state, &session_id, &headers).await {
        return refusal;
    }
    match view(&state, &session_id).await {
        Ok(view) => Json(view).into_response(),
        Err(response) => response,
    }
}

#[utoipa::path(
    put,
    path = "/sessions/{session_id}/learning",
    tag = "learning",
    params(("session_id" = String, Path, description = "The chat to turn learning on, off, or pause")),
    request_body = LearningSettingsRequest,
    responses(
        (status = 200, description = "The chat's learning state after the change", body = LearningView),
        (status = 400, description = "Invalid session id or body (plain text)"),
        (status = 401, description = "Unauthorized - Invalid or missing API key"),
        (status = 403, description = "Out of reach, no proof of the person, or a subagent's chat (plain text)"),
        (status = 404, description = "Session not found (plain text)"),
        (status = 500, description = "Internal server error")
    ),
    security(("api_key" = []))
)]
pub async fn put_learning(
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<LearningSettingsRequest>,
) -> Response {
    let session = match reach_chat(&state, &session_id, &headers).await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    if let Some(refusal) = write_refusal(&session, &headers) {
        return refusal;
    }
    let store = LearningStore::new(state.session_manager());
    if let Err(error) = store
        .configure(&session_id, request.enabled, request.paused)
        .await
    {
        return internal(error);
    }
    if request.enabled {
        // The first epoch's decision is made when learning starts, before turn 1.
        match store.snapshot(&session_id).await {
            Ok(snapshot) if snapshot.completed_turns == 0 => {
                if let Err(error) = store
                    .decide_route(&session_id, 1, &driver_label(&session))
                    .await
                {
                    return internal(error);
                }
            }
            Ok(_) => {}
            Err(error) => return internal(error),
        }
        coordinator::notify();
    }
    match view(&state, &session_id).await {
        Ok(view) => Json(view).into_response(),
        Err(response) => response,
    }
}

#[utoipa::path(
    post,
    path = "/sessions/{session_id}/learning/actions",
    tag = "learning",
    params(("session_id" = String, Path, description = "The chat whose learning to operate")),
    request_body = LearningActionRequest,
    responses(
        (status = 200, description = "What the action did, and the state after it", body = LearningActionResponse),
        (status = 400, description = "Invalid session id or body (plain text)"),
        (status = 401, description = "Unauthorized - Invalid or missing API key"),
        (status = 403, description = "Out of reach, no proof of the person, or a subagent's chat (plain text)"),
        (status = 404, description = "Session not found (plain text)"),
        (status = 500, description = "Internal server error")
    ),
    security(("api_key" = []))
)]
pub async fn post_learning_action(
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<LearningActionRequest>,
) -> Response {
    let session = match reach_chat(&state, &session_id, &headers).await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    if let Some(refusal) = write_refusal(&session, &headers) {
        return refusal;
    }
    let store = LearningStore::new(state.session_manager());
    let message = match request.action {
        LearningAction::ReconcileUncertain => {
            store
                .reconcile_uncertain(&session_id)
                .await
                .map(|count| match count {
                    0 => "No uncertain steps to reconcile.".to_string(),
                    count => format!(
                        "Settled {count} uncertain step(s) as failed. They were not replayed."
                    ),
                })
        }
        LearningAction::RetryFailed => store.retry_failed(&session_id).await.map(|count| {
            coordinator::notify();
            match count {
                0 => "No failed steps can be retried safely.".to_string(),
                count => format!("Requeued {count} step(s) that failed before training."),
            }
        }),
        LearningAction::ArmInvalidObjective => store
            .arm_invalid_objective(&session_id, true)
            .await
            .map(|()| "The next step will run a deliberately invalid objective.".to_string()),
        LearningAction::DisarmInvalidObjective => store
            .arm_invalid_objective(&session_id, false)
            .await
            .map(|()| "The invalid-objective test control is off.".to_string()),
        LearningAction::StopRemoteResources => Ok(
            "The simulated backend owns no remote resources, so there was nothing to stop."
                .to_string(),
        ),
    };
    let message = match message {
        Ok(message) => message,
        Err(error) => return internal(error),
    };
    match view(&state, &session_id).await {
        Ok(view) => Json(LearningActionResponse { message, view }).into_response(),
        Err(response) => response,
    }
}

pub fn routes(state: Arc<AppState>) -> Router {
    Router::new()
        .route(
            "/sessions/{session_id}/learning",
            get(get_learning).put(put_learning),
        )
        .route(
            "/sessions/{session_id}/learning/actions",
            post(post_learning_action),
        )
        .with_state(state)
}
