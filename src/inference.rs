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
        return Ok(select_sse42_cli(path, cpu_supports_sse42()));
    }
    Err("llama-cli was not found in PATH. Build it with scripts/build-cpu-runtime.sh or install a compatible llama.cpp CLI.".to_string())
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
    let mut command = Command::new(&executable);
    configure_generation_command(
        &mut command,
        &request,
        &prompt_file.path,
        schema_file.as_ref().map(|file| file.path.as_path()),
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
            return;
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
            return;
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
            return;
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
            return;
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
            return;
        }
    };

    monitor_child(
        &mut child,
        stop_requested,
        output_limit_reached,
        stdout_reader,
        stderr_reader,
        events,
    );
}

fn configure_generation_command(
    command: &mut Command,
    request: &GenerationRequest,
    prompt_path: &Path,
    schema_path: Option<&Path>,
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
        .arg("--cache-type-k")
        .arg("q4_0")
        .arg("--cache-type-v")
        .arg("q4_0")
        .arg("--context-shift")
        .arg("--keep")
        .arg("1")
        .arg("--no-show-timings")
        .arg("--simple-io");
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
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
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

fn monitor_child(
    child: &mut Child,
    stop_requested: Arc<AtomicBool>,
    output_limit_reached: Arc<AtomicBool>,
    stdout_reader: thread::JoinHandle<io::Result<StdoutDrainResult>>,
    stderr_reader: thread::JoinHandle<io::Result<Vec<u8>>>,
    events: Sender<GenerationEvent>,
) {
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
            (Ok(status), Ok(stream), Ok(diagnostic)) if status.success() => {
                let _ = diagnostic;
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
            (Ok(status), Ok(_), Ok(diagnostic)) => {
                let diagnostic = String::from_utf8_lossy(&diagnostic).trim().to_string();
                let diagnostic = if diagnostic.is_empty() {
                    "No diagnostic text was provided.".to_string()
                } else {
                    diagnostic
                };
                GenerationResult::Failed(format!("llama.cpp exited with {status}. {diagnostic}"))
            }
        }
    };
    finish(&events, result);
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
            vec!["--cache-type-k", "q4_0"],
            vec!["--cache-type-v", "q4_0"],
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
        assert!(!args.iter().any(|argument| argument == &candidate.prompt));
        assert!(!args.iter().any(|argument| argument == "--output-file"));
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
