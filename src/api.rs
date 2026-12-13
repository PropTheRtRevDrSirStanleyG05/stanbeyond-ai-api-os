//! Loopback-only JSON API for the appliance.
//!
//! Scope after the Synthexis runner integration: this API serves the OS
//! side (hardware capabilities, USB cluster manager, SD-format gate) and
//! proxies AI requests to the Synthexis runner (`seedcore-lab --serve`,
//! loopback, see [`crate::runner`]) — or, for generation-capable models,
//! to a healthy wired-ADB cluster node running the same runner (see
//! [`crate::cluster`]). It runs no model itself; when every runner is
//! down, AI endpoints return an honest 503 instead of fabricating a reply.
//!
//! Endpoints:
//! * `GET /health` — appliance status plus runner reachability.
//! * `GET /v1/runner/health` — runner `GET /health`, verbatim.
//! * `GET /v1/models` — serving runner's model list (healthy cluster node if any, else local), OpenAI shape plus `cluster` attribution.
//! * `POST /v1/chat/completions` — routed per the cluster contract:
//!   `orion-synthexis-pseudo` stays local unless the local runner is
//!   down and a cluster node is healthy; every other model prefers a
//!   healthy cluster node with one pre-response fallback to local.
//!   `model` defaults to `orion-synthexis`. The runner's
//!   `orion_synthexis` tier-attribution block passes through intact,
//!   with a `cluster` routing-attribution block alongside it.
//!   Non-streaming only: `"stream": true` is refused with a pointer to
//!   the runner's own SSE endpoint rather than faked.
//! * `POST /v1/completions` — routed likewise.
//! * `GET|POST /v1/orion-synthexis/*` — explicit pseudo-AI endpoints;
//!   local-first like the pseudo model, cluster only if local is down.
//! * `GET /v1/capabilities` — read-only host hardware observations,
//!   runner status, and the cluster block.
//! * `GET /v1/cluster` — cluster manager status: mode
//!   (standalone/cluster/pending), nodes, and whether inference is
//!   actually being offloaded to a healthy node.
//! * `GET /v1/sd-devices`, `POST /v1/sd-format` — the SD-format gate,
//!   unchanged: removable MMC only, never mmcblk0/USB/NVMe, exact
//!   `confirm: "FORMAT"`, fail closed.
//!
//! The llama-era endpoints (`/v1/inspect`, `/v1/profiles`,
//! `/v1/mounted-models`, model-path completions, pillar options) are
//! removed, not aliased.

use crate::cluster;
use crate::hardware::{self, HardwareSnapshot};
use crate::runner::{
    ChatMessage, ChatOptions, RunnerClient, RunnerError, DEFAULT_MODEL, PSEUDO_MODEL,
};
use crate::sd_format;
use serde_json::{json, Value};
use std::error::Error;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

pub const DEFAULT_API_PORT: u16 = 7870;
const MAX_API_BODY_BYTES: usize = 1024 * 1024;
const MAX_ACTIVE_HTTP_REQUESTS: usize = 8;

struct ActiveRequest(Arc<AtomicUsize>);

impl Drop for ActiveRequest {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Runs a local-only HTTP API. It is intentionally bound to IPv4
/// loopback and has no option to bind a LAN or public interface.
pub fn serve(port: u16) -> Result<(), Box<dyn Error + Send + Sync>> {
    let server = Server::http(("127.0.0.1", port))?;
    eprintln!(
        "STANBEYOND local API listening at http://127.0.0.1:{port} (loopback only; no authentication)"
    );
    eprintln!(
        "Endpoints: GET /health, GET /v1/runner/health, GET /v1/models, GET /v1/capabilities, GET /v1/cluster, GET /v1/sd-devices, POST /v1/chat/completions, POST /v1/completions, GET|POST /v1/orion-synthexis/*, POST /v1/sd-format"
    );
    // Start the USB cluster manager (background adb polling; mock mode
    // health-checks synchronously). Standalone is the honest default
    // when no node is healthy.
    let cluster_manager = cluster::manager();
    let cluster_snapshot = cluster_manager.snapshot();
    eprintln!(
        "USB cluster: mode {} — {}",
        cluster_snapshot.mode(),
        cluster_snapshot.inference_offload_reason()
    );
    match RunnerClient::from_env() {
        Ok(client) => eprintln!(
            "AI runner: Synthexis at {} (model {DEFAULT_MODEL} by default)",
            client.base_url()
        ),
        Err(error) => eprintln!("AI runner misconfigured: {error}"),
    }

    let active_requests = Arc::new(AtomicUsize::new(0));
    for request in server.incoming_requests() {
        let active_count = Arc::clone(&active_requests);
        let reserved = active_count.try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
            (count < MAX_ACTIVE_HTTP_REQUESTS).then_some(count + 1)
        });
        if reserved.is_err() {
            let _ = request.respond(json_response(
                503,
                json!({"error": {"message": "API request capacity is full."}}),
            ));
            continue;
        }
        let worker_count = Arc::clone(&active_count);
        let spawn = thread::Builder::new()
            .name("appliance-api-request".to_string())
            .spawn(move || {
                let _active = ActiveRequest(worker_count);
                handle_request(request);
            });
        if let Err(error) = spawn {
            active_count.fetch_sub(1, Ordering::AcqRel);
            eprintln!("Could not start API request worker: {error}");
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    Health,
    RunnerHealth,
    Models,
    Capabilities,
    Cluster,
    SdDevices,
    SdFormat,
    ChatCompletions,
    Completions,
    /// Runner explicit pseudo-AI endpoints, proxied verbatim.
    OrionSynthexis,
    MethodNotAllowed {
        required: &'static str,
    },
    Unknown,
}

fn classify(method: &Method, path: &str) -> Route {
    let get = *method == Method::Get;
    let post = *method == Method::Post;
    match path {
        "/health" if get => Route::Health,
        "/v1/runner/health" if get => Route::RunnerHealth,
        "/v1/models" if get => Route::Models,
        "/v1/capabilities" if get => Route::Capabilities,
        "/v1/cluster" if get => Route::Cluster,
        "/v1/sd-devices" if get => Route::SdDevices,
        "/v1/sd-format" if post => Route::SdFormat,
        "/v1/chat/completions" if post => Route::ChatCompletions,
        "/v1/completions" if post => Route::Completions,
        "/health" | "/v1/runner/health" | "/v1/models" | "/v1/capabilities" | "/v1/cluster"
        | "/v1/sd-devices" => Route::MethodNotAllowed { required: "GET" },
        "/v1/sd-format" | "/v1/chat/completions" | "/v1/completions" => {
            Route::MethodNotAllowed { required: "POST" }
        }
        _ if (get || post) && path.starts_with("/v1/orion-synthexis/") => Route::OrionSynthexis,
        _ => Route::Unknown,
    }
}

fn handle_request(mut request: Request) {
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
    let url = request.url().to_string();
    let path = url.split('?').next().unwrap_or_default().to_string();
    match classify(&method, &path) {
        Route::Health => {
            let _ = request.respond(json_response(200, appliance_health_response()));
        }
        Route::RunnerHealth => respond_proxy(request, "GET", "/health", None),
        // Models come from the serving runner: a healthy cluster node
        // when there is one, local otherwise (one pre-response fallback).
        Route::Models => respond_routed(request, DEFAULT_MODEL, "GET", "/v1/models", None),
        Route::Capabilities => {
            let response = host_capabilities_response(&hardware::detect());
            let _ = request.respond(json_response(200, response));
        }
        Route::Cluster => {
            let _ = request.respond(json_response(200, cluster::manager().snapshot().to_json()));
        }
        Route::SdDevices => {
            let _ = request.respond(json_response(200, sd_devices_response()));
        }
        Route::SdFormat => handle_sd_format_request(request),
        Route::ChatCompletions => handle_chat_proxy(request, "/v1/chat/completions"),
        Route::Completions => handle_chat_proxy(request, "/v1/completions"),
        Route::OrionSynthexis => {
            // Explicit pseudo-AI endpoints route like the pseudo model:
            // local first, healthy cluster node only if local is down.
            if method == Method::Get {
                respond_routed(request, PSEUDO_MODEL, "GET", &url, None);
            } else {
                match read_json_value(&mut request) {
                    Ok(body) => respond_routed(request, PSEUDO_MODEL, "POST", &url, Some(body)),
                    Err((status, message)) => {
                        let _ = request.respond(json_response(
                            status,
                            json!({"error": {"message": message}}),
                        ));
                    }
                }
            }
        }
        Route::MethodNotAllowed { required } => {
            let _ = request.respond(json_response(
                405,
                json!({"error": {"message": format!("Use {required} for {path}.")}}),
            ));
        }
        Route::Unknown => {
            let _ = request.respond(json_response(
                404,
                json!({"error": {"message": "Unknown API endpoint. AI inference is served by the Synthexis runner via POST /v1/chat/completions (model orion-synthexis); see GET /health for runner status."}}),
            ));
        }
    }
}

/// Appliance health: always answers for the OS side, and reports the
/// runner's reachability honestly inside the payload.
pub(crate) fn appliance_health_response() -> Value {
    json!({
        "status": "ok",
        "service": "stanbeyond-ai-appliance",
        "binding": "127.0.0.1",
        "runner": runner_status_response(),
        "cluster": cluster::status_snapshot().to_json(),
    })
}

/// Runner status block shared by /health, /v1/capabilities, and MCP.
/// Probes the runner; a down runner is reported, never hidden.
pub(crate) fn runner_status_response() -> Value {
    match RunnerClient::from_env() {
        Ok(client) => match client.health() {
            Ok(health) => json!({
                "reachable": true,
                "base_url": client.base_url(),
                "default_model": DEFAULT_MODEL,
                "health": health.raw,
            }),
            Err(error) => json!({
                "reachable": false,
                "base_url": client.base_url(),
                "default_model": DEFAULT_MODEL,
                "error": error.to_string(),
            }),
        },
        Err(error) => json!({
            "reachable": false,
            "base_url": Value::Null,
            "default_model": DEFAULT_MODEL,
            "error": error.to_string(),
        }),
    }
}

fn runner_error_response(error: &RunnerError) -> (u16, Value) {
    (
        error.proxy_status(),
        json!({"error": {"message": error.to_string(), "type": "synthexis_runner_error"}}),
    )
}

fn respond_proxy(request: Request, method: &str, path: &str, body: Option<Value>) {
    let (status, response) = match RunnerClient::from_env() {
        Ok(client) => match client.proxy(method, path, body.as_ref()) {
            Ok((status, value)) => (status, value),
            Err(error) => runner_error_response(&error),
        },
        Err(error) => runner_error_response(&error),
    };
    let _ = request.respond(json_response(status, response));
}

/// Validate and normalize a chat/completions proxy body: must be a JSON
/// object, `model` defaults to `orion-synthexis`, streaming is refused
/// honestly. Everything else (messages/prompt, sampling, session_id,
/// cascade/pseudo_only, role, …) forwards verbatim to the runner.
fn prepare_proxy_body(mut body: Value) -> Result<Value, (u16, String)> {
    let Some(object) = body.as_object_mut() else {
        return Err((400, "Request body must be a JSON object.".to_string()));
    };
    if object.get("stream").and_then(Value::as_bool) == Some(true) {
        return Err((
            400,
            "Streaming is not proxied by the appliance API. Use the Synthexis runner's \
             own SSE endpoint directly (POST /v1/chat/completions with \"stream\": true \
             on the runner), or omit \"stream\" here for a single JSON reply with tier \
             attribution."
                .to_string(),
        ));
    }
    object.insert("stream".to_string(), json!(false));
    match object.get("model") {
        None | Some(Value::Null) => {
            object.insert("model".to_string(), json!(DEFAULT_MODEL));
        }
        Some(Value::String(model)) if !model.trim().is_empty() => {}
        Some(_) => {
            return Err((
                400,
                "Field `model` must be a non-empty string (e.g. \"orion-synthexis\").".to_string(),
            ));
        }
    }
    Ok(body)
}

fn handle_chat_proxy(mut request: Request, runner_path: &str) {
    let body = match read_json_value(&mut request).and_then(prepare_proxy_body) {
        Ok(body) => body,
        Err((status, message)) => {
            let _ = request.respond(json_response(
                status,
                json!({"error": {"message": message}}),
            ));
            return;
        }
    };
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_MODEL)
        .to_string();
    respond_routed(request, &model, "POST", runner_path, Some(body));
}

/// Proxy one non-streaming request through the cluster routing
/// contract. Success and runner-error responses carry the `cluster`
/// attribution block; a both-down failure is an honest 503 whose body
/// carries it too.
fn respond_routed(request: Request, model: &str, method: &str, path: &str, body: Option<Value>) {
    let manager = cluster::manager();
    let (status, response) =
        match cluster::proxy_routed(&manager, model, method, path, body.as_ref()) {
            Ok(routed) => routed.value,
            Err(error) => (
                error.status,
                json!({
                    "error": {"message": error.message, "type": "synthexis_runner_error"},
                    "cluster": error.attribution.to_json(),
                }),
            ),
        };
    let _ = request.respond(json_response(status, response));
}

/// Parse an MCP-style chat request (`message` or `messages`, optional
/// `model`/`temperature`/`max_tokens`) into runner call parts. Shared
/// validation so MCP and tests exercise the same rules as the API.
pub(crate) fn parse_chat_request(
    value: &Value,
) -> Result<(String, Vec<ChatMessage>, ChatOptions), String> {
    let object = value
        .as_object()
        .ok_or_else(|| "Chat arguments must be an object.".to_string())?;
    let model = match object.get("model") {
        None | Some(Value::Null) => DEFAULT_MODEL.to_string(),
        Some(Value::String(model)) if !model.trim().is_empty() => model.clone(),
        Some(_) => return Err("Field `model` must be a non-empty string.".to_string()),
    };
    let messages = if let Some(message) = object.get("message") {
        let message = message
            .as_str()
            .filter(|message| !message.trim().is_empty())
            .ok_or_else(|| "Field `message` must be a non-empty string.".to_string())?;
        vec![ChatMessage::user(message.to_string())]
    } else if let Some(messages) = object.get("messages") {
        let entries = messages
            .as_array()
            .filter(|entries| !entries.is_empty())
            .ok_or_else(|| "Field `messages` must be a non-empty array.".to_string())?;
        let mut parsed = Vec::with_capacity(entries.len());
        for entry in entries {
            let role = entry
                .get("role")
                .and_then(Value::as_str)
                .filter(|role| matches!(*role, "system" | "user" | "assistant"))
                .ok_or_else(|| {
                    "Each message needs a `role` of system, user, or assistant.".to_string()
                })?;
            let content = entry
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| "Each message needs string `content`.".to_string())?;
            parsed.push(ChatMessage {
                role: role.to_string(),
                content: content.to_string(),
            });
        }
        parsed
    } else {
        return Err("Chat requires a `message` string or a `messages` array.".to_string());
    };
    let mut options = ChatOptions::default();
    if let Some(temperature) = object.get("temperature") {
        options.temperature = Some(
            temperature
                .as_f64()
                .filter(|value| (0.0..=2.0).contains(value))
                .ok_or_else(|| "Field `temperature` must be a number in 0..=2.".to_string())?,
        );
    }
    if let Some(max_tokens) = object.get("max_tokens") {
        options.max_tokens = Some(
            max_tokens
                .as_u64()
                .filter(|value| (1..=4096).contains(value))
                .ok_or_else(|| "Field `max_tokens` must be an integer in 1..=4096.".to_string())?
                as u32,
        );
    }
    Ok((model, messages, options))
}

fn read_json_value(request: &mut Request) -> Result<Value, (u16, String)> {
    if request
        .body_length()
        .is_some_and(|length| length > MAX_API_BODY_BYTES)
    {
        return Err((
            413,
            format!("JSON request body exceeds the {MAX_API_BODY_BYTES}-byte limit."),
        ));
    }
    let mut body = Vec::new();
    request
        .as_reader()
        .take((MAX_API_BODY_BYTES + 1) as u64)
        .read_to_end(&mut body)
        .map_err(|error| (400, format!("Could not read request body: {error}")))?;
    if body.len() > MAX_API_BODY_BYTES {
        return Err((
            413,
            format!("JSON request body exceeds the {MAX_API_BODY_BYTES}-byte limit."),
        ));
    }
    serde_json::from_slice(&body)
        .map_err(|error| (400, format!("Request body must be valid JSON: {error}")))
}

fn probe_status_response(status: &hardware::ProbeStatus) -> Value {
    json!({
        "available": status.available,
        "detail": status.detail
    })
}

/// Serialize the GUI's host snapshot without turning observations into
/// a verdict. Hardware + detection + runner status; no model claims.
pub(crate) fn host_capabilities_response(snapshot: &HardwareSnapshot) -> Value {
    let interfaces = cluster::scan_usb_net_interfaces(std::path::Path::new("/sys/class/net"));
    json!({
        "object": "host_capabilities",
        "scope": "Read-only observations of the host running this application. Vulkan is enumerated without submitting compute work; io_uring is created and closed without submitting I/O. This is not a performance benchmark or a compatibility result for this host, the N4000, or any other target device, and it does not establish memory fit, output quality, or speed. AI inference is served by the Synthexis runner (see the runner block); the appliance runs no model itself.",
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
        "runner": runner_status_response(),
        "cluster": cluster::status_snapshot().to_json(),
        "usb_detection": {
            "scope": "USB network interfaces visible in sysfs plus whether adb is installed. A listed interface alone does not mean a cluster node is serving: inference is offloaded only when the cluster block reports a healthy node (wired ADB forward, never Wi-Fi/LAN). Live cluster state is on GET /v1/cluster.",
            "usb_net_interfaces": interfaces.iter().map(|interface| json!({
                "name": interface.name,
                "operstate": interface.operstate,
                "carrier": interface.carrier,
                "up": interface.is_up()
            })).collect::<Vec<_>>(),
            "adb_installed": cluster::is_adb_installed(),
            "live_endpoint": "GET /v1/cluster"
        }
    })
}

/// List enumerated whole-disk block devices with their SD-format
/// eligibility verdicts. Read-only: this endpoint never formats
/// anything. A device is listed as eligible only when the full gate in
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

/// Handle POST /v1/sd-format. Requires a JSON body with the exact
/// device path and `"confirm": "FORMAT"`. The loopback-only listener
/// is the only network protection this API has; the confirm token plus
/// the eligibility gate (re-checked inside the format action, and again
/// by the privileged helper) are what keep a stray or mistaken call
/// from formatting anything.
fn handle_sd_format_request(mut request: Request) {
    let value = match read_json_value(&mut request) {
        Ok(value) => value,
        Err((status, message)) => {
            let _ = request.respond(json_response(
                status,
                json!({"error": {"message": message}}),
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
    fn routes_cover_runner_and_os_surface_only() {
        assert_eq!(classify(&Method::Get, "/health"), Route::Health);
        assert_eq!(
            classify(&Method::Get, "/v1/runner/health"),
            Route::RunnerHealth
        );
        assert_eq!(classify(&Method::Get, "/v1/models"), Route::Models);
        assert_eq!(
            classify(&Method::Post, "/v1/chat/completions"),
            Route::ChatCompletions
        );
        assert_eq!(
            classify(&Method::Post, "/v1/completions"),
            Route::Completions
        );
        assert_eq!(
            classify(&Method::Get, "/v1/capabilities"),
            Route::Capabilities
        );
        assert_eq!(classify(&Method::Get, "/v1/cluster"), Route::Cluster);
        assert_eq!(classify(&Method::Get, "/v1/sd-devices"), Route::SdDevices);
        assert_eq!(classify(&Method::Post, "/v1/sd-format"), Route::SdFormat);
        assert_eq!(
            classify(&Method::Post, "/v1/orion-synthexis/symbolic"),
            Route::OrionSynthexis
        );
        assert_eq!(
            classify(&Method::Get, "/v1/orion-synthexis/tools"),
            Route::OrionSynthexis
        );
        // Llama-era endpoints are gone, not aliased.
        for path in ["/v1/inspect", "/v1/profiles", "/v1/mounted-models"] {
            assert_eq!(classify(&Method::Get, path), Route::Unknown, "{path}");
            assert_eq!(classify(&Method::Post, path), Route::Unknown, "{path}");
        }
        assert_eq!(
            classify(&Method::Post, "/v1/models"),
            Route::MethodNotAllowed { required: "GET" }
        );
        assert_eq!(
            classify(&Method::Get, "/v1/chat/completions"),
            Route::MethodNotAllowed { required: "POST" }
        );
    }

    #[test]
    fn proxy_body_defaults_model_and_refuses_streaming() {
        let body =
            prepare_proxy_body(json!({"messages": [{"role": "user", "content": "hi"}]})).unwrap();
        assert_eq!(body["model"], DEFAULT_MODEL);
        assert_eq!(body["stream"], false);

        let body = prepare_proxy_body(json!({"model": "orion-synthexis-pseudo", "prompt": "2+3"}))
            .unwrap();
        assert_eq!(body["model"], "orion-synthexis-pseudo");

        let (status, message) =
            prepare_proxy_body(json!({"stream": true, "messages": []})).unwrap_err();
        assert_eq!(status, 400);
        assert!(message.contains("not proxied"), "{message}");
        assert!(prepare_proxy_body(json!({"model": 42})).is_err());
        assert!(prepare_proxy_body(json!(["not", "an", "object"])).is_err());
    }

    #[test]
    fn chat_request_parsing_defaults_and_validates() {
        let (model, messages, options) =
            parse_chat_request(&json!({"message": "What is 2+3?"})).unwrap();
        assert_eq!(model, DEFAULT_MODEL);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, "user");
        assert_eq!(options, ChatOptions::default());

        let (model, messages, options) = parse_chat_request(&json!({
            "model": "keimkern-chat",
            "messages": [{"role": "system", "content": "Be brief."},
                         {"role": "user", "content": "Hi"}],
            "temperature": 0.0, "max_tokens": 32
        }))
        .unwrap();
        assert_eq!(model, "keimkern-chat");
        assert_eq!(messages.len(), 2);
        assert_eq!(options.max_tokens, Some(32));

        assert!(parse_chat_request(&json!({})).is_err());
        assert!(parse_chat_request(&json!({"message": "  "})).is_err());
        assert!(
            parse_chat_request(&json!({"messages": [{"role": "tool", "content": "x"}]})).is_err()
        );
        assert!(parse_chat_request(&json!({"message": "hi", "temperature": 9})).is_err());
        assert!(parse_chat_request(&json!({"message": "hi", "max_tokens": 0})).is_err());
    }

    #[test]
    fn capabilities_report_hardware_runner_and_detection_without_llama_claims() {
        let snapshot = HardwareSnapshot {
            os: "linux".to_string(),
            architecture: "x86_64".to_string(),
            cpu_model: "Intel Celeron N4000".to_string(),
            logical_cores: 2,
            avx: Some(false),
            ..HardwareSnapshot::default()
        };
        let value = host_capabilities_response(&snapshot);
        assert_eq!(value["host"]["cpu"]["model"], "Intel Celeron N4000");
        assert_eq!(value["host"]["cpu"]["features"]["avx"], false);
        assert_eq!(value["runner"]["default_model"], DEFAULT_MODEL);
        assert!(value["usb_detection"]["scope"]
            .as_str()
            .unwrap()
            .contains("only when the cluster block reports a healthy node"));
        // Cluster block rides along in capabilities with the contract shape.
        assert!(matches!(
            value["cluster"]["mode"].as_str(),
            Some("standalone" | "cluster" | "pending")
        ));
        assert!(value["cluster"]["nodes"].is_array());
        assert!(value["cluster"]["inference_offload"].is_boolean());
        let text = value.to_string();
        for gone in [
            "experimental_pillars",
            "context_backends",
            "llama",
            "gguf",
            "rpc",
        ] {
            assert!(
                !text.to_ascii_lowercase().contains(gone),
                "capabilities still mention {gone}"
            );
        }
    }

    #[test]
    fn runner_down_maps_to_503_with_honest_message() {
        let error = RunnerError::Down {
            base_url: "http://127.0.0.1:8765".to_string(),
            detail: "Connection refused".to_string(),
        };
        let (status, body) = runner_error_response(&error);
        assert_eq!(status, 503);
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("unreachable"), "{message}");
        assert!(message.contains("No answer was generated"), "{message}");
    }

    #[test]
    fn sd_devices_response_shape_is_read_only_enumeration() {
        let value = sd_devices_response();
        assert_eq!(value["object"], "sd_devices");
        assert!(value["data"].is_array());
        assert!(value["scope"].as_str().unwrap().contains("never eligible"));
    }
}
