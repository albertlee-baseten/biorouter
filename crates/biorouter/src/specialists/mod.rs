//! Specialists: post-trained models built from the person's own chats.
//!
//! A **specialist** is a named model the person creates, assigns chats to, and trains. Each
//! training run produces an immutable **version** (`specialist:<id>@v<n>`) built from a frozen
//! dataset of the chats assigned when the run started. The design and its constraints are in
//! `docs/model-routing/specialists-on-baseten.md`; what this build does and does not do is in
//! `docs/model-routing/specialists-prototype.md`.
//!
//! # What runs here
//!
//! - The registry ([`SpecialistStore`]): one JSON document under the data directory, written
//!   atomically on every change. Small by construction (a handful of specialists, a handful of
//!   versions each), so a database would add nothing.
//! - The dataset builder ([`dataset`]): the assigned chats' raw turns as chat-format SFT rows,
//!   written as JSONL beside the version. Raw turns, never rewritten, per the design's
//!   "train on raw turns first" constraint.
//! - The trainer ([`trainer`]): one run at a time per specialist. **Only the simulated backend
//!   exists.** It walks the same stages a Baseten Loops run would and records a loss curve, but
//!   it trains nothing, and every surface says so.
//!
//! # Privacy
//!
//! Specialists are trained and served on Baseten, which is a public host, so **only public chats
//! may be assigned**, and the tier is checked twice: when a chat is assigned (the route refuses a
//! private one) and again when a dataset is frozen (a chat that became private since is left out
//! and named as excluded). The classification is a ratchet, so the second check is the one that
//! matters.

pub mod dataset;
pub mod serving;
pub mod trainer;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use once_cell::sync::OnceCell;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::config::paths::Paths;

/// The base model every specialist starts from (the Loops supported list's dense default).
pub const DEFAULT_BASE_MODEL: &str = "Qwen/Qwen3.8-27B";

/// The base models a specialist may start from. Only models Baseten Loops lists for LoRA
/// training belong here.
pub const BASE_MODELS: &[&str] = &[DEFAULT_BASE_MODEL];

/// Below this many chats a run is allowed (the backend is simulated) but the dataset is
/// flagged as too small to mean anything.
pub const RECOMMENDED_MIN_SESSIONS: usize = 3;

/// The most chats one specialist may hold. A bound, not a policy.
pub const MAX_SESSIONS: usize = 500;

const MAX_NAME_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 1000;

/// Where a version is trained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrainingBackend {
    /// Runs every stage locally and trains nothing. The only backend in this build.
    Simulated,
    /// Baseten Loops LoRA training. Declared so the interface can show it; refused at start
    /// until the gates in `specialists-on-baseten.md` are met.
    BasetenLoops,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VersionStatus {
    Queued,
    PreparingData,
    Training,
    Saving,
    Deploying,
    Ready,
    Failed,
    Cancelled,
    /// The daemon stopped while the run was in flight. Never resumed or replayed.
    Interrupted,
}

impl VersionStatus {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::PreparingData | Self::Training | Self::Saving | Self::Deploying
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AssignedSession {
    pub session_id: String,
    pub added_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ExcludedSession {
    pub session_id: String,
    /// One sentence, for the person.
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DatasetSummary {
    /// Chats that contributed at least one example.
    pub sessions: usize,
    /// SFT rows: consecutive whole turns of one chat that fit the context budget.
    pub examples: usize,
    /// Assistant messages the loss is computed on.
    pub target_messages: usize,
    /// A rough count (bytes / 4); the real tokenizer runs on the trainer.
    pub approx_tokens: usize,
    /// Examples cut to fit the context budget.
    pub truncated_examples: usize,
    #[serde(default)]
    pub excluded: Vec<ExcludedSession>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StepMetric {
    pub step: u32,
    pub loss: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TrainingConfig {
    pub lora_rank: u32,
    pub learning_rate: f64,
    pub epochs: u32,
    pub batch_size: u32,
    pub max_seq_len: u32,
}

impl Default for TrainingConfig {
    fn default() -> Self {
        Self {
            lora_rank: 16,
            learning_rate: 1e-4,
            epochs: 3,
            batch_size: 4,
            max_seq_len: 32_768,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SpecialistVersion {
    pub version: u32,
    pub status: VersionStatus,
    pub backend: TrainingBackend,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// The chats frozen into this version's dataset.
    pub session_ids: Vec<String>,
    pub dataset: Option<DatasetSummary>,
    pub config: TrainingConfig,
    pub total_steps: u32,
    pub current_step: u32,
    pub metrics: Vec<StepMetric>,
    pub error: Option<String>,
    /// The model name a chat would bind: `specialist:<id>@v<n>`.
    pub model_ref: String,
    /// Where the checkpoint lives. A local id for a simulated run, with no weights behind it.
    pub checkpoint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Specialist {
    pub id: String,
    pub name: String,
    pub description: String,
    pub base_model: String,
    pub backend: TrainingBackend,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub sessions: Vec<AssignedSession>,
    pub versions: Vec<SpecialistVersion>,
}

impl Specialist {
    pub fn latest_ready(&self) -> Option<&SpecialistVersion> {
        self.versions
            .iter()
            .rev()
            .find(|v| v.status == VersionStatus::Ready)
    }

    pub fn active_version(&self) -> Option<&SpecialistVersion> {
        self.versions.iter().find(|v| v.status.is_active())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SpecialistError {
    #[error("No specialist has that id.")]
    NotFound,
    #[error("No version {0} exists for this specialist.")]
    VersionNotFound(u32),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("The specialists registry could not be saved: {0}")]
    Storage(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Registry {
    #[serde(default = "schema_version")]
    schema_version: u32,
    #[serde(default)]
    specialists: Vec<Specialist>,
}

fn schema_version() -> u32 {
    1
}

/// The registry, held in memory and written through on every change.
pub struct SpecialistStore {
    root: PathBuf,
    state: Mutex<Registry>,
    /// Cancel flags for runs this process owns, keyed by `<id>@<version>`.
    cancels: Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>,
}

static STORE: OnceCell<Arc<SpecialistStore>> = OnceCell::new();

/// The process's store, under `<data dir>/specialists`.
pub fn store() -> Arc<SpecialistStore> {
    STORE
        .get_or_init(|| Arc::new(SpecialistStore::open(Paths::data_dir().join("specialists"))))
        .clone()
}

pub fn model_ref(id: &str, version: u32) -> String {
    format!("specialist:{id}@v{version}")
}

fn clean_name(name: &str) -> Result<String, SpecialistError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(SpecialistError::Invalid(
            "Give the specialist a name.".into(),
        ));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(SpecialistError::Invalid(format!(
            "A specialist's name can be at most {MAX_NAME_CHARS} characters."
        )));
    }
    Ok(name.to_string())
}

fn clean_description(description: &str) -> Result<String, SpecialistError> {
    let description = description.trim();
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(SpecialistError::Invalid(format!(
            "A description can be at most {MAX_DESCRIPTION_CHARS} characters."
        )));
    }
    Ok(description.to_string())
}

fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

impl SpecialistStore {
    /// Open (or start) the registry under `root`. A run left in flight by a previous process is
    /// marked [`VersionStatus::Interrupted`]: it is never resumed, because nothing proves where
    /// it stopped.
    pub fn open(root: PathBuf) -> Self {
        let path = root.join("registry.json");
        let mut registry: Registry = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(registry) => Some(registry),
                Err(error) => {
                    tracing::warn!(%error, "specialists registry unreadable; starting empty");
                    None
                }
            })
            .unwrap_or_default();
        let mut interrupted = false;
        for specialist in &mut registry.specialists {
            for version in &mut specialist.versions {
                if version.status.is_active() {
                    version.status = VersionStatus::Interrupted;
                    version.finished_at = Some(Utc::now());
                    version.error = Some(
                        "Biorouter stopped while this run was in progress. Start a new run to \
                         train again."
                            .into(),
                    );
                    interrupted = true;
                }
            }
        }
        let store = Self {
            root,
            state: Mutex::new(registry),
            cancels: Mutex::new(HashMap::new()),
        };
        if interrupted {
            let _ = store.persist(&store.state.lock().expect("specialists lock"));
        }
        store
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn version_dir(&self, id: &str, version: u32) -> PathBuf {
        self.root.join(id).join(format!("v{version}"))
    }

    fn persist(&self, registry: &Registry) -> Result<(), SpecialistError> {
        let bytes = serde_json::to_vec_pretty(registry)
            .map_err(|e| SpecialistError::Storage(e.to_string()))?;
        write_atomically(&self.root.join("registry.json"), &bytes)
            .map_err(|e| SpecialistError::Storage(e.to_string()))
    }

    /// Apply `change` to the registry and write it through. The change sees the whole registry
    /// so a uniqueness check and its write are one step.
    fn mutate<T>(
        &self,
        change: impl FnOnce(&mut Registry) -> Result<T, SpecialistError>,
    ) -> Result<T, SpecialistError> {
        let mut registry = self.state.lock().expect("specialists lock");
        let mut draft = Registry {
            schema_version: registry.schema_version,
            specialists: registry.specialists.clone(),
        };
        let out = change(&mut draft)?;
        self.persist(&draft)?;
        *registry = draft;
        Ok(out)
    }

    fn with_specialist<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Specialist) -> Result<T, SpecialistError>,
    ) -> Result<T, SpecialistError> {
        self.mutate(|registry| {
            let specialist = registry
                .specialists
                .iter_mut()
                .find(|s| s.id == id)
                .ok_or(SpecialistError::NotFound)?;
            let out = change(specialist)?;
            specialist.updated_at = Utc::now();
            Ok(out)
        })
    }

    pub fn list(&self) -> Vec<Specialist> {
        self.state
            .lock()
            .expect("specialists lock")
            .specialists
            .clone()
    }

    pub fn get(&self, id: &str) -> Result<Specialist, SpecialistError> {
        self.state
            .lock()
            .expect("specialists lock")
            .specialists
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or(SpecialistError::NotFound)
    }

    pub fn create(
        &self,
        name: &str,
        description: &str,
        base_model: Option<&str>,
    ) -> Result<Specialist, SpecialistError> {
        let name = clean_name(name)?;
        let description = clean_description(description)?;
        let base_model = base_model.unwrap_or(DEFAULT_BASE_MODEL);
        if !BASE_MODELS.contains(&base_model) {
            return Err(SpecialistError::Invalid(format!(
                "{base_model} is not a base model Baseten Loops can train. Choose {}.",
                BASE_MODELS.join(" or ")
            )));
        }
        let now = Utc::now();
        let specialist = Specialist {
            id: format!(
                "sp-{}",
                uuid::Uuid::new_v4()
                    .simple()
                    .to_string()
                    .chars()
                    .take(10)
                    .collect::<String>()
            ),
            name,
            description,
            base_model: base_model.to_string(),
            backend: TrainingBackend::Simulated,
            created_at: now,
            updated_at: now,
            sessions: Vec::new(),
            versions: Vec::new(),
        };
        self.mutate(|registry| {
            if registry
                .specialists
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(&specialist.name))
            {
                return Err(SpecialistError::Conflict(format!(
                    "A specialist named \u{201c}{}\u{201d} already exists.",
                    specialist.name
                )));
            }
            registry.specialists.push(specialist.clone());
            Ok(())
        })?;
        Ok(specialist)
    }

    pub fn rename(
        &self,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<Specialist, SpecialistError> {
        let name = name.map(clean_name).transpose()?;
        let description = description.map(clean_description).transpose()?;
        self.mutate(|registry| {
            if let Some(name) = &name {
                if registry
                    .specialists
                    .iter()
                    .any(|s| s.id != id && s.name.eq_ignore_ascii_case(name))
                {
                    return Err(SpecialistError::Conflict(format!(
                        "A specialist named \u{201c}{name}\u{201d} already exists."
                    )));
                }
            }
            let specialist = registry
                .specialists
                .iter_mut()
                .find(|s| s.id == id)
                .ok_or(SpecialistError::NotFound)?;
            if let Some(name) = name {
                specialist.name = name;
            }
            if let Some(description) = description {
                specialist.description = description;
            }
            specialist.updated_at = Utc::now();
            Ok(specialist.clone())
        })
    }

    /// Delete a specialist, its datasets and its local checkpoint records. Refused while a run
    /// is in flight, so a run never writes into a deleted record.
    pub fn delete(&self, id: &str) -> Result<(), SpecialistError> {
        self.mutate(|registry| {
            let index = registry
                .specialists
                .iter()
                .position(|s| s.id == id)
                .ok_or(SpecialistError::NotFound)?;
            if registry.specialists[index].active_version().is_some() {
                return Err(SpecialistError::Conflict(
                    "Stop the training run before deleting this specialist.".into(),
                ));
            }
            registry.specialists.remove(index);
            Ok(())
        })?;
        let dir = self.root.join(id);
        if dir.starts_with(&self.root) && dir != self.root {
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(())
    }

    /// Replace the set of assigned chats. The caller (the route) has already checked each chat's
    /// reach and tier; this only dedupes, bounds and keeps each chat's original `added_at`.
    pub fn set_sessions(
        &self,
        id: &str,
        session_ids: &[String],
    ) -> Result<Specialist, SpecialistError> {
        let mut seen = std::collections::HashSet::new();
        let ids: Vec<&String> = session_ids.iter().filter(|s| seen.insert(*s)).collect();
        if ids.len() > MAX_SESSIONS {
            return Err(SpecialistError::Invalid(format!(
                "A specialist can hold at most {MAX_SESSIONS} chats."
            )));
        }
        self.with_specialist(id, |specialist| {
            let now = Utc::now();
            let previous: HashMap<String, DateTime<Utc>> = specialist
                .sessions
                .iter()
                .map(|s| (s.session_id.clone(), s.added_at))
                .collect();
            specialist.sessions = ids
                .into_iter()
                .map(|session_id| AssignedSession {
                    session_id: session_id.clone(),
                    added_at: previous.get(session_id).copied().unwrap_or(now),
                })
                .collect();
            Ok(specialist.clone())
        })
    }

    /// Record a new queued version for the chats assigned now. Refused while another run of
    /// this specialist is in flight, or with no chats assigned.
    pub fn queue_version(
        &self,
        id: &str,
        backend: TrainingBackend,
        config: TrainingConfig,
    ) -> Result<SpecialistVersion, SpecialistError> {
        if backend == TrainingBackend::BasetenLoops {
            return Err(SpecialistError::Invalid(
                "Training on Baseten Loops is not available in this build. Use the simulated \
                 backend to try the flow."
                    .into(),
            ));
        }
        self.with_specialist(id, |specialist| {
            if let Some(active) = specialist.active_version() {
                return Err(SpecialistError::Conflict(format!(
                    "Version {} is still training. Wait for it to finish or stop it first.",
                    active.version
                )));
            }
            if specialist.sessions.is_empty() {
                return Err(SpecialistError::Invalid(
                    "Assign at least one chat before training.".into(),
                ));
            }
            let number = specialist
                .versions
                .iter()
                .map(|v| v.version)
                .max()
                .unwrap_or(0)
                + 1;
            let version = SpecialistVersion {
                version: number,
                status: VersionStatus::Queued,
                backend,
                created_at: Utc::now(),
                finished_at: None,
                session_ids: specialist
                    .sessions
                    .iter()
                    .map(|s| s.session_id.clone())
                    .collect(),
                dataset: None,
                config,
                total_steps: 0,
                current_step: 0,
                metrics: Vec::new(),
                error: None,
                model_ref: model_ref(&specialist.id, number),
                checkpoint: None,
            };
            specialist.versions.push(version.clone());
            Ok(version)
        })
    }

    /// Apply `change` to one version. Used by the trainer to record progress.
    pub fn update_version(
        &self,
        id: &str,
        version: u32,
        change: impl FnOnce(&mut SpecialistVersion),
    ) -> Result<SpecialistVersion, SpecialistError> {
        self.with_specialist(id, |specialist| {
            let v = specialist
                .versions
                .iter_mut()
                .find(|v| v.version == version)
                .ok_or(SpecialistError::VersionNotFound(version))?;
            change(v);
            Ok(v.clone())
        })
    }

    fn cancel_key(id: &str, version: u32) -> String {
        format!("{id}@{version}")
    }

    pub(crate) fn register_run(
        &self,
        id: &str,
        version: u32,
    ) -> Arc<std::sync::atomic::AtomicBool> {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.cancels
            .lock()
            .expect("specialists cancel lock")
            .insert(Self::cancel_key(id, version), flag.clone());
        flag
    }

    pub(crate) fn finish_run(&self, id: &str, version: u32) {
        self.cancels
            .lock()
            .expect("specialists cancel lock")
            .remove(&Self::cancel_key(id, version));
    }

    /// Ask a run to stop. The run settles the version as Cancelled at its next step; a version
    /// that is no longer running is left as it is.
    pub fn cancel(&self, id: &str, version: u32) -> Result<SpecialistVersion, SpecialistError> {
        let current = self
            .get(id)?
            .versions
            .into_iter()
            .find(|v| v.version == version)
            .ok_or(SpecialistError::VersionNotFound(version))?;
        if !current.status.is_active() {
            return Ok(current);
        }
        let flag = self
            .cancels
            .lock()
            .expect("specialists cancel lock")
            .get(&Self::cancel_key(id, version))
            .cloned();
        match flag {
            Some(flag) => {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(current)
            }
            // No task owns it (it never started): settle it here.
            None => self.update_version(id, version, |v| {
                v.status = VersionStatus::Cancelled;
                v.finished_at = Some(Utc::now());
            }),
        }
    }
}
