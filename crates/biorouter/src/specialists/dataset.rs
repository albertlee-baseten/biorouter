//! Freeze a version's chats into SFT rows.
//!
//! Each row is one OpenAI chat-format conversation (`{"messages": [...]}`), the format Baseten
//! Loops' SFT recipe reads and the one a served specialist will receive, produced by the same
//! [`format_messages`] the OpenAI-compatible providers send. Rows are the chats' **raw turns**:
//! nothing is rewritten or summarised (see "Train on raw turns first" in
//! `docs/model-routing/specialists-on-baseten.md`).
//!
//! A chat longer than the context budget is split at user-turn boundaries, so every row starts
//! at a person's request and holds whole agent loops. A single turn larger than the budget is
//! kept whole and counted in `truncated_examples`; the trainer cuts it to `max_seq_len`.
//!
//! Left out of every row: messages the model never saw (`agent_visible == false`), thinking,
//! notifications, confirmation cards, and images (a placeholder takes an image's place, so a
//! base64 blob never lands in a training file).

use std::io::Write;
use std::path::Path;

use crate::conversation::message::{Message, MessageContent};
use crate::privacy::SessionClassification;
use crate::providers::formats::openai::format_messages;
use crate::providers::utils::ImageFormat;
use crate::session::{SessionManager, SessionType};

use super::{DatasetSummary, ExcludedSession};

/// Bytes per token, for the rough count. The real tokenizer runs on the trainer.
const BYTES_PER_TOKEN: usize = 4;

/// The rows built from one chat, before they are written.
#[derive(Debug, Default)]
pub struct ChatRows {
    pub rows: Vec<serde_json::Value>,
    pub target_messages: usize,
    pub truncated: usize,
    pub bytes: usize,
}

/// Keep only what the model saw and the trainer can use.
fn trainable(message: &Message) -> Option<Message> {
    if !message.is_agent_visible() {
        return None;
    }
    let content: Vec<MessageContent> = message
        .content
        .iter()
        .filter_map(|item| match item {
            MessageContent::Text(_)
            | MessageContent::ToolRequest(_)
            | MessageContent::ToolResponse(_) => Some(item.clone()),
            MessageContent::Image(_) => Some(MessageContent::text("[image omitted]")),
            _ => None,
        })
        .collect();
    if content.is_empty() {
        return None;
    }
    let mut kept = message.clone();
    kept.content = content;
    Some(kept)
}

/// Whether `message` opens a turn: a user message the person wrote, not one carrying only tool
/// results back to the model.
fn opens_turn(message: &Message) -> bool {
    message.role == rmcp::model::Role::User
        && message
            .content
            .iter()
            .any(|c| matches!(c, MessageContent::Text(_)))
}

/// Split `messages` into rows of whole turns that fit `budget_bytes`.
pub fn rows_from_messages(messages: &[Message], budget_bytes: usize) -> ChatRows {
    let kept: Vec<Message> = messages.iter().filter_map(trainable).collect();

    // Group into turns. Anything before the first user request (a resumed chat's preamble)
    // rides with the first turn.
    let mut turns: Vec<Vec<Message>> = Vec::new();
    for message in kept {
        if opens_turn(&message) || turns.is_empty() {
            turns.push(vec![message]);
        } else if let Some(turn) = turns.last_mut() {
            turn.push(message);
        }
    }

    let mut out = ChatRows::default();
    let mut current: Vec<Message> = Vec::new();
    let mut current_bytes = 0usize;
    let flush = |chunk: &mut Vec<Message>, out: &mut ChatRows| {
        let targets = chunk
            .iter()
            .filter(|m| m.role == rmcp::model::Role::Assistant)
            .count();
        if chunk.is_empty() || targets == 0 {
            chunk.clear();
            return;
        }
        let formatted = format_messages(chunk, &ImageFormat::OpenAi);
        let row = serde_json::json!({ "messages": formatted });
        let bytes = row.to_string().len();
        if bytes > budget_bytes {
            out.truncated += 1;
        }
        out.bytes += bytes;
        out.target_messages += targets;
        out.rows.push(row);
        chunk.clear();
    };

    for turn in turns {
        let turn_bytes: usize = turn
            .iter()
            .map(|m| {
                serde_json::to_string(&m.content)
                    .map(|s| s.len())
                    .unwrap_or(0)
            })
            .sum();
        if !current.is_empty() && current_bytes + turn_bytes > budget_bytes {
            flush(&mut current, &mut out);
            current_bytes = 0;
        }
        current.extend(turn);
        current_bytes += turn_bytes;
    }
    flush(&mut current, &mut out);
    out
}

/// Read each chat, re-check that it may be used, and write the rows to `path` as JSONL.
///
/// A chat is left out (and named in `excluded`) when it no longer exists, is private now, or is
/// not a chat the person had (a sub-agent, scheduled or hidden session). Public-only is the
/// rule because a specialist is trained and served on Baseten, a public host.
pub async fn build(
    sessions: &SessionManager,
    session_ids: &[String],
    max_seq_len: u32,
    path: &Path,
) -> anyhow::Result<DatasetSummary> {
    let budget_bytes = max_seq_len as usize * BYTES_PER_TOKEN;
    let mut summary = DatasetSummary::default();
    let mut lines: Vec<String> = Vec::new();

    for id in session_ids {
        let session = match sessions.get_session(id, true).await {
            Ok(session) => session,
            Err(_) => {
                summary.excluded.push(ExcludedSession {
                    session_id: id.clone(),
                    reason: "This chat was deleted.".into(),
                });
                continue;
            }
        };
        if session.privacy_tier != SessionClassification::Public {
            summary.excluded.push(ExcludedSession {
                session_id: id.clone(),
                reason: "This chat is private now, and specialists train on Baseten, a public \
                         host."
                    .into(),
            });
            continue;
        }
        if session.session_type != SessionType::User {
            summary.excluded.push(ExcludedSession {
                session_id: id.clone(),
                reason: "Only chats you had can train a specialist.".into(),
            });
            continue;
        }
        let messages = session
            .conversation
            .as_ref()
            .map(|c| c.messages().clone())
            .unwrap_or_default();
        let rows = rows_from_messages(&messages, budget_bytes);
        if rows.rows.is_empty() {
            summary.excluded.push(ExcludedSession {
                session_id: id.clone(),
                reason: "This chat has no replies to learn from yet.".into(),
            });
            continue;
        }
        summary.sessions += 1;
        summary.examples += rows.rows.len();
        summary.target_messages += rows.target_messages;
        summary.truncated_examples += rows.truncated;
        summary.approx_tokens += rows.bytes / BYTES_PER_TOKEN;
        lines.extend(rows.rows.iter().map(|row| row.to_string()));
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::File::create(path)?;
    for line in lines {
        writeln!(file, "{line}")?;
    }
    file.sync_all()?;
    Ok(summary)
}
