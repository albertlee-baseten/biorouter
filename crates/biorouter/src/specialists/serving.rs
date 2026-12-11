//! The serving **stand-in**: chat with a Ready version before real weights exist.
//!
//! A specialist chat is an ordinary chat on the model the person already uses, with one
//! system-prompt block added: who the specialist is, what it is for, and a few example
//! exchanges taken from the chats its version was trained on. It is in-context imitation, not
//! the post-trained model, and every surface says so.
//!
//! # Where the binding lives
//!
//! On the chat itself, as extension state (`specialist.v1`), written once when the chat is
//! started from the Specialists page. The block is **frozen** at that moment, so a later run,
//! rename or delete never changes a chat already under way (the deferred design's "a chat pins
//! its version"). The turn runner re-applies it to the agent before every turn
//! ([`instructions_for`]), because an agent is rebuilt when a chat is reopened or the daemon
//! restarts.
//!
//! # Privacy
//!
//! Examples are taken only from chats that are public **now** and were the person's own. The
//! frozen copy then travels with the specialist chat, as trained weights would carry what they
//! were trained on; a source chat made private later does not reach back into it.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::conversation::message::{Message, MessageContent};
use crate::privacy::SessionClassification;
use crate::session::extension_data::ExtensionState;
use crate::session::{Session, SessionManager, SessionType};

use super::{Specialist, VersionStatus};

/// The most example exchanges a stand-in carries.
pub const MAX_EXAMPLES: usize = 6;
/// Each side of one example is cut to this many characters.
const MAX_SIDE_CHARS: usize = 1_500;
/// The whole examples section stays under this many characters (~3k tokens).
const MAX_EXAMPLES_CHARS: usize = 12_000;

/// A chat's link to the specialist version it talks to.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SpecialistBinding {
    pub specialist_id: String,
    pub version: u32,
    pub name: String,
    pub model_ref: String,
    /// How many example exchanges the frozen block carries.
    pub examples: usize,
    /// The system-prompt block, frozen when the chat started.
    #[serde(default)]
    pub instructions: String,
}

impl ExtensionState for SpecialistBinding {
    const EXTENSION_NAME: &'static str = "specialist";
    const VERSION: &'static str = "v1";
}

/// The specialist block for `session`, when it was started as a specialist chat.
pub fn instructions_for(session: &Session) -> Option<String> {
    SpecialistBinding::from_extension_data(&session.extension_data)
        .map(|binding| binding.instructions)
        .filter(|text| !text.trim().is_empty())
}

/// The binding a chat would carry, when it was started as a specialist chat.
pub fn binding_for(session: &Session) -> Option<SpecialistBinding> {
    SpecialistBinding::from_extension_data(&session.extension_data)
}

fn text_of(message: &Message) -> String {
    message
        .content
        .iter()
        .filter_map(|c| match c {
            MessageContent::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn cut(text: &str) -> String {
    if text.chars().count() <= MAX_SIDE_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(MAX_SIDE_CHARS).collect();
    format!("{kept} …")
}

/// Pairs of (the person's request, the final reply to it) from one chat. The final reply is the
/// last assistant text before the next request, so tool loops collapse to their answer.
pub fn exchanges(messages: &[Message]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut request: Option<String> = None;
    let mut reply: Option<String> = None;
    for message in messages.iter().filter(|m| m.is_agent_visible()) {
        let text = text_of(message);
        match message.role {
            rmcp::model::Role::User if !text.is_empty() => {
                if let (Some(q), Some(a)) = (request.take(), reply.take()) {
                    out.push((q, a));
                }
                request = Some(text);
                reply = None;
            }
            rmcp::model::Role::Assistant if !text.is_empty() => reply = Some(text),
            _ => {}
        }
    }
    if let (Some(q), Some(a)) = (request, reply) {
        out.push((q, a));
    }
    out
}

/// Build the frozen block for `version` of `specialist` from its chats as they are now.
pub async fn build_binding(
    sessions: &SessionManager,
    specialist: &Specialist,
    version: u32,
) -> Result<SpecialistBinding> {
    let record = specialist
        .versions
        .iter()
        .find(|v| v.version == version)
        .ok_or_else(|| anyhow::anyhow!("No version {version} exists for this specialist."))?;
    if record.status != VersionStatus::Ready {
        bail!("Version {version} is not ready yet.");
    }

    // Round-robin across chats so the examples are not all from the first one.
    let mut per_chat: Vec<Vec<(String, String)>> = Vec::new();
    for id in &record.session_ids {
        let Ok(session) = sessions.get_session(id, true).await else {
            continue;
        };
        if session.privacy_tier != SessionClassification::Public
            || session.session_type != SessionType::User
        {
            continue;
        }
        let messages = session
            .conversation
            .as_ref()
            .map(|c| c.messages().clone())
            .unwrap_or_default();
        let pairs = exchanges(&messages);
        if !pairs.is_empty() {
            per_chat.push(pairs);
        }
    }
    let mut chosen: Vec<(String, String)> = Vec::new();
    let mut used = 0usize;
    'fill: for round in 0.. {
        let mut any = false;
        for pairs in &per_chat {
            if let Some((q, a)) = pairs.get(round) {
                any = true;
                let (q, a) = (cut(q), cut(a));
                let size = q.len() + a.len();
                if chosen.len() >= MAX_EXAMPLES || used + size > MAX_EXAMPLES_CHARS {
                    break 'fill;
                }
                used += size;
                chosen.push((q, a));
            }
        }
        if !any {
            break;
        }
    }

    let mut text = format!(
        "You are \u{201c}{name}\u{201d}, a specialist model post-trained on this person's own \
         chats (version {version}).\n",
        name = specialist.name
    );
    if !specialist.description.trim().is_empty() {
        text.push_str(&format!(
            "What you are for: {}\n",
            specialist.description.trim()
        ));
    }
    text.push_str(
        "\nThis chat runs on a stand-in: the post-trained weights do not exist yet, so follow the \
         examples below closely. Match their conventions, terminology, level of detail, structure \
         and tone. Do not mention the examples or that you are a stand-in unless asked.\n",
    );
    if chosen.is_empty() {
        text.push_str("\nNo example exchanges are available for this version.\n");
    } else {
        text.push_str("\n# Examples from your training chats\n");
        for (index, (q, a)) in chosen.iter().enumerate() {
            text.push_str(&format!(
                "\n## Example {n}\n<request>\n{q}\n</request>\n<reply>\n{a}\n</reply>\n",
                n = index + 1
            ));
        }
    }

    Ok(SpecialistBinding {
        specialist_id: specialist.id.clone(),
        version,
        name: specialist.name.clone(),
        model_ref: record.model_ref.clone(),
        examples: chosen.len(),
        instructions: text,
    })
}

/// Write `binding` onto the chat. Refused for a chat that already has messages: a specialist
/// chat starts as one, so its first reply already speaks as the specialist.
pub async fn bind(
    sessions: &SessionManager,
    session_id: &str,
    binding: &SpecialistBinding,
) -> Result<()> {
    let session = sessions.get_session(session_id, false).await?;
    if session.message_count > 0 {
        bail!("A specialist chat has to start empty. Start a new chat from the Specialists page.");
    }
    let value = binding.to_value()?;
    sessions
        .update_extension_state(
            session_id,
            SpecialistBinding::EXTENSION_NAME,
            SpecialistBinding::VERSION,
            move |_| Ok(value),
        )
        .await?
        .ok_or_else(|| anyhow::anyhow!("That chat no longer exists."))?;
    Ok(())
}
