//! MCP server over stdio (no network listener).
//!
//! Tools mirror the appliance's post-integration surface: host hardware
//! capabilities, Synthexis runner status/models/chat (with tier +
//! cluster routing attribution), USB cluster status, and the SD-format gate. The
//! llama-era tools (model library, mounted GGUF discovery, GGUF
//! inspection, target profiles, local completion with pillar options)
//! are removed. Chat is a synchronous bounded call to the loopback
//! runner; a down runner is a tool error naming the address, never a
//! fabricated reply.

use crate::api;
use crate::cluster;
use crate::runner::{RunnerClient, DEFAULT_MODEL, PSEUDO_MODEL};
use crate::sd_format;
use serde_json::{json, Map, Value};
use std::error::Error;
use std::io::{self, BufRead, BufWriter, Write};

const PROTOCOL_VERSION: &str = "2025-06-18";
const LEGACY_PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_MCP_MESSAGE_BYTES: usize = 64 * 1024;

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

/// Serve MCP over stdin/stdout only. This mode deliberately opens no
/// socket; runner calls go to the loopback Synthexis runner.
pub fn serve() -> Result<(), Box<dyn Error + Send + Sync>> {
    // Start the USB cluster manager so chat routing and cluster status
    // reflect real node state (standalone when no node is healthy).
    let _ = cluster::manager();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = BufWriter::new(stdout);
    let mut session = Session::default();
    loop {
        let response = match read_frame(&mut reader)? {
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
                Ok(message) => handle_message(message, &mut session),
                Err(_) => Some(rpc_error(Value::Null, -32700, "Parse error.")),
            },
        };
        if let Some(response) = response {
            writer.write_all(response.to_string().as_bytes())?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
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
            json!({"tools": tool_definitions()}),
        )),
        "tools/call" if session.ready => Some(rpc_result(
            id,
            call_tool(&params, session.protocol_version == PROTOCOL_VERSION),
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
            "instructions": "Local-only stdio MCP server for STANBEYOND AI API OS. It reports fresh read-only host hardware observations (not a performance benchmark), Synthexis runner status and models, chats through the Synthexis runner (model orion-synthexis by default; replies carry tier + cluster routing attribution; generation-capable models prefer a healthy wired-ADB cluster node with one pre-response fallback to local, orion-synthexis-pseudo stays local unless the local runner is down), reports USB cluster status (mode standalone/cluster/pending, nodes, whether inference is actually offloaded to a healthy node), and exposes the SD-format eligibility gate (removable MMC only, never the internal eMMC, exact confirm token required). The appliance runs no model itself; when the runner is down, chat tools error honestly instead of fabricating a reply."
        }),
    ))
}

fn tool_definitions() -> Vec<Value> {
    let no_args = json!({"type": "object", "properties": {}, "additionalProperties": false});
    vec![
        json!({
            "name": "get_host_capabilities",
            "description": "Fresh read-only host hardware observations (CPU, memory, Vulkan enumeration, storage, thermal, power) plus Synthexis runner status and USB/ADB detection. Not a performance benchmark or compatibility result.",
            "inputSchema": no_args
        }),
        json!({
            "name": "get_runner_status",
            "description": "Synthexis runner reachability and health (checkpoint, learned/state bytes, request and expert-wake counters). Reports honestly when the runner is down.",
            "inputSchema": no_args
        }),
        json!({
            "name": "list_runner_models",
            "description": "Model ids the Synthexis runner serves (orion-synthexis, orion-synthexis-pseudo, keimkern, keimkern-chat/-code/-tool/-text). Errors when the runner is down.",
            "inputSchema": no_args
        }),
        json!({
            "name": "chat_with_runner",
            "description": "Chat through the Synthexis runner. Model defaults to orion-synthexis (full cascade: cache/rules/pseudo-AI/conversational tiers answer first, generation is an escalation); orion-synthexis-pseudo never generates and stays local unless the local runner is down. Other models prefer a healthy wired-ADB cluster node, falling back to local once on a pre-response failure. The result includes the reply text plus tier attribution (tier, mechanism, confidence, expert_wakes) and cluster routing attribution (routed_to, node_serial, node_label, fallback, reason). Errors honestly when every runner is down.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "message": {"type": "string", "description": "Single user message. Mutually exclusive with messages."},
                    "messages": {
                        "type": "array",
                        "description": "OpenAI-shaped messages [{role: system|user|assistant, content}].",
                        "items": {"type": "object", "properties": {
                            "role": {"type": "string", "enum": ["system", "user", "assistant"]},
                            "content": {"type": "string"}
                        }, "required": ["role", "content"]}
                    },
                    "model": {"type": "string", "description": format!("Runner model id. Default {DEFAULT_MODEL}; {PSEUDO_MODEL} for pseudo tiers only.")},
                    "temperature": {"type": "number", "minimum": 0, "maximum": 2},
                    "max_tokens": {"type": "integer", "minimum": 1, "maximum": 4096}
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_cluster_status",
            "description": "USB cluster manager status: mode (standalone/cluster/pending), nodes (serial, label, state, healthy, runner_url, expert_count, learned_bytes, mock), and inference_offload (true only when a node is actually healthy/serving via wired ADB forward, never Wi-Fi/LAN) with its reason.",
            "inputSchema": no_args
        }),
        json!({
            "name": "get_usb_device_status",
            "description": "Alias of get_cluster_status (same cluster status payload, including USB/ADB detection detail).",
            "inputSchema": no_args
        }),
        json!({
            "name": "list_sd_devices",
            "description": "Enumerate whole-disk block devices with SD-format eligibility verdicts. Read-only. Only a removable MMC whole disk that passes the full gate is eligible; the internal eMMC (/dev/mmcblk0), USB disks, NVMe drives, partitions, and mounted devices never are.",
            "inputSchema": no_args
        }),
        json!({
            "name": "format_sd_card_for_swap",
            "description": "Format ONE eligible removable microSD card as raw-block swap, destroying all data on it. Requires the exact device path from list_sd_devices and confirm exactly \"FORMAT\". The eligibility gate is re-checked before anything is written and fails closed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "device": {"type": "string", "description": "Exact device path, e.g. /dev/mmcblk1."},
                    "confirm": {"type": "string", "description": "Must be exactly \"FORMAT\"."}
                },
                "required": ["device", "confirm"],
                "additionalProperties": false
            }
        }),
    ]
}

fn call_tool(params: &Map<String, Value>, supports_structured_content: bool) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return tool_error("tools/call requires a string `name`.");
    };
    let arguments = match params.get("arguments") {
        None => Map::new(),
        Some(Value::Object(arguments)) => arguments.clone(),
        Some(_) => return tool_error("Tool `arguments` must be an object."),
    };
    let no_args = |arguments: &Map<String, Value>| -> Option<Value> {
        if arguments.is_empty() {
            None
        } else {
            Some(tool_error(format!("{name} does not accept arguments.")))
        }
    };

    match name {
        "get_host_capabilities" => {
            if let Some(error) = no_args(&arguments) {
                return error;
            }
            let snapshot = crate::hardware::detect();
            structured_tool_success(
                api::host_capabilities_response(&snapshot),
                supports_structured_content,
            )
        }
        "get_runner_status" => {
            if let Some(error) = no_args(&arguments) {
                return error;
            }
            structured_tool_success(api::runner_status_response(), supports_structured_content)
        }
        "list_runner_models" => {
            if let Some(error) = no_args(&arguments) {
                return error;
            }
            match RunnerClient::from_env().and_then(|client| client.models_raw()) {
                Ok(models) => structured_tool_success(models, supports_structured_content),
                Err(error) => tool_error(error.to_string()),
            }
        }
        "chat_with_runner" => {
            if let Some(unknown) = arguments.keys().find(|key| {
                !matches!(
                    key.as_str(),
                    "message" | "messages" | "model" | "temperature" | "max_tokens"
                )
            }) {
                return tool_error(format!(
                    "Unsupported chat_with_runner argument `{unknown}`."
                ));
            }
            if arguments.contains_key("message") && arguments.contains_key("messages") {
                return tool_error("chat_with_runner takes `message` or `messages`, not both.");
            }
            let (model, messages, options) =
                match api::parse_chat_request(&Value::Object(arguments)) {
                    Ok(parsed) => parsed,
                    Err(error) => return tool_error(error),
                };
            let manager = cluster::manager();
            match cluster::chat_routed(&manager, &messages, &model, &options) {
                Ok(routed) => {
                    let reply = routed.value;
                    let cluster_attribution = routed.attribution;
                    let attribution_summary = reply
                        .attribution
                        .as_ref()
                        .map(|attribution| attribution.summary());
                    let structured = json!({
                        "text": reply.content,
                        "model": reply.model,
                        "finish_reason": reply.finish_reason,
                        "attribution": reply.attribution.as_ref().map(|a| a.raw.clone()),
                        "attribution_summary": attribution_summary,
                        "cluster": cluster_attribution.to_json(),
                        "usage": reply.usage,
                    });
                    if supports_structured_content {
                        json!({
                            "content": [{"type": "text", "text": reply.content}],
                            "structuredContent": structured,
                            "isError": false
                        })
                    } else {
                        let mut content = vec![json!({"type": "text", "text": reply.content})];
                        if let Some(summary) = attribution_summary {
                            content.push(json!({"type": "text", "text": summary}));
                        }
                        content.push(json!({
                            "type": "text",
                            "text": format!(
                                "{} — {}",
                                cluster_attribution.summary(),
                                cluster_attribution.reason
                            )
                        }));
                        json!({"content": content, "isError": false})
                    }
                }
                Err(error) => tool_error(format!(
                    "{} [{}]",
                    error.message,
                    error.attribution.summary()
                )),
            }
        }
        "get_cluster_status" | "get_usb_device_status" => {
            if let Some(error) = no_args(&arguments) {
                return error;
            }
            structured_tool_success(
                cluster::manager().snapshot().to_json(),
                supports_structured_content,
            )
        }
        "list_sd_devices" => {
            if let Some(error) = no_args(&arguments) {
                return error;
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

    fn initialize_session(session: &mut Session) -> Value {
        let response = handle_message(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "test-client", "version": "1.0"}
                }
            }),
            session,
        )
        .unwrap();
        handle_message(
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            session,
        );
        response
    }

    fn call(session: &mut Session, name: &str, arguments: Value) -> Value {
        handle_message(
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}
            }),
            session,
        )
        .unwrap()
    }

    #[test]
    fn tools_list_is_runner_and_os_surface_only() {
        let mut session = Session::default();
        let init = initialize_session(&mut session);
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
        let listed = handle_message(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
            &mut session,
        )
        .unwrap();
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "get_host_capabilities",
                "get_runner_status",
                "list_runner_models",
                "chat_with_runner",
                "get_cluster_status",
                "get_usb_device_status",
                "list_sd_devices",
                "format_sd_card_for_swap",
            ]
        );
        let text = listed.to_string().to_ascii_lowercase();
        for gone in [
            "gguf",
            "llama",
            "pillar",
            "inspect_local_model",
            "complete_local_model",
        ] {
            assert!(!text.contains(gone), "tool list still mentions {gone}");
        }
    }

    #[test]
    fn tools_require_initialization_and_known_names() {
        let mut session = Session::default();
        let early = handle_message(
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
            &mut session,
        )
        .unwrap();
        assert_eq!(early["error"]["code"], -32002);

        initialize_session(&mut session);
        let unknown = call(&mut session, "complete_local_model", json!({}));
        assert_eq!(unknown["result"]["isError"], true);
        assert!(unknown["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Unknown tool"));
    }

    #[test]
    fn chat_and_sd_arguments_validate_before_any_action() {
        let mut session = Session::default();
        initialize_session(&mut session);
        // No message: validation error, no runner call attempted.
        let result = call(&mut session, "chat_with_runner", json!({}));
        assert_eq!(result["result"]["isError"], true);
        // Llama-era argument is rejected by name.
        let result = call(
            &mut session,
            "chat_with_runner",
            json!({"message": "hi", "gpu_layers": 99}),
        );
        assert!(result["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("gpu_layers"));
        // SD format without confirm never reaches the format action.
        let result = call(
            &mut session,
            "format_sd_card_for_swap",
            json!({"device": "/dev/mmcblk1"}),
        );
        assert_eq!(result["result"]["isError"], true);
        assert!(result["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("FORMAT"));
        // Wrong confirm token is refused by the gate itself.
        let result = call(
            &mut session,
            "format_sd_card_for_swap",
            json!({"device": "/dev/mmcblk0", "confirm": "yes"}),
        );
        assert_eq!(result["result"]["isError"], true);
    }

    #[test]
    fn sd_devices_tool_returns_enumeration_shape() {
        let mut session = Session::default();
        initialize_session(&mut session);
        let result = call(&mut session, "list_sd_devices", json!({}));
        assert_eq!(result["result"]["isError"], false);
        assert_eq!(
            result["result"]["structuredContent"]["object"],
            "sd_devices"
        );
    }

    #[test]
    fn frame_reading_bounds_messages() {
        let mut cursor = Cursor::new(b"{\"jsonrpc\":\"2.0\"}\n".to_vec());
        match read_frame(&mut cursor).unwrap() {
            FrameRead::Message(bytes) => assert_eq!(bytes, b"{\"jsonrpc\":\"2.0\"}"),
            _ => panic!("expected a message frame"),
        }
        let mut cursor = Cursor::new(vec![b'x'; MAX_MCP_MESSAGE_BYTES + 1]);
        assert!(matches!(
            read_frame(&mut cursor).unwrap(),
            FrameRead::TooLarge
        ));
        let mut cursor = Cursor::new(b"unterminated".to_vec());
        assert!(matches!(
            read_frame(&mut cursor).unwrap(),
            FrameRead::Unterminated
        ));
        let mut cursor = Cursor::new(Vec::new());
        assert!(matches!(read_frame(&mut cursor).unwrap(), FrameRead::Eof));
    }
}
