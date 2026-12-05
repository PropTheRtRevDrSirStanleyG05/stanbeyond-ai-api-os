use crate::context::ContextBackend;
use crate::gguf;
use crate::hardware::{self, HardwareSnapshot};
use crate::inference::{self, GenerationEvent, GenerationRequest, GenerationResult};
use crate::memory_estimate;
use crate::model_library;
use crate::model_profiles;
use crate::mounted_models;
use crate::sd_format;
use serde_json::{json, Value};
use std::error::Error;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

pub const DEFAULT_API_PORT: u16 = 7870;
const MAX_API_BODY_BYTES: usize = inference::MAX_PROMPT_BYTES + 8 * 1024;
const MAX_ACTIVE_HTTP_REQUESTS: usize = 8;
static COMPLETION_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionFormat {
    Text,
    Chat,
}

#[derive(Debug, Clone, PartialEq)]
enum ResponseFormat {
    JsonObject,
    JsonSchema(Value),
}

impl ResponseFormat {
    fn schema(&self) -> Value {
        match self {
            Self::JsonObject => json!({"type": "object"}),
            Self::JsonSchema(schema) => schema.clone(),
        }
    }
}

#[derive(Debug)]
struct ApiError {
    status: u16,
    message: String,
}

impl ApiError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

#[derive(Debug)]
struct CompletionInput {
    model: PathBuf,
    prompt: String,
    format: CompletionFormat,
    response_format: Option<ResponseFormat>,
    stream: bool,
    max_tokens: Option<u32>,
    threads: Option<u32>,
    context_size: Option<u32>,
    temperature: Option<f32>,
    top_p: Option<f32>,
    top_k: Option<u32>,
    /// GPU layers requested (`--ngl`, 0..=99). 0 = CPU only.
    gpu_layers: Option<u32>,
    /// Physical micro-batch (`--ub`), 64 or 128.
    micro_batch: Option<u32>,
    /// Flash attention requested (`-fa on` / `-fa off`).
    flash_attention: Option<bool>,
    /// KV cache types (`--cache-type-k` / `--cache-type-v`).
    cache_type_k: Option<String>,
    cache_type_v: Option<String>,
    /// When true, use the safe q4_0 / q4_0 KV pair.
    safe_cache_types: Option<bool>,
    /// Prompt-cache reuse chunk size. llama-server-only; held, never
    /// passed to llama-cli.
    cache_reuse: Option<u32>,
    /// Context-state directory (must be under the user's home folder).
    slot_save_path: Option<PathBuf>,
    // --- Experimental pillars (all opt-in, off by default) ---
    /// Speculative decoding mode: "none" (default), "ngram-simple",
    /// "draft-simple", "draft-mtp", or "draft-eagle3".
    speculative: inference::SpeculativeMode,
    /// Draft model GGUF for draft-based speculative modes.
    draft_model: Option<PathBuf>,
    /// Tokens drafted per step (1..=16, default 3).
    draft_n_max: Option<u32>,
    /// BNF grammar file for constrained decoding.
    grammar_file: Option<PathBuf>,
    /// Direct I/O layer streaming (`--load-mode dio`).
    direct_io: Option<bool>,
    /// Activation-steering vector file (GGUF).
    control_vector: Option<PathBuf>,
    /// Optional scale for the control vector (0..=10).
    control_vector_scale: Option<f32>,
    /// Static tensor placement (`<pattern>=<buffer type>,...`).
    override_tensor: Option<String>,
    /// Keep all MoE expert weights on the CPU.
    cpu_moe: Option<bool>,
    /// Keep the MoE weights of the first N layers on the CPU.
    n_cpu_moe: Option<u32>,
    /// GPU cache size in MiB for CPU-kept MoE experts.
    moe_cache_mib: Option<u32>,
    /// Share of MoE cache misses the CPU computes (0..=1).
    moe_cache_cpu_share: Option<f32>,
    /// LoRA adapter file (GGUF, same-base only).
    lora: Option<PathBuf>,
    /// Optional scale for the LoRA adapter (0..=10).
    lora_scale: Option<f32>,
    /// Explicitly paired wired RPC workers (`host:port,...`).
    rpc_servers: Option<String>,
}

struct ActiveRequest(Arc<AtomicUsize>);

impl Drop for ActiveRequest {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Runs a local-only HTTP API. It is intentionally bound to IPv4 loopback and has no
/// option to bind a LAN or public interface.
pub fn serve(port: u16) -> Result<(), Box<dyn Error + Send + Sync>> {
    let server = Server::http(("127.0.0.1", port))?;
    eprintln!(
        "STANBEYOND local API listening at http://127.0.0.1:{port} (loopback only; no authentication)"
    );
    eprintln!(
        "Endpoints: GET /health, GET /v1/models, GET /v1/mounted-models, GET /v1/profiles, GET /v1/capabilities, GET /v1/cluster, GET /v1/sd-devices, POST /v1/inspect, POST /v1/completions, POST /v1/chat/completions, POST /v1/sd-format"
    );

    let active_requests = Arc::new(AtomicUsize::new(0));
    let generation_busy = Arc::new(AtomicBool::new(false));
    for request in server.incoming_requests() {
        let active_count = Arc::clone(&active_requests);
        let reserved = active_count.fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
            (count < MAX_ACTIVE_HTTP_REQUESTS).then_some(count + 1)
        });
        if reserved.is_err() {
            let _ = request.respond(json_response(
                503,
                json!({"error": {"message": "API request capacity is full."}}),
            ));
            continue;
        }

        let busy = Arc::clone(&generation_busy);
        let worker_count = Arc::clone(&active_count);
        let spawn = thread::Builder::new()
            .name("appliance-api-request".to_string())
            .spawn(move || {
                let _active = ActiveRequest(worker_count);
                handle_request(request, busy);
            });
        if let Err(error) = spawn {
            active_count.fetch_sub(1, Ordering::AcqRel);
            eprintln!("Could not start API request worker: {error}");
        }
    }
    Ok(())
}

fn handle_request(request: Request, generation_busy: Arc<AtomicBool>) {
    if !request
        .remote_addr()
        .map(|address: &SocketAddr| address.ip().is_loopback())
        .unwrap_or(false)
    {
        let _ = request.respond(json_response(
            403,
            json!({"error": {"message": "Only loopback clients are accepted."}}),
        ));
        return;
    }

    let method = request.method().clone();
    let path = request.url().to_string();
    match (method, path.as_str()) {
        (Method::Get, "/health") => {
            let busy = generation_busy.load(Ordering::Acquire);
            let _ = request.respond(json_response(
                200,
                json!({
                    "status": "ok",
                    "service": "stanbeyond-ai-appliance",
                    "generation_busy": busy,
                    "binding": "127.0.0.1"
                }),
            ));
        }
        (Method::Get, "/v1/models") => match list_models_response() {
            Ok(response) => {
                let _ = request.respond(json_response(200, response));
            }
            Err(error) => {
                let _ = request.respond(json_response(500, json!({"error": {"message": error}})));
            }
        },
        (Method::Get, "/v1/mounted-models") => {
            let _ = request.respond(json_response(200, mounted_model_discovery_response()));
        }
        (Method::Get, "/v1/profiles") => {
            let _ = request.respond(json_response(200, target_model_profiles_response()));
        }
        (Method::Get, "/v1/capabilities") => {
            let response = host_capabilities_response(&hardware::detect());
            let _ = request.respond(json_response(200, response));
        }
        (Method::Get, "/v1/cluster") => {
            let response = crate::cluster::observe().to_json();
            let _ = request.respond(json_response(200, response));
        }
        (Method::Get, "/v1/sd-devices") => {
            let _ = request.respond(json_response(200, sd_devices_response()));
        }
        (Method::Post, "/v1/sd-format") => {
            handle_sd_format_request(request);
        }
        (Method::Post, "/v1/inspect") => {
            handle_inspection_request(request);
        }
        (Method::Post, "/v1/completions") => {
            handle_completion_request(request, generation_busy, parse_completion_input);
        }
        (Method::Post, "/v1/chat/completions") => {
            handle_completion_request(request, generation_busy, parse_chat_completion_input);
        }
        (_, "/v1/capabilities")
        | (_, "/v1/cluster")
        | (_, "/v1/mounted-models")
        | (_, "/v1/profiles")
        | (_, "/v1/sd-devices")
        | (_, "/v1/inspect")
        | (_, "/v1/completions")
        | (_, "/v1/chat/completions")
        | (_, "/v1/sd-format") => {
            let endpoint = path.as_str();
            let required_method = if endpoint == "/v1/capabilities"
                || endpoint == "/v1/cluster"
                || endpoint == "/v1/mounted-models"
                || endpoint == "/v1/profiles"
                || endpoint == "/v1/sd-devices"
            {
                "GET"
            } else {
                "POST"
            };
            let _ = request.respond(json_response(
                405,
                json!({"error": {"message": format!("Use {required_method} for {endpoint}.")}}),
            ));
        }
        _ => {
            let _ = request.respond(json_response(
                404,
                json!({"error": {"message": "Unknown API endpoint."}}),
            ));
        }
    }
}

fn handle_completion_request(
    mut request: Request,
    generation_busy: Arc<AtomicBool>,
    parser: fn(&Value) -> Result<CompletionInput, ApiError>,
) {
    let input = match read_json_body(&mut request, parser) {
        Ok(input) => input,
        Err(error) => {
            let _ = request.respond(json_response(
                error.status,
                json!({"error": {"message": error.message}}),
            ));
            return;
        }
    };
    if generation_busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        let _ = request.respond(json_response(
            409,
            json!({"error": {"message": "A local generation is already running."}}),
        ));
        return;
    }
    let busy_guard = GenerationLease(Arc::clone(&generation_busy));
    if input.stream {
        match start_completion(input) {
            Ok(started) => {
                let _ = request.respond(streaming_response(started, busy_guard));
            }
            Err((status, response)) => {
                let _ = request.respond(json_response(status, response));
            }
        }
    } else {
        let (status, response) = run_completion(input);
        let _ = request.respond(json_response(status, response));
        drop(busy_guard);
    }
}

struct GenerationLease(Arc<AtomicBool>);

impl Drop for GenerationLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn read_json_body(
    request: &mut Request,
    parser: fn(&Value) -> Result<CompletionInput, ApiError>,
) -> Result<CompletionInput, ApiError> {
    let value = read_json_value(request)?;
    parser(&value)
}

fn read_json_value(request: &mut Request) -> Result<Value, ApiError> {
    if request
        .body_length()
        .is_some_and(|length| length > MAX_API_BODY_BYTES)
    {
        return Err(ApiError::new(
            413,
            format!("JSON request body exceeds the {MAX_API_BODY_BYTES}-byte limit."),
        ));
    }

    let mut body = Vec::new();
    request
        .as_reader()
        .take((MAX_API_BODY_BYTES + 1) as u64)
        .read_to_end(&mut body)
        .map_err(|error| ApiError::new(400, format!("Could not read request body: {error}")))?;
    if body.len() > MAX_API_BODY_BYTES {
        return Err(ApiError::new(
            413,
            format!("JSON request body exceeds the {MAX_API_BODY_BYTES}-byte limit."),
        ));
    }
    let value: Value = serde_json::from_slice(&body)
        .map_err(|error| ApiError::new(400, format!("Request body must be valid JSON: {error}")))?;
    Ok(value)
}

fn handle_inspection_request(mut request: Request) {
    let result = read_json_value(&mut request)
        .and_then(|value| parse_inspection_input(&value))
        .and_then(|model| inspect_model_path(&model).map_err(|error| ApiError::new(400, error)));
    match result {
        Ok(inspection) => {
            let _ = request.respond(json_response(200, inspection));
        }
        Err(error) => {
            let _ = request.respond(json_response(
                error.status,
                json!({"error": {"message": error.message}}),
            ));
        }
    }
}

fn parse_inspection_input(value: &Value) -> Result<String, ApiError> {
    let object = value
        .as_object()
        .ok_or_else(|| ApiError::new(400, "Request JSON must be an object."))?;
    if let Some(unknown) = object.keys().find(|key| key.as_str() != "model") {
        return Err(ApiError::new(
            400,
            format!("Unsupported inspection argument `{unknown}`."),
        ));
    }
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApiError::new(400, "Provide a local GGUF file path in `model`."))?;
    if model.len() > 4096 {
        return Err(ApiError::new(400, "The model path is too long."));
    }
    Ok(model.to_string())
}

fn inspection_memory_estimate(metadata: &gguf::GgufMetadata) -> Value {
    let estimate = metadata
        .context_length
        .and_then(|context_tokens| memory_estimate::estimate_kv_cache(metadata, context_tokens));
    let status = if estimate.is_some() {
        "estimated"
    } else {
        "unknown"
    };

    json!({
        "kv_cache_payload": {
            "status": status,
            "context_tokens": metadata.context_length,
            "q4_payload_bytes": estimate.map(|value| value.q4_payload_bytes),
            "fp16_payload_bytes": estimate.map(|value| value.fp16_payload_bytes),
            "reason": if estimate.is_some() {
                Value::Null
            } else {
                json!("Declared context or consistent shape metadata is unavailable or unsafe to estimate.")
            }
        },
        "resident_memory": {
            "status": "unknown",
            "bytes": Value::Null,
            "reason": "Model weight residency and backend/runtime allocations are not measured."
        }
    })
}

/// Render the import-time topology report (P07) as JSON. The MoE
/// expert count is an estimate from tensor names/dimensions, not a
/// runtime guarantee; the Direct I/O probe reports only whether one
/// aligned read succeeded for this file.
fn topology_response(topology: &gguf::ModelTopology) -> Value {
    json!({
        "block_count": topology.metadata.block_count,
        "embedding_length": topology.metadata.embedding_length,
        "attention_head_count": topology.metadata.attention_head_count,
        "attention_head_count_kv": topology.metadata.attention_head_count_kv,
        "context_length": topology.metadata.context_length,
        "tensor_count": topology.header.tensor_count,
        "tensor_type_counts": topology.tensor_type_counts.iter().map(|(type_id, count)| json!({
            "type_id": type_id,
            "tensor_count": count
        })).collect::<Vec<_>>(),
        "data_start_offset": topology.data_start_offset,
        "data_start_aligned_4096": topology.data_start_aligned_4096,
        "direct_io_probe": {
            "available": topology.direct_io_probe.available,
            "detail": topology.direct_io_probe.detail
        },
        "is_moe": topology.is_moe,
        "expert_count_estimate": topology.expert_count,
        "expert_tensor_count": topology.expert_tensor_count,
        "scope": "Bounded GGUF header, selected metadata, and tensor descriptors only; tensor weights were not read. The expert count is estimated from *_exps* tensor names and their third dimension. The Direct I/O probe is one 4 KiB aligned read at offset zero; it does not establish load behaviour."
    })
}

/// Return bounded GGUF inspection data without returning the supplied filesystem path.
pub(crate) fn inspect_model_path(model: &str) -> Result<Value, String> {
    let path = Path::new(model);
    if !path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("gguf"))
    {
        return Err("Model path must name a .gguf file.".to_string());
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| format!("Could not open local GGUF file: {error}"))?;
    if !file
        .metadata()
        .map_err(|error| format!("Could not inspect local file metadata: {error}"))?
        .is_file()
    {
        return Err("Model path must refer to a regular local GGUF file.".to_string());
    }
    let (file_size_bytes, header, metadata, tensor_type_counts) =
        gguf::inspect_open_file_with_tensor_type_counts(file).map_err(|error| error.to_string())?;
    let tensor_type_counts: Vec<Value> = tensor_type_counts
        .into_iter()
        .map(|(type_id, tensor_count)| json!({"type_id": type_id, "tensor_count": tensor_count}))
        .collect();
    // Best-effort topology report: if the descriptor scan fails, the
    // inspection still returns the header/metadata above.
    let topology = gguf::profile_topology(path)
        .ok()
        .map(|topology| topology_response(&topology))
        .unwrap_or(Value::Null);
    Ok(json!({
        "file_size_bytes": file_size_bytes,
        "header": {
            "version": header.version,
            "tensor_count": header.tensor_count,
            "metadata_count": header.metadata_count
        },
        "metadata": {
            "name": metadata.name,
            "architecture": metadata.architecture,
            "context_length": metadata.context_length,
            "embedding_length": metadata.embedding_length,
            "block_count": metadata.block_count,
            "attention_head_count": metadata.attention_head_count,
            "attention_head_count_kv": metadata.attention_head_count_kv,
            "declared_file_type": metadata.declared_file_type,
            "quantization_version": metadata.quantization_version
        },
        "memory_estimate": inspection_memory_estimate(&metadata),
        "tensor_type_counts": tensor_type_counts,
        "topology": topology,
        "scope": "Bounded GGUF header, selected metadata, and tensor descriptors only; tensor weights were not read. File size is an on-disk observation, separate from nominal K/V payload estimates. K/V estimates use file-declared context and shape, exclude scales, padding/alignment, runtime/workspace, and model weights, and do not measure resident memory. Resident memory is unknown and no fit verdict is computed. File-declared metadata does not prove runtime compatibility, output quality, or speed."
    }))
}

fn parse_completion_input(value: &Value) -> Result<CompletionInput, ApiError> {
    parse_text_completion_input(value, false)
}

fn parse_mcp_completion_input(value: &Value) -> Result<CompletionInput, ApiError> {
    parse_text_completion_input(value, true)
}

fn parse_text_completion_input(
    value: &Value,
    allow_response_format: bool,
) -> Result<CompletionInput, ApiError> {
    let object = value
        .as_object()
        .ok_or_else(|| ApiError::new(400, "Request JSON must be an object."))?;
    let response_format = if allow_response_format {
        parse_response_format(object)?
    } else {
        if object
            .get("response_format")
            .is_some_and(|response_format| !response_format.is_null())
        {
            return Err(ApiError::new(
                400,
                "`response_format` is supported on `/v1/chat/completions`, not `/v1/completions`.",
            ));
        }
        None
    };
    let stream = match object.get("stream") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| ApiError::new(400, "`stream` must be a boolean."))?,
    };
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApiError::new(400, "Provide a local GGUF file path in `model`."))?;
    if model.len() > 4096 {
        return Err(ApiError::new(400, "The model path is too long."));
    }
    let prompt = object
        .get("prompt")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(400, "Provide a string in `prompt`."))?;
    if prompt.len() > inference::MAX_PROMPT_BYTES {
        return Err(ApiError::new(
            413,
            format!(
                "Prompt exceeds the {}-byte limit.",
                inference::MAX_PROMPT_BYTES
            ),
        ));
    }

    Ok(CompletionInput {
        model: PathBuf::from(model),
        prompt: prompt.to_string(),
        format: CompletionFormat::Text,
        response_format,
        stream,
        max_tokens: optional_u32(object, "max_tokens")?,
        threads: optional_u32(object, "threads")?,
        context_size: optional_u32(object, "context_size")?,
        temperature: optional_f32(object, "temperature")?,
        top_p: optional_f32(object, "top_p")?,
        top_k: optional_u32(object, "top_k")?,
        gpu_layers: optional_u32(object, "gpu_layers")?,
        micro_batch: optional_u32(object, "micro_batch")?,
        flash_attention: optional_bool(object, "flash_attention")?,
        cache_type_k: optional_string(object, "cache_type_k")?,
        cache_type_v: optional_string(object, "cache_type_v")?,
        safe_cache_types: optional_bool(object, "safe_cache_types")?,
        cache_reuse: optional_u32(object, "cache_reuse")?,
        slot_save_path: optional_path(object, "slot_save_path")?,
        speculative: parse_speculative_mode(object)?,
        draft_model: optional_path(object, "draft_model")?,
        draft_n_max: optional_u32(object, "draft_n_max")?,
        grammar_file: optional_path(object, "grammar_file")?,
        direct_io: optional_bool(object, "direct_io")?,
        control_vector: optional_path(object, "control_vector")?,
        control_vector_scale: optional_f32(object, "control_vector_scale")?,
        override_tensor: optional_string(object, "override_tensor")?,
        cpu_moe: optional_bool(object, "cpu_moe")?,
        n_cpu_moe: optional_u32(object, "n_cpu_moe")?,
        moe_cache_mib: optional_u32(object, "moe_cache_mib")?,
        moe_cache_cpu_share: optional_f32(object, "moe_cache_cpu_share")?,
        lora: optional_path(object, "lora")?,
        lora_scale: optional_f32(object, "lora_scale")?,
        rpc_servers: optional_string(object, "rpc_servers")?,
    })
}

fn parse_chat_completion_input(value: &Value) -> Result<CompletionInput, ApiError> {
    let object = value
        .as_object()
        .ok_or_else(|| ApiError::new(400, "Request JSON must be an object."))?;
    let response_format = parse_response_format(object)?;
    let stream = match object.get("stream") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| ApiError::new(400, "`stream` must be a boolean."))?,
    };
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApiError::new(400, "Provide a local GGUF file path in `model`."))?;
    if model.len() > 4096 {
        return Err(ApiError::new(400, "The model path is too long."));
    }
    if optional_u32(object, "n")?.is_some_and(|choices| choices != 1) {
        return Err(ApiError::new(
            400,
            "Only one chat completion choice (`n: 1`) is supported.",
        ));
    }
    let has_tool_definitions = ["tools", "functions"].iter().any(|key| {
        object.get(*key).is_some_and(|value| match value {
            Value::Null => false,
            Value::Array(entries) => !entries.is_empty(),
            _ => true,
        })
    });
    let has_tool_choice = object
        .get("tool_choice")
        .is_some_and(|value| !value.is_null() && value.as_str() != Some("none"))
        || object
            .get("function_call")
            .is_some_and(|value| !value.is_null() && value.as_str() != Some("none"));
    if has_tool_definitions || has_tool_choice {
        return Err(ApiError::new(
            400,
            "Tool/function calling is not supported; send text messages only.",
        ));
    }

    let messages = object
        .get("messages")
        .and_then(Value::as_array)
        .filter(|messages| !messages.is_empty())
        .ok_or_else(|| ApiError::new(400, "Provide a non-empty `messages` array."))?;
    let mut prompt = String::new();
    for (index, message) in messages.iter().enumerate() {
        let message = message
            .as_object()
            .ok_or_else(|| ApiError::new(400, format!("`messages[{index}]` must be an object.")))?;
        let has_message_tool_call = ["tool_calls", "function_call"].iter().any(|key| {
            message.get(*key).is_some_and(|value| match value {
                Value::Null => false,
                Value::Array(entries) => !entries.is_empty(),
                _ => true,
            })
        });
        if has_message_tool_call {
            return Err(ApiError::new(
                400,
                "Tool/function calling is not supported; send text messages only.",
            ));
        }
        let role = message.get("role").and_then(Value::as_str).ok_or_else(|| {
            ApiError::new(400, format!("`messages[{index}].role` must be a string."))
        })?;
        let label = match role {
            "system" => "System",
            "developer" => "Developer",
            "user" => "User",
            "assistant" => "Assistant",
            "tool" => "Tool",
            "function" => "Function",
            _ => {
                return Err(ApiError::new(
                    400,
                    format!("Unsupported chat message role `{role}` at `messages[{index}]`."),
                ));
            }
        };
        let content = message
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ApiError::new(
                    400,
                    format!("`messages[{index}].content` must be a text string."),
                )
            })?;
        let addition_bytes = label.len() + 2 + content.len() + 2;
        if prompt.len().saturating_add(addition_bytes) > inference::MAX_PROMPT_BYTES {
            return Err(ApiError::new(
                413,
                format!(
                    "Formatted chat prompt exceeds the {}-byte limit.",
                    inference::MAX_PROMPT_BYTES
                ),
            ));
        }
        prompt.push_str(label);
        prompt.push_str(":\n");
        prompt.push_str(content);
        prompt.push_str("\n\n");
    }
    let assistant_prefix = "Assistant:\n";
    if prompt.len().saturating_add(assistant_prefix.len()) > inference::MAX_PROMPT_BYTES {
        return Err(ApiError::new(
            413,
            format!(
                "Formatted chat prompt exceeds the {}-byte limit.",
                inference::MAX_PROMPT_BYTES
            ),
        ));
    }
    prompt.push_str(assistant_prefix);

    let max_tokens = if object.contains_key("max_completion_tokens") {
        optional_u32(object, "max_completion_tokens")?
    } else {
        optional_u32(object, "max_tokens")?
    };
    Ok(CompletionInput {
        model: PathBuf::from(model),
        prompt,
        format: CompletionFormat::Chat,
        response_format,
        stream,
        max_tokens,
        threads: optional_u32(object, "threads")?,
        context_size: optional_u32(object, "context_size")?,
        temperature: optional_f32(object, "temperature")?,
        top_p: optional_f32(object, "top_p")?,
        top_k: optional_u32(object, "top_k")?,
        gpu_layers: optional_u32(object, "gpu_layers")?,
        micro_batch: optional_u32(object, "micro_batch")?,
        flash_attention: optional_bool(object, "flash_attention")?,
        cache_type_k: optional_string(object, "cache_type_k")?,
        cache_type_v: optional_string(object, "cache_type_v")?,
        safe_cache_types: optional_bool(object, "safe_cache_types")?,
        cache_reuse: optional_u32(object, "cache_reuse")?,
        slot_save_path: optional_path(object, "slot_save_path")?,
        speculative: parse_speculative_mode(object)?,
        draft_model: optional_path(object, "draft_model")?,
        draft_n_max: optional_u32(object, "draft_n_max")?,
        grammar_file: optional_path(object, "grammar_file")?,
        direct_io: optional_bool(object, "direct_io")?,
        control_vector: optional_path(object, "control_vector")?,
        control_vector_scale: optional_f32(object, "control_vector_scale")?,
        override_tensor: optional_string(object, "override_tensor")?,
        cpu_moe: optional_bool(object, "cpu_moe")?,
        n_cpu_moe: optional_u32(object, "n_cpu_moe")?,
        moe_cache_mib: optional_u32(object, "moe_cache_mib")?,
        moe_cache_cpu_share: optional_f32(object, "moe_cache_cpu_share")?,
        lora: optional_path(object, "lora")?,
        lora_scale: optional_f32(object, "lora_scale")?,
        rpc_servers: optional_string(object, "rpc_servers")?,
    })
}

fn parse_response_format(
    object: &serde_json::Map<String, Value>,
) -> Result<Option<ResponseFormat>, ApiError> {
    let Some(value) = object.get("response_format") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let response_format = value
        .as_object()
        .ok_or_else(|| ApiError::new(400, "`response_format` must be an object."))?;
    let kind = response_format
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(400, "`response_format.type` must be a string."))?;
    match kind {
        "text" => Ok(None),
        "json_object" => Ok(Some(ResponseFormat::JsonObject)),
        "json_schema" => {
            let schema_format = response_format
                .get("json_schema")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    ApiError::new(
                        400,
                        "`response_format.json_schema` must be an object with `name` and `schema`.",
                    )
                })?;
            if !schema_format
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| !name.trim().is_empty())
            {
                return Err(ApiError::new(
                    400,
                    "`response_format.json_schema.name` must be a non-empty string.",
                ));
            }
            if let Some(strict) = schema_format.get("strict") {
                if strict.as_bool() != Some(true) {
                    return Err(ApiError::new(
                        400,
                        "Only strict JSON Schema output is supported; omit `strict` or set it to true.",
                    ));
                }
            }
            let schema = schema_format
                .get("schema")
                .filter(|schema| schema.is_object())
                .cloned()
                .ok_or_else(|| {
                    ApiError::new(
                        400,
                        "`response_format.json_schema.schema` must be an object.",
                    )
                })?;
            let schema_bytes = serde_json::to_vec(&schema).map_err(|error| {
                ApiError::new(400, format!("Could not serialize JSON schema: {error}"))
            })?;
            if schema_bytes.len() > inference::MAX_JSON_SCHEMA_BYTES {
                return Err(ApiError::new(
                    413,
                    format!(
                        "JSON schema exceeds the {}-byte limit.",
                        inference::MAX_JSON_SCHEMA_BYTES
                    ),
                ));
            }
            Ok(Some(ResponseFormat::JsonSchema(schema)))
        }
        _ => Err(ApiError::new(
            400,
            "Supported `response_format.type` values are `text`, `json_object`, and `json_schema`.",
        )),
    }
}

fn probe_status_response(status: &hardware::ProbeStatus) -> Value {
    json!({
        "available": status.available,
        "detail": status.detail
    })
}

/// Read-only USB-cluster observations for `GET /v1/capabilities`:
/// USB network interfaces seen in sysfs and whether `adb` is
/// installed. No subprocess is started here (no `adb devices` run),
/// so the capabilities endpoint stays cheap; the live device list
/// and worker state live on `GET /v1/cluster`.
fn cluster_capabilities_block() -> Value {
    let interfaces =
        crate::cluster::scan_usb_net_interfaces(std::path::Path::new("/sys/class/net"));
    json!({
        "scope": "USB clustering observation only. A listed interface or an installed adb does not mean a cluster node is running; live node state is on GET /v1/cluster. Cluster mode means at least one worker node is answering; it does not by itself mean inference is offloaded — offload is opt-in and needs a live RPC peer (see the offload block on GET /v1/cluster).",
        "usb_net_interfaces": interfaces.iter().map(|interface| json!({
            "name": interface.name,
            "operstate": interface.operstate,
            "carrier": interface.carrier,
            "up": interface.is_up()
        })).collect::<Vec<_>>(),
        "adb_installed": crate::cluster::is_adb_installed(),
        "worker_binary_installed": crate::cluster::find_worker_binary().is_some(),
        "worker_device_path": crate::cluster::WORKER_DEVICE_PATH,
        "worker_port": crate::cluster::WORKER_PORT,
        "worker_protocol_version": crate::cluster::WORKER_PROTOCOL_VERSION,
        "live_endpoint": "GET /v1/cluster"
    })
}

/// Serialize the GUI's existing host snapshot without turning observations into a verdict.
pub(crate) fn host_capabilities_response(snapshot: &HardwareSnapshot) -> Value {
    json!({
        "object": "host_capabilities",
        "scope": "Read-only observations of the host running this application. Vulkan is enumerated without submitting compute work; io_uring is created and closed without submitting I/O. No model weights are read or loaded. This is not a performance benchmark or a model/runtime compatibility result for this host, the N4000, or any other target device, and it does not establish memory fit, output quality, or speed.",
        "host": {
            "os": snapshot.os,
            "architecture": snapshot.architecture,
            "kernel_release": snapshot.kernel_release,
            "cpu": {
                "model": snapshot.cpu_model,
                "logical_cores": snapshot.logical_cores,
                "features": {
                    "sse4_2": snapshot.sse42,
                    "avx": snapshot.avx,
                    "avx2": snapshot.avx2,
                    "fma": snapshot.fma
                },
                "caches": snapshot.cpu_caches
            },
            "memory": {
                "total_bytes": snapshot.total_memory_bytes,
                "available_bytes": snapshot.available_memory_bytes
            },
            "graphics": {
                "drm_nodes": snapshot.drm_nodes,
                "vulkan_probe": probe_status_response(&snapshot.vulkan_probe),
                "vulkan_devices": snapshot.vulkan_devices.iter().map(|device| json!({
                    "name": device.name,
                    "device_type": device.device_type,
                    "api_version": device.api_version,
                    "driver_version": device.driver_version,
                    "compute_queue": device.compute_queue,
                    "external_memory_host_extension": device.external_memory_host_extension,
                    "timeline_semaphore_extension": device.timeline_semaphore_extension
                })).collect::<Vec<_>>()
            },
            "storage": {
                "block_devices": snapshot.block_devices.iter().map(|device| json!({
                    "name": device.name,
                    "model": device.model,
                    "size_bytes": device.size_bytes,
                    "removable": device.removable,
                    "rotational": device.rotational
                })).collect::<Vec<_>>()
            },
            "thermal_zones": snapshot.thermal_zones.iter().map(|zone| json!({
                "name": zone.name,
                "sensor_type": zone.sensor_type,
                "current_millidegrees_c": zone.current_millidegrees_c,
                "critical_millidegrees_c": zone.critical_millidegrees_c
            })).collect::<Vec<_>>(),
            "power_supplies": snapshot.power_supplies.iter().map(|supply| json!({
                "name": supply.name,
                "supply_type": supply.supply_type,
                "status": supply.status,
                "online": supply.online,
                "capacity_percent": supply.capacity_percent
            })).collect::<Vec<_>>(),
            "io_uring_probe": probe_status_response(&snapshot.io_uring_probe)
        },
        "probe_notes": snapshot.probe_notes,
        "cluster": cluster_capabilities_block(),
        "context_backends": {
            "scope": "How the app chooses the unified context backend for a generation run, from the model architecture. This is config and file-path plumbing only, not a performance or compatibility result, and the runtime may ignore the requests.",
            "kv4": {
                "kind": "kv4",
                "label": "Context: Q4 KV cache (streamed to disk file)",
                "for_architectures": "Transformers, and any architecture not recognised as recurrent.",
                "description": "Q4 KV cache streamed to a pre-allocated, 4 KiB-aligned disk file under the slot-save directory (default: the app data directory's context-state folder). Default cache types are K=iq4_nl, V=q4_0; the safe fallback is q4_0/q4_0. The actual KV streaming is done by llama.cpp; cache_reuse and slot_save_path are llama-server-only flags and are never passed to the llama-cli subprocess."
            },
            "clm": {
                "kind": "clm",
                "label": "Context: fixed-size recurrent state (.clm)",
                "for_architectures": "RWKV, Mamba, Chimera-type and LFM2 (hybrid-recurrent) models.",
                "description": "Fixed-size recurrent state file (recurrent-state.clm) under the slot-save directory. No KV cache is used. The state file is config/plumbing only; the recurrent runtime owns the state format."
            },
            "defaults": {
                "gpu_layers": 0,
                "micro_batch": 64,
                "flash_attention": true,
                "cache_type_k": "iq4_nl",
                "cache_type_v": "q4_0",
                "cache_reuse": 256
            }
        },
        "experimental_pillars": {
            "scope": "Opt-in experimental generation options from the Chat-2 pillars audit (docs/EXPERIMENTAL_PILLARS.md). Every option is off by default, individually toggleable, and a request to the pinned llama.cpp v1.1.0 CLI, not a guarantee; if the backend rejects a pillar flag outright, the run is retried once without any pillar option. Nothing here is a measured speed, memory, or quality result.",
            "speculative": {
                "field": "speculative",
                "values": ["none", "ngram-simple", "draft-simple", "draft-mtp", "draft-eagle3"],
                "default": "none",
                "draft_model_field": "draft_model",
                "draft_n_max_field": "draft_n_max",
                "draft_n_max_default": 3,
                "note": "Draft modes need a smaller same-vocabulary GGUF as the draft model; draft-mtp and draft-eagle3 need a matching MTP/EAGLE3 draft-head file."
            },
            "grammar_file": {
                "field": "grammar_file",
                "default": null,
                "note": "BNF grammar file for constrained decoding (--grammar-file); at most 64 KiB."
            },
            "direct_io": {
                "field": "direct_io",
                "default": false,
                "note": "Requests --load-mode dio; only sent when the read-only O_DIRECT probe succeeds for the model file, otherwise skipped with a log line."
            },
            "control_vector": {
                "fields": ["control_vector", "control_vector_scale"],
                "default": null,
                "note": "Activation-steering vector file (GGUF); a scale sends --control-vector-scaled FILE:SCALE."
            },
            "override_tensor": {
                "field": "override_tensor",
                "default": null,
                "note": "Static tensor placement (--override-tensor <pattern>=<buffer type>,...); the buffer type must be a name the backend enumerates, for example CPU."
            },
            "moe_placement": {
                "fields": ["cpu_moe", "n_cpu_moe", "moe_cache_mib", "moe_cache_cpu_share"],
                "default": "all off",
                "note": "MoE expert placement flags (--cpu-moe, --n-cpu-moe, --moe-cache-mib, --moe-cache-cpu-share). Adaptive top-k throttling has no sampler flag and is not implemented."
            },
            "lora": {
                "fields": ["lora", "lora_scale"],
                "default": null,
                "note": "LoRA adapter file (GGUF, same-base only); a scale sends --lora-scaled FILE:SCALE. A full weight merge is offline tooling, not a runtime flag."
            },
            "rpc_servers": {
                "field": "rpc_servers",
                "default": null,
                "note": "Explicitly paired wired RPC workers only (--rpc host:port,...; at most 8). Generic Wi-Fi/RPC clustering is overruled."
            },
            "flash_attention": {
                "note": "Flash-Decoding's exposed control (-fa on/off) was already present as the flash_attention generation control; no new flag was added for it."
            }
        }
    })
}

/// Lists the same app-managed library entries exposed through the local HTTP API.
pub(crate) fn list_models_response() -> Result<Value, String> {
    let models = model_library::scan_library(&model_library::default_library_dir())?;
    Ok(json!({
        "object": "list",
        "data": models.into_iter().map(|model| json!({
            "id": model.path.display().to_string(),
            "object": "model",
            "filename": model.file_name,
            "size_bytes": model.size_bytes,
            "storage_tier": model.storage_tier.as_str()
        })).collect::<Vec<_>>()
    }))
}

/// Return bounded discovery results for mounted user-media GGUFs. Each `id` is the existing
/// path to use directly; no model contents are opened or copied by discovery.
pub(crate) fn mounted_model_discovery_response() -> Value {
    let discovery = mounted_models::discover_mounted_models();
    json!({
        "object": "mounted_model_discovery",
        "scope": "Read-only discovery of regular .gguf files on already-mounted /dev block-device filesystems beneath /media, /mnt, or /run/media. Symlinks and nested filesystems with a different device ID are not traversed. No model weights are opened, loaded, copied, or downloaded. Returned model ids are existing local paths so clients can select files in place; paths and filenames are therefore disclosed for listed entries only.",
        "limits": {
            "max_volumes": model_library::MOUNTED_MODEL_MAX_VOLUMES,
            "max_depth_below_mount_root": model_library::MOUNTED_MODEL_MAX_DEPTH,
            "max_directories": model_library::MOUNTED_MODEL_MAX_DIRECTORIES,
            "max_entries_examined": model_library::MOUNTED_MODEL_MAX_ENTRIES,
            "max_results": model_library::MOUNTED_MODEL_MAX_RESULTS,
            "max_path_bytes": model_library::MOUNTED_MODEL_MAX_PATH_BYTES
        },
        "scan": {
            "mount_table_available": discovery.mount_table_available,
            "volumes_scanned": discovery.volumes_scanned,
            "directories_scanned": discovery.directories_scanned,
            "entries_examined": discovery.entries_examined,
            "scan_errors": discovery.scan_errors,
            "incomplete": discovery.incomplete
        },
        "data": discovery.models.into_iter().map(|model| json!({
            "id": model.path.to_string_lossy().to_string(),
            "filename": model.file_name,
            "size_bytes": model.size_bytes,
            "storage_tier": model.storage_tier.as_str()
        })).collect::<Vec<_>>()
    })
}

/// List enumerated whole-disk block devices with their SD-format
/// eligibility verdicts. Read-only: this endpoint never formats anything.
/// A device is listed as eligible only when the full gate in
/// `crate::sd_format` passes; every other device is listed with the
/// reasons it was rejected, so a caller can tell an absent card from a
/// rejected eMMC/USB/NVMe disk.
pub(crate) fn sd_devices_response() -> Value {
    let devices = sd_format::enumerate_sd_candidates();
    json!({
        "object": "sd_devices",
        "scope": "Read-only enumeration of whole-disk block devices for the one-click SD-format feature. Only a device the eligibility gate passes may be formatted, and only via POST /v1/sd-format with the exact device path and the confirm token. The internal eMMC (/dev/mmcblk0), USB disks, NVMe drives, partitions, mounted devices, and partitioned cards are never eligible.",
        "data": devices.iter().map(sd_format::device_json).collect::<Vec<_>>()
    })
}

/// Handle POST /v1/sd-format. Requires a JSON body with the exact device
/// path and `"confirm": "FORMAT"`. The loopback-only listener is the only
/// network protection this API has; the confirm token plus the
/// eligibility gate (re-checked inside the format action, and again by
/// the privileged helper) are what keep a stray or mistaken call from
/// formatting anything.
fn handle_sd_format_request(mut request: Request) {
    let value = match read_json_value(&mut request) {
        Ok(value) => value,
        Err(error) => {
            let _ = request.respond(json_response(
                error.status,
                json!({"error": {"message": error.message}}),
            ));
            return;
        }
    };
    let device = value
        .get("device")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let confirm = value
        .get("confirm")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if device.is_empty() || confirm.is_empty() {
        let _ = request.respond(json_response(
            400,
            json!({"error": {"message": "POST /v1/sd-format requires string fields `device` (exact path, e.g. \"/dev/mmcblk1\") and `confirm` (exactly \"FORMAT\")."}}),
        ));
        return;
    }
    match sd_format::format_sd_card(device, confirm) {
        Ok(report) => {
            let _ = request.respond(json_response(
                200,
                json!({
                    "device": report.device,
                    "formatted": true,
                    "swap_signature_verified": report.swap_signature_verified,
                    "swap_active_after": report.swap_active_after,
                    "steps": report.steps
                }),
            ));
        }
        Err(error) => {
            let _ = request.respond(json_response(400, json!({"error": {"message": error}})));
        }
    }
}

/// Expose the canonical target catalog without implying that any entry has been run or verified.
pub(crate) fn target_model_profiles_response() -> Value {
    let data = model_profiles::TARGET_MODEL_PROFILES
        .iter()
        .map(|profile| {
            let runtime_gate = match profile.runtime_gate {
                model_profiles::RuntimeGate::RuntimeCodePresentUnverified => {
                    "runtime_code_present_unverified"
                }
                model_profiles::RuntimeGate::MetadataOnly => "metadata_only",
                model_profiles::RuntimeGate::AmbiguousTarget => "ambiguous_target",
                model_profiles::RuntimeGate::RollingDiscovery => "rolling_discovery",
            };
            json!({
                "id": profile.id,
                "display_name": profile.display_name,
                "canonical_checkpoint": profile.canonical_checkpoint,
                "preferred_gguf_repository": profile.preferred_gguf_repository,
                "hub_search_query": profile.hub_search_query,
                "license": profile.license,
                "runtime_gate": runtime_gate,
                "gate_note": profile.gate_note,
                "quantization_preference": profile.quantization_preference
            })
        })
        .collect::<Vec<_>>();
    json!({
        "object": "target_model_profiles",
        "scope": "Static profile metadata only. A catalog entry does not establish checkpoint availability, runtime compatibility, memory or device fit, correctness, or speed. Profile discovery does not load or download model weights.",
        "data": data
    })
}

pub(crate) struct McpCompletionResult {
    pub text: String,
    pub cache_context_policy: Value,
}

pub(crate) enum McpCompletionError {
    Cancelled,
    Failed(String),
}

/// Validates and executes an MCP completion through the shared bounded API/backend path.
pub(crate) fn run_mcp_completion(value: &Value) -> Result<McpCompletionResult, String> {
    let (_cancel_sender, cancel_receiver) = std::sync::mpsc::channel();
    run_mcp_completion_with_control(value, cancel_receiver, |_, _| {}).map_err(
        |error| match error {
            McpCompletionError::Cancelled => "Local generation was cancelled.".to_string(),
            McpCompletionError::Failed(message) => message,
        },
    )
}

/// Runs the existing bounded MCP completion path while polling cancellation and reporting
/// cumulative output bytes. The byte count is intentionally not presented as tokens.
pub(crate) fn run_mcp_completion_with_control(
    value: &Value,
    cancel: Receiver<()>,
    mut on_progress: impl FnMut(u64, &str),
) -> Result<McpCompletionResult, McpCompletionError> {
    if cancel.try_recv().is_ok() {
        return Err(McpCompletionError::Cancelled);
    }
    let input = parse_mcp_completion_input(value)
        .map_err(|error| McpCompletionError::Failed(error.message))?;
    if input.stream {
        return Err(McpCompletionError::Failed(
            "Streaming is available through the HTTP API, not MCP completion.".to_string(),
        ));
    }
    let mut started = start_completion(input).map_err(|(_, response)| {
        McpCompletionError::Failed(
            response
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("Local completion failed.")
                .to_string(),
        )
    })?;
    on_progress(0, "Local generation started.");

    let mut output = Vec::new();
    let mut output_limit_reached = false;
    let mut generated_bytes = 0_u64;
    let mut reported_bytes = 0_u64;
    let mut last_progress_at = Instant::now();
    let mut cancellation_requested = false;
    let result = loop {
        match started.events.recv_timeout(Duration::from_millis(100)) {
            Ok(GenerationEvent::Output(bytes)) => {
                generated_bytes = generated_bytes.saturating_add(bytes.len() as u64);
                output.extend_from_slice(&bytes);
                if generated_bytes.saturating_sub(reported_bytes) >= 4096
                    || last_progress_at.elapsed() >= Duration::from_millis(500)
                {
                    on_progress(generated_bytes, "Generating local completion.");
                    reported_bytes = generated_bytes;
                    last_progress_at = Instant::now();
                }
            }
            Ok(GenerationEvent::OutputLimitReached) => output_limit_reached = true,
            Ok(GenerationEvent::Status(_)) => {}
            Ok(GenerationEvent::BackendChanged { kind, label }) => {
                started.backend_kind = kind;
                started.backend = label;
            }
            Ok(GenerationEvent::Finished(result)) => break result,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                break GenerationResult::Failed(
                    "Generation event stream ended before completion.".to_string(),
                )
            }
        }

        if !cancellation_requested && cancel.try_recv().is_ok() {
            cancellation_requested = true;
            let _ = started.stop.send(());
        }
    };

    if !cancellation_requested && cancel.try_recv().is_ok() {
        cancellation_requested = true;
        let _ = started.stop.send(());
    }
    if cancellation_requested || matches!(result, GenerationResult::Stopped) {
        return Err(McpCompletionError::Cancelled);
    }

    match result {
        GenerationResult::Completed => {
            if let Some(response_format) = &started.response_format {
                validate_structured_output(response_format, &output, output_limit_reached)
                    .map_err(McpCompletionError::Failed)?;
            }
        }
        GenerationResult::Stopped => return Err(McpCompletionError::Cancelled),
        GenerationResult::Failed(error) => return Err(McpCompletionError::Failed(error)),
    }

    if generated_bytes > reported_bytes {
        on_progress(generated_bytes, "Local completion finished.");
    }
    let response = completed_response(&started, &output, output_limit_reached);
    let text = response
        .pointer("/choices/0/text")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            McpCompletionError::Failed("Local completion returned no assistant text.".to_string())
        })?;
    let cache_context_policy = response
        .get("cache_context_policy")
        .cloned()
        .ok_or_else(|| {
            McpCompletionError::Failed(
                "Local completion returned no cache/context policy status.".to_string(),
            )
        })?;
    Ok(McpCompletionResult {
        text,
        cache_context_policy,
    })
}

/// Parse the `speculative` completion field into a speculative mode.
/// Accepts "none" (the default), "ngram-simple", "draft-simple",
/// "draft-mtp", and "draft-eagle3"; anything else is a 400.
fn parse_speculative_mode(
    object: &serde_json::Map<String, Value>,
) -> Result<inference::SpeculativeMode, ApiError> {
    let Some(value) = object.get("speculative") else {
        return Ok(inference::SpeculativeMode::None);
    };
    let mode = value
        .as_str()
        .ok_or_else(|| ApiError::new(400, "`speculative` must be a string.".to_string()))?;
    match mode {
        "none" => Ok(inference::SpeculativeMode::None),
        "ngram-simple" => Ok(inference::SpeculativeMode::NgramSimple),
        "draft-simple" => Ok(inference::SpeculativeMode::DraftSimple),
        "draft-mtp" => Ok(inference::SpeculativeMode::DraftMtp),
        "draft-eagle3" => Ok(inference::SpeculativeMode::DraftEagle3),
        _ => Err(ApiError::new(
            400,
            "`speculative` must be one of \"none\", \"ngram-simple\", \"draft-simple\", \"draft-mtp\", or \"draft-eagle3\".".to_string(),
        )),
    }
}

fn optional_u32(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<u32>, ApiError> {
    object
        .get(key)
        .map(|value| {
            value
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .ok_or_else(|| {
                    ApiError::new(
                        400,
                        format!("`{key}` must be a non-negative 32-bit integer."),
                    )
                })
        })
        .transpose()
}

fn optional_f32(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<f32>, ApiError> {
    object
        .get(key)
        .map(|value| {
            value
                .as_f64()
                .map(|number| number as f32)
                .ok_or_else(|| ApiError::new(400, format!("`{key}` must be a number.")))
        })
        .transpose()
}

fn optional_bool(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<bool>, ApiError> {
    object
        .get(key)
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| ApiError::new(400, format!("`{key}` must be a boolean.")))
        })
        .transpose()
}

fn optional_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ApiError> {
    object
        .get(key)
        .map(|value| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| ApiError::new(400, format!("`{key}` must be a string.")))
        })
        .transpose()
}

/// Optional filesystem path, bounded like the model path. A present but
/// empty string means "no path" rather than an error, matching the GUI's
/// blank-means-default handling.
fn optional_path(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<PathBuf>, ApiError> {
    match optional_string(object, key)? {
        None => Ok(None),
        Some(value) if value.trim().is_empty() => Ok(None),
        Some(value) => {
            if value.len() > 4096 {
                return Err(ApiError::new(400, format!("`{key}` is too long.")));
            }
            Ok(Some(PathBuf::from(value)))
        }
    }
}

struct StartedCompletion {
    model: String,
    backend: String,
    backend_kind: inference::BackendKind,
    requested_context_size: Option<u32>,
    context_backend: ContextBackend,
    safe_cache_types: bool,
    format: CompletionFormat,
    response_format: Option<ResponseFormat>,
    id: String,
    created: u64,
    events: Receiver<GenerationEvent>,
    stop: Sender<()>,
}

fn start_completion(input: CompletionInput) -> Result<StartedCompletion, (u16, Value)> {
    let (architecture, tensor_type_counts, profile) =
        match gguf::inspect_file_with_tensor_type_counts(&input.model) {
            Ok((_, _, metadata, counts)) => {
                let profile = model_profiles::identify(&input.model, &metadata);
                (metadata.architecture, counts, profile)
            }
            Err(tensor_error) => match gguf::inspect_file(&input.model) {
                Ok((_, _, metadata)) => {
                    let profile = model_profiles::identify(&input.model, &metadata);
                    (metadata.architecture, Vec::new(), profile)
                }
                Err(header_error) => {
                    return Err((
                        422,
                        json!({"error": {"message": format!("{header_error}; tensor descriptor scan also failed: {tensor_error}")}}),
                    ));
                }
            },
        };

    let default_threads = thread::available_parallelism()
        .map(|count| count.get().min(inference::MAX_THREADS as usize) as u32)
        .unwrap_or(1);
    let json_schema = input.response_format.as_ref().map(ResponseFormat::schema);
    let request = GenerationRequest {
        model_path: input.model.clone(),
        architecture,
        tensor_type_counts,
        prompt: input.prompt,
        json_schema,
        token_limit: input
            .max_tokens
            .or_else(|| profile.map(|profile| profile.default_output_tokens))
            .unwrap_or(128),
        threads: input
            .threads
            .or_else(|| profile.map(|profile| profile.default_cpu_threads))
            .unwrap_or(default_threads),
        context_size: input
            .context_size
            .or_else(|| profile.map(|profile| profile.default_context_length)),
        temperature: input
            .temperature
            .or_else(|| profile.map(|profile| profile.sampling.temperature))
            .unwrap_or(inference::DEFAULT_TEMPERATURE),
        top_p: input
            .top_p
            .or_else(|| profile.map(|profile| profile.sampling.top_p))
            .unwrap_or(inference::DEFAULT_TOP_P),
        top_k: input
            .top_k
            .or_else(|| profile.map(|profile| profile.sampling.top_k))
            .unwrap_or(inference::DEFAULT_TOP_K),
        profile,
        gpu_layers: input.gpu_layers.unwrap_or(inference::DEFAULT_GPU_LAYERS),
        micro_batch: input.micro_batch.unwrap_or(inference::DEFAULT_MICRO_BATCH),
        flash_attention: input
            .flash_attention
            .unwrap_or(inference::DEFAULT_FLASH_ATTENTION),
        cache_type_k: input
            .cache_type_k
            .unwrap_or_else(|| inference::DEFAULT_CACHE_TYPE_K.to_string()),
        cache_type_v: input
            .cache_type_v
            .unwrap_or_else(|| inference::DEFAULT_CACHE_TYPE_V.to_string()),
        safe_cache_types: input.safe_cache_types.unwrap_or(false),
        cache_reuse: input.cache_reuse.unwrap_or(inference::DEFAULT_CACHE_REUSE),
        slot_save_path: input.slot_save_path.clone(),
        speculative: input.speculative,
        draft_model: input.draft_model.clone(),
        draft_n_max: input.draft_n_max.unwrap_or(inference::DEFAULT_DRAFT_N_MAX),
        grammar_file: input.grammar_file.clone(),
        direct_io: input.direct_io.unwrap_or(false),
        control_vector: input.control_vector.clone(),
        control_vector_scale: input.control_vector_scale,
        override_tensor: input.override_tensor.clone(),
        cpu_moe: input.cpu_moe.unwrap_or(false),
        n_cpu_moe: input.n_cpu_moe,
        moe_cache_mib: input.moe_cache_mib,
        moe_cache_cpu_share: input.moe_cache_cpu_share,
        lora: input.lora.clone(),
        lora_scale: input.lora_scale,
        rpc_servers: input.rpc_servers.clone(),
    };

    let requested_context_size = request.context_size;
    let handle = match inference::start(request) {
        Ok(handle) => handle,
        Err(error) => return Err((422, json!({"error": {"message": error}}))),
    };
    let sequence = COMPLETION_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let id_prefix = match input.format {
        CompletionFormat::Text => "cmpl",
        CompletionFormat::Chat => "chatcmpl",
    };
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    Ok(StartedCompletion {
        model: input.model.display().to_string(),
        backend: handle.backend_label,
        backend_kind: handle.backend_kind,
        requested_context_size,
        context_backend: handle.context_backend,
        safe_cache_types: input.safe_cache_types.unwrap_or(false),
        format: input.format,
        response_format: input.response_format.clone(),
        id: format!("{id_prefix}-{}-{sequence}", std::process::id()),
        created,
        events: handle.events,
        stop: handle.stop,
    })
}

fn run_completion(input: CompletionInput) -> (u16, Value) {
    let mut started = match start_completion(input) {
        Ok(started) => started,
        Err(error) => return error,
    };
    let mut output = Vec::new();
    let mut output_limit_reached = false;
    let result = loop {
        match started.events.recv() {
            Ok(GenerationEvent::Output(bytes)) => output.extend_from_slice(&bytes),
            Ok(GenerationEvent::OutputLimitReached) => output_limit_reached = true,
            Ok(GenerationEvent::Status(_)) => {}
            Ok(GenerationEvent::BackendChanged { kind, label }) => {
                started.backend_kind = kind;
                started.backend = label;
            }
            Ok(GenerationEvent::Finished(result)) => break result,
            Err(error) => {
                break GenerationResult::Failed(format!("Generation event stream ended: {error}"))
            }
        }
    };

    match result {
        GenerationResult::Completed => {
            if let Some(response_format) = &started.response_format {
                if let Err(error) =
                    validate_structured_output(response_format, &output, output_limit_reached)
                {
                    return (
                        502,
                        json!({
                            "error": {"message": error},
                            "cache_context_policy": cache_context_policy(
                                started.backend_kind,
                                started.requested_context_size,
                                &started.context_backend,
                                started.safe_cache_types
                            )
                        }),
                    );
                }
            }
            (
                200,
                completed_response(&started, &output, output_limit_reached),
            )
        }
        GenerationResult::Stopped => (
            500,
            json!({
                "error": {"message": "Local generation was stopped before completion."},
                "cache_context_policy": cache_context_policy(
                                started.backend_kind,
                                started.requested_context_size,
                                &started.context_backend,
                                started.safe_cache_types
                            )
            }),
        ),
        GenerationResult::Failed(error) => (
            502,
            json!({
                "error": {"message": error},
                "cache_context_policy": cache_context_policy(
                                started.backend_kind,
                                started.requested_context_size,
                                &started.context_backend,
                                started.safe_cache_types
                            )
            }),
        ),
    }
}

fn validate_structured_output(
    response_format: &ResponseFormat,
    output: &[u8],
    output_limit_reached: bool,
) -> Result<(), String> {
    if output_limit_reached {
        return Err(format!(
            "Structured JSON output reached the {}-byte generation output limit before completion.",
            inference::MAX_GENERATION_OUTPUT_BYTES
        ));
    }
    let parsed: Value = serde_json::from_slice(output).map_err(|_| {
        "The backend completed, but its response was not valid JSON; structured output could not be verified.".to_string()
    })?;
    if matches!(response_format, ResponseFormat::JsonObject) && !parsed.is_object() {
        return Err(
            "The backend returned valid JSON, but `json_object` mode requires a JSON object."
                .to_string(),
        );
    }
    Ok(())
}

fn cache_context_policy(
    backend_kind: inference::BackendKind,
    context_size: Option<u32>,
    context_backend: &ContextBackend,
    safe_cache_types: bool,
) -> Value {
    let (requested_k, requested_v) = match context_backend {
        ContextBackend::Kv4 {
            cache_type_k,
            cache_type_v,
            ..
        } => (json!(cache_type_k), json!(cache_type_v)),
        ContextBackend::Clm { .. } => (Value::Null, Value::Null),
    };
    let (effective_k, effective_v) = if safe_cache_types {
        (inference::SAFE_CACHE_TYPE, inference::SAFE_CACHE_TYPE)
    } else {
        match context_backend {
            ContextBackend::Kv4 {
                cache_type_k,
                cache_type_v,
                ..
            } => (cache_type_k.as_str(), cache_type_v.as_str()),
            ContextBackend::Clm { .. } => ("q4_0", "q4_0"),
        }
    };
    let requested = json!({
        "kv_cache": {"k": requested_k, "v": requested_v},
        "rolling_context": {"enabled": true, "keep_prefix_tokens": 1},
        "context_size_tokens": context_size,
        "context_backend": {
            "kind": context_backend.kind_name(),
            "label": context_backend.label(),
            "description": context_backend.description(),
            "state_location": context_backend.state_location().display().to_string()
        }
    });
    let (backend, unsupported, unknown) = match backend_kind {
        inference::BackendKind::LlamaCpp => (
            json!({
                "name": "llama.cpp",
                "kv_cache": {
                    "can_express_requested_mode": true,
                    "configured_mode": {"k": effective_k, "v": effective_v},
                    "effective_mode": Value::Null,
                    "effective_status": "unknown",
                    "request_mechanism": format!("--cache-type-k {effective_k} --cache-type-v {effective_v}")
                },
                "rolling_context": {
                    "can_express_requested_policy": true,
                    "configuration": {"context_shift": true, "keep_prefix_tokens": 1},
                    "effective_status": "unknown",
                    "request_mechanism": "--context-shift --keep 1"
                }
            }),
            json!([]),
            json!([
                "Whether the selected model/runtime accepts and applies q4_0 to both K and V.",
                "Whether context shifting is enabled and effective for this model and context size."
            ]),
        ),
        inference::BackendKind::Cera => (
            json!({
                "name": "Cera v0.7.5",
                "kv_cache": {
                    "can_express_requested_mode": false,
                    "configured_mode": {"k": "f16", "v": "f16"},
                    "effective_mode": Value::Null,
                    "effective_status": "unknown",
                    "request_mechanism": "SessionConfig kv_compression = F16; Cera 0.7.5 has no q4_0 mode"
                },
                "rolling_context": {
                    "can_express_requested_policy": true,
                    "configuration": {"shift_capable_cache": "f16", "keep_prefix_tokens": 1},
                    "effective_status": "unknown",
                    "request_mechanism": "SessionConfig n_keep = 1; model/context-specific shifting is not observable through this adapter"
                }
            }),
            json!([format!(
                "Requested {} / {} K/V cache quantization is unsupported by Cera 0.7.5; the adapter configures F16.",
                requested_k.as_str().unwrap_or("?"),
                requested_v.as_str().unwrap_or("?")
            )]),
            json!([
                "Whether the selected model/context performs rolling context with Cera's shift-capable F16 cache.",
                "Whether the configured cache mode is effective at runtime; the adapter does not inspect the resulting cache."
            ]),
        ),
    };
    json!({
        "object": "cache_context_policy",
        "requested": requested,
        "backend": backend,
        "unsupported": unsupported,
        "unknown": unknown,
        "scope": "This reports the adapter configuration and backend expressibility, not proof that the runtime or selected model honored the settings. The context backend (kv4 or clm) is chosen from the model architecture as config/plumbing only; the runtime may ignore it. --cache-reuse and --slot-save-path are llama-server-only flags and are never passed to the llama-cli subprocess."
    })
}

fn completed_response(
    started: &StartedCompletion,
    output: &[u8],
    output_limit_reached: bool,
) -> Value {
    let text = String::from_utf8_lossy(output).into_owned();
    let finish_reason = match (started.format, output_limit_reached) {
        (CompletionFormat::Text, true) => "output_limit",
        (CompletionFormat::Text, false) => "completed",
        (CompletionFormat::Chat, true) => "length",
        (CompletionFormat::Chat, false) => "stop",
    };
    match started.format {
        CompletionFormat::Text => json!({
            "id": started.id,
            "object": "text_completion",
            "created": started.created,
            "model": started.model,
            "backend": started.backend,
            "cache_context_policy": cache_context_policy(
                started.backend_kind,
                started.requested_context_size,
                &started.context_backend,
                started.safe_cache_types
            ),
            "choices": [{
                "index": 0,
                "text": text,
                "finish_reason": finish_reason
            }]
        }),
        CompletionFormat::Chat => json!({
            "id": started.id,
            "object": "chat.completion",
            "created": started.created,
            "model": started.model,
            "cache_context_policy": cache_context_policy(
                started.backend_kind,
                started.requested_context_size,
                &started.context_backend,
                started.safe_cache_types
            ),
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": text},
                "finish_reason": finish_reason
            }]
        }),
    }
}

struct StreamingResponseReader {
    events: Receiver<GenerationEvent>,
    stop: Sender<()>,
    model: String,
    backend_kind: inference::BackendKind,
    requested_context_size: Option<u32>,
    context_backend: ContextBackend,
    safe_cache_types: bool,
    format: CompletionFormat,
    id: String,
    created: u64,
    role_pending: bool,
    output_limit_reached: bool,
    utf8_pending: Vec<u8>,
    body: Vec<u8>,
    body_offset: usize,
    finished: bool,
    _generation_lease: Option<GenerationLease>,
}

impl StreamingResponseReader {
    fn queue_data(&mut self, value: &Value) {
        self.body
            .extend_from_slice(format!("data: {}\n\n", value).as_bytes());
    }

    fn queue_text(&mut self, text: &str, finish_reason: Option<&str>) {
        match self.format {
            CompletionFormat::Text => self.queue_data(&json!({
                "id": self.id,
                "object": "text_completion",
                "created": self.created,
                "model": self.model,
                "choices": [{
                    "index": 0,
                    "text": text,
                    "logprobs": null,
                    "finish_reason": finish_reason
                }]
            })),
            CompletionFormat::Chat => {
                let finish_reason = finish_reason.map(|reason| match reason {
                    "completed" => "stop",
                    "output_limit" => "length",
                    other => other,
                });
                let delta = if finish_reason.is_some() {
                    json!({})
                } else {
                    json!({"content": text})
                };
                self.queue_data(&json!({
                    "id": self.id,
                    "object": "chat.completion.chunk",
                    "created": self.created,
                    "model": self.model,
                    "choices": [{
                        "index": 0,
                        "delta": delta,
                        "finish_reason": finish_reason,
                        "logprobs": null
                    }]
                }));
            }
        }
    }

    fn queue_chat_role(&mut self) {
        self.queue_data(&json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant"},
                "finish_reason": null,
                "logprobs": null
            }]
        }));
    }

    fn take_decodable_text(&mut self, final_chunk: bool) -> Option<String> {
        let mut text = String::new();
        loop {
            match std::str::from_utf8(&self.utf8_pending) {
                Ok(valid) => {
                    text.push_str(valid);
                    self.utf8_pending.clear();
                    break;
                }
                Err(error) => {
                    let valid_up_to = error.valid_up_to();
                    if valid_up_to > 0 {
                        text.push_str(
                            std::str::from_utf8(&self.utf8_pending[..valid_up_to]).unwrap(),
                        );
                        self.utf8_pending.drain(..valid_up_to);
                        continue;
                    }
                    if let Some(invalid_length) = error.error_len() {
                        text.push_str(&String::from_utf8_lossy(
                            &self.utf8_pending[..invalid_length],
                        ));
                        self.utf8_pending.drain(..invalid_length);
                        continue;
                    }
                    if final_chunk {
                        text.push_str(&String::from_utf8_lossy(&self.utf8_pending));
                        self.utf8_pending.clear();
                    }
                    break;
                }
            }
        }
        (!text.is_empty()).then_some(text)
    }

    fn queue_terminal_chunk(&mut self, finish_reason: &str, policy: &Value) {
        match self.format {
            CompletionFormat::Text => self.queue_data(&json!({
                "id": self.id,
                "object": "text_completion",
                "created": self.created,
                "model": self.model,
                "cache_context_policy": policy,
                "choices": [{
                    "index": 0,
                    "text": "",
                    "logprobs": null,
                    "finish_reason": finish_reason
                }]
            })),
            CompletionFormat::Chat => {
                let chat_finish_reason = match finish_reason {
                    "completed" => "stop",
                    "output_limit" => "length",
                    other => other,
                };
                self.queue_data(&json!({
                    "id": self.id,
                    "object": "chat.completion.chunk",
                    "created": self.created,
                    "model": self.model,
                    "cache_context_policy": policy,
                    "choices": [{
                        "index": 0,
                        "delta": {},
                        "finish_reason": chat_finish_reason,
                        "logprobs": null
                    }]
                }));
            }
        }
    }

    fn queue_terminal(&mut self, result: GenerationResult) {
        if let Some(text) = self.take_decodable_text(true) {
            self.queue_text(&text, None);
        }
        let policy = cache_context_policy(
            self.backend_kind,
            self.requested_context_size,
            &self.context_backend,
            self.safe_cache_types,
        );
        match result {
            GenerationResult::Completed => {
                let finish_reason = if self.output_limit_reached {
                    "output_limit"
                } else {
                    "completed"
                };
                self.queue_terminal_chunk(finish_reason, &policy);
            }
            GenerationResult::Stopped => {
                self.queue_data(&json!({
                    "error": {"message": "Local generation was stopped before completion."},
                    "cache_context_policy": policy
                }));
            }
            GenerationResult::Failed(error) => {
                self.queue_data(&json!({
                    "error": {"message": error},
                    "cache_context_policy": policy
                }));
            }
        }
        self.body.extend_from_slice(b"data: [DONE]\n\n");
        self.finished = true;
    }

    fn fill_body(&mut self) {
        while self.body_offset >= self.body.len() && !self.finished {
            self.body.clear();
            self.body_offset = 0;
            if self.role_pending {
                self.role_pending = false;
                self.queue_chat_role();
                continue;
            }
            match self.events.recv() {
                Ok(GenerationEvent::Output(bytes)) => {
                    self.utf8_pending.extend_from_slice(&bytes);
                    if let Some(text) = self.take_decodable_text(false) {
                        self.queue_text(&text, None);
                    }
                }
                Ok(GenerationEvent::OutputLimitReached) => self.output_limit_reached = true,
                Ok(GenerationEvent::Status(_)) => {}
                Ok(GenerationEvent::BackendChanged { kind, .. }) => {
                    self.backend_kind = kind;
                }
                Ok(GenerationEvent::Finished(result)) => self.queue_terminal(result),
                Err(error) => self.queue_terminal(GenerationResult::Failed(format!(
                    "Generation event stream ended: {error}"
                ))),
            }
        }
    }
}

impl Read for StreamingResponseReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        self.fill_body();
        if self.body_offset >= self.body.len() {
            return Ok(0);
        }
        let count = (self.body.len() - self.body_offset).min(buffer.len());
        buffer[..count].copy_from_slice(&self.body[self.body_offset..self.body_offset + count]);
        self.body_offset += count;
        Ok(count)
    }
}

impl Drop for StreamingResponseReader {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.stop.send(());
            while let Ok(event) = self.events.recv() {
                if matches!(event, GenerationEvent::Finished(_)) {
                    self.finished = true;
                    break;
                }
            }
        }
        self._generation_lease.take();
    }
}

fn streaming_response(
    started: StartedCompletion,
    generation_lease: GenerationLease,
) -> Response<StreamingResponseReader> {
    let headers = vec![
        Header::from_bytes(
            &b"Content-Type"[..],
            &b"text/event-stream; charset=utf-8"[..],
        )
        .expect("static event-stream content-type header is valid"),
        Header::from_bytes(&b"Cache-Control"[..], &b"no-cache, no-store"[..])
            .expect("static cache-control header is valid"),
        Header::from_bytes(&b"X-Accel-Buffering"[..], &b"no"[..])
            .expect("static buffering header is valid"),
    ];
    let reader = StreamingResponseReader {
        events: started.events,
        stop: started.stop,
        model: started.model,
        backend_kind: started.backend_kind,
        requested_context_size: started.requested_context_size,
        context_backend: started.context_backend,
        safe_cache_types: started.safe_cache_types,
        format: started.format,
        id: started.id,
        created: started.created,
        role_pending: started.format == CompletionFormat::Chat,
        output_limit_reached: false,
        utf8_pending: Vec::new(),
        body: Vec::new(),
        body_offset: 0,
        finished: false,
        _generation_lease: Some(generation_lease),
    };
    Response::new(StatusCode(200), headers, reader, None, None)
}

fn json_response(status: u16, body: Value) -> Response<io::Cursor<Vec<u8>>> {
    let content_type = Header::from_bytes(
        &b"Content-Type"[..],
        &b"application/json; charset=utf-8"[..],
    )
    .expect("static response content-type header is valid");
    let cache_control = Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..])
        .expect("static cache-control header is valid");
    Response::from_string(body.to_string())
        .with_status_code(StatusCode(status))
        .with_header(content_type)
        .with_header(cache_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_input_accepts_local_model_and_optional_sampling_values() {
        let input = parse_completion_input(&json!({
            "model": "/media/models/example.gguf",
            "prompt": "Continue this sentence",
            "max_tokens": 48,
            "temperature": 0.7,
            "top_p": 0.9,
            "top_k": 32
        }))
        .unwrap();
        assert_eq!(input.model, PathBuf::from("/media/models/example.gguf"));
        assert_eq!(input.prompt, "Continue this sentence");
        assert_eq!(input.max_tokens, Some(48));
        assert_eq!(input.temperature, Some(0.7));
        assert_eq!(input.top_p, Some(0.9));
        assert_eq!(input.top_k, Some(32));
        assert_eq!(input.threads, None);
    }

    #[test]
    fn completion_input_accepts_optional_generation_controls() {
        let input = parse_completion_input(&json!({
            "model": "/media/models/example.gguf",
            "prompt": "Continue this sentence",
            "gpu_layers": 0,
            "micro_batch": 128,
            "flash_attention": false,
            "cache_type_k": "q4_0",
            "cache_type_v": "q4_0",
            "safe_cache_types": true,
            "cache_reuse": 512,
            "slot_save_path": "/home/test-user/context-state"
        }))
        .unwrap();
        assert_eq!(input.gpu_layers, Some(0));
        assert_eq!(input.micro_batch, Some(128));
        assert_eq!(input.flash_attention, Some(false));
        assert_eq!(input.cache_type_k.as_deref(), Some("q4_0"));
        assert_eq!(input.cache_type_v.as_deref(), Some("q4_0"));
        assert_eq!(input.safe_cache_types, Some(true));
        assert_eq!(input.cache_reuse, Some(512));
        assert_eq!(
            input.slot_save_path,
            Some(PathBuf::from("/home/test-user/context-state"))
        );

        let invalid = parse_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Hi",
            "flash_attention": "yes"
        }));
        assert!(invalid.is_err());
        let invalid_batch = parse_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Hi",
            "micro_batch": "128"
        }));
        assert!(invalid_batch.is_err());
        let blank_path = parse_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Hi",
            "slot_save_path": "   "
        }))
        .unwrap();
        assert_eq!(blank_path.slot_save_path, None);
    }

    #[test]
    fn completion_input_rejects_missing_fields_and_wrong_numeric_types() {
        assert!(parse_completion_input(&json!({"prompt": "Hi"})).is_err());
        assert!(parse_completion_input(&json!({"model": "x.gguf"})).is_err());
        assert!(parse_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Hi",
            "max_tokens": -1
        }))
        .is_err());
        assert!(parse_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Hi",
            "stream": "yes"
        }))
        .is_err());
    }

    #[test]
    fn completion_input_accepts_streaming_only_when_true_or_false_boolean() {
        let default = parse_completion_input(&json!({"model": "x.gguf", "prompt": "Hi"})).unwrap();
        assert!(!default.stream);
        let enabled = parse_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Hi",
            "stream": true
        }))
        .unwrap();
        assert!(enabled.stream);
        let disabled = parse_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Hi",
            "stream": false
        }))
        .unwrap();
        assert!(!disabled.stream);
    }

    #[test]
    fn chat_input_formats_role_transcript_and_maps_openai_fields() {
        let input = parse_chat_completion_input(&json!({
            "model": "/media/models/example.gguf",
            "messages": [
                {"role": "system", "content": "Be concise."},
                {"role": "developer", "content": "Use plain language."},
                {"role": "user", "content": "What is 2 + 2?"},
                {"role": "assistant", "content": "4.", "tool_calls": []},
                {"role": "user", "content": "Why?"}
            ],
            "max_completion_tokens": 48,
            "tools": [],
            "stream": true,
            "temperature": 0.7,
            "top_p": 0.9,
            "top_k": 32
        }))
        .unwrap();

        assert_eq!(input.model, PathBuf::from("/media/models/example.gguf"));
        assert_eq!(input.format, CompletionFormat::Chat);
        assert!(input
            .prompt
            .starts_with("System:\nBe concise.\n\nDeveloper:\nUse plain language."));
        assert!(input.prompt.contains("Assistant:\n4.\n\nUser:\nWhy?\n\n"));
        assert!(input.prompt.ends_with("Assistant:\n"));
        assert_eq!(input.max_tokens, Some(48));
        assert!(input.stream);
        assert_eq!(input.temperature, Some(0.7));
        assert_eq!(input.top_p, Some(0.9));
        assert_eq!(input.top_k, Some(32));
        assert!(input.prompt.len() <= inference::MAX_PROMPT_BYTES);
    }

    #[test]
    fn text_input_accepts_pillar_fields_and_rejects_unknown_speculative_modes() {
        let input = parse_text_completion_input(
            &json!({
                "model": "/media/models/example.gguf",
                "prompt": "Hi",
                "speculative": "ngram-simple",
                "draft_n_max": 5,
                "grammar_file": "/tmp/grammar.gbnf",
                "direct_io": true,
                "override_tensor": "blk.0.ffn_.*_exps.=CPU",
                "cpu_moe": true,
                "n_cpu_moe": 2,
                "moe_cache_mib": 256,
                "moe_cache_cpu_share": 0.25,
                "rpc_servers": "192.168.1.2:50052"
            }),
            false,
        )
        .unwrap();
        assert_eq!(input.speculative, inference::SpeculativeMode::NgramSimple);
        assert_eq!(input.draft_n_max, Some(5));
        assert_eq!(input.grammar_file, Some(PathBuf::from("/tmp/grammar.gbnf")));
        assert_eq!(input.direct_io, Some(true));
        assert_eq!(
            input.override_tensor.as_deref(),
            Some("blk.0.ffn_.*_exps.=CPU")
        );
        assert_eq!(input.cpu_moe, Some(true));
        assert_eq!(input.n_cpu_moe, Some(2));
        assert_eq!(input.moe_cache_mib, Some(256));
        assert_eq!(input.moe_cache_cpu_share, Some(0.25));
        assert_eq!(input.rpc_servers.as_deref(), Some("192.168.1.2:50052"));

        assert!(parse_text_completion_input(
            &json!({
                "model": "/media/models/example.gguf",
                "prompt": "Hi",
                "speculative": "draft-magic"
            }),
            false,
        )
        .is_err());
        let defaulted =
            parse_text_completion_input(&json!({"model": "x.gguf", "prompt": "Hi"}), false)
                .unwrap();
        assert_eq!(defaulted.speculative, inference::SpeculativeMode::None);
        assert_eq!(defaulted.direct_io, None);
    }

    #[test]
    fn chat_input_rejects_empty_malformed_non_text_and_unsupported_requests() {
        let base = json!({"model": "x.gguf"});
        assert!(parse_chat_completion_input(&base).is_err());
        assert!(parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": []
        }))
        .is_err());
        assert!(parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": [{"role": "user", "content": [{"type": "text", "text": "Hi"}]}]
        }))
        .is_err());
        assert!(parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": [{"role": "assistant", "content": "Hi"}],
            "n": 2
        }))
        .is_err());
        assert!(parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": [{"role": "user", "content": "Hi"}],
            "tools": [{"type": "function"}]
        }))
        .is_err());
        assert!(parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": [{"role": "assistant", "content": "", "tool_calls": [{"id": "call_1"}]}]
        }))
        .is_err());
    }

    #[test]
    fn chat_input_accepts_json_object_and_strict_json_schema_response_formats() {
        let json_object = parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": [{"role": "user", "content": "Return an object."}],
            "response_format": {"type": "json_object"}
        }))
        .unwrap();
        assert_eq!(
            json_object.response_format,
            Some(ResponseFormat::JsonObject)
        );

        let schema = json!({
            "type": "object",
            "properties": {"count": {"type": "integer"}},
            "required": ["count"],
            "additionalProperties": false
        });
        let json_schema = parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": [{"role": "user", "content": "Return a count."}],
            "response_format": {
                "type": "json_schema",
                "json_schema": {"name": "count_result", "strict": true, "schema": schema}
            }
        }))
        .unwrap();
        assert_eq!(
            json_schema.response_format,
            Some(ResponseFormat::JsonSchema(schema))
        );
    }

    #[test]
    fn mcp_text_completion_accepts_shared_json_response_formats() {
        let json_object = parse_mcp_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Return an object.",
            "response_format": {"type": "json_object"}
        }))
        .unwrap();
        assert_eq!(
            json_object.response_format,
            Some(ResponseFormat::JsonObject)
        );

        let schema = json!({
            "type": "object",
            "properties": {"count": {"type": "integer"}},
            "required": ["count"],
            "additionalProperties": false
        });
        let json_schema = parse_mcp_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Return a count.",
            "response_format": {
                "type": "json_schema",
                "json_schema": {"name": "count_result", "strict": true, "schema": schema}
            }
        }))
        .unwrap();
        assert_eq!(
            json_schema.response_format,
            Some(ResponseFormat::JsonSchema(schema))
        );

        let http_text_error = parse_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Return an object.",
            "response_format": {"type": "json_object"}
        }))
        .unwrap_err();
        assert!(http_text_error.message.contains("/v1/chat/completions"));
    }

    #[test]
    fn mcp_completion_cancellation_before_start_does_not_preflight_a_model() {
        let (cancel_sender, cancel_receiver) = std::sync::mpsc::channel();
        cancel_sender.send(()).unwrap();
        let mut progress = Vec::new();

        let result =
            run_mcp_completion_with_control(&json!({}), cancel_receiver, |count, message| {
                progress.push((count, message.to_string()));
            });

        assert!(matches!(result, Err(McpCompletionError::Cancelled)));
        assert!(progress.is_empty());
    }

    #[test]
    fn response_format_rejects_unsupported_or_oversized_requests() {
        let messages = json!([{"role": "user", "content": "Generate JSON."}]);
        let unsupported_strictness = parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": messages,
            "response_format": {
                "type": "json_schema",
                "json_schema": {"name": "example", "strict": false, "schema": {"type": "object"}}
            }
        }))
        .unwrap_err();
        assert!(unsupported_strictness
            .message
            .contains("Only strict JSON Schema"));

        let oversized_schema =
            json!({"type": "object", "description": "x".repeat(inference::MAX_JSON_SCHEMA_BYTES)});
        let oversized = parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": messages,
            "response_format": {
                "type": "json_schema",
                "json_schema": {"name": "large", "schema": oversized_schema}
            }
        }))
        .unwrap_err();
        assert_eq!(oversized.status, 413);

        let completion_error = parse_completion_input(&json!({
            "model": "x.gguf",
            "prompt": "Generate JSON.",
            "response_format": {"type": "json_object"}
        }))
        .unwrap_err();
        assert!(completion_error.message.contains("/v1/chat/completions"));
    }

    #[test]
    fn cache_context_policy_distinguishes_requested_supported_and_unknown_settings() {
        let backend = crate::context::select_context_backend(None, None, "iq4_nl", "q4_0", 256);
        let llama = cache_context_policy(
            inference::BackendKind::LlamaCpp,
            Some(4096),
            &backend,
            false,
        );
        assert_eq!(llama["requested"]["kv_cache"]["k"], "iq4_nl");
        assert_eq!(llama["requested"]["kv_cache"]["v"], "q4_0");
        assert_eq!(
            llama["requested"]["rolling_context"]["keep_prefix_tokens"],
            1
        );
        assert_eq!(llama["requested"]["context_size_tokens"], 4096);
        assert_eq!(llama["requested"]["context_backend"]["kind"], "kv4");
        assert_eq!(llama["backend"]["name"], "llama.cpp");
        assert_eq!(
            llama["backend"]["kv_cache"]["can_express_requested_mode"],
            true
        );
        assert_eq!(
            llama["backend"]["kv_cache"]["configured_mode"]["k"],
            "iq4_nl"
        );
        assert_eq!(llama["backend"]["kv_cache"]["effective_status"], "unknown");
        assert_eq!(
            llama["backend"]["rolling_context"]["effective_status"],
            "unknown"
        );
        assert_eq!(llama["unsupported"], json!([]));
        assert_eq!(llama["unknown"].as_array().unwrap().len(), 2);

        let safe =
            cache_context_policy(inference::BackendKind::LlamaCpp, Some(4096), &backend, true);
        assert_eq!(safe["requested"]["kv_cache"]["k"], "iq4_nl");
        assert_eq!(safe["backend"]["kv_cache"]["configured_mode"]["k"], "q4_0");
        assert_eq!(safe["backend"]["kv_cache"]["configured_mode"]["v"], "q4_0");

        let clm = crate::context::select_context_backend(
            Some("rwkv"),
            Some(PathBuf::from("/home/test-user/state")),
            "iq4_nl",
            "q4_0",
            256,
        );
        let recurrent = cache_context_policy(inference::BackendKind::LlamaCpp, None, &clm, false);
        assert_eq!(recurrent["requested"]["context_backend"]["kind"], "clm");
        assert_eq!(
            recurrent["requested"]["context_backend"]["state_location"],
            "/home/test-user/state/recurrent-state.clm"
        );

        let cera = cache_context_policy(inference::BackendKind::Cera, None, &backend, false);
        assert_eq!(cera["backend"]["name"], "Cera v0.7.5");
        assert_eq!(
            cera["backend"]["kv_cache"]["can_express_requested_mode"],
            false
        );
        assert_eq!(cera["backend"]["kv_cache"]["configured_mode"]["k"], "f16");
        assert_eq!(
            cera["backend"]["rolling_context"]["can_express_requested_policy"],
            true
        );
        assert_eq!(
            cera["backend"]["rolling_context"]["effective_status"],
            "unknown"
        );
        assert_eq!(cera["unsupported"].as_array().unwrap().len(), 1);
        assert_eq!(cera["requested"]["context_size_tokens"], Value::Null);
        assert!(cera["scope"].as_str().unwrap().contains("not proof"));
    }

    #[test]
    fn structured_output_validation_rejects_invalid_or_truncated_json() {
        assert!(
            validate_structured_output(&ResponseFormat::JsonObject, br#"{"ok":true}"#, false)
                .is_ok()
        );
        assert!(
            validate_structured_output(&ResponseFormat::JsonObject, b"[]", false)
                .unwrap_err()
                .contains("requires a JSON object")
        );
        assert!(validate_structured_output(
            &ResponseFormat::JsonSchema(json!({"type": "object"})),
            b"{not json}",
            false
        )
        .unwrap_err()
        .contains("not valid JSON"));
        assert!(
            validate_structured_output(&ResponseFormat::JsonObject, br#"{"ok":true}"#, true)
                .unwrap_err()
                .contains("output limit")
        );
    }

    #[test]
    fn chat_input_enforces_the_formatted_prompt_byte_limit() {
        let max_content_bytes =
            inference::MAX_PROMPT_BYTES - "User:\n".len() - 2 - "Assistant:\n".len();
        let exact_limit = parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": [{"role": "user", "content": "x".repeat(max_content_bytes)}]
        }))
        .unwrap();
        assert_eq!(exact_limit.prompt.len(), inference::MAX_PROMPT_BYTES);

        let too_large = parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": [{"role": "user", "content": "x".repeat(max_content_bytes + 1)}]
        }))
        .unwrap_err();
        assert_eq!(too_large.status, 413);

        let multibyte = parse_chat_completion_input(&json!({
            "model": "x.gguf",
            "messages": [{"role": "user", "content": "🌍".repeat(max_content_bytes / 4 + 1)}]
        }))
        .unwrap_err();
        assert_eq!(multibyte.status, 413);
    }

    #[test]
    fn chat_buffered_response_uses_openai_shape_and_finish_reasons() {
        let (_event_tx, events) = std::sync::mpsc::channel();
        let (stop, _stop_rx) = std::sync::mpsc::channel();
        let started = StartedCompletion {
            model: "/media/model.gguf".to_string(),
            backend: "llama.cpp".to_string(),
            backend_kind: inference::BackendKind::LlamaCpp,
            requested_context_size: Some(4096),
            context_backend: crate::context::select_context_backend(
                None, None, "iq4_nl", "q4_0", 256,
            ),
            safe_cache_types: false,
            format: CompletionFormat::Chat,
            response_format: None,
            id: "chatcmpl-test".to_string(),
            created: 1,
            events,
            stop,
        };
        let response = completed_response(&started, "hello".as_bytes(), false);
        assert_eq!(response["object"], "chat.completion");
        assert_eq!(response["id"], "chatcmpl-test");
        assert_eq!(response["model"], "/media/model.gguf");
        assert_eq!(response["choices"][0]["message"]["role"], "assistant");
        assert_eq!(response["choices"][0]["message"]["content"], "hello");
        assert_eq!(response["choices"][0]["finish_reason"], "stop");
        assert_eq!(
            response["cache_context_policy"]["object"],
            "cache_context_policy"
        );
        assert_eq!(
            response["cache_context_policy"]["backend"]["name"],
            "llama.cpp"
        );
        assert_eq!(
            completed_response(&started, b"bounded", true)["choices"][0]["finish_reason"],
            "length"
        );
    }

    fn test_stream_reader(events: Vec<GenerationEvent>) -> StreamingResponseReader {
        test_stream_reader_format(events, CompletionFormat::Text)
    }

    fn test_stream_reader_format(
        events: Vec<GenerationEvent>,
        format: CompletionFormat,
    ) -> StreamingResponseReader {
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        for event in events {
            event_tx.send(event).unwrap();
        }
        drop(event_tx);
        let (stop, _stop_rx) = std::sync::mpsc::channel();
        StreamingResponseReader {
            events: event_rx,
            stop,
            model: "/media/model.gguf".to_string(),
            backend_kind: inference::BackendKind::LlamaCpp,
            requested_context_size: None,
            context_backend: crate::context::select_context_backend(
                None, None, "iq4_nl", "q4_0", 256,
            ),
            safe_cache_types: false,
            format,
            id: "cmpl-test".to_string(),
            created: 1,
            role_pending: format == CompletionFormat::Chat,
            output_limit_reached: false,
            utf8_pending: Vec::new(),
            body: Vec::new(),
            body_offset: 0,
            finished: false,
            _generation_lease: Some(GenerationLease(Arc::new(AtomicBool::new(true)))),
        }
    }

    #[test]
    fn streaming_reader_emits_sse_frames_and_preserves_split_utf8() {
        let text = "hello 🌍".as_bytes();
        let events = vec![
            GenerationEvent::Output(text[..7].to_vec()),
            GenerationEvent::Output(text[7..].to_vec()),
            GenerationEvent::Finished(GenerationResult::Completed),
        ];
        let mut reader = test_stream_reader(events);
        let mut body = String::new();
        reader.read_to_string(&mut body).unwrap();

        assert!(body.contains("\"text\":\"hello \""));
        assert!(body.contains("\"text\":\"🌍\""));
        assert!(!body.contains("�"));
        assert!(body.contains("\"finish_reason\":\"completed\""));
        assert!(body.contains("\"cache_context_policy\""));
        assert!(body.contains("\"effective_status\":\"unknown\""));
        assert!(body.ends_with("data: [DONE]\n\n"));
    }

    #[test]
    fn streaming_reader_preserves_the_output_limit_finish_reason() {
        let mut reader = test_stream_reader(vec![
            GenerationEvent::Output(b"bounded".to_vec()),
            GenerationEvent::OutputLimitReached,
            GenerationEvent::Finished(GenerationResult::Completed),
        ]);
        let mut body = String::new();
        reader.read_to_string(&mut body).unwrap();

        assert!(body.contains("\"text\":\"bounded\""));
        assert!(body.contains("\"finish_reason\":\"output_limit\""));
    }

    #[test]
    fn terminal_stream_policy_tracks_a_backend_fallback() {
        let mut reader = test_stream_reader(vec![
            GenerationEvent::BackendChanged {
                kind: inference::BackendKind::LlamaCpp,
                label: "llama.cpp CPU fallback".to_string(),
            },
            GenerationEvent::Finished(GenerationResult::Completed),
        ]);
        reader.backend_kind = inference::BackendKind::Cera;
        let mut body = String::new();
        reader.read_to_string(&mut body).unwrap();

        let terminal_data = body
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .find(|line| line.contains("cache_context_policy"))
            .unwrap();
        let terminal: Value = serde_json::from_str(terminal_data).unwrap();
        assert_eq!(
            terminal["cache_context_policy"]["backend"]["name"],
            "llama.cpp"
        );
        assert_eq!(
            terminal["cache_context_policy"]["backend"]["kv_cache"]["effective_status"],
            "unknown"
        );
    }

    #[test]
    fn chat_stream_emits_role_content_terminal_chunk_and_done_sentinel() {
        let text = "hello 🌍".as_bytes();
        let mut reader = test_stream_reader_format(
            vec![
                GenerationEvent::Output(text[..7].to_vec()),
                GenerationEvent::Output(text[7..].to_vec()),
                GenerationEvent::Finished(GenerationResult::Completed),
            ],
            CompletionFormat::Chat,
        );
        let mut body = String::new();
        reader.read_to_string(&mut body).unwrap();

        assert!(body.contains("\"object\":\"chat.completion.chunk\""));
        assert!(body.contains("\"delta\":{\"role\":\"assistant\"}"));
        assert!(body.contains("\"delta\":{\"content\":\"hello \"}"));
        assert!(body.contains("\"delta\":{\"content\":\"🌍\"}"));
        assert!(body.contains("\"delta\":{},\"finish_reason\":\"stop\""));
        assert!(!body.contains("\"finish_reason\":\"completed\""));
        assert!(!body.contains("�"));
        assert!(body.ends_with("data: [DONE]\n\n"));
    }

    #[test]
    fn streaming_response_holds_the_generation_lease_until_body_drop() {
        let busy = Arc::new(AtomicBool::new(true));
        let (event_tx, events) = std::sync::mpsc::channel();
        event_tx
            .send(GenerationEvent::Finished(GenerationResult::Completed))
            .unwrap();
        drop(event_tx);
        let (stop, _stop_rx) = std::sync::mpsc::channel();
        let mut reader = StreamingResponseReader {
            events,
            stop,
            model: "/media/model.gguf".to_string(),
            backend_kind: inference::BackendKind::LlamaCpp,
            requested_context_size: None,
            context_backend: crate::context::select_context_backend(
                None, None, "iq4_nl", "q4_0", 256,
            ),
            safe_cache_types: false,
            format: CompletionFormat::Text,
            id: "cmpl-test".to_string(),
            created: 1,
            role_pending: false,
            output_limit_reached: false,
            utf8_pending: Vec::new(),
            body: Vec::new(),
            body_offset: 0,
            finished: false,
            _generation_lease: Some(GenerationLease(Arc::clone(&busy))),
        };
        let mut body = String::new();
        reader.read_to_string(&mut body).unwrap();
        assert!(busy.load(Ordering::Acquire));
        drop(reader);
        assert!(!busy.load(Ordering::Acquire));
    }

    #[test]
    fn completion_input_enforces_the_existing_prompt_byte_limit() {
        let input = json!({
            "model": "x.gguf",
            "prompt": "x".repeat(inference::MAX_PROMPT_BYTES + 1)
        });
        let error = parse_completion_input(&input).unwrap_err();
        assert_eq!(error.status, 413);
    }

    #[test]
    fn inspection_input_accepts_only_one_bounded_model_path() {
        assert_eq!(
            parse_inspection_input(&json!({"model": "/media/model.gguf"})).unwrap(),
            "/media/model.gguf"
        );
        assert!(parse_inspection_input(&json!({})).is_err());
        assert!(parse_inspection_input(&json!({"model": "model.gguf", "load": true})).is_err());
        assert!(parse_inspection_input(&json!({"model": " ".to_string()})).is_err());
        assert!(parse_inspection_input(&json!({"model": "x".repeat(4097)})).is_err());
    }

    fn send_test_http_request(method: &str, path: &str, body: &[u8]) -> String {
        use std::io::Write;

        let server = Server::http(("127.0.0.1", 0)).unwrap();
        let address = server.server_addr().to_ip().unwrap();
        let worker = thread::spawn(move || {
            let request = server.recv().unwrap();
            handle_request(request, Arc::new(AtomicBool::new(false)));
        });

        let mut stream = std::net::TcpStream::connect(address).unwrap();
        let headers = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(headers.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        worker.join().unwrap();
        response
    }

    fn response_body(response: &str) -> &str {
        response.split_once("\r\n\r\n").unwrap().1
    }

    fn push_gguf_key(bytes: &mut Vec<u8>, key: &str) {
        bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(key.as_bytes());
    }

    fn push_gguf_string_entry(bytes: &mut Vec<u8>, key: &str, value: &str) {
        push_gguf_key(bytes, key);
        bytes.extend_from_slice(&8_u32.to_le_bytes());
        bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
        bytes.extend_from_slice(value.as_bytes());
    }

    fn push_gguf_u32_entry(bytes: &mut Vec<u8>, key: &str, value: u32) {
        push_gguf_key(bytes, key);
        bytes.extend_from_slice(&4_u32.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn gguf_with_estimate_metadata() -> Vec<u8> {
        let mut bytes = b"GGUF".to_vec();
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&6_u64.to_le_bytes());
        push_gguf_string_entry(&mut bytes, "general.architecture", "llama");
        push_gguf_u32_entry(&mut bytes, "llama.context_length", 8192);
        push_gguf_u32_entry(&mut bytes, "llama.embedding_length", 4096);
        push_gguf_u32_entry(&mut bytes, "llama.block_count", 32);
        push_gguf_u32_entry(&mut bytes, "llama.attention.head_count", 32);
        push_gguf_u32_entry(&mut bytes, "llama.attention.head_count_kv", 8);
        bytes
    }

    #[test]
    fn capability_response_preserves_unknowns_and_marks_probe_scope() {
        let snapshot = HardwareSnapshot {
            os: "linux".to_string(),
            architecture: "x86_64".to_string(),
            kernel_release: "6.12.0-test".to_string(),
            cpu_model: "Example CPU".to_string(),
            logical_cores: 4,
            avx: Some(false),
            total_memory_bytes: Some(4 * 1024 * 1024 * 1024),
            available_memory_bytes: None,
            vulkan_probe: hardware::ProbeStatus::unavailable("loader unavailable"),
            io_uring_probe: hardware::ProbeStatus::unknown("not determined"),
            ..HardwareSnapshot::default()
        };

        let response = host_capabilities_response(&snapshot);
        assert_eq!(response["object"], "host_capabilities");
        assert_eq!(response["host"]["cpu"]["model"], "Example CPU");
        assert_eq!(response["host"]["cpu"]["features"]["avx"], false);
        assert_eq!(response["host"]["memory"]["available_bytes"], Value::Null);
        assert_eq!(
            response["host"]["graphics"]["vulkan_probe"]["available"],
            false
        );
        assert_eq!(response["host"]["io_uring_probe"]["available"], Value::Null);
        assert!(response["scope"]
            .as_str()
            .unwrap()
            .contains("not a performance benchmark"));
        assert!(response["scope"]
            .as_str()
            .unwrap()
            .contains("model/runtime compatibility result"));
    }

    #[test]
    fn cluster_endpoint_returns_live_snapshot_and_is_get_only() {
        let response = send_test_http_request("GET", "/v1/cluster", b"");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let output: Value = serde_json::from_str(response_body(&response)).unwrap();
        assert_eq!(output["object"], "cluster_status");
        // On this host there is no device attached: standalone, no nodes.
        assert_eq!(output["mode"], "Standalone");
        assert_eq!(output["node_count"], 0);
        assert_eq!(output["worker_port"], 18080);
        assert_eq!(output["worker_device_path"], "/data/local/tmp/ai_worker");
        assert!(output["scope"]
            .as_str()
            .unwrap()
            .contains("does not by itself mean inference is offloaded"));
        assert_eq!(output["offload"]["available"], false);
        assert_eq!(output["offload"]["rpc_port"], 50052);
        assert_eq!(output["offload"]["endpoint"], Value::Null);

        let post_response = send_test_http_request("POST", "/v1/cluster", b"");
        assert!(post_response.starts_with("HTTP/1.1 405"));
        let error: Value = serde_json::from_str(response_body(&post_response)).unwrap();
        assert_eq!(error["error"]["message"], "Use GET for /v1/cluster.");
    }

    #[test]
    fn capabilities_endpoint_includes_cluster_observations() {
        let response = send_test_http_request("GET", "/v1/capabilities", b"");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let output: Value = serde_json::from_str(response_body(&response)).unwrap();
        let cluster = &output["cluster"];
        assert!(cluster["adb_installed"].is_boolean());
        assert!(cluster["worker_binary_installed"].is_boolean());
        assert!(cluster["usb_net_interfaces"].is_array());
        assert_eq!(cluster["live_endpoint"], "GET /v1/cluster");
        assert!(cluster["scope"]
            .as_str()
            .unwrap()
            .contains("does not by itself mean inference is offloaded"));
    }

    #[test]
    fn profiles_endpoint_returns_static_catalog_and_is_get_only() {
        let response = send_test_http_request("GET", "/v1/profiles", b"");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let output: Value = serde_json::from_str(response_body(&response)).unwrap();
        assert_eq!(output["object"], "target_model_profiles");
        let profiles = output["data"].as_array().unwrap();
        assert_eq!(profiles.len(), model_profiles::TARGET_MODEL_PROFILES.len());
        assert_eq!(profiles[0]["id"], "gemma-4-26b-a4b");
        assert_eq!(
            profiles[0]["runtime_gate"],
            "runtime_code_present_unverified"
        );
        assert!(profiles.iter().all(|profile| {
            profile["canonical_checkpoint"].is_string()
                && profile["gate_note"].is_string()
                && profile["quantization_preference"].is_string()
        }));
        let scope = output["scope"].as_str().unwrap();
        for caveat in ["runtime compatibility", "fit", "correctness", "speed"] {
            assert!(scope.contains(caveat), "missing caveat {caveat:?}: {scope}");
        }
        assert!(scope.contains("does not load or download model weights"));

        let post_response = send_test_http_request("POST", "/v1/profiles", b"");
        assert!(post_response.starts_with("HTTP/1.1 405"));
        let error: Value = serde_json::from_str(response_body(&post_response)).unwrap();
        assert_eq!(error["error"]["message"], "Use GET for /v1/profiles.");
    }

    #[test]
    fn capabilities_endpoint_returns_host_observations_and_is_get_only() {
        let response = send_test_http_request("GET", "/v1/capabilities", b"");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let output: Value = serde_json::from_str(response_body(&response)).unwrap();
        assert_eq!(output["object"], "host_capabilities");
        assert!(output["host"]["cpu"]["logical_cores"].is_number());
        assert!(output["host"]["graphics"]["vulkan_devices"].is_array());
        assert!(output["host"]["storage"]["block_devices"].is_array());
        assert!(output["host"]["thermal_zones"].is_array());
        assert!(output["host"]["power_supplies"].is_array());

        let post_response = send_test_http_request("POST", "/v1/capabilities", b"");
        assert!(post_response.starts_with("HTTP/1.1 405"));
        let error: Value = serde_json::from_str(response_body(&post_response)).unwrap();
        assert_eq!(error["error"]["message"], "Use GET for /v1/capabilities.");
    }

    #[test]
    fn mounted_models_endpoint_reports_bounds_and_is_get_only() {
        let response = send_test_http_request("GET", "/v1/mounted-models", b"");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let output: Value = serde_json::from_str(response_body(&response)).unwrap();
        assert_eq!(output["object"], "mounted_model_discovery");
        assert_eq!(
            output["limits"]["max_volumes"],
            model_library::MOUNTED_MODEL_MAX_VOLUMES
        );
        assert_eq!(
            output["limits"]["max_entries_examined"],
            model_library::MOUNTED_MODEL_MAX_ENTRIES
        );
        assert!(output["scan"]["mount_table_available"].is_boolean());
        assert!(output["scan"]["incomplete"].is_boolean());
        let data = output["data"].as_array().unwrap();
        assert!(data.len() <= model_library::MOUNTED_MODEL_MAX_RESULTS);
        assert!(data.iter().all(|entry| {
            entry["id"].as_str().is_some()
                && entry["filename"].as_str().is_some()
                && entry["size_bytes"].is_number()
        }));
        let scope = output["scope"].as_str().unwrap();
        assert!(scope.contains("Symlinks"));
        assert!(scope.contains("paths and filenames are therefore disclosed"));
        assert!(scope.contains("No model weights are opened"));

        let post_response = send_test_http_request("POST", "/v1/mounted-models", b"");
        assert!(post_response.starts_with("HTTP/1.1 405"));
        let error: Value = serde_json::from_str(response_body(&post_response)).unwrap();
        assert_eq!(error["error"]["message"], "Use GET for /v1/mounted-models.");
    }

    #[test]
    fn inspection_endpoint_returns_bounded_metadata_without_the_full_path() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "stanbeyond-api-inspect-{}-{unique}.GGUF",
            std::process::id()
        ));
        let mut bytes = b"GGUF".to_vec();
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();

        let request_body = json!({"model": path.to_string_lossy().to_string()}).to_string();
        let response = send_test_http_request("POST", "/v1/inspect", request_body.as_bytes());
        let _ = std::fs::remove_file(&path);

        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let body = response_body(&response);
        let output: Value = serde_json::from_str(body).unwrap();
        assert_eq!(output["header"]["version"], 3);
        assert_eq!(output["header"]["tensor_count"], 0);
        assert_eq!(output["tensor_type_counts"], json!([]));
        assert!(output["scope"]
            .as_str()
            .unwrap()
            .contains("tensor weights were not read"));
        assert_eq!(
            output["memory_estimate"]["kv_cache_payload"]["status"],
            "unknown"
        );
        assert_eq!(
            output["memory_estimate"]["kv_cache_payload"]["q4_payload_bytes"],
            Value::Null
        );
        assert_eq!(
            output["memory_estimate"]["resident_memory"]["status"],
            "unknown"
        );
        assert_eq!(
            output["memory_estimate"]["resident_memory"]["bytes"],
            Value::Null
        );
        assert!(output.get("path").is_none());
        assert!(!body.contains(path.to_string_lossy().as_ref()));
    }

    #[test]
    fn inspection_endpoint_estimates_nominal_kv_payload_without_claiming_resident_memory_or_fit() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "stanbeyond-api-estimate-{}-{unique}.gguf",
            std::process::id()
        ));
        let bytes = gguf_with_estimate_metadata();
        let file_size_bytes = bytes.len() as u64;
        std::fs::write(&path, bytes).unwrap();

        let request_body = json!({"model": path.to_string_lossy().to_string()}).to_string();
        let response = send_test_http_request("POST", "/v1/inspect", request_body.as_bytes());
        let _ = std::fs::remove_file(&path);

        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let output: Value = serde_json::from_str(response_body(&response)).unwrap();
        assert_eq!(output["file_size_bytes"], file_size_bytes);
        assert_eq!(
            output["memory_estimate"]["kv_cache_payload"]["status"],
            "estimated"
        );
        assert_eq!(
            output["memory_estimate"]["kv_cache_payload"]["context_tokens"],
            8192
        );
        assert_eq!(
            output["memory_estimate"]["kv_cache_payload"]["q4_payload_bytes"],
            268_435_456_u64
        );
        assert_eq!(
            output["memory_estimate"]["kv_cache_payload"]["fp16_payload_bytes"],
            1_073_741_824_u64
        );
        assert_eq!(
            output["memory_estimate"]["resident_memory"]["status"],
            "unknown"
        );
        assert_eq!(
            output["memory_estimate"]["resident_memory"]["bytes"],
            Value::Null
        );
        assert!(output["scope"]
            .as_str()
            .unwrap()
            .contains("no fit verdict is computed"));
        assert!(output.get("path").is_none());
    }

    #[test]
    fn inspection_endpoint_keeps_post_method_and_request_body_limits() {
        let get_response = send_test_http_request("GET", "/v1/inspect", b"");
        assert!(get_response.starts_with("HTTP/1.1 405"));

        let oversized_body = vec![b' '; MAX_API_BODY_BYTES + 1];
        let oversized_response = send_test_http_request("POST", "/v1/inspect", &oversized_body);
        assert!(oversized_response.starts_with("HTTP/1.1 413"));
    }
}
