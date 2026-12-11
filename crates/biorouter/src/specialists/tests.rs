use super::dataset::rows_from_messages;
use super::trainer::{planned_steps, simulated_loss};
use super::*;
use crate::conversation::message::Message;

fn store() -> (tempfile::TempDir, SpecialistStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SpecialistStore::open(dir.path().join("specialists"));
    (dir, store)
}

#[test]
fn create_validates_and_refuses_a_duplicate_name() {
    let (_dir, store) = store();
    assert!(matches!(
        store.create("   ", "", None),
        Err(SpecialistError::Invalid(_))
    ));
    assert!(matches!(
        store.create("x", "", Some("gpt-5")),
        Err(SpecialistError::Invalid(_))
    ));
    let made = store.create("Variant triage", "ACMG calls", None).unwrap();
    assert_eq!(made.base_model, DEFAULT_BASE_MODEL);
    assert_eq!(made.backend, TrainingBackend::Simulated);
    assert!(matches!(
        store.create("variant TRIAGE", "", None),
        Err(SpecialistError::Conflict(_))
    ));
}

#[test]
fn the_registry_survives_a_reopen() {
    let (dir, store) = store();
    let made = store.create("Cohort SQL", "", None).unwrap();
    drop(store);
    let reopened = SpecialistStore::open(dir.path().join("specialists"));
    assert_eq!(reopened.get(&made.id).unwrap().name, "Cohort SQL");
}

#[test]
fn set_sessions_dedupes_and_keeps_the_first_added_time() {
    let (_dir, store) = store();
    let made = store.create("A", "", None).unwrap();
    let first = store
        .set_sessions(&made.id, &["s1".into(), "s1".into(), "s2".into()])
        .unwrap();
    assert_eq!(first.sessions.len(), 2);
    let s1_added = first.sessions[0].added_at;
    let second = store
        .set_sessions(&made.id, &["s2".into(), "s1".into(), "s3".into()])
        .unwrap();
    let s1 = second
        .sessions
        .iter()
        .find(|s| s.session_id == "s1")
        .unwrap();
    assert_eq!(s1.added_at, s1_added);
    assert_eq!(second.sessions.len(), 3);
}

#[test]
fn a_version_needs_chats_and_only_one_runs_at_a_time() {
    let (_dir, store) = store();
    let made = store.create("A", "", None).unwrap();
    assert!(matches!(
        store.queue_version(
            &made.id,
            TrainingBackend::Simulated,
            TrainingConfig::default()
        ),
        Err(SpecialistError::Invalid(_))
    ));
    store.set_sessions(&made.id, &["s1".into()]).unwrap();
    assert!(matches!(
        store.queue_version(
            &made.id,
            TrainingBackend::BasetenLoops,
            TrainingConfig::default()
        ),
        Err(SpecialistError::Invalid(_))
    ));
    let v1 = store
        .queue_version(
            &made.id,
            TrainingBackend::Simulated,
            TrainingConfig::default(),
        )
        .unwrap();
    assert_eq!(v1.version, 1);
    assert_eq!(v1.model_ref, format!("specialist:{}@v1", made.id));
    assert_eq!(v1.session_ids, vec!["s1".to_string()]);
    assert!(matches!(
        store.queue_version(
            &made.id,
            TrainingBackend::Simulated,
            TrainingConfig::default()
        ),
        Err(SpecialistError::Conflict(_))
    ));
    // Delete is refused while it runs.
    assert!(matches!(
        store.delete(&made.id),
        Err(SpecialistError::Conflict(_))
    ));
    // A queued version no task owns is settled by cancel itself.
    let cancelled = store.cancel(&made.id, 1).unwrap();
    assert_eq!(cancelled.status, VersionStatus::Cancelled);
    let v2 = store
        .queue_version(
            &made.id,
            TrainingBackend::Simulated,
            TrainingConfig::default(),
        )
        .unwrap();
    assert_eq!(v2.version, 2);
}

#[test]
fn a_run_in_flight_at_start_up_is_interrupted_never_resumed() {
    let (dir, store) = store();
    let made = store.create("A", "", None).unwrap();
    store.set_sessions(&made.id, &["s1".into()]).unwrap();
    store
        .queue_version(
            &made.id,
            TrainingBackend::Simulated,
            TrainingConfig::default(),
        )
        .unwrap();
    store
        .update_version(&made.id, 1, |v| v.status = VersionStatus::Training)
        .unwrap();
    drop(store);
    let reopened = SpecialistStore::open(dir.path().join("specialists"));
    let version = &reopened.get(&made.id).unwrap().versions[0];
    assert_eq!(version.status, VersionStatus::Interrupted);
    assert!(version.error.is_some());
}

#[test]
fn delete_removes_the_record_and_its_files() {
    let (_dir, store) = store();
    let made = store.create("A", "", None).unwrap();
    let files = store.version_dir(&made.id, 1);
    std::fs::create_dir_all(&files).unwrap();
    store.delete(&made.id).unwrap();
    assert!(!files.exists());
    assert!(matches!(
        store.get(&made.id),
        Err(SpecialistError::NotFound)
    ));
}

fn turn(user: &str, reply: &str) -> Vec<Message> {
    vec![
        Message::user().with_text(user),
        Message::assistant().with_text(reply),
    ]
}

#[test]
fn rows_hold_whole_turns_and_count_their_targets() {
    let mut messages = turn("hello", "hi there");
    messages.extend(turn("second", "answer"));
    let rows = rows_from_messages(&messages, 1_000_000);
    assert_eq!(rows.rows.len(), 1);
    assert_eq!(rows.target_messages, 2);
    let formatted = rows.rows[0]["messages"].as_array().unwrap();
    assert_eq!(formatted.len(), 4);
    assert_eq!(formatted[0]["role"], "user");
    assert_eq!(formatted[1]["role"], "assistant");
}

#[test]
fn a_long_chat_splits_at_user_turns() {
    let long = "x".repeat(400);
    let mut messages = Vec::new();
    for _ in 0..5 {
        messages.extend(turn(&long, &long));
    }
    let rows = rows_from_messages(&messages, 2_000);
    assert!(rows.rows.len() > 1, "{} rows", rows.rows.len());
    for row in &rows.rows {
        assert_eq!(row["messages"][0]["role"], "user");
    }
    assert_eq!(rows.target_messages, 5);
}

#[test]
fn messages_the_model_never_saw_are_left_out() {
    let mut messages = turn("q", "a");
    messages.push(Message::assistant().with_text("note").user_only());
    let rows = rows_from_messages(&messages, 1_000_000);
    assert_eq!(rows.target_messages, 1);
}

#[test]
fn a_chat_with_no_reply_makes_no_rows() {
    let rows = rows_from_messages(&[Message::user().with_text("only a question")], 1_000_000);
    assert!(rows.rows.is_empty());
}

#[test]
fn planned_steps_are_bounded() {
    assert_eq!(planned_steps(1, 3, 4), 24);
    assert_eq!(planned_steps(10_000, 3, 4), 120);
    assert_eq!(planned_steps(60, 3, 4), 45);
}

#[test]
fn the_simulated_loss_falls() {
    let early: f64 = (1..=5).map(|s| simulated_loss(7, s, 100)).sum::<f64>() / 5.0;
    let late: f64 = (96..=100).map(|s| simulated_loss(7, s, 100)).sum::<f64>() / 5.0;
    assert!(early > late + 0.8, "early {early} late {late}");
    assert_eq!(simulated_loss(7, 10, 100), simulated_loss(7, 10, 100));
}

#[test]
fn exchanges_pair_each_request_with_its_final_reply() {
    let messages = vec![
        Message::user().with_text("first"),
        Message::assistant().with_text("working on it"),
        Message::assistant().with_text("final answer"),
        Message::user().with_text("second"),
        Message::assistant().with_text("second answer"),
        Message::assistant().with_text("hidden").user_only(),
        Message::user().with_text("unanswered"),
    ];
    let pairs = super::serving::exchanges(&messages);
    assert_eq!(
        pairs,
        vec![
            ("first".to_string(), "final answer".to_string()),
            ("second".to_string(), "second answer".to_string()),
        ]
    );
}
