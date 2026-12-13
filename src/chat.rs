//! Generic in-memory chat history for the Synthexis runner.
//!
//! The runner owns session state (its unified pseudo↔real session), so
//! the appliance keeps only what the GUI needs to display: completed
//! user/assistant turns with the tier-attribution summary of each reply,
//! bounded so a long session cannot grow without limit. Turns are sent
//! to the runner as ordinary OpenAI chat messages; there is no local
//! prompt formatting, compression, or summarisation anymore — that was
//! llama-era plumbing and the runner's cascade/session owns it now.

use crate::runner::ChatMessage;
use std::collections::VecDeque;

pub const MAX_SESSION_HISTORY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTurn {
    pub user: String,
    pub assistant: String,
    /// Tier-attribution summary of the assistant reply, when the runner
    /// supplied one (it always does for chat; kept optional so a reply
    /// without the block displays honestly instead of inventing a tier).
    pub attribution: Option<String>,
}

impl ChatTurn {
    fn stored_bytes(&self) -> usize {
        self.user.len() + self.assistant.len() + self.attribution.as_deref().map_or(0, str::len)
    }
}

/// OpenAI-shaped messages for one runner chat call: prior completed
/// turns in order, then the current user message.
pub fn messages_for(history: &VecDeque<ChatTurn>, current_message: &str) -> Vec<ChatMessage> {
    let mut messages = Vec::with_capacity(history.len() * 2 + 1);
    for turn in history {
        messages.push(ChatMessage::user(turn.user.clone()));
        messages.push(ChatMessage::assistant(turn.assistant.clone()));
    }
    messages.push(ChatMessage::user(current_message.to_string()));
    messages
}

/// Adds a successful turn while keeping stored text within the session
/// cap, evicting oldest turns first. Returns how many turns were
/// evicted, or an error if this single turn alone exceeds the cap (in
/// which case history is left unchanged).
pub fn append_completed_turn(
    history: &mut VecDeque<ChatTurn>,
    turn: ChatTurn,
) -> Result<usize, String> {
    if turn.stored_bytes() > MAX_SESSION_HISTORY_BYTES {
        return Err(format!(
            "This turn needs {} bytes, exceeding the {}-byte in-memory chat history limit.",
            turn.stored_bytes(),
            MAX_SESSION_HISTORY_BYTES
        ));
    }
    history.push_back(turn);
    let mut total: usize = history.iter().map(ChatTurn::stored_bytes).sum();
    let mut removed = 0;
    while total > MAX_SESSION_HISTORY_BYTES {
        let Some(oldest) = history.pop_front() else {
            break;
        };
        total = total.saturating_sub(oldest.stored_bytes());
        removed += 1;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(user: &str, assistant: &str) -> ChatTurn {
        ChatTurn {
            user: user.to_string(),
            assistant: assistant.to_string(),
            attribution: Some("tier pseudo-ai · expert wakes 0".to_string()),
        }
    }

    #[test]
    fn messages_are_history_then_current_user_message() {
        let history = VecDeque::from([turn("What is 2 + 2?", "4.")]);
        let messages = messages_for(&history, "And 3 + 3?");
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].content, "4.");
        assert_eq!(messages[2].content, "And 3 + 3?");
        // Attribution is display-only; it is never sent back as content.
        assert!(messages
            .iter()
            .all(|message| !message.content.contains("tier")));
    }

    #[test]
    fn completed_history_evicts_oldest_turns_to_remain_bounded() {
        let mut history = VecDeque::new();
        let medium = "x".repeat(125_000);
        append_completed_turn(&mut history, turn("first", &medium)).unwrap();
        append_completed_turn(&mut history, turn("second", &medium)).unwrap();
        let removed =
            append_completed_turn(&mut history, turn("third", &"y".repeat(200_000))).unwrap();
        assert_eq!(removed, 2);
        assert_eq!(history.len(), 1);
        assert_eq!(history.front().unwrap().user, "third");
    }

    #[test]
    fn oversized_single_turn_is_not_added() {
        let mut history = VecDeque::new();
        let error = append_completed_turn(
            &mut history,
            turn("user", &"x".repeat(MAX_SESSION_HISTORY_BYTES)),
        )
        .unwrap_err();
        assert!(error.contains("in-memory chat history limit"));
        assert!(history.is_empty());
    }
}
