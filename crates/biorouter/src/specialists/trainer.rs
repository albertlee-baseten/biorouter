//! Run one version through its stages.
//!
//! Only the **simulated** backend exists. It freezes the real dataset (so the rows a Loops run
//! would read are on disk and inspectable) and writes `loops-job.json` describing the run that
//! would be submitted. Then it walks the stages a Baseten Loops LoRA run goes through, recording
//! a plausible loss curve. It trains nothing: the checkpoint is a local id with no weights
//! behind it, and every record says `simulated`.
//!
//! One run per specialist at a time ([`SpecialistStore::queue_version`] refuses a second), and a
//! run never outlives its process: a restart marks it Interrupted rather than resuming it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;

use crate::session::SessionManager;

use super::{dataset, SpecialistStore, StepMetric, TrainingBackend, VersionStatus};

/// How long one simulated optimizer step takes. `BIOROUTER_SPECIALIST_SIM_STEP_MS` overrides
/// it, so a test can run a whole version in milliseconds.
fn step_interval() -> Duration {
    let ms = std::env::var("BIOROUTER_SPECIALIST_SIM_STEP_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(220);
    Duration::from_millis(ms)
}

const MIN_STEPS: u32 = 24;
const MAX_STEPS: u32 = 120;

/// Steps for `examples` rows: one pass over the data per epoch, in batches.
pub fn planned_steps(examples: usize, epochs: u32, batch_size: u32) -> u32 {
    let per_epoch = (examples as u32).div_ceil(batch_size.max(1));
    (per_epoch * epochs.max(1)).clamp(MIN_STEPS, MAX_STEPS)
}

/// A deterministic, decaying loss with a little noise, seeded by the version so a reload draws
/// the same curve.
pub fn simulated_loss(seed: u64, step: u32, total: u32) -> f64 {
    let t = step as f64 / total.max(1) as f64;
    let mut x = seed ^ (step as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    let noise = (x % 1000) as f64 / 1000.0 - 0.5;
    0.42 + 1.55 * (-3.4 * t).exp() + noise * 0.07 * (1.0 - 0.6 * t)
}

fn seed_for(id: &str, version: u32) -> u64 {
    id.bytes()
        .fold(1469598103934665603u64, |h, b| {
            (h ^ b as u64).wrapping_mul(1099511628211)
        })
        .wrapping_add(version as u64)
}

/// Pause for `duration`, waking early if the run is cancelled. Returns false when cancelled.
async fn wait(cancel: &AtomicBool, duration: Duration) -> bool {
    let slice = Duration::from_millis(50);
    let mut left = duration;
    while left > Duration::ZERO {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        let nap = left.min(slice);
        tokio::time::sleep(nap).await;
        left = left.saturating_sub(nap);
    }
    !cancel.load(Ordering::SeqCst)
}

/// Start `version` of specialist `id` in the background.
pub fn spawn(store: Arc<SpecialistStore>, sessions: SessionManager, id: String, version: u32) {
    let cancel = store.register_run(&id, version);
    tokio::spawn(async move {
        let result = run(&store, &sessions, &id, version, &cancel).await;
        if let Err(error) = result {
            tracing::warn!(%error, specialist = %id, version, "specialist run failed");
            let message = error.to_string();
            let _ = store.update_version(&id, version, |v| {
                v.status = VersionStatus::Failed;
                v.error = Some(message);
                v.finished_at = Some(Utc::now());
            });
        }
        store.finish_run(&id, version);
    });
}

fn settle_cancelled(store: &SpecialistStore, id: &str, version: u32) -> anyhow::Result<()> {
    store.update_version(id, version, |v| {
        v.status = VersionStatus::Cancelled;
        v.finished_at = Some(Utc::now());
    })?;
    Ok(())
}

async fn run(
    store: &SpecialistStore,
    sessions: &SessionManager,
    id: &str,
    version: u32,
    cancel: &AtomicBool,
) -> anyhow::Result<()> {
    let specialist = store.get(id)?;
    let record = specialist
        .versions
        .iter()
        .find(|v| v.version == version)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("version {version} disappeared"))?;
    if record.backend != TrainingBackend::Simulated {
        anyhow::bail!("Only the simulated backend can run in this build.");
    }

    // 1. Freeze the dataset. This part is real.
    store.update_version(id, version, |v| v.status = VersionStatus::PreparingData)?;
    let dir = store.version_dir(id, version);
    let dataset_path = dir.join("train.jsonl");
    let summary = dataset::build(
        sessions,
        &record.session_ids,
        record.config.max_seq_len,
        &dataset_path,
    )
    .await?;
    if !wait(cancel, step_interval() * 3).await {
        return settle_cancelled(store, id, version);
    }
    if summary.examples == 0 {
        let excluded = summary.excluded.len();
        store.update_version(id, version, |v| {
            v.dataset = Some(summary);
            v.status = VersionStatus::Failed;
            v.finished_at = Some(Utc::now());
            v.error = Some(if excluded > 0 {
                "None of the assigned chats could be used. See the excluded chats below.".into()
            } else {
                "The assigned chats have no replies to learn from yet.".into()
            });
        })?;
        return Ok(());
    }

    let total = planned_steps(
        summary.examples,
        record.config.epochs,
        record.config.batch_size,
    );
    let job = serde_json::json!({
        "backend": "simulated",
        "note": "Describes the Baseten Loops run this version stands in for. Nothing was submitted.",
        "specialist": id,
        "version": version,
        "model_ref": record.model_ref,
        "base_model": specialist.base_model,
        "recipe": "sft",
        "dataset": "train.jsonl",
        "examples": summary.examples,
        "lora_rank": record.config.lora_rank,
        "learning_rate": record.config.learning_rate,
        "epochs": record.config.epochs,
        "batch_size": record.config.batch_size,
        "max_seq_len": record.config.max_seq_len,
        "planned_steps": total,
    });
    std::fs::write(dir.join("loops-job.json"), serde_json::to_vec_pretty(&job)?)?;
    store.update_version(id, version, |v| {
        v.dataset = Some(summary);
        v.total_steps = total;
        v.status = VersionStatus::Training;
    })?;

    // 2. Train (simulated).
    let seed = seed_for(id, version);
    for step in 1..=total {
        if !wait(cancel, step_interval()).await {
            return settle_cancelled(store, id, version);
        }
        let loss = (simulated_loss(seed, step, total) * 10_000.0).round() / 10_000.0;
        store.update_version(id, version, |v| {
            v.current_step = step;
            v.metrics.push(StepMetric { step, loss });
        })?;
    }

    // 3. Save the adapter, 4. deploy it. Both simulated.
    store.update_version(id, version, |v| v.status = VersionStatus::Saving)?;
    if !wait(cancel, step_interval() * 4).await {
        return settle_cancelled(store, id, version);
    }
    store.update_version(id, version, |v| {
        v.checkpoint = Some(format!("simulated://{id}/v{version}/step-{total}"));
        v.status = VersionStatus::Deploying;
    })?;
    if !wait(cancel, step_interval() * 6).await {
        return settle_cancelled(store, id, version);
    }
    store.update_version(id, version, |v| {
        v.status = VersionStatus::Ready;
        v.finished_at = Some(Utc::now());
    })?;
    Ok(())
}
