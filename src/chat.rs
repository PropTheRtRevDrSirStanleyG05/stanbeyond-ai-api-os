use std::collections::VecDeque;

pub const MAX_SESSION_HISTORY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTurn {
    pub user: String,
    pub assistant: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedPrompt {
    pub text: String,
    pub included_turns: usize,
    pub omitted_turns: usize,
}

const CONTEXT_HEADER: &str = "Conversation context (prior user/assistant dialogue):\n\n";
const CURRENT_MESSAGE_HEADER: &str = "\n\nCurrent user message:\n";
const OMITTED_TURNS_MARKER: &str = "[Earlier turns omitted to fit the prompt byte limit.]\n\n";

fn render_turn(turn: &ChatTurn) -> String {
    format!("User:\n{}\n\nAssistant:\n{}\n\n", turn.user, turn.assistant)
}

/// Formats recent completed turns as a text transcript in the current user prompt.
/// The first turn remains byte-for-byte unchanged, preserving one-shot behavior.
pub fn format_prompt(
    history: &VecDeque<ChatTurn>,
    current_message: &str,
    max_prompt_bytes: usize,
) -> Result<FormattedPrompt, String> {
    if current_message.len() > max_prompt_bytes {
        return Err(format!(
            "Current message is {} bytes; the prompt limit is {max_prompt_bytes} bytes.",
            current_message.len()
        ));
    }
    if history.is_empty() {
        return Ok(FormattedPrompt {
            text: current_message.to_string(),
            included_turns: 0,
            omitted_turns: 0,
        });
    }

    let current_section = format!("{CURRENT_MESSAGE_HEADER}{current_message}");
    let full_size = CONTEXT_HEADER.len()
        + history
            .iter()
            .map(|turn| render_turn(turn).len())
            .sum::<usize>()
        + current_section.len();
    if full_size <= max_prompt_bytes {
        let mut text = String::with_capacity(full_size);
        text.push_str(CONTEXT_HEADER);
        for turn in history {
            text.push_str(&render_turn(turn));
        }
        text.push_str(&current_section);
        return Ok(FormattedPrompt {
            text,
            included_turns: history.len(),
            omitted_turns: 0,
        });
    }

    let fixed_size = CONTEXT_HEADER.len() + OMITTED_TURNS_MARKER.len() + current_section.len();
    if fixed_size > max_prompt_bytes {
        return Ok(FormattedPrompt {
            text: current_message.to_string(),
            included_turns: 0,
            omitted_turns: history.len(),
        });
    }

    let mut retained_newest_first = Vec::new();
    let mut used_bytes = fixed_size;
    for turn in history.iter().rev() {
        let rendered = render_turn(turn);
        if used_bytes + rendered.len() > max_prompt_bytes {
            break;
        }
        used_bytes += rendered.len();
        retained_newest_first.push(rendered);
    }

    if retained_newest_first.is_empty() {
        return Ok(FormattedPrompt {
            text: current_message.to_string(),
            included_turns: 0,
            omitted_turns: history.len(),
        });
    }

    let included_turns = retained_newest_first.len();
    let mut text = String::with_capacity(used_bytes);
    text.push_str(CONTEXT_HEADER);
    text.push_str(OMITTED_TURNS_MARKER);
    for turn in retained_newest_first.iter().rev() {
        text.push_str(turn);
    }
    text.push_str(&current_section);

    Ok(FormattedPrompt {
        text,
        included_turns,
        omitted_turns: history.len() - included_turns,
    })
}

/// Adds a successful turn while keeping stored message text within the session cap.
/// Returns the number of oldest turns removed, or an error if this single turn is too large.
pub fn append_completed_turn(
    history: &mut VecDeque<ChatTurn>,
    turn: ChatTurn,
) -> Result<usize, String> {
    let turn_bytes = turn.user.len().saturating_add(turn.assistant.len());
    if turn_bytes > MAX_SESSION_HISTORY_BYTES {
        return Err(format!(
            "This turn needs {turn_bytes} bytes, exceeding the {}-byte in-memory chat history limit.",
            MAX_SESSION_HISTORY_BYTES
        ));
    }

    history.push_back(turn);
    let mut total_bytes = history
        .iter()
        .map(|turn| turn.user.len().saturating_add(turn.assistant.len()))
        .sum::<usize>();
    let mut removed = 0;
    while total_bytes > MAX_SESSION_HISTORY_BYTES {
        if let Some(oldest) = history.pop_front() {
            total_bytes = total_bytes
                .saturating_sub(oldest.user.len().saturating_add(oldest.assistant.len()));
            removed += 1;
        } else {
            break;
        }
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
        }
    }

    #[test]
    fn first_message_keeps_existing_one_shot_prompt_unchanged() {
        let prompt = format_prompt(&VecDeque::new(), "Hello, world.", 100).unwrap();
        assert_eq!(prompt.text, "Hello, world.");
        assert_eq!(prompt.included_turns, 0);
        assert_eq!(prompt.omitted_turns, 0);
    }

    #[test]
    fn multi_turn_prompt_includes_prior_user_and_assistant_messages() {
        let history = VecDeque::from([turn("What is 2 + 2?", "4.")]);
        let prompt = format_prompt(&history, "Why?", 1024).unwrap();
        assert!(prompt.text.contains("User:\nWhat is 2 + 2?"));
        assert!(prompt.text.contains("Assistant:\n4."));
        assert!(prompt.text.ends_with("Current user message:\nWhy?"));
        assert_eq!(prompt.included_turns, 1);
        assert_eq!(prompt.omitted_turns, 0);
    }

    #[test]
    fn tight_prompt_limit_keeps_recent_complete_turns_and_marks_omissions() {
        let history = VecDeque::from([
            turn(
                "An older question that should be omitted",
                "An older answer.",
            ),
            turn("The latest question", "The latest answer."),
        ]);
        let max_bytes = CONTEXT_HEADER.len()
            + OMITTED_TURNS_MARKER.len()
            + render_turn(&history[1]).len()
            + CURRENT_MESSAGE_HEADER.len()
            + "Current?".len();
        let prompt = format_prompt(&history, "Current?", max_bytes).unwrap();
        assert!(prompt.text.len() <= max_bytes);
        assert!(prompt.text.contains("The latest question"));
        assert!(!prompt.text.contains("An older question"));
        assert!(prompt.text.contains("Earlier turns omitted"));
        assert_eq!(prompt.included_turns, 1);
        assert_eq!(prompt.omitted_turns, 1);
    }

    #[test]
    fn oversized_current_message_is_rejected() {
        let error = format_prompt(&VecDeque::new(), "12345", 4).unwrap_err();
        assert!(error.contains("prompt limit is 4 bytes"));
    }

    #[test]
    fn completed_history_evicts_oldest_turns_to_remain_bounded() {
        let mut history = VecDeque::new();
        let medium_text = "x".repeat(125_000);
        append_completed_turn(&mut history, turn("first", &medium_text)).unwrap();
        append_completed_turn(&mut history, turn("second", &medium_text)).unwrap();
        let large_text = "y".repeat(200_000);
        let removed = append_completed_turn(&mut history, turn("third", &large_text)).unwrap();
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
