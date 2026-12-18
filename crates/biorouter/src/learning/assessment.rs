//! The driver's assessment of a turn: which scenario it belongs to, how it
//! went, whether it changes the previous turn's outcome, and the objective a
//! training step should optimise.
//!
//! The driver is the chat's own model, called with the provider that served
//! the turn, so the assessment reaches no model the chat did not already reach.
//! When the driver cannot answer, [`heuristic`] stands in and the assessment
//! says so (`source: heuristic`); it is never presented as the driver's view.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::EvidenceMessage;
use crate::conversation::message::Message;
use crate::providers::base::Provider;

const DRIVER_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_OBJECTIVE_BYTES: usize = 16 * 1024;
const MAX_SCENARIO_LEN: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssessmentSource {
    Driver,
    Heuristic,
}

impl AssessmentSource {
    pub fn as_str(self) -> &'static str {
        match self {
            AssessmentSource::Driver => "driver",
            AssessmentSource::Heuristic => "heuristic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    pub outcome: String,
    pub rationale: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assessment {
    pub source: AssessmentSource,
    pub scenario: String,
    pub scenario_description: String,
    pub rubric: String,
    /// `success`, `partial`, `failure` or `unknown`. Silence is `unknown`.
    pub outcome: String,
    pub outcome_rationale: String,
    #[serde(default)]
    pub previous_turn_revision: Option<Revision>,
    pub objective_summary: String,
    pub objective_code: String,
    /// Why this is not the driver's own complete answer, when it is not.
    #[serde(default)]
    pub note: Option<String>,
}

/// The objective a step runs: the assessment's, or a test control's.
#[derive(Debug, Clone)]
pub struct Objective {
    pub summary: String,
    pub source: String,
    pub injected: bool,
}

impl Objective {
    pub fn from_assessment(assessment: &Assessment) -> Self {
        Self {
            summary: assessment.objective_summary.clone(),
            source: assessment.objective_code.clone(),
            injected: false,
        }
    }

    /// The panel's "invalid objective" test control: a loss that does not
    /// depend on the log-probabilities, which validation must refuse.
    pub fn deliberately_invalid() -> Self {
        Self {
            summary: "Test control: a constant loss disconnected from the log-probabilities".into(),
            source: INVALID_OBJECTIVE.into(),
            injected: true,
        }
    }

    pub fn hash(&self) -> String {
        let digest = Sha256::digest(self.source.as_bytes());
        digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

pub const BUILTIN_OBJECTIVE: &str = r#"def objective(logprobs, targets, context):
    # Supervised target: raise the log-likelihood of the selected assistant
    # tokens, weighted per datum by the assessed outcome.
    weights = context.get("weights") or [1.0] * len(logprobs)
    total = torch.zeros((), dtype=torch.float64)
    count = 0
    for lp, w in zip(logprobs, weights):
        total = total - w * lp.sum()
        count += lp.numel()
    loss = total / max(count, 1)
    return loss, {"tokens": float(count), "mean_logprob": float(-loss.detach())}
"#;

const INVALID_OBJECTIVE: &str = r#"def objective(logprobs, targets, context):
    # Deliberately invalid (test control): the loss ignores the model.
    return torch.tensor(1.0, dtype=torch.float64), {"constant": 1.0}
"#;

const DRIVER_SYSTEM: &str = r#"You are the driver of a continuous-learning loop. You never talk to the user here. You read one completed chat turn and return ONE JSON object, nothing else.

Fields:
- "scenario": a short kebab-case name for the kind of capability this turn exercised (for example "python-data-analysis", "literature-summary"). Reuse a name from KNOWN_SCENARIOS when the turn fits one.
- "scenario_description": one sentence.
- "rubric": one or two sentences saying what a good answer to this kind of request does.
- "outcome": "success", "partial", "failure" or "unknown". Use "unknown" when nothing in the turn shows how it went; never assume success from silence.
- "outcome_rationale": one sentence citing evidence from the turn.
- "previous_turn_revision": null, or {"outcome": ..., "rationale": ...} when THIS turn's user message is feedback (a correction, thanks, a complaint) that changes how the PREVIOUS turn went.
- "objective_summary": one sentence saying what the training objective optimises.
- "objective_code": Python source defining objective(logprobs, targets, context).
  * logprobs: list of 1-D float64 torch tensors, the per-token log-probabilities of the assistant target tokens, one tensor per datum. They require grad.
  * targets: list of lists of int token ids, aligned with logprobs.
  * context: dict with "outcome" (str) and "weights" (list of float, one per datum).
  * `torch` is already in scope. Do not import anything, do not read files or the network.
  * Return (loss, metrics): loss is a finite scalar tensor that depends on logprobs; metrics is a dict of str to finite float.
  * Do not train toward a failed answer as if it were a good one."#;

#[derive(Debug, Deserialize)]
struct DriverAnswer {
    scenario: Option<String>,
    scenario_description: Option<String>,
    rubric: Option<String>,
    outcome: Option<String>,
    outcome_rationale: Option<String>,
    previous_turn_revision: Option<Revision>,
    objective_summary: Option<String>,
    objective_code: Option<String>,
}

/// What the driver is shown.
pub struct AssessmentInput<'a> {
    pub evidence: &'a [EvidenceMessage],
    pub previous: Option<(&'a [EvidenceMessage], Option<&'a str>)>,
    pub known_scenarios: &'a [String],
}

/// Ask the driver. Falls back to [`heuristic`], with a note, on any failure.
pub async fn assess(
    provider: Option<Arc<dyn Provider>>,
    input: AssessmentInput<'_>,
) -> (Assessment, Option<(i64, i64)>) {
    let Some(provider) = provider else {
        return (
            heuristic(&input, Some("No driver model was available for this turn.")),
            None,
        );
    };
    match tokio::time::timeout(DRIVER_TIMEOUT, ask_driver(provider, &input)).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(error)) => (
            heuristic(
                &input,
                Some(&format!("The driver's assessment failed: {error}")),
            ),
            None,
        ),
        Err(_) => (
            heuristic(
                &input,
                Some("The driver did not answer within 120 seconds."),
            ),
            None,
        ),
    }
}

async fn ask_driver(
    provider: Arc<dyn Provider>,
    input: &AssessmentInput<'_>,
) -> Result<(Assessment, Option<(i64, i64)>)> {
    let mut prompt = String::new();
    prompt.push_str("KNOWN_SCENARIOS: ");
    prompt.push_str(&serde_json::to_string(input.known_scenarios)?);
    if let Some((previous, outcome)) = input.previous {
        prompt.push_str("\n\nPREVIOUS_TURN (outcome so far: ");
        prompt.push_str(outcome.unwrap_or("unknown"));
        prompt.push_str("):\n");
        prompt.push_str(&serde_json::to_string(&clip(previous, 2000))?);
    }
    prompt.push_str("\n\nTHIS_TURN:\n");
    prompt.push_str(&serde_json::to_string(&clip(input.evidence, 4000))?);
    prompt.push_str("\n\nReturn the JSON object now.");

    let (message, usage) = provider
        .complete(DRIVER_SYSTEM, &[Message::user().with_text(prompt)], &[])
        .await
        .map_err(|error| anyhow!("{error}"))?;
    let text = message.as_concat_text();
    let answer: DriverAnswer = serde_json::from_str(extract_json(&text)?)
        .map_err(|error| anyhow!("the driver's answer was not the requested JSON ({error})"))?;
    let usage = Some((
        i64::from(usage.usage.input_tokens.unwrap_or(0)),
        i64::from(usage.usage.output_tokens.unwrap_or(0)),
    ));
    Ok((normalize(answer, input), usage))
}

/// Keep the driver's prompt bounded: the newest characters of each message.
fn clip(evidence: &[EvidenceMessage], per_message: usize) -> Vec<EvidenceMessage> {
    evidence
        .iter()
        .map(|message| {
            let mut message = message.clone();
            if message.text.len() > per_message {
                message.text = super::truncate(&message.text, per_message);
            }
            message
        })
        .collect()
}

fn extract_json(text: &str) -> Result<&str> {
    let start = text
        .find('{')
        .ok_or_else(|| anyhow!("the driver's answer held no JSON object"))?;
    let end = text
        .rfind('}')
        .filter(|end| *end > start)
        .ok_or_else(|| anyhow!("the driver's answer held no complete JSON object"))?;
    text.get(start..=end)
        .ok_or_else(|| anyhow!("the driver's answer held no complete JSON object"))
}

pub fn slug(raw: &str) -> String {
    let mut slug = String::new();
    for character in raw.trim().to_lowercase().chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= MAX_SCENARIO_LEN {
            break;
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "general".into()
    } else {
        slug
    }
}

fn outcome(raw: Option<&str>) -> String {
    match raw.map(|value| value.trim().to_lowercase()) {
        Some(value) if ["success", "partial", "failure", "unknown"].contains(&value.as_str()) => {
            value
        }
        _ => "unknown".into(),
    }
}

fn normalize(answer: DriverAnswer, input: &AssessmentInput<'_>) -> Assessment {
    let fallback = heuristic(input, None);
    let mut notes = Vec::new();
    let objective_code = match answer.objective_code {
        Some(code) if code.len() > MAX_OBJECTIVE_BYTES => {
            notes.push("The driver's objective exceeded 16 KB; the built-in objective was used.");
            None
        }
        Some(code) if !code.contains("def objective") => {
            notes.push(
                "The driver's code did not define objective(); the built-in objective was used.",
            );
            None
        }
        Some(code) => Some(code),
        None => {
            notes.push("The driver wrote no objective; the built-in objective was used.");
            None
        }
    };
    let custom_objective = objective_code.is_some();
    Assessment {
        source: AssessmentSource::Driver,
        scenario: answer
            .scenario
            .as_deref()
            .map(slug)
            .unwrap_or(fallback.scenario),
        scenario_description: answer
            .scenario_description
            .unwrap_or(fallback.scenario_description),
        rubric: answer.rubric.unwrap_or(fallback.rubric),
        outcome: outcome(answer.outcome.as_deref()),
        outcome_rationale: answer
            .outcome_rationale
            .unwrap_or_else(|| "The driver gave no rationale.".into()),
        previous_turn_revision: answer
            .previous_turn_revision
            .filter(|_| input.previous.is_some())
            .map(|revision| Revision {
                outcome: outcome(Some(&revision.outcome)),
                rationale: revision.rationale,
            }),
        objective_summary: if custom_objective {
            answer
                .objective_summary
                .unwrap_or_else(|| "Driver-generated objective".into())
        } else {
            fallback.objective_summary
        },
        objective_code: objective_code.unwrap_or(fallback.objective_code),
        note: (!notes.is_empty()).then(|| notes.join(" ")),
    }
}

/// A deterministic stand-in for the driver. It never claims an outcome it
/// cannot see, and it uses the built-in objective.
pub fn heuristic(input: &AssessmentInput<'_>, note: Option<&str>) -> Assessment {
    let request = input
        .evidence
        .iter()
        .find(|message| message.role == "user")
        .map(|message| message.text.to_lowercase())
        .unwrap_or_default();
    let used_tools = input
        .evidence
        .iter()
        .any(|message| !message.tools.is_empty());
    let rules: &[(&[&str], &str, &str)] = &[
        (
            &[
                "gene", "protein", "variant", "cohort", "patient", "clinical", "omics", "rna",
            ],
            "biomedical-analysis",
            "Biomedical questions and analyses",
        ),
        (
            &[
                "python", "code", "function", "bug", "script", "rust", "error", "test",
            ],
            "code-assistance",
            "Writing, fixing or explaining code",
        ),
        (
            &[
                "plot",
                "chart",
                "csv",
                "data",
                "table",
                "statistic",
                "dataframe",
            ],
            "data-analysis",
            "Analysing and visualising data",
        ),
        (
            &[
                "write", "draft", "summar", "email", "paper", "abstract", "edit",
            ],
            "writing",
            "Drafting, editing and summarising text",
        ),
    ];
    let (scenario, description) = rules
        .iter()
        .find(|(words, _, _)| words.iter().any(|word| request.contains(word)))
        .map(|(_, scenario, description)| (scenario.to_string(), description.to_string()))
        .unwrap_or_else(|| ("general".into(), "General requests".into()));
    let scenario = input
        .known_scenarios
        .iter()
        .find(|known| **known == scenario)
        .cloned()
        .unwrap_or(scenario);
    Assessment {
        source: AssessmentSource::Heuristic,
        scenario,
        scenario_description: description,
        rubric: if used_tools {
            "Uses tools to produce a correct, verified result and reports it plainly.".into()
        } else {
            "Answers the request directly and correctly.".into()
        },
        outcome: "unknown".into(),
        outcome_rationale: "A keyword heuristic cannot judge how the turn went.".into(),
        previous_turn_revision: None,
        objective_summary: "Built-in objective: outcome-weighted token log-likelihood".into(),
        objective_code: BUILTIN_OBJECTIVE.into(),
        note: note.map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(text: &str) -> Vec<EvidenceMessage> {
        vec![
            EvidenceMessage {
                role: "user".into(),
                text: text.into(),
                tools: vec![],
            },
            EvidenceMessage {
                role: "assistant".into(),
                text: "Done.".into(),
                tools: vec![],
            },
        ]
    }

    #[test]
    fn slugs_are_bounded_kebab_case() {
        assert_eq!(slug("  Python Data Analysis!! "), "python-data-analysis");
        assert_eq!(slug("***"), "general");
        assert!(slug(&"a".repeat(200)).len() <= MAX_SCENARIO_LEN);
    }

    #[test]
    fn the_heuristic_never_claims_an_outcome() {
        let evidence = evidence("Please fix this python function");
        let input = AssessmentInput {
            evidence: &evidence,
            previous: None,
            known_scenarios: &[],
        };
        let assessment = heuristic(&input, Some("why"));
        assert_eq!(assessment.source, AssessmentSource::Heuristic);
        assert_eq!(assessment.scenario, "code-assistance");
        assert_eq!(assessment.outcome, "unknown");
        assert_eq!(assessment.note.as_deref(), Some("why"));
    }

    #[test]
    fn a_driver_answer_is_normalised_and_its_code_kept() {
        let evidence = evidence("hi");
        let input = AssessmentInput {
            evidence: &evidence,
            previous: None,
            known_scenarios: &[],
        };
        let text = r#"Sure: ```json
        {"scenario": "Greeting Small Talk", "outcome": "SUCCESS", "outcome_rationale": "x",
         "previous_turn_revision": {"outcome": "failure", "rationale": "y"},
         "objective_code": "def objective(logprobs, targets, context):\n    return -logprobs[0].sum(), {}"}
        ```"#;
        let answer: DriverAnswer = serde_json::from_str(extract_json(text).unwrap()).unwrap();
        let assessment = normalize(answer, &input);
        assert_eq!(assessment.scenario, "greeting-small-talk");
        assert_eq!(assessment.outcome, "success");
        // No previous turn, so a revision has nothing to revise.
        assert!(assessment.previous_turn_revision.is_none());
        assert!(assessment.objective_code.contains("logprobs[0]"));
        assert!(assessment.note.is_none());
    }

    #[test]
    fn a_driver_answer_without_code_falls_back_and_says_so() {
        let evidence = evidence("hi");
        let input = AssessmentInput {
            evidence: &evidence,
            previous: None,
            known_scenarios: &[],
        };
        let answer: DriverAnswer =
            serde_json::from_str(r#"{"scenario":"x","outcome":"maybe"}"#).unwrap();
        let assessment = normalize(answer, &input);
        assert_eq!(assessment.outcome, "unknown");
        assert_eq!(assessment.objective_code, BUILTIN_OBJECTIVE);
        assert!(assessment.note.unwrap().contains("built-in"));
    }
}
