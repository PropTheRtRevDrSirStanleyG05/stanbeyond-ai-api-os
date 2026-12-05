use crate::api;
use crate::sd_format;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::error::Error;
use std::io::{self, BufRead, BufWriter, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

const PROTOCOL_VERSION: &str = "2025-06-18";
const LEGACY_PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_MCP_MESSAGE_BYTES: usize = 64 * 1024;
const COMPLETION_ARGUMENTS: &[&str] = &[
    "model",
    "prompt",
    "max_tokens",
    "threads",
    "context_size",
    "temperature",
    "top_p",
    "top_k",
    "gpu_layers",
    "micro_batch",
    "flash_attention",
    "cache_type_k",
    "cache_type_v",
    "safe_cache_types",
    "cache_reuse",
    "slot_save_path",
    "response_format",
];

#[derive(Debug, Default)]
struct Session {
    initialize_responded: bool,
    ready: bool,
    protocol_version: String,
}

enum FrameRead {
    Message(Vec<u8>),
    TooLarge,
    Unterminated,
    Eof,
}

struct ActiveCompletion {
    cancel: Sender<()>,
    worker: Option<JoinHandle<()>>,
}

/// Serve MCP over stdin/stdout only. This mode deliberately opens no socket.
pub fn serve() -> Result<(), Box<dyn Error + Send + Sync>> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let writer = Arc::new(Mutex::new(BufWriter::new(stdout)));
    let mut session = Session::default();
    let generation_busy = Arc::new(AtomicBool::new(false));
    let (finished_tx, finished_rx) = mpsc::channel::<String>();
    let mut active_completions = HashMap::<String, ActiveCompletion>::new();

    loop {
        let frame = read_frame(&mut reader)?;
        drain_finished_completions(&finished_rx, &mut active_completions);
        let response = match frame {
            FrameRead::Eof => break,
            FrameRead::TooLarge => Some(rpc_error(
                Value::Null,
                -32700,
                "MCP message exceeds the 65536-byte input limit.",
            )),
            FrameRead::Unterminated => Some(rpc_error(
                Value::Null,
                -32700,
                "MCP stdio messages must end with a newline.",
            )),
            FrameRead::Message(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(message) => {
                    if handle_cancel_notification(&message, &active_completions) {
                        None
                    } else if let Some(response) = start_async_completion(
                        &message,
                        &session,
                        &writer,
                        &generation_busy,
                        &finished_tx,
                        &mut active_completions,
                    ) {
                        response
                    } else {
                        handle_message(message, &mut session)
                    }
                }
                Err(_) => Some(rpc_error(Value::Null, -32700, "Parse error.")),
            },
        };

        if let Some(response) = response {
            write_message(&writer, &response)?;
        }
    }

    for active in active_completions.values() {
        let _ = active.cancel.send(());
    }
    while !active_completions.is_empty() {
        match finished_rx.recv() {
            Ok(request_key) => {
                join_removed_completion(&mut active_completions, &request_key);
            }
            Err(_) => break,
        }
    }
    Ok(())
}

type SharedWriter = Arc<Mutex<BufWriter<io::Stdout>>>;

struct GenerationAdmission(Arc<AtomicBool>);

impl Drop for GenerationAdmission {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn write_message(writer: &SharedWriter, message: &Value) -> io::Result<()> {
    let mut writer = writer
        .lock()
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "MCP stdout lock was poisoned."))?;
    serde_json::to_writer(&mut *writer, message)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn drain_finished_completions(
    finished: &mpsc::Receiver<String>,
    active: &mut HashMap<String, ActiveCompletion>,
) {
    while let Ok(request_key) = finished.try_recv() {
        join_removed_completion(active, &request_key);
    }
}

fn join_removed_completion(active: &mut HashMap<String, ActiveCompletion>, request_key: &str) {
    if let Some(mut completion) = active.remove(request_key) {
        if let Some(worker) = completion.worker.take() {
            let _ = worker.join();
        }
    }
}

fn async_completion_request(
    message: &Value,
    session: &Session,
) -> Option<(Value, Map<String, Value>)> {
    let object = message.as_object()?;
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || !session.ready
        || object.get("method").and_then(Value::as_str) != Some("tools/call")
    {
        return None;
    }
    let id = object.get("id")?;
    if !(id.is_string() || id.is_number()) {
        return None;
    }
    let params = object.get("params")?.as_object()?;
    (params.get("name").and_then(Value::as_str) == Some("complete_local_model"))
        .then(|| (id.clone(), params.clone()))
}

fn request_id_key(id: &Value) -> Option<String> {
    (id.is_string() || id.is_number()).then(|| id.to_string())
}

fn progress_token(params: &Map<String, Value>) -> Result<Option<Value>, String> {
    let Some(meta) = params.get("_meta") else {
        return Ok(None);
    };
    let Some(meta) = meta.as_object() else {
        return Err("tools/call.params._meta must be an object.".to_string());
    };
    match meta.get("progressToken") {
        None => Ok(None),
        Some(token) if token.is_string() || token.is_number() => Ok(Some(token.clone())),
        Some(_) => Err("_meta.progressToken must be a string or number.".to_string()),
    }
}

fn handle_cancel_notification(message: &Value, active: &HashMap<String, ActiveCompletion>) -> bool {
    let Some(object) = message.as_object() else {
        return false;
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || object.contains_key("id")
        || object.get("method").and_then(Value::as_str) != Some("notifications/cancelled")
    {
        return false;
    }
    if let Some(request_id) = object
        .get("params")
        .and_then(Value::as_object)
        .and_then(|params| params.get("requestId"))
        .and_then(request_id_key)
    {
        if let Some(completion) = active.get(&request_id) {
            let _ = completion.cancel.send(());
        }
    }
    true
}

fn progress_notification(token: Value, progress: u64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": {
            "progressToken": token,
            "progress": progress,
            "message": message
        }
    })
}

fn start_async_completion(
    message: &Value,
    session: &Session,
    writer: &SharedWriter,
    generation_busy: &Arc<AtomicBool>,
    finished: &Sender<String>,
    active: &mut HashMap<String, ActiveCompletion>,
) -> Option<Option<Value>> {
    let (id, params) = async_completion_request(message, session)?;
    let request_key = request_id_key(&id)?;
    let token = match progress_token(&params) {
        Ok(token) => token,
        Err(error) => return Some(Some(rpc_error(id, -32602, &error))),
    };
    if active.contains_key(&request_key) {
        return Some(Some(rpc_error(
            id,
            -32600,
            "A request with this ID is already in progress.",
        )));
    }
    let arguments = match params.get("arguments") {
        None => Map::new(),
        Some(Value::Object(arguments)) => arguments.clone(),
        Some(_) => {
            return Some(Some(rpc_result(
                id,
                tool_error("Tool `arguments` must be an object."),
            )))
        }
    };
    if let Some(unknown) = arguments
        .keys()
        .find(|key| !COMPLETION_ARGUMENTS.contains(&key.as_str()))
    {
        return Some(Some(rpc_result(
            id,
            tool_error(format!("Unsupported completion argument `{unknown}`.")),
        )));
    }
    if generation_busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Some(Some(rpc_result(
            id,
            tool_error("A local generation is already running."),
        )));
    }

    let (cancel_sender, cancel_receiver) = mpsc::channel();
    let admission = GenerationAdmission(Arc::clone(generation_busy));
    let worker_writer = Arc::clone(writer);
    let worker_finished = finished.clone();
    let worker_key = request_key.clone();
    let worker_id = id.clone();
    let worker_token = token.clone();
    let worker_arguments = Value::Object(arguments);
    let supports_structured_content = session.protocol_version == PROTOCOL_VERSION;
    let spawn = thread::Builder::new()
        .name("mcp-local-completion".to_string())
        .spawn(move || {
            let _admission = admission;
            let result = api::run_mcp_completion_with_control(
                &worker_arguments,
                cancel_receiver,
                |progress, message| {
                    if let Some(token) = &worker_token {
                        let notification = progress_notification(token.clone(), progress, message);
                        if let Err(error) = write_message(&worker_writer, &notification) {
                            eprintln!("Could not write MCP progress notification: {error}");
                        }
                    }
                },
            );
            let response = match result {
                Ok(result) => rpc_result(
                    worker_id,
                    completion_tool_success(result, supports_structured_content),
                ),
                Err(api::McpCompletionError::Cancelled) => {
                    rpc_error(worker_id, -32800, "Request cancelled.")
                }
                Err(api::McpCompletionError::Failed(error)) => {
                    rpc_result(worker_id, tool_error(error))
                }
            };
            drop(_admission);
            let _ = worker_finished.send(worker_key);
            if let Err(error) = write_message(&worker_writer, &response) {
                eprintln!("Could not write MCP completion response: {error}");
            }
        });
    match spawn {
        Ok(worker) => {
            active.insert(
                request_key,
                ActiveCompletion {
                    cancel: cancel_sender,
                    worker: Some(worker),
                },
            );
        }
        Err(error) => {
            return Some(Some(rpc_result(
                id,
                tool_error(format!("Could not start MCP completion worker: {error}")),
            )))
        }
    }
    Some(None)
}

fn read_frame(reader: &mut impl BufRead) -> io::Result<FrameRead> {
    let mut message = Vec::new();
    let mut oversized = false;
    loop {
        let (consumed, complete) = {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                if oversized {
                    return Ok(FrameRead::TooLarge);
                }
                return Ok(if message.is_empty() {
                    FrameRead::Eof
                } else {
                    FrameRead::Unterminated
                });
            }

            let newline = available.iter().position(|byte| *byte == b'\n');
            let consumed = newline.map_or(available.len(), |index| index + 1);
            let payload_len = consumed - usize::from(newline.is_some());
            if !oversized {
                if message.len().saturating_add(payload_len) > MAX_MCP_MESSAGE_BYTES {
                    oversized = true;
                } else {
                    message.extend_from_slice(&available[..payload_len]);
                }
            }
            (consumed, newline.is_some())
        };
        reader.consume(consumed);
        if complete {
            return Ok(if oversized {
                FrameRead::TooLarge
            } else {
                FrameRead::Message(message)
            });
        }
    }
}

fn handle_message(message: Value, session: &mut Session) -> Option<Value> {
    let Some(object) = message.as_object() else {
        return Some(rpc_error(Value::Null, -32600, "Invalid Request."));
    };
    let id = match object.get("id") {
        Some(id) if id.is_string() || id.is_number() => Some(id.clone()),
        Some(_) => return Some(rpc_error(Value::Null, -32600, "Invalid Request ID.")),
        None => None,
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(rpc_error(
            id.unwrap_or(Value::Null),
            -32600,
            "jsonrpc must be \"2.0\".",
        ));
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return Some(rpc_error(
            id.unwrap_or(Value::Null),
            -32600,
            "A method name is required.",
        ));
    };

    let Some(id) = id else {
        if method == "notifications/initialized" && session.initialize_responded {
            session.ready = true;
        }
        return None;
    };

    let params = match object.get("params") {
        None => Map::new(),
        Some(Value::Object(params)) => params.clone(),
        Some(_) => return Some(rpc_error(id, -32602, "params must be an object.")),
    };

    match method {
        "initialize" => initialize(id, &params, session),
        "ping" => Some(rpc_result(id, json!({}))),
        "tools/list" if session.ready => Some(rpc_result(
            id,
            json!({"tools": tool_definitions(&session.protocol_version)}),
        )),
        "tools/call" if session.ready => Some(rpc_result(
            id,
            call_tool_for_protocol(
                &params,
                session.protocol_version == PROTOCOL_VERSION,
            ),
        )),
        "tools/list" | "tools/call" => Some(rpc_error(
            id,
            -32002,
            "The MCP session is not initialized; complete initialize and notifications/initialized first.",
        )),
        _ => Some(rpc_error(id, -32601, "Method not found.")),
    }
}

fn initialize(id: Value, params: &Map<String, Value>, session: &mut Session) -> Option<Value> {
    if session.initialize_responded {
        return Some(rpc_error(
            id,
            -32600,
            "The MCP session is already initialized.",
        ));
    }
    let Some(requested_version) = params.get("protocolVersion").and_then(Value::as_str) else {
        return Some(rpc_error(
            id,
            -32602,
            "initialize.params.protocolVersion must be a string.",
        ));
    };
    if params
        .get("capabilities")
        .and_then(Value::as_object)
        .is_none()
    {
        return Some(rpc_error(
            id,
            -32602,
            "initialize.params.capabilities must be an object.",
        ));
    }
    if params
        .get("clientInfo")
        .and_then(Value::as_object)
        .is_none()
    {
        return Some(rpc_error(
            id,
            -32602,
            "initialize.params.clientInfo must be an object.",
        ));
    }

    let negotiated_version = match requested_version {
        PROTOCOL_VERSION => PROTOCOL_VERSION,
        LEGACY_PROTOCOL_VERSION => LEGACY_PROTOCOL_VERSION,
        _ => PROTOCOL_VERSION,
    };
    session.initialize_responded = true;
    session.protocol_version = negotiated_version.to_string();
    Some(rpc_result(
        id,
        json!({
            "protocolVersion": negotiated_version,
            "capabilities": {"tools": {}},
            "serverInfo": {
                "name": "stanbeyond-ai-appliance",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": "Local-only stdio MCP server. It reports fresh read-only host capability observations (not a performance benchmark or model/runtime compatibility result), lists the app-managed model library and bounded GGUF discovery on already-mounted user-media drives, inspects bounded GGUF metadata at an explicitly supplied local path, and runs bounded stateless completions. Discovery skips symlinks and reports scan limits. No model files are copied or downloaded."
        }),
    ))
}

/// The experimental-pillar options for `complete_local_model`, kept as
/// a separate `json!` literal so the tool definition stays below the
/// macro recursion limit. Merged into the tool's input schema by
/// `tool_definitions`.
fn pillar_completion_properties() -> serde_json::Map<String, Value> {
    json!({
        "speculative": {"type": "string", "enum": ["none", "ngram-simple", "draft-simple", "draft-mtp", "draft-eagle3"], "description": "Speculative decoding mode. Default none. Draft modes need draft_model; draft-mtp and draft-eagle3 need a matching MTP/EAGLE3 draft-head file."},
        "draft_model": {"type": "string", "description": "Draft model GGUF path for draft-based speculative modes. Must be a smaller same-vocabulary GGUF."},
        "draft_n_max": {"type": "integer", "minimum": 1, "maximum": 16, "description": "Tokens drafted per speculative step. Default 3."},
        "grammar_file": {"type": "string", "description": "BNF grammar file for constrained decoding (--grammar-file). At most 64 KiB."},
        "direct_io": {"type": "boolean", "description": "Request Direct I/O layer streaming (--load-mode dio). Only sent when the read-only O_DIRECT probe succeeds for the model file."},
        "control_vector": {"type": "string", "description": "Activation-steering vector file (GGUF)."},
        "control_vector_scale": {"type": "number", "minimum": 0, "maximum": 10, "description": "Optional scale for the control vector; sends --control-vector-scaled FILE:SCALE."},
        "override_tensor": {"type": "string", "description": "Static tensor placement (--override-tensor <pattern>=<buffer type>,...). The buffer type must be a name the backend enumerates, for example CPU."},
        "cpu_moe": {"type": "boolean", "description": "Keep all MoE expert weights on the CPU (--cpu-moe)."},
        "n_cpu_moe": {"type": "integer", "minimum": 0, "maximum": 999, "description": "Keep the MoE weights of the first N layers on the CPU (--n-cpu-moe)."},
        "moe_cache_mib": {"type": "integer", "minimum": 0, "maximum": 65536, "description": "GPU cache size in MiB for CPU-kept MoE experts (--moe-cache-mib)."},
        "moe_cache_cpu_share": {"type": "number", "minimum": 0, "maximum": 1, "description": "Share of MoE cache misses the CPU computes from host experts (--moe-cache-cpu-share)."},
        "lora": {"type": "string", "description": "LoRA adapter file (GGUF, same-base only)."},
        "lora_scale": {"type": "number", "minimum": 0, "maximum": 10, "description": "Optional scale for the LoRA adapter; sends --lora-scaled FILE:SCALE."},
        "rpc_servers": {"type": "string", "description": "Explicitly paired wired RPC workers (--rpc host:port,...; at most 8). Generic Wi-Fi/RPC clustering is not supported."}
    })
    .as_object()
    .expect("pillar completion properties literal is an object")
    .clone()
}

fn tool_definitions(protocol_version: &str) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "list_local_models",
            "description": "List direct GGUF files in the app-managed model library. Models on mounted drives are not copied into this library; use list_mounted_models to discover their existing paths for in-place completion.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "inspect_local_model",
            "description": "Read the bounded GGUF header, selected metadata, and tensor descriptor type counts from an existing local GGUF path, plus the import-time topology report (layers, heads, MoE expert estimate, tensor-type counts, data-section alignment, and the Direct I/O probe result). This does not read tensor weights or establish runtime compatibility, fit, quality, or speed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "model": {"type": "string", "description": "Existing local .gguf file path; mounted-drive files are inspected in place."}
                },
                "required": ["model"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "complete_local_model",
            "description": "Run one bounded, stateless completion with an existing local GGUF path. If the request supplies _meta.progressToken, the stdio server sends MCP progress notifications reporting cumulative output bytes (not tokens); notifications/cancelled stops the active generation through the existing backend stop path. The result includes machine-readable cache/context policy status distinguishing requested settings, backend expressibility, unsupported settings, and runtime behavior that remains unknown. Mounted-drive paths are used in place. Optional response_format supports text, JSON object, or strict JSON Schema output; JSON-constrained requests are rejected before generation if automatic routing selects Cera 0.7.5. llama.cpp supports only its JSON-schema converter subset. The server does not download weights or retain conversation history. The configured backend keeps llama.cpp as the default/fallback; Cera is used only when the application was built with its opt-in feature and the model passes its metadata gate. Optional generation controls (gpu_layers, micro_batch, flash_attention, cache_type_k/v, safe_cache_types, cache_reuse, slot_save_path) are requests to the runtime, not guarantees; cache_reuse and slot_save_path are llama-server-only settings and are never passed to the llama-cli subprocess. The chosen context backend (Q4 KV cache or fixed-size .clm recurrent state) is reported in the cache/context policy. Optional experimental pillar options (speculative, draft_model, draft_n_max, grammar_file, direct_io, control_vector, control_vector_scale, override_tensor, cpu_moe, n_cpu_moe, moe_cache_mib, moe_cache_cpu_share, lora, lora_scale, rpc_servers) are off by default and individually toggleable; each maps to a flag verified against the pinned llama.cpp v1.1.0 CLI, and if the backend rejects a pillar flag the run is retried once without any pillar option. Direct I/O is only requested when the read-only O_DIRECT probe succeeds for the model file. RPC workers must be explicitly paired wired workers; generic Wi-Fi/RPC clustering is not supported.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "model": {"type": "string", "description": "Existing local GGUF file path."},
                    "prompt": {"type": "string", "description": "Prompt text; maximum 16384 UTF-8 bytes."},
                    "max_tokens": {"type": "integer", "minimum": 1, "maximum": 512},
                    "threads": {"type": "integer", "minimum": 1, "maximum": 64},
                    "context_size": {"type": "integer", "minimum": 512, "maximum": 32768},
                    "temperature": {"type": "number", "minimum": 0, "maximum": 2},
                    "top_p": {"type": "number", "minimum": 0.01, "maximum": 1},
                    "top_k": {"type": "integer", "minimum": 1, "maximum": 1000},
                    "gpu_layers": {"type": "integer", "minimum": 0, "maximum": 99, "description": "GPU layers requested from llama.cpp (0 = CPU only). A request, not a guarantee."},
                    "micro_batch": {"type": "integer", "enum": [64, 128], "description": "Physical micro-batch requested (--ub)."},
                    "flash_attention": {"type": "boolean", "description": "Flash attention requested (-fa on/off)."},
                    "cache_type_k": {"type": "string", "description": "K cache type requested (--cache-type-k). Default iq4_nl."},
                    "cache_type_v": {"type": "string", "description": "V cache type requested (--cache-type-v). Default q4_0."},
                    "safe_cache_types": {"type": "boolean", "description": "When true, use the safe q4_0/q4_0 KV pair instead of the requested pair."},
                    "cache_reuse": {"type": "integer", "minimum": 0, "maximum": 65536, "description": "Prompt-cache reuse chunk size. llama-server-only; held, never passed to llama-cli."},
                    "slot_save_path": {"type": "string", "description": "Context-state directory under the user's home folder; blank means the default. Never a system path."},
                    "response_format": {
                        "type": "object",
                        "description": "Optional structured output request. JSON Schema is limited to 8192 serialized bytes; llama.cpp supports its converter subset, and automatic Cera routing rejects constrained output before generation.",
                        "properties": {
                            "type": {"type": "string", "enum": ["text", "json_object", "json_schema"]},
                            "json_schema": {
                                "type": "object",
                                "properties": {
                                    "name": {"type": "string", "minLength": 1},
                                    "strict": {"type": "boolean", "enum": [true]},
                                    "schema": {"type": "object"}
                                },
                                "required": ["name", "schema"]
                            }
                        },
                        "required": ["type"]
                    }
                },
                "required": ["model", "prompt"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_host_capabilities",
            "description": "Return a fresh, read-only snapshot of the host running this application, using the same probes and response as GET /v1/capabilities. These observations are not a performance benchmark or a model/runtime compatibility result, and do not establish memory fit, output quality, or speed. Unknown probe values remain unknown. No model weights are read or loaded; Vulkan enumeration submits no compute work and the io_uring probe submits no I/O.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_target_model_profiles",
            "description": "List the built-in target model profile catalog, matching GET /v1/profiles. This is static profile metadata only: it does not establish checkpoint availability, runtime compatibility, memory or device fit, correctness, or speed, and it does not load or download model weights.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_mounted_models",
            "description": "Discover regular GGUF files within bounded depth on already-mounted /dev block-device filesystems beneath /media, /mnt, or /run/media. Returns each existing local path for in-place selection. The scan skips symlinks and nested filesystems with a different device ID, reads metadata only, does not open model weights, and reports whether limits or filesystem errors made the result incomplete.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_sd_devices",
            "description": "List enumerated whole-disk block devices with their SD-format eligibility verdicts. Read-only: this tool never formats anything. Only a device the eligibility gate passes is eligible; the internal eMMC (/dev/mmcblk0), USB disks, NVMe drives, partitions, mounted devices, and partitioned cards are always listed as ineligible with reasons. Use format_sd_card_for_swap to format an eligible device.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "format_sd_card_for_swap",
            "description": "Format ONE eligible removable microSD card as raw-block swap (wipefs + mkswap, no filesystem), then verify with blkid and ask the tiered-swap service to pick it up at priority 10. DESTROYS ALL DATA on the selected card. Requires the exact device path of a gate-eligible device (see list_sd_devices) and confirm exactly \"FORMAT\". Refuses the internal eMMC, USB/NVMe disks, partitions, mounted devices, and partitioned cards, and refuses without the confirm token. Never formats on insert or boot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "device": {"type": "string", "description": "Exact device path of an eligible SD card, e.g. \"/dev/mmcblk1\"."},
                    "confirm": {"type": "string", "description": "Must be exactly \"FORMAT\"."}
                },
                "required": ["device", "confirm"],
                "additionalProperties": false
            }
        }),
    ];
    // tools[2] is complete_local_model: add the pillar options to its
    // input schema (kept in a separate literal above for the macro
    // recursion limit).
    if let Some(properties) = tools[2]
        .pointer_mut("/inputSchema/properties")
        .and_then(Value::as_object_mut)
    {
        properties.extend(pillar_completion_properties());
    }
    if protocol_version == PROTOCOL_VERSION {
        tools[2]["outputSchema"] = json!({
            "type": "object",
            "properties": {
                "text": {"type": "string"},
                "cache_context_policy": {"type": "object"}
            },
            "required": ["text", "cache_context_policy"],
            "additionalProperties": false
        });
        tools[4]["outputSchema"] = json!({
            "type": "object",
            "properties": {
                "object": {"type": "string", "const": "target_model_profiles"},
                "scope": {"type": "string"},
                "data": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "display_name": {"type": "string"},
                            "canonical_checkpoint": {"type": "string"},
                            "preferred_gguf_repository": {
                                "anyOf": [{"type": "string"}, {"type": "null"}]
                            },
                            "hub_search_query": {"type": "string"},
                            "license": {"type": "string"},
                            "runtime_gate": {
                                "type": "string",
                                "enum": ["runtime_code_present_unverified", "metadata_only", "ambiguous_target", "rolling_discovery"]
                            },
                            "gate_note": {"type": "string"},
                            "quantization_preference": {"type": "string"}
                        },
                        "required": ["id", "display_name", "canonical_checkpoint", "preferred_gguf_repository", "hub_search_query", "license", "runtime_gate", "gate_note", "quantization_preference"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["object", "scope", "data"],
            "additionalProperties": false
        });
        tools[5]["outputSchema"] = json!({
            "type": "object",
            "properties": {
                "object": {"type": "string", "const": "mounted_model_discovery"},
                "scope": {"type": "string"},
                "limits": {"type": "object"},
                "scan": {"type": "object"},
                "data": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "filename": {"type": "string"},
                            "size_bytes": {"type": "integer", "minimum": 0}
                        },
                        "required": ["id", "filename", "size_bytes"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["object", "scope", "limits", "scan", "data"],
            "additionalProperties": false
        });
    }
    tools
}

#[cfg(test)]
fn call_tool(params: &Map<String, Value>) -> Value {
    call_tool_for_protocol(params, true)
}

fn call_tool_for_protocol(params: &Map<String, Value>, supports_structured_content: bool) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return tool_error("tools/call requires a string `name`.");
    };
    let arguments = match params.get("arguments") {
        None => Map::new(),
        Some(Value::Object(arguments)) => arguments.clone(),
        Some(_) => return tool_error("Tool `arguments` must be an object."),
    };

    match name {
        "list_local_models" => {
            if !arguments.is_empty() {
                return tool_error("list_local_models does not accept arguments.");
            }
            match api::list_models_response() {
                Ok(response) => {
                    let models = response.get("data").cloned().unwrap_or_else(|| json!([]));
                    tool_success(models.to_string())
                }
                Err(error) => tool_error(error),
            }
        }
        "list_mounted_models" => {
            if !arguments.is_empty() {
                return tool_error("list_mounted_models does not accept arguments.");
            }
            structured_tool_success(
                api::mounted_model_discovery_response(),
                supports_structured_content,
            )
        }
        "list_sd_devices" => {
            if !arguments.is_empty() {
                return tool_error("list_sd_devices does not accept arguments.");
            }
            structured_tool_success(api::sd_devices_response(), supports_structured_content)
        }
        "format_sd_card_for_swap" => {
            if let Some(unknown) = arguments
                .keys()
                .find(|key| key.as_str() != "device" && key.as_str() != "confirm")
            {
                return tool_error(format!(
                    "Unsupported format_sd_card_for_swap argument `{unknown}`."
                ));
            }
            let Some(device) = arguments.get("device").and_then(Value::as_str) else {
                return tool_error(
                    "format_sd_card_for_swap requires a string `device` path, e.g. \"/dev/mmcblk1\".",
                );
            };
            let Some(confirm) = arguments.get("confirm").and_then(Value::as_str) else {
                return tool_error(
                    "format_sd_card_for_swap requires `confirm` to be exactly \"FORMAT\".",
                );
            };
            match sd_format::format_sd_card(device, confirm) {
                Ok(report) => structured_tool_success(
                    json!({
                        "device": report.device,
                        "formatted": true,
                        "swap_signature_verified": report.swap_signature_verified,
                        "swap_active_after": report.swap_active_after,
                        "steps": report.steps
                    }),
                    supports_structured_content,
                ),
                Err(error) => tool_error(error),
            }
        }
        "get_host_capabilities" => {
            if !arguments.is_empty() {
                return tool_error("get_host_capabilities does not accept arguments.");
            }
            let snapshot = crate::hardware::detect();
            tool_success(api::host_capabilities_response(&snapshot).to_string())
        }
        "list_target_model_profiles" => {
            if !arguments.is_empty() {
                return tool_error("list_target_model_profiles does not accept arguments.");
            }
            structured_tool_success(
                api::target_model_profiles_response(),
                supports_structured_content,
            )
        }
        "inspect_local_model" => {
            if let Some(unknown) = arguments.keys().find(|key| key.as_str() != "model") {
                return tool_error(format!("Unsupported inspection argument `{unknown}`."));
            }
            let Some(model) = arguments.get("model").and_then(Value::as_str) else {
                return tool_error("inspect_local_model requires a string `model` path.");
            };
            match api::inspect_model_path(model) {
                Ok(inspection) => tool_success(inspection.to_string()),
                Err(error) => tool_error(error),
            }
        }
        "complete_local_model" => {
            if let Some(unknown) = arguments
                .keys()
                .find(|key| !COMPLETION_ARGUMENTS.contains(&key.as_str()))
            {
                return tool_error(format!("Unsupported completion argument `{unknown}`."));
            }
            match api::run_mcp_completion(&Value::Object(arguments)) {
                Ok(result) => completion_tool_success(result, supports_structured_content),
                Err(error) => tool_error(error),
            }
        }
        _ => tool_error(format!("Unknown tool `{name}`.")),
    }
}

fn structured_tool_success(value: Value, supports_structured_content: bool) -> Value {
    let text = value.to_string();
    if supports_structured_content {
        json!({
            "content": [{"type": "text", "text": text}],
            "structuredContent": value,
            "isError": false
        })
    } else {
        tool_success(text)
    }
}

fn completion_tool_success(
    result: api::McpCompletionResult,
    supports_structured_content: bool,
) -> Value {
    if supports_structured_content {
        let structured_text = result.text.clone();
        json!({
            "content": [{"type": "text", "text": result.text}],
            "structuredContent": {
                "text": structured_text,
                "cache_context_policy": result.cache_context_policy
            },
            "isError": false
        })
    } else {
        json!({
            "content": [
                {"type": "text", "text": result.text},
                {"type": "text", "text": result.cache_context_policy.to_string()}
            ],
            "isError": false
        })
    }
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_success(text: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}], "isError": false})
}

fn tool_error(message: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": message.into()}], "isError": true})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn initialize_only(session: &mut Session) -> Value {
        handle_message(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "test-client", "version": "1.0"}
                }
            }),
            session,
        )
        .unwrap()
    }

    fn initialize_session(session: &mut Session) -> Value {
        let response = initialize_only(session);
        handle_message(
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            session,
        );
        response
    }

    fn append_gguf_key(bytes: &mut Vec<u8>, key: &str) {
        bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(key.as_bytes());
    }

    fn append_gguf_string_entry(bytes: &mut Vec<u8>, key: &str, value: &str) {
        append_gguf_key(bytes, key);
        bytes.extend_from_slice(&8_u32.to_le_bytes());
        bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
        bytes.extend_from_slice(value.as_bytes());
    }

    fn append_gguf_u32_entry(bytes: &mut Vec<u8>, key: &str, value: u32) {
        append_gguf_key(bytes, key);
        bytes.extend_from_slice(&4_u32.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn gguf_with_estimate_metadata() -> Vec<u8> {
        let mut bytes = b"GGUF".to_vec();
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&6_u64.to_le_bytes());
        append_gguf_string_entry(&mut bytes, "general.architecture", "llama");
        append_gguf_u32_entry(&mut bytes, "llama.context_length", 8192);
        append_gguf_u32_entry(&mut bytes, "llama.embedding_length", 4096);
        append_gguf_u32_entry(&mut bytes, "llama.block_count", 32);
        append_gguf_u32_entry(&mut bytes, "llama.attention.head_count", 32);
        append_gguf_u32_entry(&mut bytes, "llama.attention.head_count_kv", 8);
        bytes
    }

    #[test]
    fn initialize_negotiates_stdio_mcp_capabilities() {
        let mut session = Session::default();
        let response = initialize_session(&mut session);
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(response["result"]["capabilities"]["tools"], json!({}));
        assert!(session.ready);
    }

    #[test]
    fn completion_progress_uses_the_client_token_and_counts_output_bytes() {
        let params = Map::from_iter([(
            "_meta".to_string(),
            json!({"progressToken": "completion-7"}),
        )]);
        let token = progress_token(&params).unwrap().unwrap();
        let notification =
            progress_notification(token.clone(), 4096, "Generating local completion.");

        assert_eq!(notification["jsonrpc"], "2.0");
        assert_eq!(notification["method"], "notifications/progress");
        assert_eq!(notification["params"]["progressToken"], token);
        assert_eq!(notification["params"]["progress"], 4096);
        assert!(notification.get("id").is_none());
        assert!(progress_token(&Map::from_iter([(
            "_meta".to_string(),
            json!({"progressToken": true}),
        )]))
        .is_err());
    }

    #[test]
    fn cancellation_notification_targets_only_the_matching_active_request_id() {
        let (cancel_sender, cancel_receiver) = mpsc::channel();
        let mut active = HashMap::new();
        active.insert(
            request_id_key(&json!(27)).unwrap(),
            ActiveCompletion {
                cancel: cancel_sender,
                worker: None,
            },
        );

        assert!(handle_cancel_notification(
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": "27", "reason": "user stopped"}
            }),
            &active,
        ));
        assert!(matches!(
            cancel_receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        assert!(handle_cancel_notification(
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": 27}
            }),
            &active,
        ));
        assert_eq!(cancel_receiver.try_recv(), Ok(()));
    }

    #[test]
    fn complete_tool_requests_are_async_only_after_session_initialization() {
        let request = json!({
            "jsonrpc": "2.0",
            "id": "completion-1",
            "method": "tools/call",
            "params": {
                "name": "complete_local_model",
                "arguments": {"model": "local.gguf", "prompt": "hello"},
                "_meta": {"progressToken": 99}
            }
        });
        let mut session = Session::default();
        assert!(async_completion_request(&request, &session).is_none());
        initialize_session(&mut session);

        let (id, params) = async_completion_request(&request, &session).unwrap();
        assert_eq!(id, "completion-1");
        assert_eq!(params["name"], "complete_local_model");
        assert_eq!(progress_token(&params).unwrap(), Some(json!(99)));
    }

    #[test]
    fn tool_discovery_exposes_host_capabilities_local_models_and_target_profiles() {
        let mut session = Session::default();
        initialize_session(&mut session);
        let response = handle_message(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            &mut session,
        )
        .unwrap();
        let tools = response["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 8);
        assert_eq!(tools[0]["name"], "list_local_models");
        assert_eq!(tools[1]["name"], "inspect_local_model");
        assert_eq!(tools[1]["inputSchema"]["required"], json!(["model"]));
        assert_eq!(tools[2]["name"], "complete_local_model");
        assert_eq!(
            tools[2]["inputSchema"]["properties"]["prompt"]["type"],
            "string"
        );
        assert_eq!(
            tools[2]["inputSchema"]["properties"]["max_tokens"]["maximum"],
            512
        );
        assert_eq!(
            tools[2]["inputSchema"]["properties"]["response_format"]["type"],
            "object"
        );
        assert_eq!(
            tools[2]["inputSchema"]["properties"]["response_format"]["properties"]["type"]["enum"],
            json!(["text", "json_object", "json_schema"])
        );
        assert_eq!(tools[2]["outputSchema"]["type"], "object");
        assert_eq!(
            tools[2]["outputSchema"]["required"],
            json!(["text", "cache_context_policy"])
        );
        assert_eq!(tools[3]["name"], "get_host_capabilities");
        assert_eq!(tools[3]["inputSchema"]["properties"], json!({}));
        let description = tools[3]["description"].as_str().unwrap();
        assert!(description.contains("not a performance benchmark"));
        assert!(description.contains("model/runtime compatibility result"));
        assert!(description.contains("Unknown probe values remain unknown"));
        assert_eq!(tools[4]["name"], "list_target_model_profiles");
        assert_eq!(tools[4]["inputSchema"]["properties"], json!({}));
        assert_eq!(
            tools[4]["outputSchema"]["properties"]["object"]["const"],
            "target_model_profiles"
        );
        let profile_description = tools[4]["description"].as_str().unwrap();
        assert!(profile_description.contains("runtime compatibility"));
        assert!(profile_description.contains("does not load or download model weights"));
        assert_eq!(tools[5]["name"], "list_mounted_models");
        assert_eq!(tools[5]["inputSchema"]["properties"], json!({}));
        assert_eq!(
            tools[5]["outputSchema"]["properties"]["object"]["const"],
            "mounted_model_discovery"
        );
        assert_eq!(tools[6]["name"], "list_sd_devices");
        assert_eq!(tools[6]["inputSchema"]["properties"], json!({}));
        let sd_description = tools[6]["description"].as_str().unwrap();
        assert!(sd_description.contains("never formats anything"));
        assert!(sd_description.contains("/dev/mmcblk0"));
        assert_eq!(tools[7]["name"], "format_sd_card_for_swap");
        assert_eq!(
            tools[7]["inputSchema"]["required"],
            json!(["device", "confirm"])
        );
        let format_description = tools[7]["description"].as_str().unwrap();
        assert!(format_description.contains("DESTROYS ALL DATA"));
        assert!(format_description.contains("\"FORMAT\""));
    }

    #[test]
    fn legacy_mcp_tool_schema_omits_new_protocol_output_schema() {
        let tools = tool_definitions(LEGACY_PROTOCOL_VERSION);
        assert!(tools[2].get("outputSchema").is_none());
        assert!(tools[4].get("outputSchema").is_none());
    }

    #[test]
    fn mounted_models_tool_returns_structured_or_legacy_discovery_and_rejects_arguments() {
        let params = Map::from_iter([
            ("name".to_string(), json!("list_mounted_models")),
            ("arguments".to_string(), json!({})),
        ]);
        let structured = call_tool_for_protocol(&params, true);
        assert_eq!(structured["isError"], false);
        assert_eq!(
            structured["structuredContent"]["object"],
            "mounted_model_discovery"
        );
        assert!(structured["structuredContent"]["scan"]["incomplete"].is_boolean());
        assert!(
            structured["structuredContent"]["data"]
                .as_array()
                .unwrap()
                .len()
                <= crate::model_library::MOUNTED_MODEL_MAX_RESULTS
        );

        let legacy = call_tool_for_protocol(&params, false);
        assert_eq!(legacy["isError"], false);
        assert!(legacy.get("structuredContent").is_none());
        let legacy_output: Value =
            serde_json::from_str(legacy["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(legacy_output["object"], "mounted_model_discovery");

        let invalid = call_tool_for_protocol(
            &Map::from_iter([
                ("name".to_string(), json!("list_mounted_models")),
                ("arguments".to_string(), json!({"root": "/tmp"})),
            ]),
            true,
        );
        assert_eq!(invalid["isError"], true);
        assert!(invalid["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("does not accept arguments"));
    }

    #[test]
    fn sd_format_tool_refuses_without_exact_confirm_and_unknown_arguments() {
        // Wrong confirm token: refused before any device is touched.
        let wrong_confirm = call_tool_for_protocol(
            &Map::from_iter([
                ("name".to_string(), json!("format_sd_card_for_swap")),
                (
                    "arguments".to_string(),
                    json!({"device": "/dev/mmcblk1", "confirm": "yes"}),
                ),
            ]),
            true,
        );
        assert_eq!(wrong_confirm["isError"], true);
        assert!(wrong_confirm["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("confirmation token"));

        // Unknown argument: rejected by dispatch, never reaches the action.
        let unknown_arg = call_tool_for_protocol(
            &Map::from_iter([
                ("name".to_string(), json!("format_sd_card_for_swap")),
                (
                    "arguments".to_string(),
                    json!({"device": "/dev/mmcblk1", "confirm": "FORMAT", "force": true}),
                ),
            ]),
            true,
        );
        assert_eq!(unknown_arg["isError"], true);
        assert!(unknown_arg["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Unsupported format_sd_card_for_swap argument"));

        // The list tool takes no arguments and never formats.
        let list = call_tool_for_protocol(
            &Map::from_iter([
                ("name".to_string(), json!("list_sd_devices")),
                ("arguments".to_string(), json!({})),
            ]),
            true,
        );
        assert_eq!(list["isError"], false);
        assert_eq!(list["structuredContent"]["object"], "sd_devices");
    }

    #[test]
    fn target_profiles_tool_returns_the_catalog_as_structured_data_and_rejects_arguments() {
        let response = call_tool_for_protocol(
            &Map::from_iter([
                ("name".to_string(), json!("list_target_model_profiles")),
                ("arguments".to_string(), json!({})),
            ]),
            true,
        );
        assert_eq!(response["isError"], false);
        let output = &response["structuredContent"];
        assert_eq!(output["object"], "target_model_profiles");
        assert_eq!(
            output["data"].as_array().unwrap().len(),
            crate::model_profiles::TARGET_MODEL_PROFILES.len()
        );
        assert_eq!(output["data"][0]["id"], "gemma-4-26b-a4b");
        assert!(output["scope"].as_str().unwrap().contains("correctness"));
        let text_output: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text_output, *output);

        let legacy = call_tool_for_protocol(
            &Map::from_iter([
                ("name".to_string(), json!("list_target_model_profiles")),
                ("arguments".to_string(), json!({})),
            ]),
            false,
        );
        assert_eq!(legacy["isError"], false);
        assert!(legacy.get("structuredContent").is_none());
        assert_eq!(
            serde_json::from_str::<Value>(legacy["content"][0]["text"].as_str().unwrap()).unwrap(),
            *output
        );

        let with_arguments = call_tool_for_protocol(
            &Map::from_iter([
                ("name".to_string(), json!("list_target_model_profiles")),
                ("arguments".to_string(), json!({"filter": "qwen"})),
            ]),
            true,
        );
        assert_eq!(with_arguments["isError"], true);
        assert!(with_arguments["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("does not accept arguments"));
    }

    #[test]
    fn completion_policy_is_structured_for_current_protocol_and_text_compatible_for_legacy() {
        let policy = json!({
            "object": "cache_context_policy",
            "backend": {"name": "llama.cpp"},
            "unknown": ["effective behavior is unobserved"]
        });
        let current = completion_tool_success(
            api::McpCompletionResult {
                text: "generated answer".to_string(),
                cache_context_policy: policy.clone(),
            },
            true,
        );
        assert_eq!(current["isError"], false);
        assert_eq!(current["content"][0]["text"], "generated answer");
        assert_eq!(current["structuredContent"]["text"], "generated answer");
        assert_eq!(current["structuredContent"]["cache_context_policy"], policy);

        let legacy = completion_tool_success(
            api::McpCompletionResult {
                text: "generated answer".to_string(),
                cache_context_policy: policy.clone(),
            },
            false,
        );
        assert_eq!(legacy["isError"], false);
        assert_eq!(legacy["content"][0]["text"], "generated answer");
        assert_eq!(
            serde_json::from_str::<Value>(legacy["content"][1]["text"].as_str().unwrap()).unwrap(),
            policy
        );
    }

    #[test]
    fn host_capabilities_tool_returns_fresh_observations_and_rejects_arguments() {
        let response = call_tool(&Map::from_iter([
            ("name".to_string(), json!("get_host_capabilities")),
            ("arguments".to_string(), json!({})),
        ]));
        assert_eq!(response["isError"], false);
        let output: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(output["object"], "host_capabilities");
        assert!(output["host"]["cpu"]["logical_cores"].is_number());
        assert!(output["host"]["graphics"]["vulkan_devices"].is_array());
        assert!(output["host"]["storage"]["block_devices"].is_array());
        assert!(output["scope"]
            .as_str()
            .unwrap()
            .contains("not a performance benchmark or a model/runtime compatibility result"));
        assert!(output["scope"]
            .as_str()
            .unwrap()
            .contains("No model weights are read or loaded"));

        let with_arguments = call_tool(&Map::from_iter([
            ("name".to_string(), json!("get_host_capabilities")),
            ("arguments".to_string(), json!({"target": "N4000"})),
        ]));
        assert_eq!(with_arguments["isError"], true);
        assert!(with_arguments["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("does not accept arguments"));
    }

    #[test]
    fn inspection_tool_returns_bounded_header_and_explicit_scope_caveat() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "stanbeyond-mcp-inspect-{}-{unique}.GGUF",
            std::process::id()
        ));
        let mut bytes = b"GGUF".to_vec();
        bytes.extend_from_slice(&3_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        bytes.extend_from_slice(&0_u64.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();

        let response = call_tool(&Map::from_iter([
            ("name".to_string(), json!("inspect_local_model")),
            (
                "arguments".to_string(),
                json!({"model": path.to_string_lossy().to_string()}),
            ),
        ]));
        let output: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(response["isError"], false);
        assert_eq!(output["header"]["version"], 3);
        assert_eq!(output["header"]["tensor_count"], 0);
        assert_eq!(output["tensor_type_counts"], json!([]));
        assert!(output["scope"]
            .as_str()
            .unwrap()
            .contains("does not prove runtime compatibility"));
        assert_eq!(
            output["memory_estimate"]["kv_cache_payload"]["status"],
            "unknown"
        );
        assert_eq!(
            output["memory_estimate"]["resident_memory"]["status"],
            "unknown"
        );
        assert!(output.get("path").is_none());
    }

    #[test]
    fn inspection_tool_returns_nominal_kv_estimates_separate_from_disk_and_resident_memory() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "stanbeyond-mcp-estimate-{}-{unique}.gguf",
            std::process::id()
        ));
        let bytes = gguf_with_estimate_metadata();
        let file_size_bytes = bytes.len() as u64;
        std::fs::write(&path, bytes).unwrap();

        let response = call_tool(&Map::from_iter([
            ("name".to_string(), json!("inspect_local_model")),
            (
                "arguments".to_string(),
                json!({"model": path.to_string_lossy().to_string()}),
            ),
        ]));
        let output: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(response["isError"], false);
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
    fn inspection_tool_rejects_non_gguf_paths_missing_files_and_unknown_arguments() {
        let non_gguf = call_tool(&Map::from_iter([
            ("name".to_string(), json!("inspect_local_model")),
            (
                "arguments".to_string(),
                json!({"model": "/tmp/not-a-model.txt"}),
            ),
        ]));
        assert_eq!(non_gguf["isError"], true);
        assert!(non_gguf["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(".gguf"));

        let missing = call_tool(&Map::from_iter([
            ("name".to_string(), json!("inspect_local_model")),
            (
                "arguments".to_string(),
                json!({"model": "/tmp/missing-model.gguf"}),
            ),
        ]));
        assert_eq!(missing["isError"], true);

        let unknown_argument = call_tool(&Map::from_iter([
            ("name".to_string(), json!("inspect_local_model")),
            (
                "arguments".to_string(),
                json!({"model": "model.gguf", "load_weights": true}),
            ),
        ]));
        assert_eq!(unknown_argument["isError"], true);
        assert!(unknown_argument["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Unsupported inspection argument"));
    }

    #[cfg(unix)]
    #[test]
    fn inspection_tool_rejects_fifo_without_waiting_for_a_writer() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "stanbeyond-mcp-inspect-{}-{unique}.gguf",
            std::process::id()
        ));
        let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: c_path is NUL-terminated and points to a unique test path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);

        let response = call_tool(&Map::from_iter([
            ("name".to_string(), json!("inspect_local_model")),
            (
                "arguments".to_string(),
                json!({"model": path.to_string_lossy().to_string()}),
            ),
        ]));
        let _ = std::fs::remove_file(&path);

        assert_eq!(response["isError"], true);
        assert!(response["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("regular local GGUF file"));
    }

    #[test]
    fn tools_are_unavailable_until_the_initialized_notification() {
        let mut session = Session::default();
        let _ = initialize_only(&mut session);
        assert!(session.initialize_responded);
        assert!(!session.ready);
        let response = handle_message(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            &mut session,
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32002);
        assert!(handle_message(
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            &mut session,
        )
        .is_none());
        assert!(session.ready);
    }

    #[test]
    fn unknown_tools_and_arguments_return_tool_errors() {
        let mut session = Session::default();
        initialize_session(&mut session);
        let unknown = handle_message(
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "not_a_tool", "arguments": {}}
            }),
            &mut session,
        )
        .unwrap();
        assert!(unknown["result"]["isError"].as_bool().unwrap());
        let bad_arguments = handle_message(
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "complete_local_model",
                    "arguments": {"model": "x.gguf", "prompt": "hello", "extra": true}
                }
            }),
            &mut session,
        )
        .unwrap();
        assert!(bad_arguments["result"]["isError"].as_bool().unwrap());
        assert!(bad_arguments["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Unsupported completion argument"));
        let missing_prompt = handle_message(
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "complete_local_model",
                    "arguments": {"model": "x.gguf"}
                }
            }),
            &mut session,
        )
        .unwrap();
        assert!(missing_prompt["result"]["isError"].as_bool().unwrap());
        assert!(missing_prompt["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("prompt"));

        let invalid_response_format = handle_message(
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "complete_local_model",
                    "arguments": {
                        "model": "unused.gguf",
                        "prompt": "Return JSON.",
                        "response_format": {
                            "type": "json_schema",
                            "json_schema": {
                                "name": "example",
                                "strict": false,
                                "schema": {"type": "object"}
                            }
                        }
                    }
                }
            }),
            &mut session,
        )
        .unwrap();
        let message = invalid_response_format["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert_eq!(invalid_response_format["result"]["isError"], true);
        assert!(message.contains("Only strict JSON Schema"));
        assert!(!message.contains("Unsupported completion argument"));
    }

    #[test]
    fn stdio_frames_are_bounded_and_newline_terminated() {
        let mut valid = Cursor::new(b"{}\n".to_vec());
        assert!(matches!(
            read_frame(&mut valid).unwrap(),
            FrameRead::Message(_)
        ));

        let mut too_large_bytes = vec![b'x'; MAX_MCP_MESSAGE_BYTES + 1];
        too_large_bytes.push(b'\n');
        let mut too_large = Cursor::new(too_large_bytes);
        assert!(matches!(
            read_frame(&mut too_large).unwrap(),
            FrameRead::TooLarge
        ));

        let mut unterminated = Cursor::new(b"{}".to_vec());
        assert!(matches!(
            read_frame(&mut unterminated).unwrap(),
            FrameRead::Unterminated
        ));
    }
}
