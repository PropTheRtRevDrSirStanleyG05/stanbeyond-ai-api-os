//! Lightweight pre-inference context handling for the appliance.
//!
//! Three pieces live here, all deliberately small and lossy-safe:
//!
//! * [`compress_older_text`] trims redundant whitespace, filler words and
//!   repeated boilerplate from older turns only. The newest user turn is
//!   never compressed, and compression never removes more than
//!   [`MAX_COMPRESSION_REMOVAL_FRACTION`] of the input.
//! * [`build_rolling_summary`] builds a short extractive recap of evicted
//!   older turns. It is a pinned block placed immediately after the system
//!   prompt (here, after the context header), never a model-generated
//!   summary.
//! * [`ContextBackend`] is the unified context-backend decision: Q4 KV
//!   streaming to a pre-allocated disk file for transformers, or a
//!   fixed-size `.clm` recurrent-state file for recurrent/SSM models. This
//!   is config and file-path plumbing only; the actual KV streaming is done
//!   by llama.cpp, and no on-the-fly quantisation or Safetensors-first
//!   loading is implemented here.
//!
//! [`gguf_alignment_report`] is a read-only report about whether a GGUF
//! file's tensors are 4 KiB-aligned for O_DIRECT streaming. It never writes
//! to the model file.

use crate::chat::ChatTurn;
use crate::gguf;
use crate::model_library;
use std::path::{Component, Path, PathBuf};

/// Hard cap on how much of an older turn the compressor may remove.
/// Compression is lossy, so the cap keeps it a trim, not a rewrite.
pub const MAX_COMPRESSION_REMOVAL_FRACTION: f64 = 0.25;

/// Rolling-summary budget: roughly 200 tokens of extractive recap.
pub const ROLLING_SUMMARY_MAX_CHARS: usize = 800;

pub const ROLLING_SUMMARY_HEADER: &str =
    "[Rolling summary of earlier turn(s) — short extractive recap, not model output]\n";

/// Alignment required for O_DIRECT streaming of GGUF tensor data.
pub const CONTEXT_STATE_ALIGNMENT: u64 = 4096;

/// Filler words and phrases removed from older turns only, while the
/// removal budget lasts. Content words are never on this list.
const FILLER_WORDS: &[&str] = &[
    "um",
    "uh",
    "like",
    "basically",
    "actually",
    "just",
    "really",
    "very",
    "quite",
    "well",
    "anyway",
    "literally",
    "kind of",
    "sort of",
    "you know",
    "i mean",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressedText {
    pub text: String,
    /// Bytes removed by compression; always within the hard cap.
    pub bytes_removed: usize,
}

fn is_word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'\''
}

/// Collapse redundant whitespace: runs of blank lines become at most one
/// blank line, horizontal whitespace runs become a single space, and lines
/// are trimmed.
fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0_usize;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 {
                out.push('\n');
            }
            continue;
        }
        blank_run = 0;
        let mut previous_space = false;
        for ch in trimmed.chars() {
            if ch.is_whitespace() {
                if !previous_space {
                    out.push(' ');
                }
                previous_space = true;
            } else {
                out.push(ch);
                previous_space = false;
            }
        }
        out.push('\n');
    }
    out.trim_end_matches('\n').to_string()
}

/// Remove filler words/phrases while `budget` bytes of removal remain.
/// Matching is case-insensitive and word-boundary aware; the surviving
/// text keeps its original casing. A removed word also swallows one
/// following space, charged against the same budget, so no double space
/// remains.
fn remove_filler_words(text: &str, budget: &mut usize) -> String {
    if *budget == 0 {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0_usize;
    while index < bytes.len() {
        let mut matched: Option<usize> = None;
        for filler in FILLER_WORDS {
            let end = index + filler.len();
            if end > bytes.len() {
                continue;
            }
            let before_ok = index == 0 || !is_word_char(bytes[index - 1]);
            let after_ok = end == bytes.len() || !is_word_char(bytes[end]);
            let cost = filler.len() + usize::from(end < bytes.len() && bytes[end] == b' ');
            if before_ok
                && after_ok
                && text[index..end].eq_ignore_ascii_case(filler)
                && cost <= *budget
            {
                matched = Some(cost);
                break;
            }
        }
        match matched {
            Some(cost) => {
                *budget -= cost;
                index += cost;
            }
            None => {
                // Copy one UTF-8 character.
                let ch_len = text[index..]
                    .chars()
                    .next()
                    .map(|ch| ch.len_utf8())
                    .unwrap_or(1);
                out.push_str(&text[index..index + ch_len]);
                index += ch_len;
            }
        }
    }
    out.trim().to_string()
}

/// Drop consecutive duplicate non-empty lines (repeated boilerplate)
/// while `budget` bytes of removal remain.
fn dedupe_repeated_lines(text: &str, budget: &mut usize) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut previous: Option<&str> = None;
    for line in text.lines() {
        if Some(line) == previous && !line.trim().is_empty() && line.len() <= *budget {
            *budget -= line.len() + 1;
            continue;
        }
        previous = Some(line);
        out.push(line);
    }
    out.join("\n")
}

/// Compress one older turn's text (or an older RAG chunk). Never called on
/// the newest user turn. Removal is capped at
/// [`MAX_COMPRESSION_REMOVAL_FRACTION`] of the input length: whitespace
/// collapsing runs first and is kept only if it fits the cap, filler and
/// boilerplate removal then draw from the remaining budget, and a final
/// safety net falls back to the whitespace-only result if any uncharged
/// removal (a trim) overshot the cap.
pub fn compress_older_text(text: &str) -> CompressedText {
    let original_len = text.len();
    let budget_total = ((original_len as f64) * MAX_COMPRESSION_REMOVAL_FRACTION) as usize;
    let collapsed = collapse_whitespace(text);
    let collapse_removed = original_len.saturating_sub(collapsed.len());
    let (base, mut budget) = if collapse_removed <= budget_total {
        (collapsed, budget_total - collapse_removed)
    } else {
        (text.to_string(), budget_total)
    };
    let without_fillers = remove_filler_words(&base, &mut budget);
    let deduped = dedupe_repeated_lines(&without_fillers, &mut budget);
    let bytes_removed = original_len.saturating_sub(deduped.len());
    if bytes_removed <= budget_total {
        return CompressedText {
            text: deduped,
            bytes_removed,
        };
    }
    CompressedText {
        text: base.clone(),
        bytes_removed: original_len.saturating_sub(base.len()),
    }
}

fn first_fragment(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut end = trimmed.len();
    for (index, ch) in trimmed.char_indices() {
        if index >= max_chars {
            end = index;
            break;
        }
        if matches!(ch, '.' | '!' | '?') {
            end = index + ch.len_utf8();
            break;
        }
    }
    let mut fragment = trimmed[..end].trim().to_string();
    if fragment.chars().count() > max_chars {
        fragment = fragment.chars().take(max_chars).collect();
    }
    fragment
}

/// Build the pinned rolling-summary block for evicted older turns: one
/// short extractive line per turn (first fragment of the user message and
/// of the assistant reply), capped at about 200 tokens. Returns `None`
/// when there is nothing to summarise. This is an extractive recap, not a
/// model-generated summary.
pub fn build_rolling_summary(evicted: &[ChatTurn]) -> Option<String> {
    if evicted.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    for (index, turn) in evicted.iter().enumerate() {
        let user = first_fragment(&turn.user, 120);
        let assistant = first_fragment(&turn.assistant, 120);
        if user.is_empty() && assistant.is_empty() {
            continue;
        }
        let mut line = format!("Earlier turn {}: ", index + 1);
        if !user.is_empty() {
            line.push_str(&format!("user asked {user:?}"));
        }
        if !assistant.is_empty() {
            if !user.is_empty() {
                line.push_str("; ");
            }
            line.push_str(&format!("assistant replied {assistant:?}"));
        }
        line.push('.');
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    let mut body = lines.join("\n");
    if body.chars().count() > ROLLING_SUMMARY_MAX_CHARS {
        body = body.chars().take(ROLLING_SUMMARY_MAX_CHARS).collect();
        if let Some(boundary) = body.rfind(' ') {
            body.truncate(boundary);
        }
        body.push_str(" …");
    }
    let mut summary = String::with_capacity(ROLLING_SUMMARY_HEADER.len() + body.len() + 2);
    summary.push_str(ROLLING_SUMMARY_HEADER);
    summary.push_str(&body);
    summary.push_str("\n\n");
    Some(summary)
}

/// Unified context backend for one generation run. This is config plus
/// file-path plumbing in the app; the actual KV streaming is done by
/// llama.cpp (via its cache settings and slot-save path), and the actual
/// recurrent state handling by the recurrent runtime. No new KV
/// implementation lives here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextBackend {
    /// Transformer models: Q4 KV cache streamed to a pre-allocated disk
    /// file, 4 KiB-aligned, under the slot-save directory.
    Kv4 {
        cache_type_k: String,
        cache_type_v: String,
        slot_save_dir: Option<PathBuf>,
        cache_reuse: u32,
    },
    /// Recurrent / SSM models (RWKV, Mamba, Chimera-type): fixed-size
    /// recurrent state file.
    Clm { state_path: PathBuf },
}

impl ContextBackend {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Kv4 { .. } => "kv4",
            Self::Clm { .. } => "clm",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Kv4 { .. } => "Context: Q4 KV cache (streamed to disk file)",
            Self::Clm { .. } => "Context: fixed-size recurrent state (.clm)",
        }
    }

    pub fn description(&self) -> String {
        match self {
            Self::Kv4 {
                cache_type_k,
                cache_type_v,
                slot_save_dir,
                cache_reuse,
            } => {
                let dir = slot_save_dir
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| default_slot_save_dir().display().to_string());
                format!(
                    "Transformer context backend: KV cache K={cache_type_k} V={cache_type_v}, streamed to a 4 KiB-aligned disk file under {dir}; cache-reuse request {cache_reuse} (llama-server only, held for a future server mode). The runtime may ignore these requests."
                )
            }
            Self::Clm { state_path } => format!(
                "Recurrent/SSM context backend: fixed-size state file at {}. The state file is config/plumbing only; the recurrent runtime owns the state format.",
                state_path.display()
            ),
        }
    }

    /// Directory (Kv4) or state file (Clm) this backend points at.
    pub fn state_location(&self) -> PathBuf {
        match self {
            Self::Kv4 { slot_save_dir, .. } => {
                slot_save_dir.clone().unwrap_or_else(default_slot_save_dir)
            }
            Self::Clm { state_path } => state_path.clone(),
        }
    }
}

/// Architectures whose context is carried in fixed-size recurrent state
/// rather than a growing KV cache. LFM2 is a hybrid, but its context is
/// carried in recurrent state per layer, so it is grouped here; this is a
/// heuristic, not a runtime guarantee.
const RECURRENT_ARCHITECTURES: &[&str] = &["rwkv", "mamba", "chimera", "lfm2"];

fn is_recurrent_architecture(architecture: &str) -> bool {
    let lower = architecture.to_ascii_lowercase();
    RECURRENT_ARCHITECTURES.iter().any(|name| {
        lower == *name
            || lower.starts_with(name)
            || lower.starts_with(&format!("{name}-"))
            || lower.starts_with(&format!("{name}_"))
    })
}

/// Choose the context backend from the model's architecture. Transformers
/// get Kv4, RWKV/Mamba/Chimera-type recurrent models get Clm, and unknown
/// architectures get Kv4 with the understanding that the choice is a
/// heuristic, not a guarantee.
pub fn select_context_backend(
    architecture: Option<&str>,
    slot_save_dir: Option<PathBuf>,
    cache_type_k: &str,
    cache_type_v: &str,
    cache_reuse: u32,
) -> ContextBackend {
    match architecture {
        Some(architecture) if is_recurrent_architecture(architecture) => {
            let dir = slot_save_dir.unwrap_or_else(default_slot_save_dir);
            ContextBackend::Clm {
                state_path: dir.join("recurrent-state.clm"),
            }
        }
        _ => ContextBackend::Kv4 {
            cache_type_k: cache_type_k.to_string(),
            cache_type_v: cache_type_v.to_string(),
            slot_save_dir,
            cache_reuse,
        },
    }
}

/// Default persistent directory for context state (KV slot files and
/// `.clm` state), under the app's model-library data directory.
pub fn default_slot_save_dir() -> PathBuf {
    model_library::default_library_dir().join("context-state")
}

/// Lexically normalise an absolute path (resolve `.` and `..` without
/// touching the filesystem) so a `..` cannot smuggle a system path past
/// the home-directory check.
fn normalize_absolute(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

const SYSTEM_PATH_PREFIXES: &[&str] = &[
    "/usr", "/etc", "/bin", "/sbin", "/lib", "/lib64", "/boot", "/sys", "/proc", "/dev", "/var",
    "/opt",
];

/// Validate a slot-save / context-state directory: it must be absolute and
/// live under the user's home directory (or XDG data home), never a system
/// path and never the home directory itself. Returns the normalised path.
pub fn validate_slot_save_path(path: &Path) -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute());
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute());
    let allowed_roots: Vec<PathBuf> = [home, data_home].into_iter().flatten().collect();
    if allowed_roots.is_empty() {
        return Err(
            "Cannot validate a context state directory: neither HOME nor XDG_DATA_HOME is set."
                .to_string(),
        );
    }
    validate_slot_save_path_with_roots(path, &allowed_roots)
}

fn validate_slot_save_path_with_roots(
    path: &Path,
    allowed_roots: &[PathBuf],
) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!(
            "Context state directory must be an absolute path under your home folder: {}",
            path.display()
        ));
    }
    let normalized = normalize_absolute(path);
    for prefix in SYSTEM_PATH_PREFIXES {
        if normalized == Path::new(prefix) || normalized.starts_with(format!("{prefix}/")) {
            return Err(format!(
                "Context state directory must not be under a system path ({prefix}): {}",
                path.display()
            ));
        }
    }
    let under_allowed = allowed_roots
        .iter()
        .any(|root| normalized != *root && normalized.starts_with(root));
    if !under_allowed {
        return Err(format!(
            "Context state directory must be inside your home folder (or XDG data home), not {}",
            path.display()
        ));
    }
    Ok(normalized)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GgufAlignmentReport {
    /// True when every tensor starts on a 4 KiB boundary (and the data
    /// section itself is 4 KiB-aligned).
    pub aligned: bool,
    /// The `general.alignment` declared by the file (GGUF default 32).
    pub declared_alignment: u64,
    pub data_start_offset: u64,
    pub tensor_count: usize,
    /// Names of misaligned tensors, capped at 8 entries.
    pub misaligned_tensors: Vec<String>,
    pub misaligned_count: usize,
    /// What a one-time offline repack would do. Report only: this
    /// function never modifies the file.
    pub repack_note: String,
}

/// Report whether a GGUF file's tensors are 4 KiB-aligned for O_DIRECT
/// streaming. Read-only: inspects the header, metadata and tensor
/// descriptors, never tensor weights, and never writes to the file.
pub fn gguf_alignment_report(path: &Path) -> Result<GgufAlignmentReport, String> {
    let layout = gguf::inspect_tensor_layout(path).map_err(|error| error.to_string())?;
    let mut misaligned: Vec<String> = Vec::new();
    let mut misaligned_count = 0_usize;
    for (name, relative_offset) in &layout.tensors {
        let absolute = layout.data_start_offset.saturating_add(*relative_offset);
        if absolute % CONTEXT_STATE_ALIGNMENT != 0 {
            misaligned_count += 1;
            if misaligned.len() < 8 {
                misaligned.push(name.clone());
            }
        }
    }
    let data_start_aligned = layout.data_start_offset % CONTEXT_STATE_ALIGNMENT == 0;
    let aligned = data_start_aligned && misaligned_count == 0;
    let repack_note = if aligned {
        "Already 4 KiB-aligned for O_DIRECT streaming; no repack is needed.".to_string()
    } else {
        format!(
            "A one-time offline repack would rewrite this file with general.alignment = 4096 and re-lay tensor data so the data section starts at a 4 KiB boundary and every tensor starts on a 4 KiB boundary (currently {} of {} tensor(s) are misaligned; declared alignment is {}). Weights and quantisation would be unchanged. This report does not repack anything; run a repack offline only if you choose to.",
            misaligned_count,
            layout.tensors.len(),
            layout.alignment
        )
    };
    Ok(GgufAlignmentReport {
        aligned,
        declared_alignment: layout.alignment,
        data_start_offset: layout.data_start_offset,
        tensor_count: layout.tensors.len(),
        misaligned_tensors: misaligned,
        misaligned_count,
        repack_note,
    })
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
    fn compressor_trims_filler_and_whitespace_within_the_hard_cap() {
        let input = "Hello   world.\n\n\n\nThis is a longer test of the compression pass with plenty of unique content to give the removal budget room, basically just a test, you know, with um filler and really very redundant   spacing.";
        let compressed = compress_older_text(input);
        assert!(compressed.text.contains("Hello world."));
        assert!(!compressed.text.contains("basically"));
        assert!(!compressed.text.contains("you know"));
        assert!(!compressed.text.contains("   "));
        assert!(!compressed.text.contains("\n\n\n"));
        let removed = input.len() - compressed.text.len();
        assert_eq!(compressed.bytes_removed, removed);
        assert!(
            removed as f64 <= input.len() as f64 * MAX_COMPRESSION_REMOVAL_FRACTION + 1.0,
            "removed {removed} of {} bytes, over the 25% cap",
            input.len()
        );
    }

    #[test]
    fn compressor_never_removes_more_than_a_quarter_even_for_filler_heavy_text() {
        let input = "just really very quite basically actually just really very quite basically actually just really very quite basically actually";
        let compressed = compress_older_text(input);
        assert!(
            compressed.bytes_removed as f64
                <= input.len() as f64 * MAX_COMPRESSION_REMOVAL_FRACTION + 1.0
        );
        assert!(!compressed.text.is_empty());
    }

    #[test]
    fn compressor_dedupes_repeated_boilerplate_lines() {
        let input = "Thank you for using our service.\nThank you for using our service.\nThe answer is 4, and here is a long unique explanation that keeps the input well above four times the repeated line so the dedupe fits under the cap.";
        let compressed = compress_older_text(input);
        assert_eq!(
            compressed
                .text
                .matches("Thank you for using our service.")
                .count(),
            1
        );
        assert!(compressed.text.contains("The answer is 4,"));
    }

    #[test]
    fn rolling_summary_is_extractive_capped_and_skips_empty_turns() {
        let evicted = vec![
            turn("What is the capital of France?", "Paris is the capital of France."),
            turn("", ""),
            turn(
                "Explain photosynthesis in detail, covering light reactions, the Calvin cycle, and the role of chlorophyll in converting sunlight into chemical energy stored as glucose.",
                "Photosynthesis converts sunlight into chemical energy.",
            ),
        ];
        let summary = build_rolling_summary(&evicted).unwrap();
        assert!(summary.starts_with(ROLLING_SUMMARY_HEADER));
        assert!(summary.contains("capital of France"));
        assert!(summary.contains("Photosynthesis converts sunlight"));
        assert!(
            summary.chars().count() <= ROLLING_SUMMARY_HEADER.len() + ROLLING_SUMMARY_MAX_CHARS + 8
        );
        assert!(build_rolling_summary(&[]).is_none());
        assert!(build_rolling_summary(&[turn("", "")]).is_none());
    }

    #[test]
    fn backend_selection_routes_transformers_to_kv4_and_recurrent_to_clm() {
        let kv4 = select_context_backend(Some("llama"), None, "iq4_nl", "q4_0", 256);
        assert_eq!(kv4.kind_name(), "kv4");
        assert!(matches!(kv4, ContextBackend::Kv4 { .. }));
        for architecture in ["rwkv", "RWKV-7", "mamba", "mamba2", "chimera", "lfm2"] {
            let backend = select_context_backend(Some(architecture), None, "iq4_nl", "q4_0", 256);
            assert_eq!(
                backend.kind_name(),
                "clm",
                "architecture {architecture} should route to the recurrent state backend"
            );
            assert!(matches!(backend, ContextBackend::Clm { .. }));
        }
        let unknown = select_context_backend(None, None, "iq4_nl", "q4_0", 256);
        assert_eq!(unknown.kind_name(), "kv4");
        let unknown_named =
            select_context_backend(Some("something-new"), None, "iq4_nl", "q4_0", 256);
        assert_eq!(unknown_named.kind_name(), "kv4");
    }

    #[test]
    fn backend_labels_and_descriptions_name_the_state_location() {
        let backend = select_context_backend(
            Some("llama"),
            Some(PathBuf::from("/home/test-user/context-state")),
            "iq4_nl",
            "q4_0",
            256,
        );
        assert!(backend.label().contains("Q4 KV"));
        assert!(backend.description().contains("iq4_nl"));
        assert!(backend
            .description()
            .contains("/home/test-user/context-state"));
        let clm = select_context_backend(
            Some("rwkv"),
            Some(PathBuf::from("/home/test-user/state")),
            "iq4_nl",
            "q4_0",
            256,
        );
        assert!(clm.label().contains(".clm"));
        assert_eq!(
            clm.state_location(),
            PathBuf::from("/home/test-user/state/recurrent-state.clm")
        );
    }

    #[test]
    fn slot_save_path_must_stay_under_home_and_never_under_system_paths() {
        let roots = vec![PathBuf::from("/home/test-user")];
        let check = |path: &str| validate_slot_save_path_with_roots(Path::new(path), &roots);
        assert!(check("/home/test-user/context-state").is_ok());
        assert!(check("/home/test-user/a/../context-state").is_ok());
        assert!(check("/home/test-user").is_err());
        assert!(check("/home/other-user/state").is_err());
        assert!(check("/usr/lib/state").is_err());
        assert!(check("/etc/state").is_err());
        assert!(check("/home/test-user/../../etc/state").is_err());
        assert!(check("relative/state").is_err());
    }

    #[test]
    fn alignment_report_is_read_only_and_flags_misaligned_tensors() {
        use std::io::Write;
        let directory =
            std::env::temp_dir().join(format!("stanbeyond-context-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&directory);
        // Minimal GGUF v3: magic, version, 1 tensor, 1 metadata entry
        // (general.alignment = 32), one tensor named "t" with offset 0.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        let key = b"general.alignment";
        bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(key);
        bytes.extend_from_slice(&4u32.to_le_bytes()); // uint32 value type
        bytes.extend_from_slice(&32u32.to_le_bytes());
        let name = b"t";
        bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(&1u32.to_le_bytes()); // 1 dimension
        bytes.extend_from_slice(&4u64.to_le_bytes()); // dim size
        bytes.extend_from_slice(&0u32.to_le_bytes()); // F32 type id
        bytes.extend_from_slice(&0u64.to_le_bytes()); // relative offset
        bytes.extend_from_slice(&[0u8; 64]); // padding so the file is non-empty
        let path = directory.join("tiny.gguf");
        {
            let mut file = std::fs::File::create(&path).unwrap();
            file.write_all(&bytes).unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let report = gguf_alignment_report(&path).unwrap();
        assert_eq!(report.declared_alignment, 32);
        assert_eq!(report.tensor_count, 1);
        assert!(
            !report.aligned,
            "data start is not 4 KiB-aligned at alignment 32"
        );
        assert_eq!(report.misaligned_count, 1);
        assert!(report.repack_note.contains("4096"));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "report must not modify the file"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
