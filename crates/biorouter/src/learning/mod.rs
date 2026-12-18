//! Opt-in continuous learning for a chat (docs/design/baseten-loops/).
//!
//! The pieces, in the order a turn meets them:
//!
//! 1. [`LearningStore::record_turn`]: a completed, user-initiated turn in an
//!    enabled chat becomes ONE durable job (the outbox), with an evidence
//!    snapshot of that turn and the model that served it.
//! 2. [`assessment`]: the driver (the chat's own model, so no new privacy
//!    crossing) infers a scenario, an outcome, a revision of the previous
//!    turn's outcome, and a generated objective. A deterministic heuristic
//!    stands in when the driver cannot answer, and says so.
//! 3. [`coordinator`]: one background task claims ready jobs, resolves the
//!    scenario's lineage, and hands the step to the Python worker, which runs
//!    the generated objective inside the Docker isolation boundary.
//! 4. Routing records a decision before turns 1, 11, 21, ... ; a specialist is
//!    only a candidate once its checkpoint can actually serve.
//!
//! The only backend wired in this prototype is `simulated`: it executes the
//! generated objective for real (isolation, gradients, validation) but its
//! optimizer step and checkpoints are local records, not Baseten resources.

pub mod assessment;
pub mod coordinator;

use std::collections::BTreeMap;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use utoipa::ToSchema;

use crate::session::SessionManager;

pub const BASE_MODEL: &str = "Qwen/Qwen3.8-27B";
pub const ROUTE_EPOCH_TURNS: u64 = 10;
/// Per-message text kept in a job's evidence snapshot.
const EVIDENCE_TEXT_LIMIT: usize = 4000;
/// Messages kept per turn in the evidence snapshot.
const EVIDENCE_MESSAGE_LIMIT: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnSource {
    User,
    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LearningJob {
    pub turn_id: String,
    pub ordinal: u64,
    pub status: JobStatus,
    pub message_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LearningSnapshot {
    pub enabled: bool,
    pub paused: bool,
    pub completed_turns: u64,
    pub jobs: Vec<LearningJob>,
}

impl LearningSnapshot {
    pub fn next_route_turn(&self) -> u64 {
        next_route_turn(self.completed_turns)
    }
}

pub fn next_route_turn(completed_turns: u64) -> u64 {
    completed_turns.div_ceil(ROUTE_EPOCH_TURNS) * ROUTE_EPOCH_TURNS + 1
}

pub fn is_route_boundary(turn_ordinal: u64) -> bool {
    turn_ordinal > 0 && (turn_ordinal - 1).is_multiple_of(ROUTE_EPOCH_TURNS)
}

/// One message of a turn, as the learning pipeline sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceMessage {
    /// `user`, `assistant` or `tool`.
    pub role: String,
    pub text: String,
    /// Tool names this message called, when it called any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

/// Build the evidence snapshot of one turn from its messages.
pub fn evidence_from_messages(
    messages: &[crate::conversation::message::Message],
) -> Vec<EvidenceMessage> {
    use crate::conversation::message::MessageContent;
    let mut evidence = Vec::new();
    for message in messages.iter().filter(|message| message.is_agent_visible()) {
        let tools: Vec<String> = message
            .content
            .iter()
            .filter_map(|content| match content {
                MessageContent::ToolRequest(request) => request
                    .tool_call
                    .as_ref()
                    .ok()
                    .map(|call| call.name.to_string()),
                _ => None,
            })
            .collect();
        let text = truncate(&message.as_concat_text(), EVIDENCE_TEXT_LIMIT);
        let role = if message.is_tool_response() {
            "tool"
        } else if matches!(message.role, rmcp::model::Role::User) {
            "user"
        } else {
            "assistant"
        };
        if text.trim().is_empty() && tools.is_empty() && role != "tool" {
            continue;
        }
        evidence.push(EvidenceMessage {
            role: role.to_string(),
            text,
            tools,
        });
    }
    if evidence.len() > EVIDENCE_MESSAGE_LIMIT {
        // Keep the request and the end of the loop, which carries the answer.
        let tail = evidence.split_off(evidence.len() - (EVIDENCE_MESSAGE_LIMIT - 1));
        evidence.truncate(1);
        evidence.extend(tail);
    }
    evidence
}

fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", text.get(..end).unwrap_or_default())
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// What the learning pipeline records about a completed turn.
pub struct TurnRecord<'a> {
    pub session_id: &'a str,
    pub turn_id: &'a str,
    pub message_ids: &'a [String],
    pub evidence: &'a [EvidenceMessage],
    /// `provider/model` that served the turn.
    pub served_by: &'a str,
}

// ----------------------------------------------------------------------------
// The view the desktop reads (`GET /sessions/{id}/learning`).
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningStage {
    pub stage: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeRevision {
    pub version: u32,
    pub outcome: String,
    pub rationale: String,
    /// The turn whose assessment wrote this version (a later turn, for a
    /// delayed-feedback revision).
    pub revised_by_turn: String,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningJobView {
    pub turn_id: String,
    pub ordinal: u64,
    pub status: JobStatus,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub served_by: Option<String>,
    /// The user's request, shortened.
    pub request_preview: Option<String>,
    pub tool_calls: u32,
    /// `pending`, `driver` or `heuristic`.
    pub assessment_source: String,
    pub assessment_note: Option<String>,
    pub scenario: Option<String>,
    pub scenario_description: Option<String>,
    pub rubric: Option<String>,
    /// The newest outcome version, after any delayed-feedback revision.
    pub outcome: Option<String>,
    pub outcome_rationale: Option<String>,
    pub revisions: Vec<OutcomeRevision>,
    pub objective_summary: Option<String>,
    pub objective_source: Option<String>,
    pub objective_hash: Option<String>,
    /// True when a test control replaced the generated objective.
    pub objective_injected: bool,
    pub lineage_id: Option<String>,
    pub lineage_step: Option<u64>,
    pub loss: Option<f64>,
    pub metrics: BTreeMap<String, f64>,
    pub checkpoint_id: Option<String>,
    pub backend: Option<String>,
    pub error: Option<String>,
    pub retryable: bool,
    pub stages: Vec<LearningStage>,
    pub assessment_input_tokens: Option<i64>,
    pub assessment_output_tokens: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningCheckpointView {
    pub id: String,
    pub step: u64,
    pub turn_id: String,
    pub session_id: String,
    pub created_at: i64,
    pub loss: Option<f64>,
    /// Whether an inference endpoint can serve this checkpoint. Simulated
    /// checkpoints never can.
    pub serving_ready: bool,
    pub backend: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningLineageView {
    pub id: String,
    pub scenario: String,
    pub description: Option<String>,
    pub base_model: String,
    pub created_at: i64,
    pub steps: u64,
    pub latest_checkpoint: Option<String>,
    pub backend: String,
    /// Turns in THIS chat that trained this lineage.
    pub turns_from_this_chat: u64,
    pub checkpoints: Vec<LearningCheckpointView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningRouteCandidate {
    pub id: String,
    pub label: String,
    pub eligible: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningRouteView {
    /// The first turn this decision serves (1, 11, 21, ...).
    pub effective_turn: u64,
    pub driver: String,
    pub decided_by: String,
    pub rationale: String,
    pub candidates: Vec<LearningRouteCandidate>,
    pub decided_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningCounts {
    pub queued: u64,
    pub running: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub uncertain: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningBackendInfo {
    /// `simulated` is the only backend this prototype wires.
    pub name: String,
    pub label: String,
    /// True only for a backend that provisions paid remote resources.
    pub live: bool,
    pub worker_ready: bool,
    pub isolation_ready: bool,
    /// Plain sentences: what is missing, what is simulated.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningResourceView {
    pub kind: String,
    pub id: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LearningView {
    pub enabled: bool,
    pub paused: bool,
    pub completed_turns: u64,
    pub next_route_turn: u64,
    pub route_epoch_turns: u64,
    pub base_model: String,
    pub invalid_objective_armed: bool,
    pub backend: LearningBackendInfo,
    pub driver: Option<LearningRouteView>,
    pub routes: Vec<LearningRouteView>,
    pub counts: LearningCounts,
    pub jobs: Vec<LearningJobView>,
    pub lineages: Vec<LearningLineageView>,
    /// Remote resources this feature owns for the chat. Always empty on the
    /// simulated backend, which owns none.
    pub resources: Vec<LearningResourceView>,
}

/// What a finished worker step reports.
#[derive(Debug, Clone, Default)]
pub struct StepResult {
    pub loss: f64,
    pub metrics: BTreeMap<String, f64>,
    pub checkpoint_id: String,
}

/// What the coordinator needs to run one claimed job.
#[derive(Debug, Clone)]
pub struct ClaimedJob {
    pub session_id: String,
    pub turn_id: String,
    pub ordinal: u64,
    pub evidence: Vec<EvidenceMessage>,
    pub assessment: Option<assessment::Assessment>,
}

pub struct LearningStore<'a> {
    manager: &'a SessionManager,
}

impl<'a> LearningStore<'a> {
    pub fn new(manager: &'a SessionManager) -> Self {
        Self { manager }
    }

    async fn pool(&self) -> Result<&SqlitePool> {
        let pool = self.manager.storage().pool().await?;
        // A read, so the daemon's 3-second coordinator tick and the panel's
        // polling never take SQLite's write lock once the schema exists.
        let present: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'learning_routes')
                  + (SELECT COUNT(*) FROM pragma_table_info('learning_sessions') WHERE name = 'invalid_objective_next')",
        )
        .fetch_one(pool)
        .await?;
        if present == 2 {
            return Ok(pool);
        }
        for statement in SCHEMA {
            sqlx::query(statement).execute(pool).await?;
        }
        ensure_column(
            pool,
            "learning_sessions",
            "invalid_objective_next",
            "INTEGER NOT NULL DEFAULT 0",
        )
        .await?;
        Ok(pool)
    }

    pub async fn configure(&self, session_id: &str, enabled: bool, paused: bool) -> Result<()> {
        sqlx::query(
            "INSERT INTO learning_sessions(session_id, enabled, paused)
             VALUES (?, ?, ?)
             ON CONFLICT(session_id) DO UPDATE SET enabled = excluded.enabled, paused = excluded.paused",
        )
        .bind(session_id)
        .bind(enabled)
        .bind(paused)
        .execute(self.pool().await?)
        .await?;
        Ok(())
    }

    pub async fn snapshot(&self, session_id: &str) -> Result<LearningSnapshot> {
        let mut transaction = self.pool().await?.begin().await?;
        let settings = sqlx::query(
            "SELECT enabled, paused, completed_turns FROM learning_sessions WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(settings) = settings else {
            return Ok(LearningSnapshot::default());
        };
        let jobs = sqlx::query(
            "SELECT turn_id, ordinal, status, message_ids FROM learning_jobs
             WHERE session_id = ? ORDER BY ordinal",
        )
        .bind(session_id)
        .fetch_all(&mut *transaction)
        .await?
        .into_iter()
        .map(|row| {
            let status: String = row.try_get("status")?;
            Ok(LearningJob {
                turn_id: row.try_get("turn_id")?,
                ordinal: u64::try_from(row.try_get::<i64, _>("ordinal")?)?,
                status: parse_status(&status)?,
                message_ids: serde_json::from_str(&row.try_get::<String, _>("message_ids")?)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
        let snapshot = LearningSnapshot {
            enabled: settings.try_get("enabled")?,
            paused: settings.try_get("paused")?,
            completed_turns: u64::try_from(settings.try_get::<i64, _>("completed_turns")?)?,
            jobs,
        };
        transaction.commit().await?;
        Ok(snapshot)
    }

    /// Schedule one logical job; paused sessions keep capturing but workers must not claim them.
    pub async fn enqueue(
        &self,
        session_id: &str,
        turn_id: &str,
        source: TurnSource,
        outcome: TurnOutcome,
        message_ids: &[String],
    ) -> Result<bool> {
        Ok(self
            .enqueue_with(session_id, turn_id, source, outcome, message_ids, None)
            .await?
            .is_some())
    }

    /// [`Self::enqueue`] plus the evidence snapshot, in the same transaction.
    /// Returns the turn's ordinal when a job was scheduled.
    async fn enqueue_with(
        &self,
        session_id: &str,
        turn_id: &str,
        source: TurnSource,
        outcome: TurnOutcome,
        message_ids: &[String],
        step: Option<(&[EvidenceMessage], &str)>,
    ) -> Result<Option<u64>> {
        if source != TurnSource::User || outcome != TurnOutcome::Completed {
            return Ok(None);
        }
        if turn_id.is_empty() || turn_id.len() > 128 {
            bail!("Learning turn id must contain 1 to 128 bytes");
        }
        if message_ids.is_empty() || message_ids.iter().any(String::is_empty) {
            bail!("Learning jobs require persisted message ids");
        }
        let mut transaction = self.pool().await?.begin().await?;
        // Acquire SQLite's write lock before reading the counter or checking for duplicates.
        let ordinal = sqlx::query_scalar::<_, i64>(
            "UPDATE learning_sessions SET completed_turns = completed_turns + 1
             WHERE session_id = ? AND enabled = 1
               AND NOT EXISTS(SELECT 1 FROM learning_jobs WHERE session_id = ? AND turn_id = ?)
             RETURNING completed_turns",
        )
        .bind(session_id)
        .bind(session_id)
        .bind(turn_id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(ordinal) = ordinal else {
            transaction.commit().await?;
            return Ok(None);
        };
        sqlx::query(
            "INSERT INTO learning_jobs(session_id, turn_id, ordinal, message_ids) VALUES (?, ?, ?, ?)",
        )
        .bind(session_id)
        .bind(turn_id)
        .bind(ordinal)
        .bind(serde_json::to_string(message_ids)?)
        .execute(&mut *transaction)
        .await?;
        let (evidence, served_by) = step.unwrap_or((&[], ""));
        sqlx::query(
            "INSERT INTO learning_steps(session_id, turn_id, created_at, served_by, evidence, stages)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(session_id)
        .bind(turn_id)
        .bind(now_ms())
        .bind((!served_by.is_empty()).then_some(served_by))
        .bind(serde_json::to_string(evidence)?)
        .bind(serde_json::to_string(&[LearningStage {
            stage: "queued".into(),
            at: now_ms(),
            detail: None,
        }])?)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Some(u64::try_from(ordinal)?))
    }

    /// Record a completed human turn: one job, its evidence, and, when this
    /// turn closes a routing epoch, the decision for the next one.
    pub async fn record_turn(&self, record: TurnRecord<'_>) -> Result<Option<u64>> {
        let ordinal = self
            .enqueue_with(
                record.session_id,
                record.turn_id,
                TurnSource::User,
                TurnOutcome::Completed,
                record.message_ids,
                Some((record.evidence, record.served_by)),
            )
            .await?;
        if let Some(ordinal) = ordinal {
            if ordinal.is_multiple_of(ROUTE_EPOCH_TURNS) {
                self.decide_route(record.session_id, ordinal + 1, record.served_by)
                    .await?;
            }
        }
        Ok(ordinal)
    }

    pub async fn claim_next(&self, session_id: &str) -> Result<Option<String>> {
        let turn_id = sqlx::query_scalar(
            "UPDATE learning_jobs SET status = 'running'
             WHERE session_id = ? AND turn_id = (
                SELECT turn_id FROM learning_jobs WHERE session_id = ? AND status = 'queued'
                ORDER BY ordinal LIMIT 1
             ) AND EXISTS(
                SELECT 1 FROM learning_sessions
                WHERE session_id = ? AND enabled = 1 AND paused = 0
             ) AND NOT EXISTS(
                SELECT 1 FROM learning_jobs WHERE session_id = ? AND status IN ('running', 'uncertain')
             ) RETURNING turn_id",
        )
        .bind(session_id)
        .bind(session_id)
        .bind(session_id)
        .bind(session_id)
        .fetch_optional(self.pool().await?)
        .await?;
        Ok(turn_id)
    }

    /// Claim the session's next job once its assessment has landed, so a job
    /// never trains on an objective the driver has not written yet.
    pub async fn claim_next_ready(&self, session_id: &str) -> Result<Option<ClaimedJob>> {
        let pool = self.pool().await?;
        let ready: Option<i64> = sqlx::query_scalar(
            "SELECT s.assessment IS NOT NULL FROM learning_jobs j
             JOIN learning_steps s ON s.session_id = j.session_id AND s.turn_id = j.turn_id
             WHERE j.session_id = ? AND j.status = 'queued' ORDER BY j.ordinal LIMIT 1",
        )
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
        if ready != Some(1) {
            return Ok(None);
        }
        let Some(turn_id) = self.claim_next(session_id).await? else {
            return Ok(None);
        };
        let row = sqlx::query(
            "SELECT j.ordinal, s.evidence, s.assessment FROM learning_jobs j
             JOIN learning_steps s ON s.session_id = j.session_id AND s.turn_id = j.turn_id
             WHERE j.session_id = ? AND j.turn_id = ?",
        )
        .bind(session_id)
        .bind(&turn_id)
        .fetch_one(pool)
        .await?;
        sqlx::query(
            "UPDATE learning_steps SET started_at = ? WHERE session_id = ? AND turn_id = ?",
        )
        .bind(now_ms())
        .bind(session_id)
        .bind(&turn_id)
        .execute(pool)
        .await?;
        self.push_stage(session_id, &turn_id, "claimed", None)
            .await?;
        Ok(Some(ClaimedJob {
            session_id: session_id.to_string(),
            turn_id,
            ordinal: u64::try_from(row.try_get::<i64, _>("ordinal")?)?,
            evidence: serde_json::from_str(&row.try_get::<String, _>("evidence")?)
                .unwrap_or_default(),
            assessment: row
                .try_get::<Option<String>, _>("assessment")?
                .and_then(|text| serde_json::from_str(&text).ok()),
        }))
    }

    pub async fn settle(&self, session_id: &str, turn_id: &str, status: JobStatus) -> Result<()> {
        let wire_status = match status {
            JobStatus::Succeeded => "succeeded",
            JobStatus::Failed => "failed",
            JobStatus::Uncertain => "uncertain",
            JobStatus::Queued | JobStatus::Running => {
                bail!("A running learning job needs a terminal outcome")
            }
        };
        let result = sqlx::query(
            "UPDATE learning_jobs SET status = ? WHERE session_id = ? AND turn_id = ? AND status = 'running'",
        )
        .bind(wire_status)
        .bind(session_id)
        .bind(turn_id)
        .execute(self.pool().await?)
        .await?;
        if result.rows_affected() != 1 {
            bail!("Learning job is not running");
        }
        Ok(())
    }

    /// A crashed worker might already have submitted an optimizer step. Never replay it blindly.
    pub async fn mark_interrupted(&self) -> Result<u64> {
        let pool = self.pool().await?;
        let interrupted: Vec<(String, String)> = sqlx::query_as(
            "SELECT session_id, turn_id FROM learning_jobs WHERE status = 'running'",
        )
        .fetch_all(pool)
        .await?;
        let affected =
            sqlx::query("UPDATE learning_jobs SET status = 'uncertain' WHERE status = 'running'")
                .execute(pool)
                .await?
                .rows_affected();
        for (session_id, turn_id) in interrupted {
            sqlx::query(
                "UPDATE learning_steps SET error = COALESCE(error, ?) WHERE session_id = ? AND turn_id = ?",
            )
            .bind("The daemon stopped while this step was running. Whether the optimizer step landed is unknown, so it is not replayed.")
            .bind(&session_id)
            .bind(&turn_id)
            .execute(pool)
            .await?;
            self.push_stage(&session_id, &turn_id, "interrupted", None)
                .await?;
        }
        Ok(affected)
    }

    // ------------------------------------------------------------------
    // Assessment, progress and results.
    // ------------------------------------------------------------------

    /// Store the driver's (or the heuristic's) assessment of a turn, and the
    /// revision it makes to the previous turn's outcome. Revisions append a
    /// version; nothing earlier is rewritten.
    pub async fn set_assessment(
        &self,
        session_id: &str,
        turn_id: &str,
        assessment: &assessment::Assessment,
        usage: Option<(i64, i64)>,
    ) -> Result<()> {
        let pool = self.pool().await?;
        let updated = sqlx::query(
            "UPDATE learning_steps SET assessment = ?, assessment_input_tokens = ?, assessment_output_tokens = ?
             WHERE session_id = ? AND turn_id = ? AND assessment IS NULL",
        )
        .bind(serde_json::to_string(assessment)?)
        .bind(usage.map(|(input, _)| input))
        .bind(usage.map(|(_, output)| output))
        .bind(session_id)
        .bind(turn_id)
        .execute(pool)
        .await?;
        if updated.rows_affected() == 0 {
            return Ok(());
        }
        self.add_revision(
            session_id,
            turn_id,
            &assessment.outcome,
            &assessment.outcome_rationale,
            turn_id,
        )
        .await?;
        if let Some(revision) = &assessment.previous_turn_revision {
            let previous: Option<String> = sqlx::query_scalar(
                "SELECT turn_id FROM learning_jobs WHERE session_id = ? AND ordinal = (
                    SELECT ordinal - 1 FROM learning_jobs WHERE session_id = ? AND turn_id = ?)",
            )
            .bind(session_id)
            .bind(session_id)
            .bind(turn_id)
            .fetch_optional(pool)
            .await?;
            if let Some(previous) = previous {
                self.add_revision(
                    session_id,
                    &previous,
                    &revision.outcome,
                    &revision.rationale,
                    turn_id,
                )
                .await?;
            }
        }
        let label = format!("{} · {}", assessment.source.as_str(), assessment.scenario);
        self.push_stage(session_id, turn_id, "assessed", Some(&label))
            .await?;
        Ok(())
    }

    async fn add_revision(
        &self,
        session_id: &str,
        turn_id: &str,
        outcome: &str,
        rationale: &str,
        revised_by: &str,
    ) -> Result<()> {
        let pool = self.pool().await?;
        let latest: Option<(i64, String)> = sqlx::query_as(
            "SELECT version, outcome FROM learning_outcome_revisions
             WHERE session_id = ? AND turn_id = ? ORDER BY version DESC LIMIT 1",
        )
        .bind(session_id)
        .bind(turn_id)
        .fetch_optional(pool)
        .await?;
        // A delayed revision that says what the turn already says adds nothing.
        if latest
            .as_ref()
            .is_some_and(|(_, current)| current == outcome)
            && revised_by != turn_id
        {
            return Ok(());
        }
        let version = latest.map(|(version, _)| version + 1).unwrap_or(1);
        sqlx::query(
            "INSERT OR IGNORE INTO learning_outcome_revisions(session_id, turn_id, version, outcome, rationale, revised_by_turn, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(session_id)
        .bind(turn_id)
        .bind(version)
        .bind(outcome)
        .bind(rationale)
        .bind(revised_by)
        .bind(now_ms())
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Jobs whose assessment never landed (the daemon stopped, or the driver
    /// task was lost) after `older_than_ms`.
    pub async fn stale_unassessed(&self, older_than_ms: i64) -> Result<Vec<(String, String)>> {
        Ok(sqlx::query_as(
            "SELECT s.session_id, s.turn_id FROM learning_steps s
             JOIN learning_jobs j ON j.session_id = s.session_id AND j.turn_id = s.turn_id
             WHERE s.assessment IS NULL AND j.status = 'queued' AND s.created_at < ?",
        )
        .bind(now_ms() - older_than_ms)
        .fetch_all(self.pool().await?)
        .await?)
    }

    pub async fn evidence(&self, session_id: &str, turn_id: &str) -> Result<Vec<EvidenceMessage>> {
        let text: Option<String> = sqlx::query_scalar(
            "SELECT evidence FROM learning_steps WHERE session_id = ? AND turn_id = ?",
        )
        .bind(session_id)
        .bind(turn_id)
        .fetch_optional(self.pool().await?)
        .await?;
        Ok(text
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    /// The previous turn's evidence and its newest outcome, for delayed feedback.
    pub async fn previous_turn(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Result<Option<(Vec<EvidenceMessage>, Option<String>)>> {
        let pool = self.pool().await?;
        let previous: Option<String> = sqlx::query_scalar(
            "SELECT turn_id FROM learning_jobs WHERE session_id = ? AND ordinal = (
                SELECT ordinal - 1 FROM learning_jobs WHERE session_id = ? AND turn_id = ?)",
        )
        .bind(session_id)
        .bind(session_id)
        .bind(turn_id)
        .fetch_optional(pool)
        .await?;
        let Some(previous) = previous else {
            return Ok(None);
        };
        let outcome: Option<String> = sqlx::query_scalar(
            "SELECT outcome FROM learning_outcome_revisions WHERE session_id = ? AND turn_id = ?
             ORDER BY version DESC LIMIT 1",
        )
        .bind(session_id)
        .bind(&previous)
        .fetch_optional(pool)
        .await?;
        Ok(Some((self.evidence(session_id, &previous).await?, outcome)))
    }

    pub async fn known_scenarios(&self) -> Result<Vec<String>> {
        Ok(
            sqlx::query_scalar("SELECT scenario FROM learning_lineages ORDER BY created_at")
                .fetch_all(self.pool().await?)
                .await?,
        )
    }

    pub async fn push_stage(
        &self,
        session_id: &str,
        turn_id: &str,
        stage: &str,
        detail: Option<&str>,
    ) -> Result<()> {
        let pool = self.pool().await?;
        let current: Option<String> = sqlx::query_scalar(
            "SELECT stages FROM learning_steps WHERE session_id = ? AND turn_id = ?",
        )
        .bind(session_id)
        .bind(turn_id)
        .fetch_optional(pool)
        .await?;
        let mut stages: Vec<LearningStage> = current
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        stages.push(LearningStage {
            stage: stage.to_string(),
            at: now_ms(),
            detail: detail.map(str::to_string),
        });
        sqlx::query("UPDATE learning_steps SET stages = ? WHERE session_id = ? AND turn_id = ?")
            .bind(serde_json::to_string(&stages)?)
            .bind(session_id)
            .bind(turn_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Resolve (or create) the lineage a scenario trains, and reserve its next
    /// step number. Steps on one lineage are serialized by the coordinator.
    pub async fn prepare_step(
        &self,
        job: &ClaimedJob,
        objective: &assessment::Objective,
        backend: &str,
    ) -> Result<(String, u64)> {
        let pool = self.pool().await?;
        let assessment = job.assessment.as_ref();
        let scenario = assessment
            .map(|assessment| assessment.scenario.clone())
            .unwrap_or_else(|| "general".into());
        let lineage_id = format!("lin-{scenario}");
        sqlx::query(
            "INSERT OR IGNORE INTO learning_lineages(id, scenario, description, base_model, created_session, created_at, backend)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&lineage_id)
        .bind(&scenario)
        .bind(assessment.map(|assessment| assessment.scenario_description.clone()))
        .bind(BASE_MODEL)
        .bind(&job.session_id)
        .bind(now_ms())
        .bind(backend)
        .execute(pool)
        .await?;
        let steps: i64 = sqlx::query_scalar("SELECT steps FROM learning_lineages WHERE id = ?")
            .bind(&lineage_id)
            .fetch_one(pool)
            .await?;
        let step = u64::try_from(steps)? + 1;
        sqlx::query(
            "UPDATE learning_steps SET lineage_id = ?, lineage_step = ?, objective_summary = ?, objective_source = ?,
                objective_hash = ?, objective_injected = ?, backend = ?
             WHERE session_id = ? AND turn_id = ?",
        )
        .bind(&lineage_id)
        .bind(i64::try_from(step)?)
        .bind(&objective.summary)
        .bind(&objective.source)
        .bind(objective.hash())
        .bind(objective.injected)
        .bind(backend)
        .bind(&job.session_id)
        .bind(&job.turn_id)
        .execute(pool)
        .await?;
        Ok((lineage_id, step))
    }

    pub async fn complete_step(
        &self,
        job: &ClaimedJob,
        lineage_id: &str,
        step: u64,
        backend: &str,
        result: &StepResult,
    ) -> Result<()> {
        let pool = self.pool().await?;
        let mut transaction = pool.begin().await?;
        sqlx::query(
            "UPDATE learning_steps SET loss = ?, metrics = ?, checkpoint_id = ?, finished_at = ?, error = NULL
             WHERE session_id = ? AND turn_id = ?",
        )
        .bind(result.loss)
        .bind(serde_json::to_string(&result.metrics)?)
        .bind(&result.checkpoint_id)
        .bind(now_ms())
        .bind(&job.session_id)
        .bind(&job.turn_id)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO learning_checkpoints(id, lineage_id, step, session_id, turn_id, created_at, loss, serving_ready, backend)
             VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?)",
        )
        .bind(&result.checkpoint_id)
        .bind(lineage_id)
        .bind(i64::try_from(step)?)
        .bind(&job.session_id)
        .bind(&job.turn_id)
        .bind(now_ms())
        .bind(result.loss)
        .bind(backend)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("UPDATE learning_lineages SET steps = ?, latest_checkpoint = ? WHERE id = ?")
            .bind(i64::try_from(step)?)
            .bind(&result.checkpoint_id)
            .bind(lineage_id)
            .execute(&mut *transaction)
            .await?;
        let settled = sqlx::query(
            "UPDATE learning_jobs SET status = 'succeeded' WHERE session_id = ? AND turn_id = ? AND status = 'running'",
        )
        .bind(&job.session_id)
        .bind(&job.turn_id)
        .execute(&mut *transaction)
        .await?;
        if settled.rows_affected() != 1 {
            bail!("Learning job is not running");
        }
        transaction.commit().await?;
        self.push_stage(
            &job.session_id,
            &job.turn_id,
            "succeeded",
            Some(&result.checkpoint_id),
        )
        .await
    }

    /// Settle a running job that did not produce a step. `uncertain` when the
    /// worker died after it might have submitted the optimizer step.
    pub async fn fail_step(
        &self,
        session_id: &str,
        turn_id: &str,
        error: &str,
        uncertain: bool,
        retryable: bool,
    ) -> Result<()> {
        let pool = self.pool().await?;
        sqlx::query(
            "UPDATE learning_steps SET error = ?, retryable = ?, finished_at = ? WHERE session_id = ? AND turn_id = ?",
        )
        .bind(truncate(error, 4000))
        .bind(retryable && !uncertain)
        .bind(now_ms())
        .bind(session_id)
        .bind(turn_id)
        .execute(pool)
        .await?;
        let status = if uncertain {
            JobStatus::Uncertain
        } else {
            JobStatus::Failed
        };
        self.settle(session_id, turn_id, status).await?;
        self.push_stage(
            session_id,
            turn_id,
            if uncertain { "uncertain" } else { "failed" },
            None,
        )
        .await
    }

    // ------------------------------------------------------------------
    // Operations the panel offers.
    // ------------------------------------------------------------------

    /// Settle every uncertain job as failed, never replayed: the simulated
    /// backend has no remote state to reconcile against.
    pub async fn reconcile_uncertain(&self, session_id: &str) -> Result<u64> {
        let pool = self.pool().await?;
        let turns: Vec<String> = sqlx::query_scalar(
            "SELECT turn_id FROM learning_jobs WHERE session_id = ? AND status = 'uncertain'",
        )
        .bind(session_id)
        .fetch_all(pool)
        .await?;
        for turn_id in &turns {
            sqlx::query(
                "UPDATE learning_jobs SET status = 'failed' WHERE session_id = ? AND turn_id = ? AND status = 'uncertain'",
            )
            .bind(session_id)
            .bind(turn_id)
            .execute(pool)
            .await?;
            self.push_stage(
                session_id,
                turn_id,
                "reconciled",
                Some("No remote state to confirm; settled as failed and not replayed"),
            )
            .await?;
        }
        Ok(turns.len() as u64)
    }

    /// Requeue failed jobs that failed before anything could have mutated a
    /// trainer (a rejected objective, an unavailable worker).
    pub async fn retry_failed(&self, session_id: &str) -> Result<u64> {
        let pool = self.pool().await?;
        let turns: Vec<String> = sqlx::query_scalar(
            "SELECT j.turn_id FROM learning_jobs j JOIN learning_steps s
               ON s.session_id = j.session_id AND s.turn_id = j.turn_id
             WHERE j.session_id = ? AND j.status = 'failed' AND s.retryable = 1",
        )
        .bind(session_id)
        .fetch_all(pool)
        .await?;
        for turn_id in &turns {
            sqlx::query(
                "UPDATE learning_jobs SET status = 'queued' WHERE session_id = ? AND turn_id = ? AND status = 'failed'",
            )
            .bind(session_id)
            .bind(turn_id)
            .execute(pool)
            .await?;
            sqlx::query(
                "UPDATE learning_steps SET retryable = 0, finished_at = NULL WHERE session_id = ? AND turn_id = ?",
            )
            .bind(session_id)
            .bind(turn_id)
            .execute(pool)
            .await?;
            self.push_stage(session_id, turn_id, "requeued", None)
                .await?;
        }
        Ok(turns.len() as u64)
    }

    pub async fn arm_invalid_objective(&self, session_id: &str, armed: bool) -> Result<()> {
        sqlx::query("UPDATE learning_sessions SET invalid_objective_next = ? WHERE session_id = ?")
            .bind(armed)
            .bind(session_id)
            .execute(self.pool().await?)
            .await?;
        Ok(())
    }

    /// Consume the test control: true once, then false.
    pub async fn take_invalid_objective(&self, session_id: &str) -> Result<bool> {
        let taken: Option<i64> = sqlx::query_scalar(
            "UPDATE learning_sessions SET invalid_objective_next = 0
             WHERE session_id = ? AND invalid_objective_next = 1 RETURNING 1",
        )
        .bind(session_id)
        .fetch_optional(self.pool().await?)
        .await?;
        Ok(taken.is_some())
    }

    pub async fn sessions_with_queued_jobs(&self) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT DISTINCT j.session_id FROM learning_jobs j
             JOIN learning_sessions s ON s.session_id = j.session_id
             WHERE j.status = 'queued' AND s.enabled = 1 AND s.paused = 0",
        )
        .fetch_all(self.pool().await?)
        .await?)
    }

    // ------------------------------------------------------------------
    // Routing.
    // ------------------------------------------------------------------

    /// Decide the driver for the epoch that starts at `effective_turn`.
    ///
    /// A specialist is a candidate only when its newest checkpoint can serve.
    /// While none can, the hosted driver is kept by rule and the decision
    /// model is not consulted, which the rationale says.
    pub async fn decide_route(
        &self,
        session_id: &str,
        effective_turn: u64,
        hosted_driver: &str,
    ) -> Result<()> {
        let pool = self.pool().await?;
        let lineages: Vec<(String, String, Option<String>, i64)> = sqlx::query_as(
            "SELECT l.id, l.scenario, l.latest_checkpoint,
                COALESCE((SELECT serving_ready FROM learning_checkpoints c WHERE c.id = l.latest_checkpoint), 0)
             FROM learning_lineages l ORDER BY l.created_at",
        )
        .fetch_all(pool)
        .await?;
        let driver = if hosted_driver.is_empty() {
            "the chat's model".to_string()
        } else {
            hosted_driver.to_string()
        };
        let mut candidates = vec![LearningRouteCandidate {
            id: "hosted".into(),
            label: driver.clone(),
            eligible: true,
            reason: "The hosted model this chat is bound to".into(),
        }];
        for (id, scenario, checkpoint, ready) in &lineages {
            let (eligible, reason) = match (checkpoint, *ready == 1) {
                (None, _) => (false, "No checkpoint yet".to_string()),
                (Some(checkpoint), false) => (
                    false,
                    format!("{checkpoint} has no inference endpoint (simulated checkpoint)"),
                ),
                (Some(checkpoint), true) => (true, format!("{checkpoint} is serving")),
            };
            candidates.push(LearningRouteCandidate {
                id: id.clone(),
                label: format!("{scenario} specialist"),
                eligible,
                reason,
            });
        }
        let eligible_specialists = candidates.iter().skip(1).filter(|c| c.eligible).count();
        let rationale = if eligible_specialists == 0 {
            format!(
                "Kept {driver} for turns {effective_turn} to {}: no specialist checkpoint can serve yet, so the decision model was not consulted.",
                effective_turn + ROUTE_EPOCH_TURNS - 1
            )
        } else {
            format!(
                "Kept {driver}: {eligible_specialists} specialist(s) can serve, but evaluation-driven routing is not wired in this prototype."
            )
        };
        sqlx::query(
            "INSERT OR IGNORE INTO learning_routes(session_id, effective_turn, driver, decided_by, rationale, candidates, decided_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(session_id)
        .bind(i64::try_from(effective_turn)?)
        .bind(&driver)
        .bind("rule: no eligible specialist")
        .bind(rationale)
        .bind(serde_json::to_string(&candidates)?)
        .bind(now_ms())
        .execute(pool)
        .await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // The panel's view.
    // ------------------------------------------------------------------

    pub async fn view(
        &self,
        session_id: &str,
        backend: LearningBackendInfo,
    ) -> Result<LearningView> {
        let pool = self.pool().await?;
        let settings: Option<(bool, bool, i64, i64)> = sqlx::query_as(
            "SELECT enabled, paused, completed_turns, invalid_objective_next FROM learning_sessions WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
        let (enabled, paused, completed_turns, armed) = settings.unwrap_or((false, false, 0, 0));
        let completed_turns = u64::try_from(completed_turns)?;
        let (jobs, counts) = job_views(pool, session_id).await?;
        let routes = route_views(pool, session_id).await?;
        // The decision in force for the NEXT turn.
        let next_turn = completed_turns + 1;
        let driver = routes
            .iter()
            .rev()
            .find(|route| route.effective_turn <= next_turn)
            .cloned();
        Ok(LearningView {
            enabled,
            paused,
            completed_turns,
            next_route_turn: next_route_turn(completed_turns),
            route_epoch_turns: ROUTE_EPOCH_TURNS,
            base_model: BASE_MODEL.into(),
            invalid_objective_armed: armed == 1,
            backend,
            driver,
            routes,
            counts,
            jobs,
            lineages: lineage_views(pool, session_id).await?,
            resources: Vec::new(),
        })
    }
}

async fn revision_map(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<BTreeMap<String, Vec<OutcomeRevision>>> {
    let mut revisions: BTreeMap<String, Vec<OutcomeRevision>> = BTreeMap::new();
    for row in sqlx::query(
        "SELECT turn_id, version, outcome, rationale, revised_by_turn, created_at
         FROM learning_outcome_revisions WHERE session_id = ? ORDER BY version",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?
    {
        revisions
            .entry(row.try_get("turn_id")?)
            .or_default()
            .push(OutcomeRevision {
                version: u32::try_from(row.try_get::<i64, _>("version")?)?,
                outcome: row.try_get("outcome")?,
                rationale: row.try_get("rationale")?,
                revised_by_turn: row.try_get("revised_by_turn")?,
                at: row.try_get("created_at")?,
            });
    }

    Ok(revisions)
}

async fn job_views(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<(Vec<LearningJobView>, LearningCounts)> {
    let mut revisions = revision_map(pool, session_id).await?;
    let mut counts = LearningCounts::default();
    let mut jobs = Vec::new();
    for row in sqlx::query(
        "SELECT j.turn_id, j.ordinal, j.status, s.* FROM learning_jobs j
         LEFT JOIN learning_steps s ON s.session_id = j.session_id AND s.turn_id = j.turn_id
         WHERE j.session_id = ? ORDER BY j.ordinal",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?
    {
        let turn_id: String = row.try_get("turn_id")?;
        let status = parse_status(&row.try_get::<String, _>("status")?)?;
        match status {
            JobStatus::Queued => counts.queued += 1,
            JobStatus::Running => counts.running += 1,
            JobStatus::Succeeded => counts.succeeded += 1,
            JobStatus::Failed => counts.failed += 1,
            JobStatus::Uncertain => counts.uncertain += 1,
        }
        let turn_revisions = revisions.remove(&turn_id).unwrap_or_default();
        jobs.push(job_view(&row, turn_id, status, turn_revisions)?);
    }
    Ok((jobs, counts))
}

fn job_view(
    row: &sqlx::sqlite::SqliteRow,
    turn_id: String,
    status: JobStatus,
    turn_revisions: Vec<OutcomeRevision>,
) -> Result<LearningJobView> {
    let evidence: Vec<EvidenceMessage> = row
        .try_get::<Option<String>, _>("evidence")?
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let assessment: Option<assessment::Assessment> = row
        .try_get::<Option<String>, _>("assessment")?
        .and_then(|text| serde_json::from_str(&text).ok());
    let newest = turn_revisions.last().cloned();
    Ok(LearningJobView {
        ordinal: u64::try_from(row.try_get::<i64, _>("ordinal")?)?,
        status,
        created_at: row.try_get::<Option<i64>, _>("created_at")?.unwrap_or(0),
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        served_by: row.try_get("served_by")?,
        request_preview: evidence
            .iter()
            .find(|message| message.role == "user")
            .map(|message| truncate(message.text.trim(), 160)),
        tool_calls: evidence
            .iter()
            .map(|message| message.tools.len() as u32)
            .sum(),
        assessment_source: assessment
            .as_ref()
            .map(|assessment| assessment.source.as_str().to_string())
            .unwrap_or_else(|| "pending".into()),
        assessment_note: assessment.as_ref().and_then(|a| a.note.clone()),
        scenario: assessment.as_ref().map(|a| a.scenario.clone()),
        scenario_description: assessment.as_ref().map(|a| a.scenario_description.clone()),
        rubric: assessment.as_ref().map(|a| a.rubric.clone()),
        outcome: newest.as_ref().map(|revision| revision.outcome.clone()),
        outcome_rationale: newest.map(|revision| revision.rationale),
        revisions: turn_revisions,
        objective_summary: row.try_get("objective_summary")?,
        objective_source: row.try_get("objective_source")?,
        objective_hash: row.try_get("objective_hash")?,
        objective_injected: row
            .try_get::<Option<bool>, _>("objective_injected")?
            .unwrap_or(false),
        lineage_id: row.try_get("lineage_id")?,
        lineage_step: row
            .try_get::<Option<i64>, _>("lineage_step")?
            .and_then(|step| u64::try_from(step).ok()),
        loss: row.try_get("loss")?,
        metrics: row
            .try_get::<Option<String>, _>("metrics")?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default(),
        checkpoint_id: row.try_get("checkpoint_id")?,
        backend: row.try_get("backend")?,
        error: row.try_get("error")?,
        retryable: row
            .try_get::<Option<bool>, _>("retryable")?
            .unwrap_or(false),
        stages: row
            .try_get::<Option<String>, _>("stages")?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default(),
        assessment_input_tokens: row.try_get("assessment_input_tokens")?,
        assessment_output_tokens: row.try_get("assessment_output_tokens")?,
        turn_id,
    })
}

async fn lineage_views(pool: &SqlitePool, session_id: &str) -> Result<Vec<LearningLineageView>> {
    let mut lineages = Vec::new();
    for row in sqlx::query(
        "SELECT l.*, (SELECT COUNT(*) FROM learning_steps s
                      WHERE s.lineage_id = l.id AND s.session_id = ?) AS from_chat
         FROM learning_lineages l
         WHERE EXISTS(SELECT 1 FROM learning_steps s WHERE s.lineage_id = l.id AND s.session_id = ?)
         ORDER BY l.created_at",
    )
    .bind(session_id)
    .bind(session_id)
    .fetch_all(pool)
    .await?
    {
        let id: String = row.try_get("id")?;
        let checkpoints = sqlx::query(
            "SELECT * FROM learning_checkpoints WHERE lineage_id = ? ORDER BY step DESC LIMIT 20",
        )
        .bind(&id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(LearningCheckpointView {
                id: row.try_get("id")?,
                step: u64::try_from(row.try_get::<i64, _>("step")?)?,
                turn_id: row.try_get("turn_id")?,
                session_id: row.try_get("session_id")?,
                created_at: row.try_get("created_at")?,
                loss: row.try_get("loss")?,
                serving_ready: row.try_get("serving_ready")?,
                backend: row.try_get("backend")?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
        lineages.push(LearningLineageView {
            scenario: row.try_get("scenario")?,
            description: row.try_get("description")?,
            base_model: row.try_get("base_model")?,
            created_at: row.try_get("created_at")?,
            steps: u64::try_from(row.try_get::<i64, _>("steps")?)?,
            latest_checkpoint: row.try_get("latest_checkpoint")?,
            backend: row.try_get("backend")?,
            turns_from_this_chat: u64::try_from(row.try_get::<i64, _>("from_chat")?)?,
            checkpoints,
            id,
        });
    }

    Ok(lineages)
}

async fn route_views(pool: &SqlitePool, session_id: &str) -> Result<Vec<LearningRouteView>> {
    sqlx::query("SELECT * FROM learning_routes WHERE session_id = ? ORDER BY effective_turn")
        .bind(session_id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(LearningRouteView {
                effective_turn: u64::try_from(row.try_get::<i64, _>("effective_turn")?)?,
                driver: row.try_get("driver")?,
                decided_by: row.try_get("decided_by")?,
                rationale: row.try_get("rationale")?,
                candidates: serde_json::from_str(&row.try_get::<String, _>("candidates")?)
                    .unwrap_or_default(),
                decided_at: row.try_get("decided_at")?,
            })
        })
        .collect::<Result<Vec<_>>>()
}

fn parse_status(status: &str) -> Result<JobStatus> {
    Ok(serde_json::from_value(serde_json::Value::String(
        status.to_string(),
    ))?)
}

async fn ensure_column(
    pool: &SqlitePool,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<()> {
    let columns: Vec<String> =
        sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .fetch_all(pool)
            .await?;
    if !columns.iter().any(|name| name == column) {
        // A concurrent first use can race to add the same column; the second
        // ALTER fails with "duplicate column", which is the state we want.
        if let Err(error) = sqlx::query(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))
        .execute(pool)
        .await
        {
            if !error.to_string().contains("duplicate column") {
                return Err(error.into());
            }
        }
    }
    Ok(())
}

/// Additive schema. Every statement is idempotent.
const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS learning_sessions (
        session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
        enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN (0, 1)),
        paused INTEGER NOT NULL DEFAULT 0 CHECK(paused IN (0, 1)),
        completed_turns INTEGER NOT NULL DEFAULT 0 CHECK(completed_turns >= 0)
    )",
    "CREATE TABLE IF NOT EXISTS learning_jobs (
        session_id TEXT NOT NULL REFERENCES learning_sessions(session_id) ON DELETE CASCADE,
        turn_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK(ordinal > 0),
        status TEXT NOT NULL DEFAULT 'queued'
            CHECK(status IN ('queued', 'running', 'succeeded', 'failed', 'uncertain')),
        message_ids TEXT NOT NULL,
        PRIMARY KEY(session_id, turn_id),
        UNIQUE(session_id, ordinal)
    )",
    "CREATE TABLE IF NOT EXISTS learning_steps (
        session_id TEXT NOT NULL,
        turn_id TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        started_at INTEGER,
        finished_at INTEGER,
        served_by TEXT,
        evidence TEXT NOT NULL DEFAULT '[]',
        assessment TEXT,
        assessment_input_tokens INTEGER,
        assessment_output_tokens INTEGER,
        lineage_id TEXT,
        lineage_step INTEGER,
        objective_summary TEXT,
        objective_source TEXT,
        objective_hash TEXT,
        objective_injected INTEGER NOT NULL DEFAULT 0,
        backend TEXT,
        loss REAL,
        metrics TEXT,
        checkpoint_id TEXT,
        error TEXT,
        retryable INTEGER NOT NULL DEFAULT 0,
        stages TEXT NOT NULL DEFAULT '[]',
        PRIMARY KEY(session_id, turn_id),
        FOREIGN KEY(session_id, turn_id) REFERENCES learning_jobs(session_id, turn_id) ON DELETE CASCADE
    )",
    "CREATE TABLE IF NOT EXISTS learning_outcome_revisions (
        session_id TEXT NOT NULL,
        turn_id TEXT NOT NULL,
        version INTEGER NOT NULL,
        outcome TEXT NOT NULL,
        rationale TEXT NOT NULL,
        revised_by_turn TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY(session_id, turn_id, version),
        FOREIGN KEY(session_id, turn_id) REFERENCES learning_jobs(session_id, turn_id) ON DELETE CASCADE
    )",
    "CREATE TABLE IF NOT EXISTS learning_lineages (
        id TEXT PRIMARY KEY,
        scenario TEXT NOT NULL UNIQUE,
        description TEXT,
        base_model TEXT NOT NULL,
        created_session TEXT,
        created_at INTEGER NOT NULL,
        steps INTEGER NOT NULL DEFAULT 0,
        latest_checkpoint TEXT,
        backend TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS learning_checkpoints (
        id TEXT PRIMARY KEY,
        lineage_id TEXT NOT NULL REFERENCES learning_lineages(id) ON DELETE CASCADE,
        step INTEGER NOT NULL,
        session_id TEXT NOT NULL,
        turn_id TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        loss REAL,
        serving_ready INTEGER NOT NULL DEFAULT 0,
        backend TEXT NOT NULL,
        UNIQUE(lineage_id, step)
    )",
    "CREATE TABLE IF NOT EXISTS learning_routes (
        session_id TEXT NOT NULL REFERENCES learning_sessions(session_id) ON DELETE CASCADE,
        effective_turn INTEGER NOT NULL,
        driver TEXT NOT NULL,
        decided_by TEXT NOT NULL,
        rationale TEXT NOT NULL,
        candidates TEXT NOT NULL,
        decided_at INTEGER NOT NULL,
        PRIMARY KEY(session_id, effective_turn)
    )",
];
