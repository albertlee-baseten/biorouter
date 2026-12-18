//! The background half of continuous learning: one task per daemon that turns
//! assessed jobs into training steps, one at a time.
//!
//! A step is run by the trusted Python worker (`tools/baseten-loops/worker.py`)
//! over newline-delimited JSON on its stdin/stdout, version 1. The worker runs
//! the step's generated objective inside the Docker isolation boundary
//! (`sandbox.py`); the worker itself starts with an EMPTY environment plus the
//! few variables Docker needs, so no provider key is ever inherited.
//!
//! Only the `simulated` backend is wired: the objective, its gradients and its
//! validation are real; the optimizer step and the checkpoint are local
//! records, and nothing remote is provisioned or billed.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, Notify};
use tracing::{debug, warn};

use super::assessment::{self, AssessmentInput, Objective};
use super::{
    evidence_from_messages, ClaimedJob, LearningBackendInfo, LearningStore, StepResult, TurnRecord,
};
use crate::conversation::message::Message;
use crate::providers::base::Provider;
use crate::session::SessionManager;

pub const BACKEND: &str = "simulated";
pub const PROTOCOL_VERSION: u32 = 1;
pub const ISOLATION_IMAGE: &str = "biorouter-loops-objectives:dev";
const STEP_TIMEOUT: Duration = Duration::from_secs(240);
const IDLE_POLL: Duration = Duration::from_secs(3);
/// An assessment not landed after this long is replaced by the heuristic.
const ASSESSMENT_GRACE_MS: i64 = 150_000;
const BACKEND_PROBE_TTL: Duration = Duration::from_secs(20);
/// Stages at or after which an optimizer step may have been submitted.
const MUTATING_STAGES: &[&str] = &["optim_step", "save_state"];

struct Coordinator {
    started: AtomicBool,
    wake: Notify,
    probe: Mutex<Option<(Instant, LearningBackendInfo)>>,
}

fn coordinator() -> &'static Coordinator {
    static COORDINATOR: OnceLock<Coordinator> = OnceLock::new();
    COORDINATOR.get_or_init(|| Coordinator {
        started: AtomicBool::new(false),
        wake: Notify::new(),
        probe: Mutex::new(None),
    })
}

/// Wake the coordinator: a job was queued, assessed, requeued or resumed.
pub fn notify() {
    coordinator().wake.notify_one();
}

/// Start the coordinator once per process. Jobs left `running` by a previous
/// process become `uncertain` first, so nothing is replayed blindly.
pub fn start() {
    let coordinator = coordinator();
    if coordinator.started.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let manager = SessionManager::instance();
        let store = LearningStore::new(&manager);
        match store.mark_interrupted().await {
            Ok(0) => {}
            Ok(count) => warn!(
                count,
                "learning steps interrupted by the last shutdown are now uncertain"
            ),
            Err(error) => warn!("learning startup reconciliation failed: {error:#}"),
        }
        loop {
            if let Err(error) = tick(&store).await {
                warn!("learning coordinator tick failed: {error:#}");
            }
            tokio::select! {
                _ = coordinator.wake.notified() => {}
                _ = tokio::time::sleep(IDLE_POLL) => {}
            }
        }
    });
}

async fn tick(store: &LearningStore<'_>) -> Result<()> {
    for (session_id, turn_id) in store.stale_unassessed(ASSESSMENT_GRACE_MS).await? {
        assess_turn(
            store,
            &session_id,
            &turn_id,
            None,
            Some("The driver's assessment never landed (the daemon may have restarted)."),
        )
        .await?;
    }
    // One step at a time across the daemon: it serializes every lineage, and
    // the simulated worker is CPU-bound in its container anyway.
    for session_id in store.sessions_with_queued_jobs().await? {
        if let Some(job) = store.claim_next_ready(&session_id).await? {
            run_job(store, job).await;
        }
    }
    Ok(())
}

// ----------------------------------------------------------------------------
// Turn completion (called by the daemon's turn runner).
// ----------------------------------------------------------------------------

/// A finished, user-initiated turn, as the turn runner hands it over.
pub struct TurnCompletion {
    pub session_id: String,
    pub turn_id: String,
    pub messages: Vec<Message>,
    /// `provider/model` that served the turn.
    pub served_by: String,
    /// The provider that served the turn: the driver for its assessment.
    pub provider: Option<Arc<dyn Provider>>,
}

/// Record the turn (a no-op unless learning is on for the chat) and assess it
/// in the background. Never fails the turn: errors are logged.
pub async fn on_turn_completed(completion: TurnCompletion) {
    let manager = SessionManager::instance();
    let store = LearningStore::new(&manager);
    let message_ids: Vec<String> = completion
        .messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            message
                .id
                .clone()
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| format!("{}:{index}", completion.turn_id))
        })
        .collect();
    if message_ids.is_empty() {
        return;
    }
    let evidence = evidence_from_messages(&completion.messages);
    let recorded = store
        .record_turn(TurnRecord {
            session_id: &completion.session_id,
            turn_id: &completion.turn_id,
            message_ids: &message_ids,
            evidence: &evidence,
            served_by: &completion.served_by,
        })
        .await;
    match recorded {
        Ok(Some(ordinal)) => {
            debug!(session_id = %completion.session_id, ordinal, "learning job queued");
            if let Err(error) = assess_turn(
                &store,
                &completion.session_id,
                &completion.turn_id,
                completion.provider,
                None,
            )
            .await
            {
                warn!("learning assessment could not be stored: {error:#}");
            }
        }
        Ok(None) => {}
        Err(error) => warn!("learning job could not be queued: {error:#}"),
    }
}

async fn assess_turn(
    store: &LearningStore<'_>,
    session_id: &str,
    turn_id: &str,
    provider: Option<Arc<dyn Provider>>,
    note: Option<&str>,
) -> Result<()> {
    let evidence = store.evidence(session_id, turn_id).await?;
    let previous = store.previous_turn(session_id, turn_id).await?;
    let known = store.known_scenarios().await?;
    let input = AssessmentInput {
        evidence: &evidence,
        previous: previous
            .as_ref()
            .map(|(evidence, outcome)| (evidence.as_slice(), outcome.as_deref())),
        known_scenarios: &known,
    };
    let (assessment, usage) = match note {
        Some(note) => (assessment::heuristic(&input, Some(note)), None),
        None => assessment::assess(provider, input).await,
    };
    store
        .set_assessment(session_id, turn_id, &assessment, usage)
        .await?;
    notify();
    Ok(())
}

// ----------------------------------------------------------------------------
// One training step.
// ----------------------------------------------------------------------------

#[derive(Serialize)]
struct WorkerRequest<'a> {
    v: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    backend: &'static str,
    session_id: &'a str,
    turn_id: &'a str,
    lineage_id: &'a str,
    lineage_step: u64,
    base_model: &'static str,
    outcome: &'a str,
    examples: &'a [super::EvidenceMessage],
    objective: WorkerObjective<'a>,
    image: &'static str,
}

#[derive(Serialize)]
struct WorkerObjective<'a> {
    source: &'a str,
    hash: String,
}

#[derive(Deserialize)]
struct WorkerEvent {
    v: u32,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    stage: Option<String>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    ok: Option<bool>,
    #[serde(default)]
    loss: Option<f64>,
    #[serde(default)]
    metrics: std::collections::BTreeMap<String, f64>,
    #[serde(default)]
    checkpoint_id: Option<String>,
    #[serde(default)]
    error: Option<String>,
    /// Whether the failure happened after the step could have mutated a trainer.
    #[serde(default)]
    mutated: Option<bool>,
}

async fn run_job(store: &LearningStore<'_>, job: ClaimedJob) {
    let session_id = job.session_id.clone();
    let turn_id = job.turn_id.clone();
    if let Err(error) = run_job_inner(store, &job).await {
        warn!(%session_id, %turn_id, "learning step failed before the worker ran: {error:#}");
        let _ = store
            .fail_step(&session_id, &turn_id, &format!("{error:#}"), false, true)
            .await;
    }
}

async fn choose_objective(store: &LearningStore<'_>, job: &ClaimedJob) -> Result<Objective> {
    if store.take_invalid_objective(&job.session_id).await? {
        return Ok(Objective::deliberately_invalid());
    }
    Ok(match &job.assessment {
        Some(assessment) => Objective::from_assessment(assessment),
        None => Objective {
            summary: "Built-in objective".into(),
            source: assessment::BUILTIN_OBJECTIVE.into(),
            injected: false,
        },
    })
}

async fn run_job_inner(store: &LearningStore<'_>, job: &ClaimedJob) -> Result<()> {
    let objective = choose_objective(store, job).await?;
    let (lineage_id, step) = store.prepare_step(job, &objective, BACKEND).await?;
    let lineage_detail = format!("{lineage_id} step {step}");
    store
        .push_stage(
            &job.session_id,
            &job.turn_id,
            "lineage",
            Some(&lineage_detail),
        )
        .await?;

    let worker = locate_worker().ok_or_else(|| {
        anyhow!(
            "The learning worker is not installed. Run `uv sync --locked --project tools/baseten-loops --python 3.12`, or set BIOROUTER_LEARNING_WORKER_DIR."
        )
    })?;
    let request = WorkerRequest {
        v: PROTOCOL_VERSION,
        kind: "train_step",
        backend: BACKEND,
        session_id: &job.session_id,
        turn_id: &job.turn_id,
        lineage_id: &lineage_id,
        lineage_step: step,
        base_model: super::BASE_MODEL,
        outcome: job
            .assessment
            .as_ref()
            .map(|assessment| assessment.outcome.as_str())
            .unwrap_or("unknown"),
        examples: &job.evidence,
        objective: WorkerObjective {
            source: &objective.source,
            hash: objective.hash(),
        },
        image: ISOLATION_IMAGE,
    };
    let exchange = exchange_with_worker(store, job, &worker, &request).await?;
    settle_exchange(store, job, &lineage_id, step, exchange).await
}

/// What one worker process said, and how it ended.
struct WorkerExchange {
    /// `Err` when the step timed out; `Ok(Err)` when reading failed.
    ended: std::result::Result<Result<()>, tokio::time::error::Elapsed>,
    result: Option<WorkerEvent>,
    last_stage: String,
    stderr: String,
}

async fn exchange_with_worker(
    store: &LearningStore<'_>,
    job: &ClaimedJob,
    worker: &Worker,
    request: &WorkerRequest<'_>,
) -> Result<WorkerExchange> {
    let mut child = tokio::process::Command::new(&worker.python)
        .arg("-I")
        .arg(worker.dir.join("worker.py"))
        .current_dir(&worker.dir)
        .env_clear()
        .envs(worker_environment())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {}", worker.python.display()))?;
    let mut stdin = child.stdin.take().context("worker stdin")?;
    stdin
        .write_all(format!("{}\n", serde_json::to_string(request)?).as_bytes())
        .await?;
    drop(stdin);
    let stdout = child.stdout.take().context("worker stdout")?;
    let stderr = child.stderr.take().context("worker stderr")?;
    let stderr_tail = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        let mut tail: Vec<String> = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            tail.push(line);
            if tail.len() > 20 {
                tail.remove(0);
            }
        }
        tail.join("\n")
    });

    let mut last_stage = String::new();
    let mut result: Option<WorkerEvent> = None;
    let read = async {
        let mut lines = BufReader::new(stdout).lines();
        while let Some(line) = lines.next_line().await? {
            let Ok(event) = serde_json::from_str::<WorkerEvent>(&line) else {
                debug!("learning worker wrote a non-protocol line");
                continue;
            };
            if event.v != PROTOCOL_VERSION {
                return Err(anyhow!(
                    "worker protocol v{} is not v{PROTOCOL_VERSION}",
                    event.v
                ));
            }
            match event.kind.as_str() {
                "stage" => {
                    let stage = event.stage.clone().unwrap_or_default();
                    store
                        .push_stage(
                            &job.session_id,
                            &job.turn_id,
                            &stage,
                            event.detail.as_deref(),
                        )
                        .await?;
                    last_stage = stage;
                }
                "result" => {
                    result = Some(event);
                    break;
                }
                _ => {}
            }
        }
        anyhow::Ok(())
    };
    let ended = tokio::time::timeout(STEP_TIMEOUT, read).await;
    let _ = child.kill().await;
    Ok(WorkerExchange {
        ended,
        result,
        last_stage,
        stderr: stderr_tail.await.unwrap_or_default(),
    })
}

/// Record what the worker did. A step that ended after it could have submitted
/// an optimizer update without saying how it went is `uncertain`, never retried.
async fn settle_exchange(
    store: &LearningStore<'_>,
    job: &ClaimedJob,
    lineage_id: &str,
    step: u64,
    exchange: WorkerExchange,
) -> Result<()> {
    let may_have_mutated = MUTATING_STAGES.contains(&exchange.last_stage.as_str());
    match (exchange.ended, exchange.result) {
        (Ok(Ok(())), Some(event)) if event.ok == Some(true) => {
            let result = StepResult {
                loss: event.loss.unwrap_or(f64::NAN),
                metrics: event.metrics,
                checkpoint_id: event
                    .checkpoint_id
                    .ok_or_else(|| anyhow!("the worker reported success without a checkpoint"))?,
            };
            store
                .complete_step(job, lineage_id, step, BACKEND, &result)
                .await
        }
        (Ok(Ok(())), Some(event)) => {
            let mutated = event.mutated.unwrap_or(may_have_mutated);
            let error = event
                .error
                .unwrap_or_else(|| "The worker reported a failure.".into());
            store
                .fail_step(&job.session_id, &job.turn_id, &error, mutated, !mutated)
                .await
        }
        (ended, _) => {
            let why = match ended {
                Err(_) => format!(
                    "The step exceeded {}s and was stopped.",
                    STEP_TIMEOUT.as_secs()
                ),
                Ok(Err(error)) => format!("{error:#}"),
                Ok(Ok(())) => "The worker exited without a result.".into(),
            };
            let stderr = exchange.stderr.trim();
            let detail = if stderr.is_empty() {
                why
            } else {
                format!("{why}\n{stderr}")
            };
            store
                .fail_step(
                    &job.session_id,
                    &job.turn_id,
                    &detail,
                    may_have_mutated,
                    !may_have_mutated,
                )
                .await
        }
    }
}

// ----------------------------------------------------------------------------
// Worker discovery and the backend's readiness.
// ----------------------------------------------------------------------------

struct Worker {
    dir: PathBuf,
    python: PathBuf,
}

fn locate_worker() -> Option<Worker> {
    let dir = std::env::var_os("BIOROUTER_LEARNING_WORKER_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/baseten-loops");
            dev.is_dir().then_some(dev)
        })?;
    let python = if cfg!(windows) {
        dir.join(".venv/Scripts/python.exe")
    } else {
        dir.join(".venv/bin/python")
    };
    (python.is_file() && dir.join("worker.py").is_file()).then_some(Worker { dir, python })
}

/// The worker's whole environment. Docker's CLI needs PATH and HOME; nothing
/// else is passed, so no API key reaches the worker or its containers.
fn worker_environment() -> Vec<(String, String)> {
    let mut path: Vec<String> = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    for extra in [
        "/usr/local/bin",
        "/opt/homebrew/bin",
        "/Applications/Docker.app/Contents/Resources/bin",
        "/usr/bin",
        "/bin",
    ] {
        if !path.iter().any(|part| part == extra) {
            path.push(extra.to_string());
        }
    }
    let mut environment = vec![
        ("PATH".to_string(), path.join(":")),
        ("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string()),
    ];
    for key in [
        "HOME",
        "DOCKER_HOST",
        "DOCKER_CONTEXT",
        "DOCKER_CONFIG",
        "TMPDIR",
    ] {
        if let Ok(value) = std::env::var(key) {
            environment.push((key.to_string(), value));
        }
    }
    environment
}

/// What the panel says about the backend. Probed at most every 20 seconds.
pub async fn backend_info() -> LearningBackendInfo {
    let coordinator = coordinator();
    let mut cached = coordinator.probe.lock().await;
    if let Some((at, info)) = cached.as_ref() {
        if at.elapsed() < BACKEND_PROBE_TTL {
            return info.clone();
        }
    }
    let info = probe_backend().await;
    *cached = Some((Instant::now(), info.clone()));
    info
}

async fn probe_backend() -> LearningBackendInfo {
    let mut notes = vec![
        "Simulated backend: the generated objective really runs in the isolation container, but the optimizer step and checkpoints are local records. Nothing is trained on Baseten and nothing is billed.".to_string(),
    ];
    let worker_ready = locate_worker().is_some();
    if !worker_ready {
        notes.push(
            "The worker environment is missing: run `uv sync --locked --project tools/baseten-loops --python 3.12`.".into(),
        );
    }
    let isolation_ready = tokio::time::timeout(
        Duration::from_secs(8),
        tokio::process::Command::new("docker")
            .args(["image", "inspect", "--format", "{{.Id}}", ISOLATION_IMAGE])
            .env_clear()
            .envs(worker_environment())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .is_some_and(|status| status.success());
    if !isolation_ready {
        notes.push(format!(
            "The isolation image `{ISOLATION_IMAGE}` is not available (is Docker running?). Generated objectives will not run without it, and steps will fail visibly."
        ));
    }
    LearningBackendInfo {
        name: BACKEND.into(),
        label: "Simulated (local)".into(),
        live: false,
        worker_ready,
        isolation_ready,
        notes,
    }
}
