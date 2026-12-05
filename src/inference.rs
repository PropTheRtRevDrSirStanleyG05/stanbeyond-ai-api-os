use crate::context::{self, ContextBackend};
use crate::model_profiles::ModelProfile;
use serde_json::Value;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub const MAX_GENERATION_TOKENS: u32 = 512;
pub const MAX_THREADS: u32 = 64;
pub const MAX_CONTEXT_SIZE: u32 = 32_768;
pub const MAX_PROMPT_BYTES: usize = 16 * 1024;
pub const MAX_JSON_SCHEMA_BYTES: usize = 8 * 1024;
pub const DEFAULT_TEMPERATURE: f32 = 0.8;
pub const DEFAULT_TOP_P: f32 = 0.95;
pub const DEFAULT_TOP_K: u32 = 40;
pub const MAX_TOP_K: u32 = 1_000;
/// GPU layers requested from llama.cpp (`--ngl`). 0 means CPU only; the
/// appliance has no GPU backend, so this is a request the runtime may
/// ignore, never a guarantee of offload.
pub const MAX_GPU_LAYERS: u32 = 99;
pub const DEFAULT_GPU_LAYERS: u32 = 0;
/// Physical micro-batch (`--ub`). llama.cpp v1.1.0 accepts any positive
/// value; this app only exposes the two sizes that fit N4000-sized
/// contexts without a large RAM spike.
pub const DEFAULT_MICRO_BATCH: u32 = 64;
pub const ALLOWED_MICRO_BATCHES: &[u32] = &[64, 128];
/// Flash attention is requested on by default (`-fa on`).
pub const DEFAULT_FLASH_ATTENTION: bool = true;
/// Default asymmetric KV cache pair. `iq4_nl` for K is in the pinned
/// llama.cpp v1.1.0 allowed list; `q4_0`/`q4_0` remains the safe fallback
/// (see `safe_cache_types`).
pub const DEFAULT_CACHE_TYPE_K: &str = "iq4_nl";
pub const DEFAULT_CACHE_TYPE_V: &str = "q4_0";
pub const SAFE_CACHE_TYPE: &str = "q4_0";
pub const ALLOWED_CACHE_TYPES: &[&str] = &[
    "f32", "f16", "bf16", "f8_e4m3", "q8_0", "q4_0", "q4_1", "iq4_nl", "q5_0", "q5_1",
];
/// Experimental-pillar generation options (Chat-2 pillars audit,
/// `docs/EXPERIMENTAL_PILLARS.md`). Every option is opt-in, off by
/// default, and individually toggleable; each maps to a flag verified
/// against the pinned llama.cpp v1.1.0 CLI README
/// (tools/cli/README.md at v1.1.0). If the backend rejects a pillar flag
/// outright, the run is retried once without any pillar option (see
/// `run_generation`); nothing here is a speed or quality claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpeculativeMode {
    #[default]
    None,
    /// `--spec-type ngram-simple`: no draft model file needed.
    NgramSimple,
    /// `--spec-type draft-simple` with `--spec-draft-model`.
    DraftSimple,
    /// `--spec-type draft-mtp` with `--spec-draft-model` (needs a
    /// matching MTP draft-head model file).
    DraftMtp,
    /// `--spec-type draft-eagle3` with `--spec-draft-model` (needs a
    /// matching EAGLE3 draft-head model file).
    DraftEagle3,
}

impl SpeculativeMode {
    /// The `--spec-type` value for this mode, if any.
    pub fn spec_type(self) -> Option<&'static str> {
        match self {
            SpeculativeMode::None => None,
            SpeculativeMode::NgramSimple => Some("ngram-simple"),
            SpeculativeMode::DraftSimple => Some("draft-simple"),
            SpeculativeMode::DraftMtp => Some("draft-mtp"),
            SpeculativeMode::DraftEagle3 => Some("draft-eagle3"),
        }
    }

    /// Whether this mode needs a draft-model file.
    pub fn needs_draft_model(self) -> bool {
        matches!(
            self,
            SpeculativeMode::DraftSimple | SpeculativeMode::DraftMtp | SpeculativeMode::DraftEagle3
        )
    }
}

/// Draft-model speculative tokens per step (`--spec-draft-n-max`,
/// upstream default 3).
pub const DEFAULT_DRAFT_N_MAX: u32 = 3;
pub const MAX_DRAFT_N_MAX: u32 = 16;
/// Draft-model KV cache types (`--spec-draft-type-k/v`): the safe q4_0
/// pair, matching the safe KV pair for the target model.
pub const DEFAULT_DRAFT_CACHE_TYPE: &str = "q4_0";
/// Grammar files (`--grammar-file`) are bounded like JSON schemas, with
/// headroom for a BNF grammar: 64 KiB.
pub const MAX_GRAMMAR_BYTES: u64 = 64 * 1024;
/// MoE placement (`--n-cpu-moe`, `--moe-cache-mib`): bounded so a typo
/// cannot request an absurd layer count or cache size.
pub const MAX_N_CPU_MOE: u32 = 999;
pub const MAX_MOE_CACHE_MIB: u32 = 65_536;
/// RPC workers (`--rpc`): at most 8 explicitly paired servers; each
/// entry is `host:port`. Only wired, explicitly paired workers — generic
/// Wi-Fi/RPC clustering is overruled (see the pillars audit).
pub const MAX_RPC_SERVERS: usize = 8;
pub const MAX_RPC_SERVERS_LEN: usize = 1024;
/// Prompt-cache reuse chunk size. This is a llama-server-only setting
/// (`--cache-reuse`); the llama-cli subprocess this app invokes does not
/// accept it, so it is validated and held for a future server mode, never
/// passed to llama-cli. Upstream default is 0 (disabled); the app default
/// request is 256 for that future mode.
pub const DEFAULT_CACHE_REUSE: u32 = 256;
pub const MAX_CACHE_REUSE: u32 = 65_536;
const MAX_STDERR_BYTES: usize = 64 * 1024;
pub const MAX_GENERATION_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_STDOUT_PREAMBLE_BYTES: usize = 256 * 1024;
const CLI_EXIT_TRAILER: &[u8] = b"\n\nExiting...\n";
static OUTPUT_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TemporaryPromptFile {
    path: PathBuf,
}

impl TemporaryPromptFile {
    fn create(prompt: &str) -> Result<Self, String> {
        for _ in 0..128 {
            let sequence = OUTPUT_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "stanbeyond-prompt-{}-{sequence}.txt",
                std::process::id()
            ));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(mut file) => {
                    let result = file.write_all(prompt.as_bytes());
                    drop(file);
                    if let Err(error) = result {
                        let _ = fs::remove_file(&path);
                        return Err(format!("Could not write temporary prompt file: {error}"));
                    }
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!("Could not create temporary prompt file: {error}"));
                }
            }
        }
        Err("Could not find an unused temporary prompt-file name.".to_string())
    }
}

impl Drop for TemporaryPromptFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct TemporaryJsonSchemaFile {
    path: PathBuf,
}

impl TemporaryJsonSchemaFile {
    fn create(schema: &Value) -> Result<Self, String> {
        let contents = serde_json::to_vec(schema)
            .map_err(|error| format!("Could not serialize JSON schema: {error}"))?;
        if contents.len() > MAX_JSON_SCHEMA_BYTES {
            return Err(format!(
                "JSON schema exceeds the {MAX_JSON_SCHEMA_BYTES}-byte limit."
            ));
        }
        for _ in 0..128 {
            let sequence = OUTPUT_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "stanbeyond-json-schema-{}-{sequence}.json",
                std::process::id()
            ));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(mut file) => {
                    let result = file.write_all(&contents);
                    drop(file);
                    if let Err(error) = result {
                        let _ = fs::remove_file(&path);
                        return Err(format!(
                            "Could not write temporary JSON schema file: {error}"
                        ));
                    }
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!(
                        "Could not create temporary JSON schema file: {error}"
                    ));
                }
            }
        }
        Err("Could not find an unused temporary JSON schema-file name.".to_string())
    }
}

impl Drop for TemporaryJsonSchemaFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Debug, Clone)]
pub struct GenerationRequest {
    pub model_path: PathBuf,
    #[cfg_attr(not(feature = "cera-backend"), allow(dead_code))]
    pub architecture: Option<String>,
    #[cfg_attr(not(feature = "cera-backend"), allow(dead_code))]
    pub tensor_type_counts: Vec<(u32, u64)>,
    pub prompt: String,
    pub json_schema: Option<Value>,
    pub token_limit: u32,
    pub threads: u32,
    pub context_size: Option<u32>,
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: u32,
    pub profile: Option<&'static ModelProfile>,
    /// GPU layers requested (`--ngl`, 0..=99). 0 = CPU only. A request,
    /// not a guarantee: the pinned CPU build may ignore it.
    pub gpu_layers: u32,
    /// Physical micro-batch (`--ub`), 64 or 128.
    pub micro_batch: u32,
    /// Flash attention requested (`-fa on` / `-fa off`).
    pub flash_attention: bool,
    /// KV cache types (`--cache-type-k` / `--cache-type-v`). Defaults to
    /// the asymmetric `iq4_nl` / `q4_0` pair.
    pub cache_type_k: String,
    pub cache_type_v: String,
    /// When true, use the safe `q4_0` / `q4_0` pair instead of the
    /// requested asymmetric pair.
    pub safe_cache_types: bool,
    /// Prompt-cache reuse chunk size. llama-server-only; validated and
    /// stored, never passed to llama-cli (see `--cache-reuse` note above).
    pub cache_reuse: u32,
    /// Context-state directory for the unified context backend (KV slot
    /// files / `.clm` state). Must be under the user's home folder; `None`
    /// uses the default. Never passed to llama-cli: `--slot-save-path` is
    /// a llama-server-only flag.
    pub slot_save_path: Option<PathBuf>,
    // --- Experimental pillars (all opt-in, off by default) ---
    /// Speculative decoding mode (P16/P14/P15). `None` is the default.
    pub speculative: SpeculativeMode,
    /// Draft model for `DraftSimple` / `DraftMtp` / `DraftEagle3`
    /// (`--spec-draft-model`). Must be a smaller same-vocabulary GGUF.
    pub draft_model: Option<PathBuf>,
    /// Tokens drafted per step (`--spec-draft-n-max`, 1..=16).
    pub draft_n_max: u32,
    /// BNF grammar file for constrained decoding (P18,
    /// `--grammar-file`). `None` is the default.
    pub grammar_file: Option<PathBuf>,
    /// Direct I/O layer streaming (P04, `--load-mode dio` plus
    /// `--lazy-mode on`). Only requested when the read-only O_DIRECT
    /// probe succeeds for the model file; otherwise it is skipped with a
    /// log line and generation proceeds normally.
    pub direct_io: bool,
    /// Activation-steering vector file (P20, `--control-vector` or
    /// `--control-vector-scaled` when `control_vector_scale` is set).
    pub control_vector: Option<PathBuf>,
    /// Optional scale for the control vector (`--control-vector-scaled
    /// FILE:SCALE`). `None` passes the vector unscaled.
    pub control_vector_scale: Option<f32>,
    /// Static hot/cold mixed precision (P25, `--override-tensor
    /// <pattern>=<buffer type>,...`). The buffer type must be a name the
    /// backend enumerates (for example `CPU`); the runtime rejects
    /// unknown names.
    pub override_tensor: Option<String>,
    /// Keep all MoE expert weights on the CPU (P31, `--cpu-moe`).
    pub cpu_moe: bool,
    /// Keep the MoE weights of the first N layers on the CPU (P31,
    /// `--n-cpu-moe N`).
    pub n_cpu_moe: Option<u32>,
    /// GPU cache size in MiB for CPU-kept MoE experts (P31,
    /// `--moe-cache-mib N`).
    pub moe_cache_mib: Option<u32>,
    /// Share of MoE cache misses the CPU computes from host experts
    /// (P31, `--moe-cache-cpu-share F`, 0..=1).
    pub moe_cache_cpu_share: Option<f32>,
    /// LoRA adapter for the target model (P39, `--lora` or
    /// `--lora-scaled FILE:SCALE` when `lora_scale` is set). Same-base
    /// adapters only; a full weight merge is offline tooling, not a
    /// runtime flag.
    pub lora: Option<PathBuf>,
    /// Optional scale for the LoRA adapter.
    pub lora_scale: Option<f32>,
    /// Explicitly paired wired RPC workers (P41, `--rpc
    /// host:port,...`). `None` is the default; no worker is ever
    /// contacted unless this is set.
    pub rpc_servers: Option<String>,
}

#[derive(Debug)]
pub enum GenerationEvent {
    Output(Vec<u8>),
    OutputLimitReached,
    #[cfg_attr(not(feature = "cera-backend"), allow(dead_code))]
    Status(String),
    BackendChanged {
        kind: BackendKind,
        label: String,
    },
    Finished(GenerationResult),
}

#[derive(Debug)]
pub enum GenerationResult {
    Completed,
    Stopped,
    Failed(String),
}

pub struct GenerationHandle {
    pub events: Receiver<GenerationEvent>,
    pub stop: Sender<()>,
    pub backend_label: String,
    pub backend_kind: BackendKind,
    /// Unified context backend chosen for this run (Kv4 or Clm), so the
    /// GUI and API can show it. Config/plumbing only, not a guarantee.
    pub context_backend: ContextBackend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    LlamaCpp,
    Cera,
}

enum BackendChoice {
    LlamaCpp {
        executable: PathBuf,
    },
    #[cfg(feature = "cera-backend")]
    Cera,
}

const CERA_SUPPORTED_ARCHITECTURES: &[&str] = &["gemma4", "qwen35"];
const CERA_SUPPORTED_TENSOR_TYPES: &[u32] = &[0, 1, 2, 3, 8, 12, 13, 14, 26, 30];

/// Metadata-only preflight for the Cera v0.7.5 CPU adapter.
/// Passing this gate is not proof that the exact checkpoint loads or fits.
pub fn cera_compatibility(
    architecture: Option<&str>,
    tensor_type_counts: &[(u32, u64)],
) -> Result<(), String> {
    let architecture = architecture.ok_or_else(|| "GGUF architecture is unknown".to_string())?;
    if !CERA_SUPPORTED_ARCHITECTURES.contains(&architecture) {
        return Err(format!(
            "architecture {architecture:?} is not enabled in the Cera prototype"
        ));
    }
    if tensor_type_counts.is_empty() {
        return Err("tensor descriptor types are missing or incomplete".to_string());
    }
    for &(type_id, count) in tensor_type_counts {
        if count > 0 && !CERA_SUPPORTED_TENSOR_TYPES.contains(&type_id) {
            return Err(format!(
                "GGML tensor type {type_id} occurs {count} time(s) and is not mapped by Cera v0.7.5"
            ));
        }
    }
    Ok(())
}

pub fn cera_backend_feature_enabled() -> bool {
    cfg!(feature = "cera-backend")
}

fn choose_backend(request: &GenerationRequest) -> Result<(BackendChoice, String), String> {
    #[cfg(feature = "cera-backend")]
    {
        match cera_compatibility(request.architecture.as_deref(), &request.tensor_type_counts) {
            Ok(()) if request.json_schema.is_some() => Err(
                "Structured JSON output is not supported by Cera 0.7.5, selected by the automatic metadata gate; no generation was started. Use a model that routes to llama.cpp for JSON-constrained output.".to_string(),
            ),
            Ok(()) => Ok((
                BackendChoice::Cera,
                "Cera CPU · metadata gate passed; exact model load remains unverified".to_string(),
            )),
            Err(reason) => Ok((
                BackendChoice::LlamaCpp {
                    executable: resolve_cli()?,
                },
                format!("llama.cpp CPU fallback · {reason}"),
            )),
        }
    }
    #[cfg(not(feature = "cera-backend"))]
    {
        let _ = request;
        Ok((
            BackendChoice::LlamaCpp {
                executable: resolve_cli()?,
            },
            "llama.cpp CPU · Cera feature not enabled in this build".to_string(),
        ))
    }
}

pub fn start(request: GenerationRequest) -> Result<GenerationHandle, String> {
    validate_request(&request)?;
    let context_backend = context::select_context_backend(
        request.architecture.as_deref(),
        request.slot_save_path.clone(),
        &request.cache_type_k,
        &request.cache_type_v,
        request.cache_reuse,
    );
    let (backend, backend_label) = choose_backend(&request)?;
    let backend_kind = match &backend {
        BackendChoice::LlamaCpp { .. } => BackendKind::LlamaCpp,
        #[cfg(feature = "cera-backend")]
        BackendChoice::Cera => BackendKind::Cera,
    };
    let (event_tx, event_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = mpsc::channel();
    let stop_requested = Arc::new(AtomicBool::new(false));
    let listener_flag = Arc::clone(&stop_requested);
    thread::Builder::new()
        .name("generation-stop-listener".to_string())
        .spawn(move || {
            let _ = stop_rx.recv();
            listener_flag.store(true, Ordering::Relaxed);
        })
        .map_err(|error| format!("Could not start Stop listener: {error}"))?;
    let worker_stop_requested = Arc::clone(&stop_requested);

    thread::Builder::new()
        .name("local-generation-worker".to_string())
        .spawn(move || match backend {
            BackendChoice::LlamaCpp { executable } => {
                run_generation(executable, request, worker_stop_requested, event_tx)
            }
            #[cfg(feature = "cera-backend")]
            BackendChoice::Cera => run_cera_generation(request, worker_stop_requested, event_tx),
        })
        .map_err(|error| format!("Could not start generation worker: {error}"))?;

    Ok(GenerationHandle {
        events: event_rx,
        stop: stop_tx,
        backend_label,
        backend_kind,
        context_backend,
    })
}

#[cfg(feature = "cera-backend")]
fn run_cera_fallback(
    request: GenerationRequest,
    stop_requested: Arc<AtomicBool>,
    events: Sender<GenerationEvent>,
    reason: String,
) {
    if stop_requested.load(Ordering::Relaxed) {
        finish(&events, GenerationResult::Stopped);
        return;
    }
    let _ = events.send(GenerationEvent::Status(format!(
        "Cera could not start this model turn ({reason}); trying the llama.cpp fallback."
    )));
    match resolve_cli() {
        Ok(executable) => {
            let _ = events.send(GenerationEvent::BackendChanged {
                kind: BackendKind::LlamaCpp,
                label: format!(
                    "llama.cpp CPU fallback · Cera could not start this model turn ({reason})"
                ),
            });
            run_generation(executable, request, stop_requested, events)
        }
        Err(error) => finish(
            &events,
            GenerationResult::Failed(format!(
                "Cera setup failed ({reason}); llama.cpp fallback is unavailable: {error}"
            )),
        ),
    }
}

#[cfg(feature = "cera-backend")]
fn run_cera_generation(
    request: GenerationRequest,
    stop_requested: Arc<AtomicBool>,
    events: Sender<GenerationEvent>,
) {
    use cera::kv_cache::KvCompression;
    use cera::{GenerateOpts, Message, ModelLoader, ModelSource, SessionConfig};

    if stop_requested.load(Ordering::Relaxed) {
        finish(&events, GenerationResult::Stopped);
        return;
    }
    let model =
        match ModelLoader::new(ModelSource::path(request.model_path.clone())).build_generative() {
            Ok(model) => model,
            Err(error) => {
                run_cera_fallback(
                    request,
                    stop_requested,
                    events,
                    format!("model load rejected: {error}"),
                );
                return;
            }
        };
    let session = match model.create_session(SessionConfig {
        max_seq_len: request.context_size,
        // Cera 0.7.5 has no Q4 cache mode. F16 remains shiftable; its
        // TurboQuant mode is not, so preserve rolling-context behavior here.
        kv_compression: KvCompression::F16,
        n_keep: 1,
        ..SessionConfig::default()
    }) {
        Ok(session) => session,
        Err(error) => {
            drop(model);
            run_cera_fallback(
                request,
                stop_requested,
                events,
                format!("session setup failed: {error}"),
            );
            return;
        }
    };
    drop(model);
    let mut chat = match session.into_chat() {
        Ok(chat) => chat,
        Err((session, error)) => {
            drop(session);
            run_cera_fallback(
                request,
                stop_requested,
                events,
                format!("chat template setup failed: {error:?}"),
            );
            return;
        }
    };
    let Some(cera_cancel) = chat.cancel_handle() else {
        drop(chat);
        run_cera_fallback(
            request,
            stop_requested,
            events,
            "Cera did not expose a cooperative cancellation handle".to_string(),
        );
        return;
    };

    let watcher_done = Arc::new(AtomicBool::new(false));
    let watcher_finished = Arc::clone(&watcher_done);
    let watcher_stop = Arc::clone(&stop_requested);
    let watcher_cancel = Arc::clone(&cera_cancel);
    let watcher = match thread::Builder::new()
        .name("cera-stop-watcher".to_string())
        .spawn(move || {
            while !watcher_finished.load(Ordering::Relaxed) {
                if watcher_stop.load(Ordering::Relaxed) {
                    watcher_cancel.store(true, Ordering::Relaxed);
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }) {
        Ok(watcher) => watcher,
        Err(error) => {
            drop(chat);
            run_cera_fallback(
                request,
                stop_requested,
                events,
                format!("could not start Stop watcher: {error}"),
            );
            return;
        }
    };

    if let Err(error) = chat.ingest(&Message::user(&request.prompt)) {
        watcher_done.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        drop(chat);
        if stop_requested.load(Ordering::Relaxed) {
            finish(&events, GenerationResult::Stopped);
        } else {
            run_cera_fallback(
                request,
                stop_requested,
                events,
                format!("prompt/template ingestion failed: {error}"),
            );
        }
        return;
    }
    if stop_requested.load(Ordering::Relaxed) {
        watcher_done.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        finish(&events, GenerationResult::Stopped);
        return;
    }

    let mut opts = GenerateOpts {
        max_tokens: request.token_limit,
        temperature: request.temperature,
        top_p: request.top_p,
        top_k: request.top_k,
        flush_every_tokens: 1,
        flush_every_ms: 0,
        ..GenerateOpts::default()
    };
    if let Some(profile) = request.profile {
        opts.min_p = profile.sampling.min_p;
        opts.repetition_penalty = profile.sampling.repetition_penalty.unwrap_or(1.0);
        // Cera has no presence-penalty equivalent; do not reinterpret that field.
    }

    let emitted_any = Arc::new(AtomicBool::new(false));
    let emitted_for_callback = Arc::clone(&emitted_any);
    let limit_reached = Arc::new(AtomicBool::new(false));
    let limit_for_callback = Arc::clone(&limit_reached);
    let stop_for_callback = Arc::clone(&stop_requested);
    let cancel_for_callback = Arc::clone(&cera_cancel);
    let mut streamed_bytes = 0_usize;
    let mut limit_notified = false;
    let result = chat.stream_text(&opts, |text| {
        if text.is_empty() || limit_notified {
            return;
        }
        let bytes = text.as_bytes();
        let remaining = MAX_GENERATION_OUTPUT_BYTES.saturating_sub(streamed_bytes);
        let mut allowed = bytes.len().min(remaining);
        while allowed > 0 && !text.is_char_boundary(allowed) {
            allowed -= 1;
        }
        if allowed > 0 {
            emitted_for_callback.store(true, Ordering::Relaxed);
            let _ = events.send(GenerationEvent::Output(bytes[..allowed].to_vec()));
            streamed_bytes += allowed;
        }
        if allowed < bytes.len() {
            limit_notified = true;
            limit_for_callback.store(true, Ordering::Relaxed);
            stop_for_callback.store(true, Ordering::Relaxed);
            cancel_for_callback.store(true, Ordering::Relaxed);
            let _ = events.send(GenerationEvent::OutputLimitReached);
        }
    });

    watcher_done.store(true, Ordering::Relaxed);
    let _ = watcher.join();
    drop(chat);
    if limit_reached.load(Ordering::Relaxed) {
        finish(&events, GenerationResult::Completed);
        return;
    }
    if stop_requested.load(Ordering::Relaxed) {
        finish(&events, GenerationResult::Stopped);
        return;
    }
    match result {
        Ok(turn) if !turn.text.trim().is_empty() => finish(&events, GenerationResult::Completed),
        Ok(_) => finish(
            &events,
            GenerationResult::Failed("Cera completed without assistant text.".to_string()),
        ),
        Err(error) if !emitted_any.load(Ordering::Relaxed) => run_cera_fallback(
            request,
            stop_requested,
            events,
            format!("generation failed before emitting text: {error}"),
        ),
        Err(error) => finish(
            &events,
            GenerationResult::Failed(format!(
                "Cera generation failed after partial output: {error}"
            )),
        ),
    }
}

fn validate_request(request: &GenerationRequest) -> Result<(), String> {
    let model_path = request.model_path.as_path();
    if !model_path.is_file() {
        return Err(format!(
            "Model file does not exist or is not a regular file: {}",
            model_path.display()
        ));
    }
    if request.prompt.trim().is_empty() {
        return Err("Enter a non-empty prompt before generating.".to_string());
    }
    if request.prompt.len() > MAX_PROMPT_BYTES {
        return Err(format!(
            "Prompt is too long; the limit is {MAX_PROMPT_BYTES} UTF-8 bytes."
        ));
    }
    if let Some(schema) = &request.json_schema {
        if !schema.is_object() {
            return Err("JSON schema must be a JSON object.".to_string());
        }
        let schema_bytes = serde_json::to_vec(schema)
            .map_err(|error| format!("Could not serialize JSON schema: {error}"))?;
        if schema_bytes.len() > MAX_JSON_SCHEMA_BYTES {
            return Err(format!(
                "JSON schema exceeds the {MAX_JSON_SCHEMA_BYTES}-byte limit."
            ));
        }
    }
    if !(1..=MAX_GENERATION_TOKENS).contains(&request.token_limit) {
        return Err(format!(
            "Token limit must be between 1 and {MAX_GENERATION_TOKENS}."
        ));
    }
    if !(1..=MAX_THREADS).contains(&request.threads) {
        return Err(format!("Thread count must be between 1 and {MAX_THREADS}."));
    }
    if let Some(context_size) = request.context_size {
        if !(512..=MAX_CONTEXT_SIZE).contains(&context_size) {
            return Err(format!(
                "Context size must be between 512 and {MAX_CONTEXT_SIZE} tokens."
            ));
        }
    }
    if !request.temperature.is_finite() || !(0.0..=2.0).contains(&request.temperature) {
        return Err("Temperature must be a finite value between 0 and 2.".to_string());
    }
    if !request.top_p.is_finite() || !(0.01..=1.0).contains(&request.top_p) {
        return Err("Top-p must be a finite value between 0.01 and 1.".to_string());
    }
    if !(1..=MAX_TOP_K).contains(&request.top_k) {
        return Err(format!("Top-k must be between 1 and {MAX_TOP_K}."));
    }
    if request.gpu_layers > MAX_GPU_LAYERS {
        return Err(format!(
            "GPU layers requested must be between 0 and {MAX_GPU_LAYERS}."
        ));
    }
    if !ALLOWED_MICRO_BATCHES.contains(&request.micro_batch) {
        return Err(format!(
            "Micro-batch must be one of {:?}.",
            ALLOWED_MICRO_BATCHES
        ));
    }
    if !ALLOWED_CACHE_TYPES.contains(&request.cache_type_k.as_str()) {
        return Err(format!(
            "Cache type K must be one of {:?}.",
            ALLOWED_CACHE_TYPES
        ));
    }
    if !ALLOWED_CACHE_TYPES.contains(&request.cache_type_v.as_str()) {
        return Err(format!(
            "Cache type V must be one of {:?}.",
            ALLOWED_CACHE_TYPES
        ));
    }
    if request.cache_reuse > MAX_CACHE_REUSE {
        return Err(format!(
            "Cache reuse must be between 0 and {MAX_CACHE_REUSE}."
        ));
    }
    if let Some(slot_save_path) = &request.slot_save_path {
        context::validate_slot_save_path(slot_save_path)?;
    }
    validate_pillar_options(request)?;
    Ok(())
}

/// Validate the experimental-pillar options: referenced files must exist
/// and stay within their bounds, numeric options within range, and a
/// draft mode must name a draft model. Validation failures reject the
/// request before any backend starts.
fn validate_pillar_options(request: &GenerationRequest) -> Result<(), String> {
    let gguf_file = |label: &str, path: &Path| -> Result<(), String> {
        if !path.is_file() {
            return Err(format!(
                "{label} does not exist or is not a regular file: {}",
                path.display()
            ));
        }
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gguf"))
        {
            return Err(format!(
                "{label} must name a .gguf file: {}",
                path.display()
            ));
        }
        Ok(())
    };
    if request.speculative.needs_draft_model() {
        let draft = request.draft_model.as_ref().ok_or_else(|| {
            format!(
                "Speculative mode {:?} needs a draft model file; set draft_model.",
                request.speculative
            )
        })?;
        gguf_file("Draft model", draft)?;
    } else if let Some(draft) = &request.draft_model {
        gguf_file("Draft model", draft)?;
    }
    if !(1..=MAX_DRAFT_N_MAX).contains(&request.draft_n_max) {
        return Err(format!(
            "Draft tokens per step must be between 1 and {MAX_DRAFT_N_MAX}."
        ));
    }
    if let Some(grammar_file) = &request.grammar_file {
        if !grammar_file.is_file() {
            return Err(format!(
                "Grammar file does not exist or is not a regular file: {}",
                grammar_file.display()
            ));
        }
        let size = grammar_file
            .metadata()
            .map_err(|error| format!("Could not inspect grammar file: {error}"))?
            .len();
        if size > MAX_GRAMMAR_BYTES {
            return Err(format!(
                "Grammar file exceeds the {MAX_GRAMMAR_BYTES}-byte limit."
            ));
        }
    }
    if let Some(control_vector) = &request.control_vector {
        gguf_file("Control vector", control_vector)?;
    }
    if let Some(scale) = request.control_vector_scale {
        if !scale.is_finite() || !(0.0..=10.0).contains(&scale) {
            return Err(
                "Control vector scale must be a finite value between 0 and 10.".to_string(),
            );
        }
        if request.control_vector.is_none() {
            return Err("Control vector scale needs a control vector file.".to_string());
        }
    }
    if let Some(override_tensor) = &request.override_tensor {
        validate_override_tensor(override_tensor)?;
    }
    if let Some(n_cpu_moe) = request.n_cpu_moe {
        if n_cpu_moe > MAX_N_CPU_MOE {
            return Err(format!(
                "CPU MoE layers must be between 0 and {MAX_N_CPU_MOE}."
            ));
        }
    }
    if let Some(moe_cache_mib) = request.moe_cache_mib {
        if moe_cache_mib > MAX_MOE_CACHE_MIB {
            return Err(format!(
                "MoE cache size must be between 0 and {MAX_MOE_CACHE_MIB} MiB."
            ));
        }
    }
    if let Some(share) = request.moe_cache_cpu_share {
        if !share.is_finite() || !(0.0..=1.0).contains(&share) {
            return Err("MoE cache CPU share must be a finite value between 0 and 1.".to_string());
        }
    }
    if let Some(lora) = &request.lora {
        gguf_file("LoRA adapter", lora)?;
    }
    if let Some(scale) = request.lora_scale {
        if !scale.is_finite() || !(0.0..=10.0).contains(&scale) {
            return Err("LoRA scale must be a finite value between 0 and 10.".to_string());
        }
        if request.lora.is_none() {
            return Err("LoRA scale needs a LoRA adapter file.".to_string());
        }
    }
    if let Some(servers) = &request.rpc_servers {
        validate_rpc_servers(servers)?;
    }
    Ok(())
}

/// Shape-check one `--override-tensor` value: comma-separated
/// `pattern=buffer type` entries. The buffer-type name itself is
/// validated by the backend against its enumerated devices (for example
/// `CPU`); this check only rejects malformed or unbounded input.
fn validate_override_tensor(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 1024 {
        return Err(
            "Tensor override must be a non-empty value of at most 1024 characters.".to_string(),
        );
    }
    for entry in value.split(',') {
        let (pattern, buffer_type) = entry.split_once('=').ok_or_else(|| {
            format!("Tensor override entry {entry:?} must have the form <pattern>=<buffer type>.")
        })?;
        if pattern.trim().is_empty() || buffer_type.trim().is_empty() {
            return Err(format!(
                "Tensor override entry {entry:?} must have a non-empty pattern and buffer type."
            ));
        }
        if !buffer_type
            .trim()
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err(format!(
                "Tensor override buffer type {buffer_type:?} must be a plain device buffer name such as CPU."
            ));
        }
    }
    Ok(())
}

/// Shape-check one `--rpc` value: comma-separated `host:port` entries,
/// at most 8 servers. Hosts are plain names or IP literals; no URL, no
/// credentials, no path. The servers must be explicitly paired wired
/// workers — this validation cannot prove that, it only bounds the input.
fn validate_rpc_servers(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_RPC_SERVERS_LEN {
        return Err(format!(
            "RPC servers must be a non-empty value of at most {MAX_RPC_SERVERS_LEN} characters."
        ));
    }
    let servers: Vec<&str> = value.split(',').collect();
    if servers.len() > MAX_RPC_SERVERS {
        return Err(format!(
            "At most {MAX_RPC_SERVERS} RPC servers can be listed."
        ));
    }
    for server in servers {
        // Split on the last colon so a stray colon in the host is
        // rejected below instead of being read as part of the port.
        // IPv6 literals are not accepted; use a hostname or IPv4 address.
        let (host, port) = server
            .rsplit_once(':')
            .ok_or_else(|| format!("RPC server {server:?} must have the form host:port."))?;
        if host.trim().is_empty()
            || !host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
            || host.contains("..")
        {
            return Err(format!(
                "RPC server host {host:?} must be a plain hostname or IPv4 address."
            ));
        }
        let port: u32 = port
            .parse()
            .map_err(|_| format!("RPC server {server:?} has a port that is not a number."))?;
        if !(1..=65_535).contains(&port) {
            return Err(format!(
                "RPC server {server:?} has a port outside 1..=65535."
            ));
        }
    }
    Ok(())
}

fn resolve_cli() -> Result<PathBuf, String> {
    if let Some(configured) = env::var_os("STANBEYOND_LLAMA_CLI") {
        let path = PathBuf::from(configured);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "STANBEYOND_LLAMA_CLI points to a missing file: {}",
            path.display()
        ));
    }

    if let Some(path) = find_on_path("llama-cli") {
        return Ok(select_optimized_cli(
            path,
            cpu_supports_goldmont(),
            cpu_supports_sse42(),
        ));
    }
    Err("llama-cli was not found in PATH. Build it with scripts/build-cpu-runtime.sh or install a compatible llama.cpp CLI.".to_string())
}

/// Selection order for the CPU binaries: Goldmont Plus, then SSE4.2, then
/// the generic fallback. Each optimized binary is used only when the file
/// exists; a missing file falls through to the next candidate, so the generic
/// fallback is always the default when no optimized binary matches.
///
/// The Vulkan sibling (`llama-cli-vulkan`) is deliberately NOT selected
/// here: it is manual-use only via `STANBEYOND_LLAMA_CLI` (see
/// `docs/PROJECT_STATUS.md`). Automatic GPU offload on the UHD 600 would
/// share the 4 GB memory budget and is unmeasured on the N4000, and the
/// Vulkan build's default offload behaviour for this pinned llama.cpp
/// version was not established in this tree.
fn select_optimized_cli(
    generic_cli: PathBuf,
    supports_goldmont: bool,
    supports_sse42: bool,
) -> PathBuf {
    if supports_goldmont {
        let goldmont = generic_cli.with_file_name("llama-cli-goldmont");
        if goldmont.is_file() {
            return goldmont;
        }
    }
    select_sse42_cli(generic_cli, supports_sse42)
}

fn select_sse42_cli(generic_cli: PathBuf, supports_sse42: bool) -> PathBuf {
    if supports_sse42 {
        let optimized = generic_cli.with_file_name("llama-cli-sse42");
        if optimized.is_file() {
            return optimized;
        }
    }
    generic_cli
}

/// Whether the running CPU can execute a binary built with
/// `-march=goldmont-plus` (Goldmont Plus / Celeron N4000 target).
///
/// Correction: Goldmont Plus has NO AVX — GCC 13 leaves `-mavx` disabled
/// for `-march=goldmont-plus` and the N4000 feature list has no AVX — so
/// AVX is deliberately NOT required here; requiring it would mean the
/// Goldmont Plus binary is never selected on the actual target CPU. The
/// required set is the instruction families GCC's goldmont-plus target may
/// emit in ordinary generated code: SSSE3, SSE4.1, SSE4.2, POPCNT, AES,
/// PCLMULQDQ, RDRAND, RDSEED, SHA, XSAVE and MOVBE. AVX2, FMA and AVX512
/// are NOT required: the build disables them, so a CPU with AVX2 also
/// qualifies. Supervisor/intrinsic-only extensions the compiler does not
/// emit for this codebase (FSGSBASE, XSAVEOPT/XSAVEC/XSAVES, SGX, RDPID,
/// PTWRITE) are not gated on. The check is strict in the safe direction:
/// a CPU missing any required feature falls back to the SSE4.2 or generic
/// binary instead of risking an illegal-instruction fault.
fn cpu_supports_goldmont() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::is_x86_feature_detected!("ssse3")
            && std::is_x86_feature_detected!("sse4.1")
            && std::is_x86_feature_detected!("sse4.2")
            && std::is_x86_feature_detected!("popcnt")
            && std::is_x86_feature_detected!("aes")
            && std::is_x86_feature_detected!("pclmulqdq")
            && std::is_x86_feature_detected!("rdrand")
            && std::is_x86_feature_detected!("rdseed")
            && std::is_x86_feature_detected!("sha")
            && std::is_x86_feature_detected!("xsave")
            && std::is_x86_feature_detected!("movbe")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}

fn cpu_supports_sse42() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::is_x86_feature_detected!("sse4.2")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?).find_map(|directory| {
        let candidate = directory.join(name);
        candidate.is_file().then_some(candidate)
    })
}

fn run_generation(
    executable: PathBuf,
    request: GenerationRequest,
    stop_requested: Arc<AtomicBool>,
    events: Sender<GenerationEvent>,
) {
    let prompt_file = match TemporaryPromptFile::create(&request.prompt) {
        Ok(file) => file,
        Err(error) => {
            finish(&events, GenerationResult::Failed(error));
            return;
        }
    };
    let schema_file = match request
        .json_schema
        .as_ref()
        .map(TemporaryJsonSchemaFile::create)
        .transpose()
    {
        Ok(file) => file,
        Err(error) => {
            finish(&events, GenerationResult::Failed(error));
            return;
        }
    };
    // One attempt with the pillar options; if the backend rejects a
    // pillar flag outright, retry once without any pillar option so a
    // single experimental flag can never wedge generation. The retry
    // only runs when the first attempt streamed no output (a flag
    // rejection happens at startup, before any generation) and the run
    // was not stopped.
    let mut outcome = match spawn_and_monitor(
        &executable,
        &request,
        &prompt_file.path,
        schema_file.as_ref().map(|file| file.path.as_path()),
        true,
        Arc::clone(&stop_requested),
        events.clone(),
    ) {
        Some(outcome) => outcome,
        None => return,
    };
    if outcome.should_retry_without_pillars() {
        eprintln!(
            "llama.cpp rejected an experimental pillar flag ({}); retrying once without the pillar options.",
            outcome.diagnostic_summary()
        );
        if let Some(retry) = spawn_and_monitor(
            &executable,
            &request,
            &prompt_file.path,
            schema_file.as_ref().map(|file| file.path.as_path()),
            false,
            stop_requested,
            events.clone(),
        ) {
            outcome = retry;
        } else {
            return;
        }
    } else if outcome.should_retry_without_rpc() {
        // The RPC peer was unreachable, rejected the run, or could
        // not hold the offloaded layers, and nothing was streamed
        // yet: retry once locally, keeping the other pillar options
        // (only `--rpc` is dropped). A peer that drops *after*
        // output streamed is not retried — restarting would
        // duplicate output; see `annotate_rpc_failure`.
        eprintln!(
            "llama.cpp RPC offload failed before any output ({}); retrying once locally without --rpc.",
            outcome.diagnostic_summary()
        );
        let mut local_request = request.clone();
        local_request.rpc_servers = None;
        if let Some(retry) = spawn_and_monitor(
            &executable,
            &local_request,
            &prompt_file.path,
            schema_file.as_ref().map(|file| file.path.as_path()),
            true,
            stop_requested,
            events.clone(),
        ) {
            outcome = retry;
        } else {
            return;
        }
    }
    finish(&events, annotate_rpc_failure(outcome));
}

/// One llama-cli attempt: build the command (with or without the pillar
/// options), spawn it, and monitor it to completion. Returns `None` only
/// when a setup failure already finished the run through `events`.
#[allow(clippy::too_many_arguments)]
fn spawn_and_monitor(
    executable: &Path,
    request: &GenerationRequest,
    prompt_path: &Path,
    schema_path: Option<&Path>,
    include_pillars: bool,
    stop_requested: Arc<AtomicBool>,
    events: Sender<GenerationEvent>,
) -> Option<MonitorOutcome> {
    let mut command = Command::new(executable);
    configure_generation_command(
        &mut command,
        request,
        prompt_path,
        schema_path,
        include_pillars,
    );

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            finish(
                &events,
                GenerationResult::Failed(format!(
                    "Could not start llama.cpp CLI at {}: {error}",
                    executable.display()
                )),
            );
            return None;
        }
    };

    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            terminate(&mut child);
            finish(
                &events,
                GenerationResult::Failed("llama.cpp CLI did not expose its output stream".into()),
            );
            return None;
        }
    };
    let stderr = match child.stderr.take() {
        Some(stderr) => stderr,
        None => {
            terminate(&mut child);
            finish(
                &events,
                GenerationResult::Failed(
                    "llama.cpp CLI did not expose its diagnostic stream".into(),
                ),
            );
            return None;
        }
    };

    let output_limit_reached = Arc::new(AtomicBool::new(false));
    let stream_events = events.clone();
    let stream_limit = Arc::clone(&output_limit_reached);
    let prompt = request.prompt.clone();
    let stdout_reader = match thread::Builder::new()
        .name("llama-output-drainer".to_string())
        .spawn(move || drain_stdout(stdout, &prompt, &stream_events, &stream_limit))
    {
        Ok(reader) => reader,
        Err(error) => {
            terminate(&mut child);
            finish(
                &events,
                GenerationResult::Failed(format!("Could not start stdout drainer: {error}")),
            );
            return None;
        }
    };
    let stderr_reader = match thread::Builder::new()
        .name("llama-diagnostic-reader".to_string())
        .spawn(move || collect_stderr(stderr))
    {
        Ok(reader) => reader,
        Err(error) => {
            terminate(&mut child);
            let _ = stdout_reader.join();
            finish(
                &events,
                GenerationResult::Failed(format!("Could not start diagnostic reader: {error}")),
            );
            return None;
        }
    };

    // `--rpc` is a pillar option: it only reaches the command when
    // pillars are included, so an attempt counts as RPC-backed only
    // then.
    let rpc_included = include_pillars && request.rpc_servers.is_some();
    Some(monitor_child(
        &mut child,
        stop_requested,
        output_limit_reached,
        stdout_reader,
        stderr_reader,
        include_pillars,
        rpc_included,
    ))
}

/// What one llama-cli attempt produced. The diagnostic text is the
/// backend's stderr (bounded by the stderr cap); it is kept so the
/// caller can tell a pillar-flag rejection apart from any other failure.
struct MonitorOutcome {
    result: GenerationResult,
    diagnostic: String,
    output_streamed: bool,
    pillars_included: bool,
    /// True when this attempt passed `--rpc` (only possible when
    /// pillars were included: `--rpc` is a pillar option).
    rpc_included: bool,
}

impl MonitorOutcome {
    /// True when the attempt failed because the backend rejected a
    /// pillar flag, no output was streamed, and the attempt actually
    /// included pillar options — the only case where a retry without
    /// them is safe and useful.
    fn should_retry_without_pillars(&self) -> bool {
        self.pillars_included
            && !self.output_streamed
            && matches!(self.result, GenerationResult::Failed(_))
            && backend_rejected_pillar_flag(&self.diagnostic)
    }

    /// True when the attempt used `--rpc`, failed on the RPC peer,
    /// and streamed no output — the only case where a local retry is
    /// safe (nothing to duplicate) and useful (the peer is the only
    /// thing that changed). A peer failure after output streamed is
    /// handled by `annotate_rpc_failure` instead.
    fn should_retry_without_rpc(&self) -> bool {
        self.rpc_included
            && !self.output_streamed
            && matches!(self.result, GenerationResult::Failed(_))
            && backend_rpc_failed(&self.diagnostic)
    }

    /// One line of the diagnostic for the retry log; empty diagnostics
    /// stay empty instead of inventing a reason.
    fn diagnostic_summary(&self) -> String {
        let first_line = self.diagnostic.lines().next().unwrap_or("").trim();
        if first_line.is_empty() {
            "no diagnostic text was provided".to_string()
        } else {
            first_line.chars().take(200).collect()
        }
    }
}

/// Whether the backend's diagnostic text says the run failed on the
/// RPC peer: unreachable peer, failed handshake, dropped connection
/// mid-run, or a runtime built without RPC support. Matched on the
/// backend's own words — ggml-rpc.cpp: "Failed to connect to",
/// "RPC handshake failed", "RPC hello exchange with the server
/// failed", "Remote RPC server crashed or returned malformed
/// response"; common/arg.cpp: "failed to find RPC backend".
/// The connect-failure line carries no "rpc" word, so it is matched
/// separately: llama-cli connects to nothing else, so "failed to
/// connect to" in its diagnostic text is always about the RPC peer.
/// (A model path containing "rpc" could false-positive here; the
/// cost is one extra local attempt that fails the same way.)
fn backend_rpc_failed(diagnostic: &str) -> bool {
    let lower = diagnostic.to_lowercase();
    lower.contains("rpc") || lower.contains("failed to connect to")
}

/// When a run fails because the RPC peer dropped *after* output
/// already streamed, the run cannot be retried without duplicating
/// output, so the failure stands — but the message must say plainly
/// that the peer dropped and that the next run will be local-only
/// unless the peer is back.
fn annotate_rpc_failure(outcome: MonitorOutcome) -> GenerationResult {
    match outcome.result {
        GenerationResult::Failed(message)
            if outcome.output_streamed && backend_rpc_failed(&outcome.diagnostic) =>
        {
            GenerationResult::Failed(format!(
                "{message} The RPC peer failed during generation after output had already streamed, so the run was not restarted (restarting would duplicate output). The next run will be local-only unless the peer is back."
            ))
        }
        result => result,
    }
}

/// Build the llama-cli command. `include_pillars` gates every
/// experimental-pillar option: when false, the command is exactly the
/// pre-pillar command, which is what the one-shot fallback retry uses
/// after the backend rejects a pillar flag (see `run_generation`).
fn configure_generation_command(
    command: &mut Command,
    request: &GenerationRequest,
    prompt_path: &Path,
    schema_path: Option<&Path>,
    include_pillars: bool,
) {
    command
        .arg("-m")
        .arg(&request.model_path)
        .arg("--binary-file")
        .arg(prompt_path)
        .arg("-n")
        .arg(request.token_limit.to_string())
        .arg("-t")
        .arg(request.threads.to_string())
        .arg("--single-turn")
        .arg("--no-display-prompt")
        .arg("--color")
        .arg("off")
        // New generation controls, spelled as llama.cpp v1.1.0's CLI
        // documents them (tools/cli/README.md at v1.1.0):
        //   -ngl / --gpu-layers, -ub / --ubatch-size,
        //   -fa / --flash-attn [on|off|auto],
        //   -ctk / --cache-type-k, -ctv / --cache-type-v.
        // These are requests to the runtime, not guarantees.
        .arg("--ngl")
        .arg(request.gpu_layers.to_string())
        .arg("--ub")
        .arg(request.micro_batch.to_string())
        .arg("-fa")
        .arg(if request.flash_attention { "on" } else { "off" });
    let (cache_type_k, cache_type_v) = if request.safe_cache_types {
        (SAFE_CACHE_TYPE, SAFE_CACHE_TYPE)
    } else {
        (request.cache_type_k.as_str(), request.cache_type_v.as_str())
    };
    command
        .arg("--cache-type-k")
        .arg(cache_type_k)
        .arg("--cache-type-v")
        .arg(cache_type_v)
        .arg("--context-shift")
        .arg("--keep")
        .arg("1")
        .arg("--no-show-timings")
        .arg("--simple-io");
    // Deliberately NOT passed here: --cache-reuse and --slot-save-path
    // exist only in llama-server at v1.1.0, not in llama-cli. Passing them
    // to this subprocess would make it exit with an unknown-argument
    // error. cache_reuse and slot_save_path are validated and stored on
    // the request for a future server mode and for the context-backend
    // plumbing; the CLI run is unaffected by them.
    if let Some(schema_path) = schema_path {
        command.arg("--json-schema-file").arg(schema_path);
    }
    if let Some(context_size) = request.context_size {
        command.arg("--ctx-size").arg(context_size.to_string());
    }
    command
        .arg("--temp")
        .arg(request.temperature.to_string())
        .arg("--top-p")
        .arg(request.top_p.to_string())
        .arg("--top-k")
        .arg(request.top_k.to_string());
    if let Some(profile) = request.profile {
        command
            .arg("--jinja")
            .arg("--min-p")
            .arg(profile.sampling.min_p.to_string());
        if let Some(presence_penalty) = profile.sampling.presence_penalty {
            command
                .arg("--presence-penalty")
                .arg(presence_penalty.to_string());
        }
        if let Some(repetition_penalty) = profile.sampling.repetition_penalty {
            command
                .arg("--repeat-penalty")
                .arg(repetition_penalty.to_string());
        }
    }
    if include_pillars {
        configure_pillar_options(command, request);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
}

/// Append the experimental-pillar options, each verified against the
/// pinned llama.cpp v1.1.0 CLI README. Defaults are off, so a request
/// that sets none of them adds nothing here. Direct I/O is requested
/// only when the read-only O_DIRECT probe succeeds for the model file;
/// otherwise it is skipped with a log line and generation proceeds
/// normally. `--lazy-mode on` is deliberately NOT paired with dio: the
/// v1.1.0 README says lazy mode requires mmap, and dio takes precedence
/// over mmap, so the combination is contradictory; dio already reads
/// without the page cache.
fn configure_pillar_options(command: &mut Command, request: &GenerationRequest) {
    if let Some(spec_type) = request.speculative.spec_type() {
        command.arg("--spec-type").arg(spec_type);
        if request.speculative.needs_draft_model() {
            if let Some(draft_model) = &request.draft_model {
                command.arg("--spec-draft-model").arg(draft_model);
            }
            command
                .arg("--spec-draft-n-max")
                .arg(request.draft_n_max.to_string())
                .arg("--spec-draft-type-k")
                .arg(DEFAULT_DRAFT_CACHE_TYPE)
                .arg("--spec-draft-type-v")
                .arg(DEFAULT_DRAFT_CACHE_TYPE);
        }
    }
    if let Some(grammar_file) = &request.grammar_file {
        command.arg("--grammar-file").arg(grammar_file);
    }
    if request.direct_io {
        if crate::gguf::dio_available_for(&request.model_path) {
            command.arg("--load-mode").arg("dio");
        } else {
            eprintln!(
                "Direct I/O skipped for {}: the read-only O_DIRECT probe did not succeed for this file; loading normally.",
                request.model_path.display()
            );
        }
    }
    if let Some(control_vector) = &request.control_vector {
        match request.control_vector_scale {
            Some(scale) => {
                command
                    .arg("--control-vector-scaled")
                    .arg(format!("{}:{scale}", control_vector.display()));
            }
            None => {
                command.arg("--control-vector").arg(control_vector);
            }
        }
    }
    if let Some(override_tensor) = &request.override_tensor {
        command.arg("--override-tensor").arg(override_tensor);
    }
    if request.cpu_moe {
        command.arg("--cpu-moe");
    }
    if let Some(n_cpu_moe) = request.n_cpu_moe {
        command.arg("--n-cpu-moe").arg(n_cpu_moe.to_string());
    }
    if let Some(moe_cache_mib) = request.moe_cache_mib {
        command
            .arg("--moe-cache-mib")
            .arg(moe_cache_mib.to_string());
    }
    if let Some(share) = request.moe_cache_cpu_share {
        command.arg("--moe-cache-cpu-share").arg(share.to_string());
    }
    if let Some(lora) = &request.lora {
        match request.lora_scale {
            Some(scale) => {
                command
                    .arg("--lora-scaled")
                    .arg(format!("{}:{scale}", lora.display()));
            }
            None => {
                command.arg("--lora").arg(lora);
            }
        }
    }
    if let Some(servers) = &request.rpc_servers {
        command.arg("--rpc").arg(servers);
    }
}

/// Pillar flags, for recognising a backend rejection in the CLI's
/// diagnostic text. llama.cpp reports a rejected flag as
/// `error: invalid argument: --flag`.
const PILLAR_FLAGS: &[&str] = &[
    "--spec-type",
    "--spec-draft-model",
    "--spec-draft-n-max",
    "--spec-draft-type-k",
    "--spec-draft-type-v",
    "--grammar-file",
    "--grammar",
    "--load-mode",
    "--lazy-mode",
    "--control-vector",
    "--override-tensor",
    "--cpu-moe",
    "--n-cpu-moe",
    "--moe-cache-mib",
    "--moe-cache-cpu-share",
    "--lora",
    "--lora-scaled",
    "--rpc",
];

/// Whether the backend's diagnostic text says it rejected one of the
/// pillar flags (rather than failing for another reason, such as a
/// missing model file). Only then is a retry without pillar options
/// worth attempting. Flags are matched as whole whitespace-delimited
/// tokens so a longer lookalike (for example `--spec-typex`) does not
/// count as a rejection of `--spec-type`.
fn backend_rejected_pillar_flag(diagnostic: &str) -> bool {
    if !(diagnostic.contains("invalid argument") || diagnostic.contains("unknown argument")) {
        return false;
    }
    PILLAR_FLAGS.iter().any(|flag| {
        diagnostic
            .split(|character: char| !character.is_ascii_alphanumeric() && character != '-')
            .any(|token| token == *flag)
    })
}

fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[derive(Debug, Default)]
struct StdoutDrainResult {
    prompt_echo_found: bool,
    output_bytes_sent: usize,
}

struct AssistantOutputFilter<'a> {
    events: &'a Sender<GenerationEvent>,
    output_limit_reached: &'a AtomicBool,
    trailer_candidate: Vec<u8>,
    trailing_newlines: Vec<u8>,
    ready: Vec<u8>,
    output_bytes_sent: usize,
    limit_reached: bool,
}

impl<'a> AssistantOutputFilter<'a> {
    fn new(events: &'a Sender<GenerationEvent>, output_limit_reached: &'a AtomicBool) -> Self {
        Self {
            events,
            output_limit_reached,
            trailer_candidate: Vec::with_capacity(CLI_EXIT_TRAILER.len()),
            trailing_newlines: Vec::new(),
            ready: Vec::with_capacity(4096),
            output_bytes_sent: 0,
            limit_reached: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) -> bool {
        for &byte in bytes {
            self.trailer_candidate.push(byte);
            while !CLI_EXIT_TRAILER.starts_with(&self.trailer_candidate) {
                let committed = self.trailer_candidate.remove(0);
                if !self.commit(committed) {
                    return false;
                }
            }
        }
        self.flush_ready();
        true
    }

    fn commit(&mut self, byte: u8) -> bool {
        if byte == b'\n' {
            if self.buffered_output_bytes() >= MAX_GENERATION_OUTPUT_BYTES {
                self.reach_output_limit();
                return false;
            }
            self.trailing_newlines.push(byte);
            return true;
        }

        let trailing = std::mem::take(&mut self.trailing_newlines);
        for newline in trailing {
            if !self.append_ready(newline) {
                return false;
            }
        }
        self.append_ready(byte)
    }

    fn append_ready(&mut self, byte: u8) -> bool {
        if self.buffered_output_bytes() >= MAX_GENERATION_OUTPUT_BYTES {
            self.reach_output_limit();
            return false;
        }
        self.ready.push(byte);
        if self.ready.len() >= 4096 {
            self.flush_ready();
        }
        true
    }

    fn buffered_output_bytes(&self) -> usize {
        self.output_bytes_sent + self.ready.len() + self.trailing_newlines.len()
    }

    fn flush_ready(&mut self) {
        if !self.ready.is_empty() {
            let bytes = std::mem::take(&mut self.ready);
            self.output_bytes_sent += bytes.len();
            let _ = self.events.send(GenerationEvent::Output(bytes));
        }
    }

    fn reach_output_limit(&mut self) {
        if self.limit_reached {
            return;
        }
        self.limit_reached = true;
        self.flush_ready();
        self.output_limit_reached.store(true, Ordering::Relaxed);
        let _ = self.events.send(GenerationEvent::OutputLimitReached);
    }

    fn finish(&mut self) {
        if self.trailer_candidate.as_slice() != CLI_EXIT_TRAILER {
            let pending = std::mem::take(&mut self.trailer_candidate);
            for byte in pending {
                if !self.commit(byte) {
                    break;
                }
            }
        }
        // Match the former response-file behavior: do not retain terminal newlines.
        self.trailing_newlines.clear();
        self.flush_ready();
    }
}

fn prompt_echo_marker(prompt: &str) -> Vec<u8> {
    let prompt_bytes = prompt.as_bytes();
    let mut marker = b"\n> ".to_vec();
    if prompt_bytes.len() > 500 {
        marker.extend_from_slice(&prompt_bytes[..500]);
        marker.extend_from_slice(b" ... (truncated)");
    } else {
        marker.extend_from_slice(prompt_bytes);
    }
    marker.push(b'\n');
    marker
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn drain_stdout(
    mut stdout: impl Read,
    prompt: &str,
    events: &Sender<GenerationEvent>,
    output_limit_reached: &AtomicBool,
) -> io::Result<StdoutDrainResult> {
    let marker = prompt_echo_marker(prompt);
    let mut preamble = Vec::with_capacity(marker.len().saturating_mul(2));
    let mut preamble_bytes_discarded = 0_usize;
    let mut result = StdoutDrainResult::default();
    let mut output = AssistantOutputFilter::new(events, output_limit_reached);
    let mut buffer = [0_u8; 4096];
    loop {
        let count = match stdout.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            break;
        }
        if !result.prompt_echo_found {
            preamble.extend_from_slice(&buffer[..count]);
            if let Some(marker_start) = find_bytes(&preamble, &marker) {
                result.prompt_echo_found = true;
                let output_start = marker_start + marker.len();
                if !output.push(&preamble[output_start..]) {
                    break;
                }
                preamble.clear();
            } else {
                let retained = marker.len().saturating_sub(1);
                if preamble.len() > retained {
                    let discard = preamble.len() - retained;
                    preamble.drain(..discard);
                    preamble_bytes_discarded = preamble_bytes_discarded.saturating_add(discard);
                    if preamble_bytes_discarded > MAX_STDOUT_PREAMBLE_BYTES {
                        return Err(io::Error::other(
                            "llama.cpp stdout did not contain the expected prompt echo within the preamble limit",
                        ));
                    }
                }
            }
        } else if !output.push(&buffer[..count]) {
            break;
        }
    }
    if result.prompt_echo_found && !output_limit_reached.load(Ordering::Relaxed) {
        output.finish();
    }
    result.output_bytes_sent = output.output_bytes_sent;
    Ok(result)
}

fn collect_stderr(mut stderr: impl Read) -> io::Result<Vec<u8>> {
    let mut captured = Vec::with_capacity(MAX_STDERR_BYTES);
    let mut buffer = [0_u8; 4096];
    loop {
        let count = stderr.read(&mut buffer)?;
        if count == 0 {
            return Ok(captured);
        }
        let remaining = MAX_STDERR_BYTES.saturating_sub(captured.len());
        captured.extend_from_slice(&buffer[..count.min(remaining)]);
        // Continue draining after the cap so a verbose backend cannot block on a full pipe.
    }
}

/// Watch one llama-cli child to completion and report what happened.
/// The caller sends the single `Finished` event; this function never
/// does, so a retry can run first when the backend rejected a pillar
/// flag (see `run_generation`).
fn monitor_child(
    child: &mut Child,
    stop_requested: Arc<AtomicBool>,
    output_limit_reached: Arc<AtomicBool>,
    stdout_reader: thread::JoinHandle<io::Result<StdoutDrainResult>>,
    stderr_reader: thread::JoinHandle<io::Result<Vec<u8>>>,
    pillars_included: bool,
    rpc_included: bool,
) -> MonitorOutcome {
    let mut stopped = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(error) => {
                terminate(child);
                break Err(format!("Could not monitor llama.cpp CLI: {error}"));
            }
        }

        if stop_requested.load(Ordering::Relaxed) {
            stopped = true;
            break child
                .kill()
                .and_then(|()| child.wait())
                .map_err(|error| format!("Could not stop llama.cpp CLI: {error}"));
        }
        if output_limit_reached.load(Ordering::Relaxed) {
            break child.kill().and_then(|()| child.wait()).map_err(|error| {
                format!("Could not stop llama.cpp CLI at the output limit: {error}")
            });
        }
        thread::sleep(Duration::from_millis(50));
    };

    let stdout_result = stdout_reader
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("stdout streaming thread panicked")));
    let stderr_result = stderr_reader
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("diagnostic reader thread panicked")));

    let mut output_streamed = false;
    let mut diagnostic = String::new();
    let result = if stopped || stop_requested.load(Ordering::Relaxed) {
        GenerationResult::Stopped
    } else if output_limit_reached.load(Ordering::Relaxed) {
        GenerationResult::Completed
    } else {
        match (status, stdout_result, stderr_result) {
            (_, Err(error), _) => {
                GenerationResult::Failed(format!("Could not stream llama.cpp output: {error}"))
            }
            (_, _, Err(error)) => {
                GenerationResult::Failed(format!("Could not read backend diagnostics: {error}"))
            }
            (Err(error), _, _) => GenerationResult::Failed(error),
            (Ok(status), Ok(stream), Ok(_diagnostic_bytes)) if status.success() => {
                output_streamed = stream.output_bytes_sent > 0;
                if !stream.prompt_echo_found {
                    GenerationResult::Failed(
                        "llama.cpp stdout did not contain the expected prompt boundary; no generated text was displayed.".to_string(),
                    )
                } else if stream.output_bytes_sent == 0 {
                    GenerationResult::Failed(
                        "llama.cpp completed without generated assistant text.".to_string(),
                    )
                } else {
                    GenerationResult::Completed
                }
            }
            (Ok(status), Ok(stream), Ok(diagnostic_bytes)) => {
                output_streamed = stream.output_bytes_sent > 0;
                diagnostic = String::from_utf8_lossy(&diagnostic_bytes)
                    .trim()
                    .to_string();
                let diagnostic = if diagnostic.is_empty() {
                    "No diagnostic text was provided.".to_string()
                } else {
                    diagnostic.clone()
                };
                GenerationResult::Failed(format!("llama.cpp exited with {status}. {diagnostic}"))
            }
        }
    };
    MonitorOutcome {
        result,
        diagnostic,
        output_streamed,
        pillars_included,
        rpc_included,
    }
}

fn finish(events: &Sender<GenerationEvent>, result: GenerationResult) {
    let _ = events.send(GenerationEvent::Finished(result));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};
    use std::path::Path;

    struct ChunkedReader {
        cursor: Cursor<Vec<u8>>,
        max_chunk: usize,
    }

    impl Read for ChunkedReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let limit = buffer.len().min(self.max_chunk);
            self.cursor.read(&mut buffer[..limit])
        }
    }

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            static SEQUENCE: AtomicU64 = AtomicU64::new(0);
            let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "stanbeyond-inference-test-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn request() -> GenerationRequest {
        GenerationRequest {
            model_path: PathBuf::from("/definitely/not/a/model.gguf"),
            prompt: "Hello".to_string(),
            json_schema: None,
            token_limit: 64,
            threads: 2,
            context_size: None,
            temperature: DEFAULT_TEMPERATURE,
            top_p: DEFAULT_TOP_P,
            top_k: DEFAULT_TOP_K,
            architecture: None,
            tensor_type_counts: Vec::new(),
            profile: None,
            gpu_layers: DEFAULT_GPU_LAYERS,
            micro_batch: DEFAULT_MICRO_BATCH,
            flash_attention: DEFAULT_FLASH_ATTENTION,
            cache_type_k: DEFAULT_CACHE_TYPE_K.to_string(),
            cache_type_v: DEFAULT_CACHE_TYPE_V.to_string(),
            safe_cache_types: false,
            cache_reuse: DEFAULT_CACHE_REUSE,
            slot_save_path: None,
            speculative: SpeculativeMode::None,
            draft_model: None,
            draft_n_max: DEFAULT_DRAFT_N_MAX,
            grammar_file: None,
            direct_io: false,
            control_vector: None,
            control_vector_scale: None,
            override_tensor: None,
            cpu_moe: false,
            n_cpu_moe: None,
            moe_cache_mib: None,
            moe_cache_cpu_share: None,
            lora: None,
            lora_scale: None,
            rpc_servers: None,
        }
    }

    #[test]
    fn cera_metadata_gate_accepts_only_supported_architectures_and_tensor_ids() {
        assert!(cera_compatibility(Some("gemma4"), &[(0, 10), (12, 2)]).is_ok());
        assert!(cera_compatibility(Some("qwen35"), &[(8, 1), (14, 3)]).is_ok());
        assert!(cera_compatibility(Some("mellum"), &[(12, 2)]).is_err());
        assert!(cera_compatibility(Some("gemma4"), &[(20, 1)]).is_err());
        assert!(cera_compatibility(Some("gemma4"), &[]).is_err());
        assert!(cera_compatibility(None, &[(0, 1)]).is_err());
    }

    #[cfg(feature = "cera-backend")]
    #[test]
    fn structured_output_is_rejected_when_automatic_routing_selects_cera() {
        let mut candidate = request();
        candidate.architecture = Some("gemma4".to_string());
        candidate.tensor_type_counts = vec![(0, 1)];
        candidate.json_schema = Some(serde_json::json!({"type": "object"}));

        match choose_backend(&candidate) {
            Err(error) => assert!(error.contains("not supported by Cera 0.7.5")),
            Ok(_) => panic!("Cera must not silently ignore structured-output constraints"),
        }
    }

    #[test]
    fn request_rejects_missing_model_file() {
        let error = validate_request(&request()).unwrap_err();
        assert!(error.contains("does not exist"));
    }

    #[test]
    fn request_rejects_empty_prompt_and_invalid_limits() {
        let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let mut candidate = request();
        candidate.model_path = model;

        candidate.prompt = " \n\t".to_string();
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("non-empty"));

        candidate.prompt = "Hello".to_string();
        candidate.token_limit = MAX_GENERATION_TOKENS + 1;
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Token limit"));

        candidate.token_limit = 1;
        candidate.threads = MAX_THREADS + 1;
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Thread count"));

        candidate.threads = 2;
        candidate.context_size = Some(MAX_CONTEXT_SIZE + 1);
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Context size"));
    }

    #[test]
    fn request_accepts_existing_file_and_supported_bounds() {
        let mut candidate = request();
        candidate.model_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        candidate.token_limit = MAX_GENERATION_TOKENS;
        candidate.threads = MAX_THREADS;
        assert!(validate_request(&candidate).is_ok());
    }

    #[test]
    fn request_rejects_non_finite_or_out_of_range_sampling_values() {
        let mut candidate = request();
        candidate.model_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");

        candidate.temperature = f32::NAN;
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Temperature"));

        candidate.temperature = 2.0;
        candidate.top_p = 0.0;
        assert!(validate_request(&candidate).unwrap_err().contains("Top-p"));

        candidate.top_p = 1.0;
        candidate.top_k = MAX_TOP_K + 1;
        assert!(validate_request(&candidate).unwrap_err().contains("Top-k"));
    }

    #[test]
    fn command_passes_prompt_file_path_not_prompt_text() {
        let mut candidate = request();
        candidate.prompt = "private prompt text".to_string();
        let mut command = Command::new("llama-cli");
        configure_generation_command(
            &mut command,
            &candidate,
            Path::new("/tmp/private-prompt.txt"),
            Some(Path::new("/tmp/private-schema.json")),
            true,
        );
        let args: Vec<String> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--binary-file", "/tmp/private-prompt.txt"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--json-schema-file", "/tmp/private-schema.json"]));
        for expected in [
            // New defaults: asymmetric iq4_nl / q4_0 pair, CPU-only GPU
            // request, 64 micro-batch, flash attention on.
            vec!["--cache-type-k", "iq4_nl"],
            vec!["--cache-type-v", "q4_0"],
            vec!["--ngl", "0"],
            vec!["--ub", "64"],
            vec!["-fa", "on"],
            vec!["--context-shift"],
            vec!["--keep", "1"],
        ] {
            assert!(
                args.windows(expected.len()).any(|window| {
                    window
                        .iter()
                        .map(String::as_str)
                        .eq(expected.iter().copied())
                }),
                "missing KV/context policy arguments: {expected:?}"
            );
        }
        // --cache-reuse and --slot-save-path are llama-server-only flags;
        // they must never reach the llama-cli subprocess.
        assert!(!args.iter().any(|argument| argument == "--cache-reuse"));
        assert!(!args.iter().any(|argument| argument == "--slot-save-path"));
        // Pillar options are off by default: a default request adds no
        // pillar flag at all.
        for pillar_flag in PILLAR_FLAGS {
            assert!(
                !args.iter().any(|argument| argument == pillar_flag),
                "default request must not pass pillar flag {pillar_flag}"
            );
        }
        assert!(!args.iter().any(|argument| argument == &candidate.prompt));
        assert!(!args.iter().any(|argument| argument == "--output-file"));
    }

    #[test]
    fn safe_cache_types_falls_back_to_q4_0_pair_and_other_controls_pass_through() {
        let mut candidate = request();
        candidate.gpu_layers = 12;
        candidate.micro_batch = 128;
        candidate.flash_attention = false;
        candidate.cache_type_k = "f16".to_string();
        candidate.cache_type_v = "f16".to_string();
        candidate.safe_cache_types = true;
        candidate.cache_reuse = 512;
        candidate.slot_save_path = Some(PathBuf::from("/home/test-user/context-state"));
        let mut command = Command::new("llama-cli");
        configure_generation_command(
            &mut command,
            &candidate,
            Path::new("/tmp/private-prompt.txt"),
            None,
            true,
        );
        let args: Vec<String> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        for expected in [
            vec!["--ngl", "12"],
            vec!["--ub", "128"],
            vec!["-fa", "off"],
            vec!["--cache-type-k", "q4_0"],
            vec!["--cache-type-v", "q4_0"],
        ] {
            assert!(
                args.windows(expected.len()).any(|window| {
                    window
                        .iter()
                        .map(String::as_str)
                        .eq(expected.iter().copied())
                }),
                "missing CLI arguments: {expected:?}"
            );
        }
        assert!(!args.iter().any(|argument| argument == "--cache-reuse"));
        assert!(!args.iter().any(|argument| argument == "--slot-save-path"));
        assert!(!args
            .iter()
            .any(|argument| argument == "/home/test-user/context-state"));
    }

    #[test]
    fn new_generation_controls_are_validated() {
        let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let mut candidate = request();
        candidate.model_path = model;

        candidate.gpu_layers = MAX_GPU_LAYERS + 1;
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("GPU layers"));

        candidate.gpu_layers = DEFAULT_GPU_LAYERS;
        candidate.micro_batch = 96;
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Micro-batch"));

        candidate.micro_batch = DEFAULT_MICRO_BATCH;
        candidate.cache_type_k = "not-a-type".to_string();
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Cache type K"));

        candidate.cache_type_k = DEFAULT_CACHE_TYPE_K.to_string();
        candidate.cache_type_v = "not-a-type".to_string();
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Cache type V"));

        candidate.cache_type_v = DEFAULT_CACHE_TYPE_V.to_string();
        candidate.cache_reuse = MAX_CACHE_REUSE + 1;
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Cache reuse"));

        candidate.cache_reuse = DEFAULT_CACHE_REUSE;
        candidate.slot_save_path = Some(PathBuf::from("/etc/state"));
        assert!(validate_request(&candidate).unwrap_err().contains("system"));

        candidate.slot_save_path = Some(PathBuf::from("relative/state"));
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("absolute"));
    }

    fn command_args(candidate: &GenerationRequest) -> Vec<String> {
        let mut command = Command::new("llama-cli");
        configure_generation_command(
            &mut command,
            candidate,
            Path::new("/tmp/private-prompt.txt"),
            None,
            true,
        );
        command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect()
    }

    fn assert_args_contain(args: &[String], expected: &[&str]) {
        assert!(
            args.windows(expected.len()).any(|window| {
                window
                    .iter()
                    .map(String::as_str)
                    .eq(expected.iter().copied())
            }),
            "missing CLI arguments: {expected:?} in {args:?}"
        );
    }

    #[test]
    fn pillar_options_pass_their_verified_v1_1_0_flags() {
        let mut candidate = request();
        candidate.speculative = SpeculativeMode::NgramSimple;
        assert_args_contain(&command_args(&candidate), &["--spec-type", "ngram-simple"]);

        candidate.speculative = SpeculativeMode::DraftSimple;
        candidate.draft_model = Some(PathBuf::from("/tmp/draft.gguf"));
        candidate.draft_n_max = 5;
        let args = command_args(&candidate);
        assert_args_contain(&args, &["--spec-type", "draft-simple"]);
        assert_args_contain(&args, &["--spec-draft-model", "/tmp/draft.gguf"]);
        assert_args_contain(&args, &["--spec-draft-n-max", "5"]);
        assert_args_contain(&args, &["--spec-draft-type-k", "q4_0"]);
        assert_args_contain(&args, &["--spec-draft-type-v", "q4_0"]);

        candidate.speculative = SpeculativeMode::DraftMtp;
        assert_args_contain(&command_args(&candidate), &["--spec-type", "draft-mtp"]);
        candidate.speculative = SpeculativeMode::DraftEagle3;
        assert_args_contain(&command_args(&candidate), &["--spec-type", "draft-eagle3"]);

        let mut candidate = request();
        candidate.grammar_file = Some(PathBuf::from("/tmp/grammar.gbnf"));
        assert_args_contain(
            &command_args(&candidate),
            &["--grammar-file", "/tmp/grammar.gbnf"],
        );

        candidate.control_vector = Some(PathBuf::from("/tmp/steer.gguf"));
        assert_args_contain(
            &command_args(&candidate),
            &["--control-vector", "/tmp/steer.gguf"],
        );
        candidate.control_vector_scale = Some(1.5);
        assert_args_contain(
            &command_args(&candidate),
            &["--control-vector-scaled", "/tmp/steer.gguf:1.5"],
        );

        candidate.override_tensor = Some("blk.0.ffn_.*_exps.=CPU".to_string());
        assert_args_contain(
            &command_args(&candidate),
            &["--override-tensor", "blk.0.ffn_.*_exps.=CPU"],
        );

        candidate.cpu_moe = true;
        candidate.n_cpu_moe = Some(4);
        candidate.moe_cache_mib = Some(512);
        candidate.moe_cache_cpu_share = Some(0.5);
        let args = command_args(&candidate);
        assert!(args.iter().any(|argument| argument == "--cpu-moe"));
        assert_args_contain(&args, &["--n-cpu-moe", "4"]);
        assert_args_contain(&args, &["--moe-cache-mib", "512"]);
        assert_args_contain(&args, &["--moe-cache-cpu-share", "0.5"]);

        candidate.lora = Some(PathBuf::from("/tmp/adapter.gguf"));
        assert_args_contain(&command_args(&candidate), &["--lora", "/tmp/adapter.gguf"]);
        candidate.lora_scale = Some(0.75);
        assert_args_contain(
            &command_args(&candidate),
            &["--lora-scaled", "/tmp/adapter.gguf:0.75"],
        );

        candidate.rpc_servers = Some("192.168.1.2:50052".to_string());
        assert_args_contain(&command_args(&candidate), &["--rpc", "192.168.1.2:50052"]);
    }

    #[test]
    fn pillar_options_are_omitted_when_the_retry_strips_them() {
        let mut candidate = request();
        candidate.speculative = SpeculativeMode::NgramSimple;
        candidate.grammar_file = Some(PathBuf::from("/tmp/grammar.gbnf"));
        candidate.direct_io = true;
        candidate.rpc_servers = Some("192.168.1.2:50052".to_string());
        let mut command = Command::new("llama-cli");
        configure_generation_command(
            &mut command,
            &candidate,
            Path::new("/tmp/private-prompt.txt"),
            None,
            false,
        );
        let args: Vec<String> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        for pillar_flag in PILLAR_FLAGS {
            assert!(
                !args.iter().any(|argument| argument == pillar_flag),
                "stripped command must not pass pillar flag {pillar_flag}"
            );
        }
    }

    #[test]
    fn direct_io_is_requested_only_when_the_probe_succeeds() {
        let temporary = TestDirectory::new();
        let model_path = temporary.0.join("probe.gguf");
        fs::write(&model_path, vec![0_u8; 8192]).unwrap();
        let mut candidate = request();
        candidate.model_path = model_path;
        candidate.direct_io = true;
        assert_args_contain(&command_args(&candidate), &["--load-mode", "dio"]);

        // A missing file fails the probe, so dio is skipped and the run
        // proceeds with the normal load path.
        candidate.model_path = PathBuf::from("/definitely/not/a/model.gguf");
        assert!(!command_args(&candidate)
            .iter()
            .any(|argument| argument == "--load-mode"));
    }

    #[test]
    fn pillar_options_are_validated_before_any_backend_starts() {
        let temporary = TestDirectory::new();
        let model = temporary.0.join("model.gguf");
        fs::write(&model, vec![0_u8; 8192]).unwrap();
        let draft = temporary.0.join("draft.gguf");
        fs::write(&draft, vec![0_u8; 8192]).unwrap();
        let grammar = temporary.0.join("grammar.gbnf");
        fs::write(&grammar, b"root ::= \"yes\"").unwrap();
        let oversized_grammar = temporary.0.join("big.gbnf");
        fs::write(
            &oversized_grammar,
            vec![b'x'; MAX_GRAMMAR_BYTES as usize + 1],
        )
        .unwrap();

        let mut candidate = request();
        candidate.model_path = model.clone();

        candidate.speculative = SpeculativeMode::DraftSimple;
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("needs a draft model"));

        candidate.draft_model = Some(PathBuf::from("/definitely/not/draft.gguf"));
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Draft model"));

        candidate.draft_model = Some(draft);
        candidate.draft_n_max = MAX_DRAFT_N_MAX + 1;
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Draft tokens"));

        candidate.draft_n_max = DEFAULT_DRAFT_N_MAX;
        candidate.grammar_file = Some(PathBuf::from("/definitely/not/grammar.gbnf"));
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Grammar file"));

        candidate.grammar_file = Some(oversized_grammar);
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Grammar file exceeds"));

        candidate.grammar_file = Some(grammar);
        candidate.control_vector_scale = Some(1.0);
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("Control vector scale needs"));

        candidate.control_vector_scale = None;
        candidate.override_tensor = Some("no-equals-here".to_string());
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("must have the form"));

        candidate.override_tensor = Some("blk.0.=bad name!".to_string());
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("plain device buffer name"));

        candidate.override_tensor = None;
        candidate.n_cpu_moe = Some(MAX_N_CPU_MOE + 1);
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("CPU MoE layers"));

        candidate.n_cpu_moe = None;
        candidate.moe_cache_cpu_share = Some(1.5);
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("MoE cache CPU share"));

        candidate.moe_cache_cpu_share = None;
        candidate.lora_scale = Some(0.5);
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("LoRA scale needs"));

        candidate.lora_scale = None;
        candidate.rpc_servers = Some("not-a-server".to_string());
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("must have the form host:port"));

        candidate.rpc_servers = Some("example.com:99999".to_string());
        assert!(validate_request(&candidate)
            .unwrap_err()
            .contains("port outside"));

        candidate.rpc_servers = Some("192.168.1.2:50052".to_string());
        assert!(validate_request(&candidate).is_ok());
    }

    #[test]
    fn backend_rejection_detector_matches_only_pillar_flag_rejections() {
        assert!(backend_rejected_pillar_flag(
            "error: invalid argument: --spec-type"
        ));
        assert!(backend_rejected_pillar_flag(
            "error: invalid argument: --grammar-file"
        ));
        assert!(backend_rejected_pillar_flag(
            "error: unknown argument: --rpc"
        ));
        assert!(!backend_rejected_pillar_flag(
            "error: invalid argument: --mlock"
        ));
        assert!(!backend_rejected_pillar_flag(
            "error: failed to load model: no such file"
        ));
        assert!(!backend_rejected_pillar_flag(
            "error: invalid argument: --spec-typex"
        ));
        assert!(!backend_rejected_pillar_flag(""));
    }

    #[test]
    fn generation_retries_once_without_pillars_after_flag_rejection() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = TestDirectory::new();
        let counter = temporary.0.join("attempts");
        let model_path = temporary.0.join("model.gguf");
        fs::write(&model_path, b"fixture").unwrap();
        let script = format!(
            "#!/bin/sh\ncount=$(cat \"{}\" 2>/dev/null || echo 0)\ncount=$((count+1))\necho \"$count\" > \"{}\"\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--spec-type\" ]; then\n    printf 'error: invalid argument: --spec-type\\n' >&2\n    exit 1\n  fi\ndone\nprintf 'startup\\n\\n> Hello\\n'\nprintf 'second try'\nprintf '\\n\\nExiting...\\n'\n",
            counter.display(),
            counter.display()
        );
        let executable = temporary.0.join("fake-llama-cli");
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

        let mut request = request();
        request.model_path = model_path;
        request.speculative = SpeculativeMode::NgramSimple;
        let (events, received) = mpsc::channel();
        let stop_requested = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_requested);
        let worker = thread::spawn(move || {
            run_generation(executable, request, worker_stop, events);
        });
        let mut output = Vec::new();
        let mut result = None;
        while let Ok(event) = received.recv_timeout(Duration::from_secs(5)) {
            match event {
                GenerationEvent::Output(bytes) => output.extend_from_slice(&bytes),
                GenerationEvent::Finished(finished) => {
                    result = Some(finished);
                    break;
                }
                _ => {}
            }
        }
        worker.join().unwrap();
        assert!(matches!(result, Some(GenerationResult::Completed)));
        assert_eq!(String::from_utf8(output).unwrap(), "second try");
        assert_eq!(
            fs::read_to_string(&counter).unwrap().trim(),
            "2",
            "the rejected-flag run must retry exactly once without pillars"
        );
    }

    #[test]
    fn generation_does_not_retry_after_a_non_pillar_failure() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = TestDirectory::new();
        let counter = temporary.0.join("attempts");
        let model_path = temporary.0.join("model.gguf");
        fs::write(&model_path, b"fixture").unwrap();
        let script = format!(
            "#!/bin/sh\ncount=$(cat \"{}\" 2>/dev/null || echo 0)\ncount=$((count+1))\necho \"$count\" > \"{}\"\nprintf 'error: failed to load model: no such file\\n' >&2\nexit 1\n",
            counter.display(),
            counter.display()
        );
        let executable = temporary.0.join("fake-llama-cli");
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

        let mut request = request();
        request.model_path = model_path;
        request.speculative = SpeculativeMode::NgramSimple;
        let (events, received) = mpsc::channel();
        let stop_requested = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_requested);
        let worker = thread::spawn(move || {
            run_generation(executable, request, worker_stop, events);
        });
        let mut result = None;
        while let Ok(event) = received.recv_timeout(Duration::from_secs(5)) {
            if let GenerationEvent::Finished(finished) = event {
                result = Some(finished);
                break;
            }
        }
        worker.join().unwrap();
        assert!(
            matches!(result, Some(GenerationResult::Failed(message)) if message.contains("failed to load model"))
        );
        assert_eq!(
            fs::read_to_string(&counter).unwrap().trim(),
            "1",
            "a non-pillar failure must not trigger a retry"
        );
    }

    #[test]
    fn backend_rpc_failure_detector_matches_rpc_diagnostics_only() {
        assert!(backend_rpc_failed(
            "error: Failed to connect to 127.0.0.1:50052"
        ));
        assert!(backend_rpc_failed(
            "RPC handshake failed for 127.0.0.1:50052"
        ));
        assert!(backend_rpc_failed(
            "RPC hello exchange with the server failed"
        ));
        assert!(backend_rpc_failed(
            "Remote RPC server crashed or returned malformed response"
        ));
        assert!(backend_rpc_failed("error: failed to find RPC backend"));
        assert!(!backend_rpc_failed(
            "error: failed to load model: no such file"
        ));
        assert!(!backend_rpc_failed(""));
    }

    #[test]
    fn generation_retries_once_locally_after_rpc_failure_before_output() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = TestDirectory::new();
        let counter = temporary.0.join("attempts");
        let model_path = temporary.0.join("model.gguf");
        fs::write(&model_path, b"fixture").unwrap();
        let script = format!(
            "#!/bin/sh\ncount=$(cat \"{}\" 2>/dev/null || echo 0)\ncount=$((count+1))\necho \"$count\" > \"{}\"\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--rpc\" ]; then\n    printf 'error: Failed to connect to 127.0.0.1:50052\\n' >&2\n    exit 1\n  fi\ndone\nprintf 'startup\\n\\n> Hello\\n'\nprintf 'local answer'\nprintf '\\n\\nExiting...\\n'\n",
            counter.display(),
            counter.display()
        );
        let executable = temporary.0.join("fake-llama-cli");
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

        let mut request = request();
        request.model_path = model_path;
        request.rpc_servers = Some("127.0.0.1:50052".to_string());
        let (events, received) = mpsc::channel();
        let stop_requested = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_requested);
        let worker = thread::spawn(move || {
            run_generation(executable, request, worker_stop, events);
        });
        let mut output = Vec::new();
        let mut result = None;
        while let Ok(event) = received.recv_timeout(Duration::from_secs(5)) {
            match event {
                GenerationEvent::Output(bytes) => output.extend_from_slice(&bytes),
                GenerationEvent::Finished(finished) => {
                    result = Some(finished);
                    break;
                }
                _ => {}
            }
        }
        worker.join().unwrap();
        assert!(matches!(result, Some(GenerationResult::Completed)));
        assert_eq!(String::from_utf8(output).unwrap(), "local answer");
        assert_eq!(
            fs::read_to_string(&counter).unwrap().trim(),
            "2",
            "an RPC failure before any output must retry exactly once locally"
        );
    }

    #[test]
    fn generation_does_not_retry_after_rpc_failure_once_output_streamed() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = TestDirectory::new();
        let counter = temporary.0.join("attempts");
        let model_path = temporary.0.join("model.gguf");
        fs::write(&model_path, b"fixture").unwrap();
        let script = format!(
            "#!/bin/sh\ncount=$(cat \"{}\" 2>/dev/null || echo 0)\ncount=$((count+1))\necho \"$count\" > \"{}\"\nprintf 'startup\\n\\n> Hello\\n'\nprintf 'partial'\nprintf 'error: Remote RPC server crashed or returned malformed response\\n' >&2\nexit 1\n",
            counter.display(),
            counter.display()
        );
        let executable = temporary.0.join("fake-llama-cli");
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

        let mut request = request();
        request.model_path = model_path;
        request.rpc_servers = Some("127.0.0.1:50052".to_string());
        let (events, received) = mpsc::channel();
        let stop_requested = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_requested);
        let worker = thread::spawn(move || {
            run_generation(executable, request, worker_stop, events);
        });
        let mut output = Vec::new();
        let mut result = None;
        while let Ok(event) = received.recv_timeout(Duration::from_secs(5)) {
            match event {
                GenerationEvent::Output(bytes) => output.extend_from_slice(&bytes),
                GenerationEvent::Finished(finished) => {
                    result = Some(finished);
                    break;
                }
                _ => {}
            }
        }
        worker.join().unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "partial");
        assert!(
            matches!(&result, Some(GenerationResult::Failed(message)) if message.contains("RPC peer failed during generation")),
            "mid-generation RPC failure must fail with the peer-drop note, got {result:?}"
        );
        assert_eq!(
            fs::read_to_string(&counter).unwrap().trim(),
            "1",
            "a mid-generation RPC failure must not trigger a retry (it would duplicate output)"
        );
    }

    #[test]
    fn temporary_json_schema_file_is_private_and_removed_on_drop() {
        use std::os::unix::fs::PermissionsExt;

        let schema = serde_json::json!({
            "type": "object",
            "properties": {"ok": {"type": "boolean"}}
        });
        let file = TemporaryJsonSchemaFile::create(&schema).unwrap();
        let metadata = fs::metadata(&file.path).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&file.path).unwrap()).unwrap(),
            schema
        );
        let path = file.path.clone();
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn sse42_cli_is_selected_only_with_runtime_support_and_falls_back_to_generic() {
        let temporary = TestDirectory::new();
        let generic = temporary.0.join("llama-cli");
        let optimized = temporary.0.join("llama-cli-sse42");
        fs::write(&generic, b"generic fixture").unwrap();
        fs::write(&optimized, b"SSE4.2 fixture").unwrap();

        assert_eq!(select_sse42_cli(generic.clone(), false), generic);
        assert_eq!(
            select_sse42_cli(generic.clone(), true),
            optimized,
            "the optimized CLI is selected only when the caller confirms CPU support"
        );
        fs::remove_file(&optimized).unwrap();
        assert_eq!(
            select_sse42_cli(generic.clone(), true),
            generic,
            "a missing optimized build must preserve the generic fallback"
        );
    }

    #[test]
    fn goldmont_cli_is_selected_first_only_with_runtime_support_and_falls_back_in_order() {
        let temporary = TestDirectory::new();
        let generic = temporary.0.join("llama-cli");
        let sse42 = temporary.0.join("llama-cli-sse42");
        let goldmont = temporary.0.join("llama-cli-goldmont");
        fs::write(&generic, b"generic fixture").unwrap();
        fs::write(&sse42, b"SSE4.2 fixture").unwrap();
        fs::write(&goldmont, b"Goldmont Plus fixture").unwrap();

        assert_eq!(
            select_optimized_cli(generic.clone(), true, true),
            goldmont,
            "goldmont outranks sse42 when the CPU supports it"
        );
        assert_eq!(
            select_optimized_cli(generic.clone(), true, false),
            goldmont,
            "goldmont does not need SSE4.2 support reported separately"
        );
        assert_eq!(
            select_optimized_cli(generic.clone(), false, true),
            sse42,
            "without goldmont support the SSE4.2 sibling is next"
        );
        assert_eq!(
            select_optimized_cli(generic.clone(), false, false),
            generic,
            "without any optimized support the generic fallback is used"
        );
        fs::remove_file(&goldmont).unwrap();
        assert_eq!(
            select_optimized_cli(generic.clone(), true, true),
            sse42,
            "a missing goldmont build must fall back to the SSE4.2 sibling"
        );
        fs::remove_file(&sse42).unwrap();
        assert_eq!(
            select_optimized_cli(generic.clone(), true, true),
            generic,
            "missing optimized builds must preserve the generic fallback"
        );
    }

    #[test]
    fn qwen3_smoke_test_profile_adds_bounded_context_template_and_documented_sampler() {
        let mut candidate = request();
        candidate.context_size = Some(2_048);
        candidate.profile = Some(&crate::model_profiles::QWEN3_06B_Q8_0_SMOKE_TEST);
        candidate.temperature = 0.6;
        candidate.top_p = 0.95;
        candidate.top_k = 20;
        let mut command = Command::new("llama-cli");
        configure_generation_command(
            &mut command,
            &candidate,
            Path::new("/tmp/private-prompt.txt"),
            None,
            true,
        );
        let args: Vec<String> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        for expected in [
            vec!["--ctx-size", "2048"],
            vec!["--jinja"],
            vec!["--temp", "0.6"],
            vec!["--top-p", "0.95"],
            vec!["--top-k", "20"],
            vec!["--min-p", "0"],
            vec!["--presence-penalty", "1.5"],
        ] {
            assert!(
                args.windows(expected.len()).any(|window| {
                    window
                        .iter()
                        .map(String::as_str)
                        .eq(expected.iter().copied())
                }),
                "missing CLI arguments: {expected:?}"
            );
        }
    }

    #[test]
    fn temporary_prompt_file_is_private_and_contains_exact_prompt() {
        use std::os::unix::fs::PermissionsExt;

        let prompt = "first line\nsecond line";
        let file = TemporaryPromptFile::create(prompt).unwrap();
        assert_eq!(fs::read_to_string(&file.path).unwrap(), prompt);
        let mode = fs::metadata(&file.path).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o077,
            0,
            "prompt file must not be group/world accessible"
        );
    }

    #[test]
    fn stdout_stream_suppresses_startup_prompt_and_cli_exit_text() {
        let prompt = "The capital of France is";
        let stdout = format!("startup banner\n\n> {prompt}\nParis is the capital.\n\nExiting...\n");
        let (events, received) = mpsc::channel();
        let output_limit_reached = AtomicBool::new(false);
        let result = drain_stdout(
            Cursor::new(stdout.into_bytes()),
            prompt,
            &events,
            &output_limit_reached,
        )
        .unwrap();

        assert!(result.prompt_echo_found);
        assert_eq!(result.output_bytes_sent, "Paris is the capital.".len());
        let output = match received.recv().unwrap() {
            GenerationEvent::Output(bytes) => String::from_utf8(bytes).unwrap(),
            event => panic!("expected streamed output, got {event:?}"),
        };
        assert_eq!(output, "Paris is the capital.");
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn stdout_stream_handles_long_prompt_echo_truncation() {
        let prompt = format!("{}🧠", "x".repeat(600));
        let marker = prompt_echo_marker(&prompt);
        assert!(String::from_utf8_lossy(&marker).contains(" ... (truncated)\n"));
        let mut stdout = b"banner\n".to_vec();
        stdout.extend_from_slice(&marker);
        stdout.extend_from_slice(b"ok\n\nExiting...\n");
        let (events, received) = mpsc::channel();
        let output_limit_reached = AtomicBool::new(false);
        let reader = ChunkedReader {
            cursor: Cursor::new(stdout),
            max_chunk: 7,
        };
        let result = drain_stdout(reader, &prompt, &events, &output_limit_reached).unwrap();

        assert!(result.prompt_echo_found);
        assert_eq!(result.output_bytes_sent, 2);
        assert!(matches!(
            received.recv().unwrap(),
            GenerationEvent::Output(bytes) if bytes == b"ok"
        ));
    }

    #[test]
    fn stdout_stream_stops_at_the_output_safety_limit() {
        let mut stdout = b"banner\n\n> Hello\n".to_vec();
        stdout.extend(std::iter::repeat_n(b'x', MAX_GENERATION_OUTPUT_BYTES + 32));
        stdout.extend_from_slice(b"\n\nExiting...\n");
        let (events, received) = mpsc::channel();
        let output_limit_reached = AtomicBool::new(false);
        let result =
            drain_stdout(Cursor::new(stdout), "Hello", &events, &output_limit_reached).unwrap();

        assert!(result.prompt_echo_found);
        assert_eq!(result.output_bytes_sent, MAX_GENERATION_OUTPUT_BYTES);
        assert!(output_limit_reached.load(Ordering::Relaxed));
        let mut streamed_bytes = 0;
        let mut saw_limit = false;
        while let Ok(event) = received.try_recv() {
            match event {
                GenerationEvent::Output(bytes) => streamed_bytes += bytes.len(),
                GenerationEvent::OutputLimitReached => saw_limit = true,
                other => panic!("unexpected stream event: {other:?}"),
            }
        }
        assert_eq!(streamed_bytes, MAX_GENERATION_OUTPUT_BYTES);
        assert!(saw_limit);
    }

    #[test]
    fn llama_cli_forwards_output_before_process_completion() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;

        let temporary = TestDirectory::new();
        let model_path = temporary.0.join("fixture.gguf");
        fs::write(&model_path, b"fixture").unwrap();
        let executable = temporary.0.join("fake-llama-cli");
        fs::write(
            &executable,
            "#!/bin/sh\nprintf 'startup\\n\\n> Hello\\n'\nprintf 'first'\nsleep 1\nprintf ' second'\nprintf '\\n\\nExiting...\\n'\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

        let mut request = request();
        request.model_path = model_path;
        let (events, received) = mpsc::channel();
        let stop_requested = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_requested);
        let worker = thread::spawn(move || {
            run_generation(executable, request, worker_stop, events);
        });

        let started = Instant::now();
        let first = received
            .recv_timeout(Duration::from_secs(3))
            .expect("first assistant chunk should arrive while the CLI is still running");
        assert!(started.elapsed() < Duration::from_millis(900));
        let mut output = match first {
            GenerationEvent::Output(bytes) => bytes,
            event => panic!("expected the first output event, got {event:?}"),
        };
        assert!(output.starts_with(b"first"));

        loop {
            match received.recv_timeout(Duration::from_secs(3)).unwrap() {
                GenerationEvent::Output(bytes) => output.extend_from_slice(&bytes),
                GenerationEvent::Finished(GenerationResult::Completed) => break,
                event => panic!("unexpected generation event: {event:?}"),
            }
        }
        worker.join().unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "first second");
    }

    #[test]
    fn stderr_capture_is_bounded_and_keeps_draining() {
        let bytes = vec![b'x'; MAX_STDERR_BYTES + 8];
        let captured = collect_stderr(Cursor::new(bytes)).unwrap();
        assert_eq!(captured.len(), MAX_STDERR_BYTES);
    }
}
