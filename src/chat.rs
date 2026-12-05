use crate::context;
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
    /// Pinned rolling-summary block for evicted older turns, when one fit.
    /// `None` when nothing was evicted or the summary did not fit.
    pub summary: Option<String>,
    /// Number of evicted turns the summary covers.
    pub summary_turns: usize,
    /// Bytes removed by compressing older turns for this prompt.
    pub compressed_bytes: usize,
}

const CONTEXT_HEADER: &str = "Conversation context (prior user/assistant dialogue):\n\n";
const CURRENT_MESSAGE_HEADER: &str = "\n\nCurrent user message:\n";
const OMITTED_TURNS_MARKER: &str = "[Earlier turns omitted to fit the prompt byte limit.]\n\n";

fn render_turn(turn: &ChatTurn) -> String {
    format!("User:\n{}\n\nAssistant:\n{}\n\n", turn.user, turn.assistant)
}

/// Formats recent completed turns as a text transcript in the current user prompt.
/// The first turn remains byte-for-byte unchanged, preserving one-shot behavior.
///
/// When the transcript would exceed the prompt cap, older turns are first
/// compressed (whitespace/filler/boilerplate trim, capped at 25% removal)
/// instead of being dropped silently; turns that still do not fit are
/// evicted, and a pinned rolling-summary block of the evicted turns is
/// placed immediately after the context header when it fits. The newest
/// completed turn is never compressed, and the current user message is
/// never compressed or summarised.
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
            summary: None,
            summary_turns: 0,
            compressed_bytes: 0,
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
            summary: None,
            summary_turns: 0,
            compressed_bytes: 0,
        });
    }

    // Transcript overflows: compress every turn except the newest, then
    // keep as many newest turns as fit. Evicted (oldest) turns become the
    // rolling summary instead of vanishing silently.
    let mut rendered: Vec<String> = Vec::with_capacity(history.len());
    let mut compressed_bytes = 0_usize;
    for (index, turn) in history.iter().enumerate() {
        if index + 1 == history.len() {
            rendered.push(render_turn(turn));
            continue;
        }
        let user = context::compress_older_text(&turn.user);
        let assistant = context::compress_older_text(&turn.assistant);
        compressed_bytes += user.bytes_removed + assistant.bytes_removed;
        rendered.push(render_turn(&ChatTurn {
            user: user.text,
            assistant: assistant.text,
        }));
    }

    let mut retained_newest_first: Vec<&str> = Vec::new();
    // Reserve the omission-marker size up front (as the previous
    // implementation did): if any turn is evicted, the marker is emitted
    // and the total must still fit the cap.
    let mut used_bytes = CONTEXT_HEADER.len() + OMITTED_TURNS_MARKER.len() + current_section.len();
    // Reserve room for the omission marker when at least one turn will be
    // evicted; the marker is only emitted when that happens.
    let mut retained_all = true;
    for rendered_turn in rendered.iter().rev() {
        if used_bytes + rendered_turn.len() > max_prompt_bytes {
            retained_all = false;
            break;
        }
        used_bytes += rendered_turn.len();
        retained_newest_first.push(rendered_turn);
    }

    if retained_all {
        let included_turns = retained_newest_first.len();
        let mut text = String::with_capacity(used_bytes);
        text.push_str(CONTEXT_HEADER);
        for turn in retained_newest_first.iter().rev() {
            text.push_str(turn);
        }
        text.push_str(&current_section);
        return Ok(FormattedPrompt {
            text,
            included_turns,
            omitted_turns: 0,
            summary: None,
            summary_turns: 0,
            compressed_bytes,
        });
    }

    let included_turns = retained_newest_first.len();
    let omitted_turns = history.len() - included_turns;
    let evicted: Vec<ChatTurn> = history.iter().take(omitted_turns).cloned().collect();
    let summary = context::build_rolling_summary(&evicted);

    // Fixed overhead once omission is known: marker, plus the summary
    // block when it fits alongside the retained turns.
    let fixed_size = CONTEXT_HEADER.len() + OMITTED_TURNS_MARKER.len() + current_section.len();
    if fixed_size > max_prompt_bytes {
        return Ok(FormattedPrompt {
            text: current_message.to_string(),
            included_turns: 0,
            omitted_turns: history.len(),
            summary: None,
            summary_turns: 0,
            compressed_bytes,
        });
    }

    let mut text = String::with_capacity(used_bytes);
    text.push_str(CONTEXT_HEADER);
    let mut summary_included = false;
    let mut summary_turns = 0_usize;
    if included_turns > 0 {
        if let Some(summary_block) = &summary {
            let with_summary = fixed_size
                + summary_block.len()
                + retained_newest_first
                    .iter()
                    .map(|turn| turn.len())
                    .sum::<usize>();
            if with_summary <= max_prompt_bytes {
                text.push_str(summary_block);
                summary_included = true;
                summary_turns = omitted_turns;
            }
        }
    } else {
        // No complete turn fits; keep the summary alone if it fits, so the
        // older conversation is not lost entirely.
        if let Some(summary_block) = &summary {
            if fixed_size + summary_block.len() <= max_prompt_bytes {
                text.push_str(summary_block);
                summary_included = true;
                summary_turns = omitted_turns;
            }
        }
    }
    text.push_str(OMITTED_TURNS_MARKER);
    for turn in retained_newest_first.iter().rev() {
        text.push_str(turn);
    }
    text.push_str(&current_section);

    Ok(FormattedPrompt {
        text,
        included_turns,
        omitted_turns,
        summary: if summary_included { summary } else { None },
        summary_turns,
        compressed_bytes,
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
    fn overflow_compresses_older_turns_and_summarises_evicted_ones() {
        let padding = "x".repeat(300);
        let history = VecDeque::from([
            turn(
                &format!("What is the capital of France, basically just really? {padding}"),
                "Paris is the capital of France. It is known for the Eiffel Tower.",
            ),
            turn(
                &format!("What is 2 + 2? {}", "y".repeat(300)),
                &format!("4. {}", "z".repeat(200)),
            ),
            turn("The latest question", "The latest answer."),
        ]);
        // Cap fits the header, the omission marker, the newest turn, the
        // current message, and the rolling summary of the two older turns
        // — but not the older turns themselves, even after compression.
        let newest = render_turn(&history[2]);
        let summary =
            context::build_rolling_summary(&[history[0].clone(), history[1].clone()]).unwrap();
        let max_bytes = CONTEXT_HEADER.len()
            + OMITTED_TURNS_MARKER.len()
            + summary.len()
            + newest.len()
            + CURRENT_MESSAGE_HEADER.len()
            + "Current?".len();
        let prompt = format_prompt(&history, "Current?", max_bytes).unwrap();
        assert!(prompt.text.len() <= max_bytes);
        assert!(prompt.text.contains("The latest question"));
        assert!(prompt.text.contains("Rolling summary of earlier turn(s)"));
        assert!(prompt.text.contains("capital of France"));
        assert!(prompt.text.contains("2 + 2"));
        assert_eq!(prompt.included_turns, 1);
        assert_eq!(prompt.omitted_turns, 2);
        assert_eq!(prompt.summary_turns, 2);
        assert!(prompt.summary.is_some());
        // The summary sits immediately after the context header, before
        // the omission marker and the retained turn.
        let header_end = prompt.text.find(CONTEXT_HEADER).unwrap() + CONTEXT_HEADER.len();
        assert!(prompt.text[header_end..].starts_with("[Rolling summary"));
        assert!(
            prompt.compressed_bytes > 0,
            "older turns should have been compressed"
        );
    }

    #[test]
    fn newest_turn_is_never_compressed_or_summarised() {
        let filler_newest = "The   newest   question,   basically   just   here";
        let history = VecDeque::from([
            turn("Old question with    lots of   spacing", "Old answer."),
            turn(filler_newest, "Newest answer."),
        ]);
        // Cap fits everything after compression; the newest turn must
        // appear byte-for-byte, filler and spacing intact.
        let prompt = format_prompt(&history, "Current?", 4096).unwrap();
        assert!(prompt.text.contains(filler_newest));
        assert_eq!(prompt.included_turns, 2);
        assert_eq!(prompt.omitted_turns, 0);
        assert!(prompt.summary.is_none());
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
