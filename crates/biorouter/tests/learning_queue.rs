use biorouter::learning::{is_route_boundary, JobStatus, LearningStore, TurnOutcome, TurnSource};
use biorouter::session::{SessionManager, SessionType};

async fn fixture() -> (tempfile::TempDir, SessionManager, String) {
    let root = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(root.path().to_path_buf());
    let session = manager
        .create_session("/tmp".into(), "Learning".into(), SessionType::User)
        .await
        .unwrap();
    (root, manager, session.id)
}

#[tokio::test]
async fn disabled_by_default_and_requires_explicit_opt_in() {
    let (_root, manager, id) = fixture().await;
    let store = LearningStore::new(&manager);
    assert!(!store.snapshot(&id).await.unwrap().enabled);
    assert!(!store
        .enqueue(
            &id,
            "turn-1",
            TurnSource::User,
            TurnOutcome::Completed,
            &["message-1".into()]
        )
        .await
        .unwrap());
    assert!(store.claim_next(&id).await.unwrap().is_none());
}

#[tokio::test]
async fn concurrent_duplicates_schedule_one_logical_step() {
    let (_root, manager, id) = fixture().await;
    let store = LearningStore::new(&manager);
    store.configure(&id, true, false).await.unwrap();
    let messages = ["message-1".into()];
    let (a, b) = tokio::join!(
        store.enqueue(
            &id,
            "turn-1",
            TurnSource::User,
            TurnOutcome::Completed,
            &messages
        ),
        store.enqueue(
            &id,
            "turn-1",
            TurnSource::User,
            TurnOutcome::Completed,
            &messages
        ),
    );
    assert_ne!(a.unwrap(), b.unwrap());
    let snapshot = store.snapshot(&id).await.unwrap();
    assert_eq!(snapshot.completed_turns, 1);
    assert_eq!(snapshot.jobs.len(), 1);
}

#[tokio::test]
async fn internal_failed_and_cancelled_turns_are_not_training_steps() {
    let (_root, manager, id) = fixture().await;
    let store = LearningStore::new(&manager);
    store.configure(&id, true, false).await.unwrap();
    for (source, outcome) in [
        (TurnSource::Internal, TurnOutcome::Completed),
        (TurnSource::User, TurnOutcome::Cancelled),
        (TurnSource::User, TurnOutcome::Failed),
    ] {
        assert!(!store
            .enqueue(&id, "ignored", source, outcome, &["m".into()])
            .await
            .unwrap());
    }
    assert_eq!(store.snapshot(&id).await.unwrap().completed_turns, 0);
}

#[tokio::test]
async fn paused_sessions_capture_without_submitting_and_resume_in_order() {
    let (_root, manager, id) = fixture().await;
    let store = LearningStore::new(&manager);
    store.configure(&id, true, true).await.unwrap();
    for turn in ["turn-1", "turn-2"] {
        store
            .enqueue(
                &id,
                turn,
                TurnSource::User,
                TurnOutcome::Completed,
                &["m".into()],
            )
            .await
            .unwrap();
    }
    assert!(store.claim_next(&id).await.unwrap().is_none());
    store.configure(&id, true, false).await.unwrap();
    assert_eq!(
        store.claim_next(&id).await.unwrap().as_deref(),
        Some("turn-1")
    );
    assert!(store.claim_next(&id).await.unwrap().is_none());
    store
        .settle(&id, "turn-1", JobStatus::Succeeded)
        .await
        .unwrap();
    assert_eq!(
        store.claim_next(&id).await.unwrap().as_deref(),
        Some("turn-2")
    );
}

#[tokio::test]
async fn interrupted_optimizer_submission_blocks_replay_and_survives_restart() {
    let (root, manager, id) = fixture().await;
    let store = LearningStore::new(&manager);
    store.configure(&id, true, false).await.unwrap();
    for turn in ["turn-1", "turn-2"] {
        store
            .enqueue(
                &id,
                turn,
                TurnSource::User,
                TurnOutcome::Completed,
                &["m".into()],
            )
            .await
            .unwrap();
    }
    store.claim_next(&id).await.unwrap();
    manager.close().await;
    let manager = SessionManager::new(root.path().to_path_buf());
    let store = LearningStore::new(&manager);
    assert_eq!(store.mark_interrupted().await.unwrap(), 1);
    assert_eq!(
        store.snapshot(&id).await.unwrap().jobs[0].status,
        JobStatus::Uncertain
    );
    assert!(store.claim_next(&id).await.unwrap().is_none());
}

#[tokio::test]
async fn disabling_preserves_history_and_stops_claims() {
    let (_root, manager, id) = fixture().await;
    let store = LearningStore::new(&manager);
    store.configure(&id, true, false).await.unwrap();
    store
        .enqueue(
            &id,
            "turn-1",
            TurnSource::User,
            TurnOutcome::Completed,
            &["m".into()],
        )
        .await
        .unwrap();
    store.configure(&id, false, false).await.unwrap();
    assert!(store.claim_next(&id).await.unwrap().is_none());
    assert_eq!(store.snapshot(&id).await.unwrap().jobs.len(), 1);
}

#[tokio::test]
async fn an_unclaimed_job_cannot_be_marked_successful() {
    let (_root, manager, id) = fixture().await;
    let store = LearningStore::new(&manager);
    assert!(store
        .settle(&id, "missing", JobStatus::Succeeded)
        .await
        .is_err());
    assert!(store
        .settle(&id, "missing", JobStatus::Queued)
        .await
        .is_err());
}

#[test]
fn routing_occurs_before_turns_one_eleven_twenty_one() {
    let boundaries: Vec<_> = (0..=31).filter(|n| is_route_boundary(*n)).collect();
    assert_eq!(boundaries, vec![1, 11, 21, 31]);
}

#[tokio::test]
async fn concurrent_claims_cannot_start_two_optimizers() {
    let (_root, manager, id) = fixture().await;
    let store = LearningStore::new(&manager);
    store.configure(&id, true, false).await.unwrap();
    for turn in ["turn-1", "turn-2"] {
        store
            .enqueue(
                &id,
                turn,
                TurnSource::User,
                TurnOutcome::Completed,
                &["m".into()],
            )
            .await
            .unwrap();
    }
    let (a, b) = tokio::join!(store.claim_next(&id), store.claim_next(&id));
    assert_ne!(a.unwrap().is_some(), b.unwrap().is_some());
    assert_eq!(
        store
            .snapshot(&id)
            .await
            .unwrap()
            .jobs
            .iter()
            .filter(|job| job.status == JobStatus::Running)
            .count(),
        1
    );
}

#[tokio::test]
async fn malformed_evidence_does_not_advance_the_turn_counter() {
    let (_root, manager, id) = fixture().await;
    let store = LearningStore::new(&manager);
    store.configure(&id, true, false).await.unwrap();
    assert!(store
        .enqueue(&id, "turn-1", TurnSource::User, TurnOutcome::Completed, &[])
        .await
        .is_err());
    assert_eq!(store.snapshot(&id).await.unwrap().completed_turns, 0);
}

#[test]
fn next_routing_boundary_is_derived_from_completed_turns() {
    for (completed_turns, next) in [(0, 1), (1, 11), (9, 11), (10, 11), (11, 21), (20, 21)] {
        let snapshot = biorouter::learning::LearningSnapshot {
            completed_turns,
            ..Default::default()
        };
        assert_eq!(snapshot.next_route_turn(), next);
    }
}

mod pipeline {
    use super::fixture;
    use biorouter::learning::assessment::{
        heuristic, AssessmentInput, AssessmentSource, Objective, Revision,
    };
    use biorouter::learning::{
        EvidenceMessage, JobStatus, LearningBackendInfo, LearningStore, StepResult, TurnRecord,
    };

    fn backend() -> LearningBackendInfo {
        LearningBackendInfo {
            name: "simulated".into(),
            label: "Simulated".into(),
            live: false,
            worker_ready: true,
            isolation_ready: true,
            notes: vec![],
        }
    }

    fn evidence(text: &str) -> Vec<EvidenceMessage> {
        vec![
            EvidenceMessage {
                role: "user".into(),
                text: text.into(),
                tools: vec![],
            },
            EvidenceMessage {
                role: "assistant".into(),
                text: "An answer".into(),
                tools: vec!["developer__shell".into()],
            },
        ]
    }

    async fn record(store: &LearningStore<'_>, id: &str, turn: &str, text: &str) -> Option<u64> {
        store
            .record_turn(TurnRecord {
                session_id: id,
                turn_id: turn,
                message_ids: &[format!("{turn}-m")],
                evidence: &evidence(text),
                served_by: "baseten/glm",
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_turn_is_claimed_only_after_its_assessment_and_rehydrates_after_success() {
        let (_root, manager, id) = fixture().await;
        let store = LearningStore::new(&manager);
        store.configure(&id, true, false).await.unwrap();
        assert_eq!(
            record(&store, &id, "t1", "fix this python bug").await,
            Some(1)
        );
        assert!(store.claim_next_ready(&id).await.unwrap().is_none());

        let ev = evidence("fix this python bug");
        let assessment = heuristic(
            &AssessmentInput {
                evidence: &ev,
                previous: None,
                known_scenarios: &[],
            },
            None,
        );
        store
            .set_assessment(&id, "t1", &assessment, Some((10, 5)))
            .await
            .unwrap();
        let job = store.claim_next_ready(&id).await.unwrap().unwrap();
        assert_eq!(job.evidence.len(), 2);
        let objective = Objective::from_assessment(job.assessment.as_ref().unwrap());
        let (lineage, step) = store
            .prepare_step(&job, &objective, "simulated")
            .await
            .unwrap();
        assert_eq!((lineage.as_str(), step), ("lin-code-assistance", 1));
        store
            .complete_step(
                &job,
                &lineage,
                step,
                "simulated",
                &StepResult {
                    loss: 1.25,
                    metrics: [("tokens".to_string(), 2.0)].into(),
                    checkpoint_id: "sim-code-0001".into(),
                },
            )
            .await
            .unwrap();

        let view = store.view(&id, backend()).await.unwrap();
        assert_eq!(view.counts.succeeded, 1);
        let job = &view.jobs[0];
        assert_eq!(job.status, JobStatus::Succeeded);
        assert_eq!(job.assessment_source, "heuristic");
        assert_eq!(job.outcome.as_deref(), Some("unknown"));
        assert_eq!(job.checkpoint_id.as_deref(), Some("sim-code-0001"));
        assert_eq!(job.tool_calls, 1);
        assert_eq!(job.assessment_input_tokens, Some(10));
        assert_eq!(view.lineages.len(), 1);
        assert_eq!(view.lineages[0].steps, 1);
        assert!(!view.lineages[0].checkpoints[0].serving_ready);
    }

    #[tokio::test]
    async fn delayed_feedback_appends_a_revision_without_rewriting_history() {
        let (_root, manager, id) = fixture().await;
        let store = LearningStore::new(&manager);
        store.configure(&id, true, false).await.unwrap();
        record(&store, &id, "t1", "write an email").await;
        record(&store, &id, "t2", "that was wrong, try again").await;
        let ev = evidence("x");
        let mut first = heuristic(
            &AssessmentInput {
                evidence: &ev,
                previous: None,
                known_scenarios: &[],
            },
            None,
        );
        first.source = AssessmentSource::Driver;
        first.outcome = "success".into();
        store.set_assessment(&id, "t1", &first, None).await.unwrap();
        let mut second = first.clone();
        second.previous_turn_revision = Some(Revision {
            outcome: "failure".into(),
            rationale: "The user said it was wrong".into(),
        });
        store
            .set_assessment(&id, "t2", &second, None)
            .await
            .unwrap();
        // A second assessment of the same turn is ignored, never a rewrite.
        store.set_assessment(&id, "t2", &first, None).await.unwrap();

        let view = store.view(&id, backend()).await.unwrap();
        let t1 = &view.jobs[0];
        assert_eq!(t1.revisions.len(), 2);
        assert_eq!(t1.revisions[0].outcome, "success");
        assert_eq!(t1.revisions[1].outcome, "failure");
        assert_eq!(t1.revisions[1].revised_by_turn, "t2");
        assert_eq!(t1.outcome.as_deref(), Some("failure"));
        assert_eq!(view.jobs[1].revisions.len(), 1);
    }

    #[tokio::test]
    async fn a_route_is_decided_before_turn_eleven_and_keeps_the_hosted_driver() {
        let (_root, manager, id) = fixture().await;
        let store = LearningStore::new(&manager);
        store.configure(&id, true, false).await.unwrap();
        store.decide_route(&id, 1, "baseten/glm").await.unwrap();
        for turn in 1..=10 {
            record(&store, &id, &format!("t{turn}"), "hello").await;
        }
        let view = store.view(&id, backend()).await.unwrap();
        let turns: Vec<u64> = view.routes.iter().map(|r| r.effective_turn).collect();
        assert_eq!(turns, vec![1, 11]);
        assert_eq!(view.next_route_turn, 11);
        let driver = view.driver.unwrap();
        assert_eq!(driver.effective_turn, 11);
        assert_eq!(driver.driver, "baseten/glm");
        assert!(driver.rationale.contains("not consulted"));
    }

    #[tokio::test]
    async fn a_failed_step_retries_only_when_nothing_trained_and_uncertain_is_never_replayed() {
        let (_root, manager, id) = fixture().await;
        let store = LearningStore::new(&manager);
        store.configure(&id, true, false).await.unwrap();
        record(&store, &id, "t1", "a").await;
        record(&store, &id, "t2", "b").await;
        let ev = evidence("x");
        let assessment = heuristic(
            &AssessmentInput {
                evidence: &ev,
                previous: None,
                known_scenarios: &[],
            },
            None,
        );
        store
            .set_assessment(&id, "t1", &assessment, None)
            .await
            .unwrap();
        store
            .set_assessment(&id, "t2", &assessment, None)
            .await
            .unwrap();

        store.arm_invalid_objective(&id, true).await.unwrap();
        assert!(store.take_invalid_objective(&id).await.unwrap());
        assert!(!store.take_invalid_objective(&id).await.unwrap());

        let job = store.claim_next_ready(&id).await.unwrap().unwrap();
        store
            .fail_step(&id, &job.turn_id, "Objective rejected", false, true)
            .await
            .unwrap();
        let job = store.claim_next_ready(&id).await.unwrap().unwrap();
        store
            .fail_step(&id, &job.turn_id, "worker died in optim_step", true, false)
            .await
            .unwrap();
        // The uncertain step blocks every claim until it is reconciled.
        assert_eq!(store.retry_failed(&id).await.unwrap(), 1);
        assert!(store.claim_next_ready(&id).await.unwrap().is_none());
        assert_eq!(store.reconcile_uncertain(&id).await.unwrap(), 1);
        let view = store.view(&id, backend()).await.unwrap();
        assert_eq!(view.jobs[1].status, JobStatus::Failed);
        assert!(!view.jobs[1].retryable);
        assert_eq!(
            store.claim_next_ready(&id).await.unwrap().unwrap().turn_id,
            "t1"
        );
    }
}
