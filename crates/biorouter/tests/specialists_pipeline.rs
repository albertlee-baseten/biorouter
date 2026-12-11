//! A specialist version end to end, offline: real session storage, the real dataset builder and
//! the simulated trainer, from assigned chats to a Ready version with its files on disk.
//!
//! Everything lives in temporary directories; no global store and no network.

use std::sync::Arc;
use std::time::Duration;

use biorouter::conversation::message::Message;
use biorouter::privacy::SessionClassification;
use biorouter::session::{SessionManager, SessionType};
use biorouter::specialists::{
    serving, trainer, SpecialistStore, TrainingBackend, TrainingConfig, VersionStatus,
};

async fn chat(manager: &SessionManager, name: &str, turns: usize) -> String {
    let session = manager
        .create_session(std::env::temp_dir(), name.into(), SessionType::User)
        .await
        .unwrap();
    for i in 0..turns {
        manager
            .add_message(
                &session.id,
                &Message::user().with_text(format!("question {i}")),
            )
            .await
            .unwrap();
        manager
            .add_message(
                &session.id,
                &Message::assistant().with_text(format!("answer {i}")),
            )
            .await
            .unwrap();
    }
    session.id
}

async fn wait_for_end(
    store: &SpecialistStore,
    id: &str,
) -> biorouter::specialists::SpecialistVersion {
    for _ in 0..400 {
        let version = store.get(id).unwrap().versions.last().cloned().unwrap();
        if !version.status.is_active() {
            return version;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the run never finished");
}

#[tokio::test]
async fn a_version_trains_from_public_chats_and_leaves_out_private_ones() {
    // One millisecond per simulated step. This binary has one test, so no other test reads it.
    std::env::set_var("BIOROUTER_SPECIALIST_SIM_STEP_MS", "1");
    let dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(dir.path().join("data"));
    let store = Arc::new(SpecialistStore::open(dir.path().join("specialists")));

    let public_a = chat(&manager, "Cohort query", 3).await;
    let public_b = chat(&manager, "Variant call", 2).await;
    let private = chat(&manager, "Patient notes", 2).await;
    manager
        .update(&private)
        .raise_privacy(SessionClassification::Private, "test")
        .apply()
        .await
        .unwrap();
    let empty = chat(&manager, "Nothing yet", 0).await;

    let specialist = store.create("Variant triage", "", None).unwrap();
    store
        .set_sessions(
            &specialist.id,
            &[
                public_a.clone(),
                public_b.clone(),
                private.clone(),
                empty.clone(),
                "gone".into(),
            ],
        )
        .unwrap();
    let queued = store
        .queue_version(
            &specialist.id,
            TrainingBackend::Simulated,
            TrainingConfig::default(),
        )
        .unwrap();
    trainer::spawn(
        store.clone(),
        manager.clone(),
        specialist.id.clone(),
        queued.version,
    );

    let done = wait_for_end(&store, &specialist.id).await;
    assert_eq!(done.status, VersionStatus::Ready, "{:?}", done.error);
    let data = done.dataset.as_ref().unwrap();
    assert_eq!(data.sessions, 2);
    assert_eq!(data.target_messages, 5);
    let excluded: Vec<&str> = data
        .excluded
        .iter()
        .map(|e| e.session_id.as_str())
        .collect();
    assert!(excluded.contains(&private.as_str()));
    assert!(excluded.contains(&empty.as_str()));
    assert!(excluded.contains(&"gone"));
    assert_eq!(done.current_step, done.total_steps);
    assert_eq!(done.metrics.len() as u32, done.total_steps);
    assert!(done
        .checkpoint
        .as_deref()
        .unwrap()
        .starts_with("simulated://"));

    // The rows on disk are the public chats' raw turns, and nothing from the private one.
    let files = store.version_dir(&specialist.id, queued.version);
    let rows = std::fs::read_to_string(files.join("train.jsonl")).unwrap();
    assert_eq!(rows.lines().count(), data.examples);
    assert!(rows.contains("answer 2"));
    assert!(!rows.contains("Patient notes"));
    let job: serde_json::Value =
        serde_json::from_slice(&std::fs::read(files.join("loops-job.json")).unwrap()).unwrap();
    assert_eq!(job["backend"], "simulated");
    assert_eq!(job["base_model"], "Qwen/Qwen3.8-27B");

    // Serving stand-in: a new, empty chat takes the frozen block, built only from chats that
    // are public now, and the turn runner reads it back off the chat.
    manager
        .update(&public_b)
        .raise_privacy(SessionClassification::Private, "test")
        .apply()
        .await
        .unwrap();
    let current = store.get(&specialist.id).unwrap();
    let binding = serving::build_binding(&manager, &current, 1).await.unwrap();
    assert_eq!(binding.examples, 3, "three exchanges from the still-public chat; the two from the chat made private are left out");
    assert!(binding.instructions.contains("Variant triage"));
    assert!(binding.instructions.contains("answer 2"));
    let fresh = chat(&manager, "Specialist chat", 0).await;
    serving::bind(&manager, &fresh, &binding).await.unwrap();
    let bound = manager.get_session(&fresh, false).await.unwrap();
    assert_eq!(
        serving::instructions_for(&bound).as_deref(),
        Some(binding.instructions.as_str())
    );
    assert_eq!(serving::binding_for(&bound).unwrap().version, 1);
    // A chat that already has messages cannot be turned into a specialist chat.
    assert!(serving::bind(&manager, &public_a, &binding).await.is_err());

    // A second run is allowed once the first ended, and is numbered after it.
    let second = store
        .queue_version(
            &specialist.id,
            TrainingBackend::Simulated,
            TrainingConfig::default(),
        )
        .unwrap();
    assert_eq!(second.version, 2);
    trainer::spawn(store.clone(), manager.clone(), specialist.id.clone(), 2);
    // Stop it straight away: it settles as Cancelled, never Ready.
    store.cancel(&specialist.id, 2).unwrap();
    let stopped = wait_for_end(&store, &specialist.id).await;
    assert_eq!(stopped.status, VersionStatus::Cancelled);
}

#[tokio::test]
async fn a_run_with_nothing_to_learn_from_fails_in_words() {
    let dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(dir.path().join("data"));
    let store = Arc::new(SpecialistStore::open(dir.path().join("specialists")));
    let specialist = store.create("Empty", "", None).unwrap();
    store
        .set_sessions(&specialist.id, &["gone".into()])
        .unwrap();
    store
        .queue_version(
            &specialist.id,
            TrainingBackend::Simulated,
            TrainingConfig::default(),
        )
        .unwrap();
    trainer::spawn(store.clone(), manager, specialist.id.clone(), 1);
    let done = wait_for_end(&store, &specialist.id).await;
    assert_eq!(done.status, VersionStatus::Failed);
    assert!(done.error.unwrap().contains("could be used"));
}
