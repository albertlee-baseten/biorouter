//! The continuous-learning pipeline end to end, through the REAL Python worker
//! and the REAL Docker isolation image, with the heuristic standing in for the
//! driver (no model call, nothing billed).
//!
//! Ignored by default: it needs `tools/baseten-loops/.venv`, a running Docker
//! with `biorouter-loops-objectives:dev`, and an isolated store. It refuses to
//! run unless `BIOROUTER_PATH_ROOT` is set, because the coordinator uses the
//! process-global session store.
//!
//! ```bash
//! BIOROUTER_PATH_ROOT=$(mktemp -d) cargo test -p biorouter --test learning_worker_live -- --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use biorouter::conversation::message::Message;
use biorouter::learning::coordinator::{self, TurnCompletion};
use biorouter::learning::{JobStatus, LearningStore, LearningView};
use biorouter::session::{SessionManager, SessionType};

async fn settled(store: &LearningStore<'_>, id: &str, ordinal: u64) -> LearningView {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let view = store
            .view(id, coordinator::backend_info().await)
            .await
            .unwrap();
        let job = view.jobs.iter().find(|job| job.ordinal == ordinal);
        if job.is_some_and(|job| !matches!(job.status, JobStatus::Queued | JobStatus::Running)) {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "step {ordinal} did not settle: {job:?}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs the real worker and Docker isolation image; needs BIOROUTER_PATH_ROOT"]
async fn a_turn_trains_through_the_real_worker_and_an_invalid_objective_fails_visibly() {
    let root = std::env::var("BIOROUTER_PATH_ROOT").expect(
        "set BIOROUTER_PATH_ROOT to a throwaway directory; this test writes a session store",
    );
    let manager = SessionManager::instance();
    assert!(
        SessionManager::shared_store_root().starts_with(&root),
        "the session store is not under BIOROUTER_PATH_ROOT"
    );
    let session = manager
        .create_session("/tmp".into(), "Learning e2e".into(), SessionType::User)
        .await
        .unwrap();
    let store = LearningStore::new(&manager);
    store.configure(&session.id, true, false).await.unwrap();
    coordinator::start();

    let turn = |turn_id: &str, request: &str, answer: &str| TurnCompletion {
        session_id: session.id.clone(),
        turn_id: turn_id.into(),
        messages: vec![
            Message::user().with_text(request),
            Message::assistant().with_text(answer),
        ],
        served_by: "test/no-model".into(),
        provider: None,
    };

    coordinator::on_turn_completed(turn(
        "turn-1",
        "Write a python function that adds two numbers",
        "def add(a, b):\n    return a + b\n\nIt returns the sum of its two arguments.",
    ))
    .await;
    let view = settled(&store, &session.id, 1).await;
    let first = &view.jobs[0];
    assert_eq!(first.status, JobStatus::Succeeded, "{first:#?}");
    assert_eq!(first.assessment_source, "heuristic");
    assert_eq!(first.scenario.as_deref(), Some("code-assistance"));
    assert!(first
        .checkpoint_id
        .as_deref()
        .unwrap()
        .starts_with("sim-code-assistance-0001"));
    assert!(first.loss.unwrap().is_finite());
    let stages: Vec<&str> = first
        .stages
        .iter()
        .map(|stage| stage.stage.as_str())
        .collect();
    for expected in [
        "queued",
        "assessed",
        "claimed",
        "validate_objective",
        "optim_step",
        "succeeded",
    ] {
        assert!(
            stages.contains(&expected),
            "missing {expected} in {stages:?}"
        );
    }

    store
        .arm_invalid_objective(&session.id, true)
        .await
        .unwrap();
    coordinator::on_turn_completed(turn(
        "turn-2",
        "Now fix the bug in that python code",
        "Fixed: the function now checks its argument types.",
    ))
    .await;
    let view = settled(&store, &session.id, 2).await;
    let second = &view.jobs[1];
    assert_eq!(second.status, JobStatus::Failed, "{second:#?}");
    assert!(second.objective_injected);
    assert!(second.retryable);
    let error = second.error.as_deref().unwrap();
    assert!(error.contains("disconnected"), "{error}");
    assert!(!second
        .stages
        .iter()
        .any(|stage| stage.stage == "optim_step"));
    // The lineage kept only the step that trained.
    assert_eq!(view.lineages[0].steps, 1);
    assert!(!view.invalid_objective_armed);

    println!("LEARNING_E2E_SESSION={}", session.id);
}
