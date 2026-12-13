//! Synthexis runner client: the appliance's only inference path.
//!
//! STANBEYOND AI API OS no longer runs a model itself. The AI runner is
//! Synthexis KeimKern Studio's headless server (`seedcore-lab --serve`,
//! default `127.0.0.1:8765`, checkpoint `keimkern-scaled.ckpt`), reached
//! over loopback HTTP only. This module is a small std-only HTTP/1.1
//! client for that server's OpenAI-shaped API:
//!
//! * `GET /health` — status, checkpoint, learned/state bytes, counters.
//! * `GET /v1/models` — `orion-synthexis`, `orion-synthexis-pseudo`,
//!   `keimkern`, `keimkern-chat/-code/-tool/-text`.
//! * `POST /v1/chat/completions` — OpenAI chat shape; every response
//!   carries an `orion_synthexis` attribution block (tier, mechanism,
//!   confidence, expert_wakes, …) which this client parses and surfaces
//!   verbatim. Pseudo/conversational tiers answer first; generation is
//!   an escalation (`tier: "keimkern-core"`, `expert_wakes: 1`).
//! * `POST /v1/completions` — OpenAI completions shape (generates).
//!
//! Honesty rules: when the runner is down the caller gets a
//! [`RunnerError::Down`] naming the address and how to start the runner.
//! Nothing here fabricates a reply, a health status, or a model list.
//! The base URL comes from `STANBEYOND_SYNTHEXIS_URL` (default
//! `http://127.0.0.1:8765`) and is validated loopback-only: a LAN or
//! public address is refused, never silently used. An optional bearer
//! token (`STANBEYOND_SYNTHEXIS_TOKEN`) is forwarded when set, matching
//! the runner's `--token` mode; loopback serving needs no token.

use serde_json::{json, Value};
use std::fmt;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

pub const DEFAULT_RUNNER_URL: &str = "http://127.0.0.1:8765";
pub const RUNNER_URL_ENV: &str = "STANBEYOND_SYNTHEXIS_URL";
pub const RUNNER_TOKEN_ENV: &str = "STANBEYOND_SYNTHEXIS_TOKEN";
/// Default chat model: the full Orion-Synthexis cascade
/// (cache → rules → pseudo-AI → conversational → KeimKern core).
pub const DEFAULT_MODEL: &str = "orion-synthexis";
/// Pseudo tiers only; declines with `escalated: true` instead of generating.
pub const PSEUDO_MODEL: &str = "orion-synthexis-pseudo";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const SHORT_TIMEOUT: Duration = Duration::from_secs(5);
/// Generation on the N4000 can be slow; chat gets a generous ceiling.
const CHAT_TIMEOUT: Duration = Duration::from_secs(180);
/// Hard cap on a runner response body, so a wedged peer cannot make the
/// appliance buffer without bound.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerError {
    /// The configured base URL is not a loopback http URL.
    InvalidUrl(String),
    /// The runner could not be reached at all (refused, timeout, reset).
    /// This is the honest "runner down" state: no reply was generated.
    Down { base_url: String, detail: String },
    /// The runner answered with a non-2xx status.
    Http { status: u16, message: String },
    /// The runner answered, but not in the documented shape.
    Protocol(String),
}

impl RunnerError {
    /// True for the honest runner-down state (used by tests and
    /// available to callers distinguishing down from HTTP errors).
    #[allow(dead_code)]
    pub fn is_down(&self) -> bool {
        matches!(self, RunnerError::Down { .. })
    }

    /// HTTP status an API proxy should return for this error.
    pub fn proxy_status(&self) -> u16 {
        match self {
            RunnerError::InvalidUrl(_) => 500,
            RunnerError::Down { .. } => 503,
            RunnerError::Http { status, .. } => *status,
            RunnerError::Protocol(_) => 502,
        }
    }
}

impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunnerError::InvalidUrl(message) => write!(f, "{message}"),
            RunnerError::Down { base_url, detail } => write!(
                f,
                "Synthexis runner unreachable at {base_url} ({detail}). \
                 No answer was generated. Start the runner with \
                 `seedcore-lab --serve` (defaults to 127.0.0.1:8765), \
                 or set {RUNNER_URL_ENV} to its loopback address."
            ),
            RunnerError::Http { status, message } => {
                write!(f, "Synthexis runner returned HTTP {status}: {message}")
            }
            RunnerError::Protocol(message) => {
                write!(f, "Synthexis runner protocol error: {message}")
            }
        }
    }
}

impl std::error::Error for RunnerError {}

/// Parse and validate a runner base URL. Only `http://` URLs whose host
/// is loopback (`127.0.0.0/8`, `::1`, or `localhost`) are accepted; a
/// missing port means the runner's default 8765. Any path other than
/// `/` is refused so endpoint joining stays unambiguous.
pub fn parse_runner_url(url: &str) -> Result<(SocketAddr, String), RunnerError> {
    parse_loopback_url(url, RUNNER_URL_ENV, DEFAULT_RUNNER_URL, 8765)
}

/// Loopback-only URL validation shared with the cluster node URL
/// (`STANBEYOND_CLUSTER_NODE_URL`): same rules, but error messages name
/// the env var that actually supplied the value.
pub fn parse_loopback_url(
    url: &str,
    env_name: &str,
    example: &str,
    default_port: u16,
) -> Result<(SocketAddr, String), RunnerError> {
    let invalid = |reason: &str| {
        RunnerError::InvalidUrl(format!(
            "{env_name}={url:?} is not usable: {reason}. \
             Expected a loopback URL like {example}."
        ))
    };
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| invalid("only http:// loopback URLs are supported (no TLS on loopback)"))?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, path),
        None => (rest, ""),
    };
    if !path.is_empty() {
        return Err(invalid("a path prefix is not supported"));
    }
    if authority.contains('@') {
        return Err(invalid(
            "embedded credentials are not supported; use the token env var",
        ));
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, tail) = bracketed
            .split_once(']')
            .ok_or_else(|| invalid("unterminated IPv6 host"))?;
        let port = match tail.strip_prefix(':') {
            Some(port) => port.parse::<u16>().map_err(|_| invalid("bad port"))?,
            None if tail.is_empty() => default_port,
            None => return Err(invalid("bad authority")),
        };
        (host.to_string(), port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (
                host.to_string(),
                port.parse::<u16>().map_err(|_| invalid("bad port"))?,
            ),
            None => (authority.to_string(), default_port),
        }
    };
    let ip: IpAddr = if host.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        host.parse()
            .map_err(|_| invalid("host must be localhost or a loopback IP address"))?
    };
    if !ip.is_loopback() {
        return Err(invalid(
            "host is not loopback; the appliance only talks to runners on this machine (wired ADB forward for cluster nodes, never Wi-Fi/LAN)",
        ));
    }
    let addr = SocketAddr::new(ip, port);
    Ok((addr, format!("http://{addr}")))
}

/// One chat message in OpenAI shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
        }
    }
    fn to_json(&self) -> Value {
        json!({"role": self.role, "content": self.content})
    }
}

/// Sampling options the runner honors. `None` fields are omitted so the
/// runner's own defaults apply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatOptions {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_tokens: Option<u32>,
    pub seed: Option<u64>,
}

/// The `orion_synthexis` attribution block from a chat response, parsed
/// with the exact field names the runner emits. Unknown extra fields
/// (e.g. the `session` block) stay available in `raw`.
#[derive(Debug, Clone, PartialEq)]
pub struct Attribution {
    /// `cache` | `rules` | `pseudo-ai` | `conversational` | `keimkern-core`.
    pub tier: String,
    pub mechanism: String,
    /// `None` on the generated tier (the runner sends `null` there, or
    /// omits the field); never invented.
    pub confidence: Option<f64>,
    /// 1 only when generation actually ran.
    pub expert_wakes: u64,
    /// True when the pseudo-only model declined instead of generating.
    pub escalated: bool,
    pub resident_bytes: Option<u64>,
    pub bytes_touched: Option<u64>,
    pub latency_us: Option<u64>,
    pub raw: Value,
}

impl Attribution {
    pub fn parse(value: &Value) -> Option<Attribution> {
        let object = value.as_object()?;
        Some(Attribution {
            tier: object.get("tier")?.as_str()?.to_string(),
            mechanism: object
                .get("mechanism")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            confidence: object.get("confidence").and_then(Value::as_f64),
            expert_wakes: object
                .get("expert_wakes")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            escalated: object
                .get("escalated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            resident_bytes: object.get("resident_bytes").and_then(Value::as_u64),
            bytes_touched: object.get("bytes_touched").and_then(Value::as_u64),
            latency_us: object.get("latency_us").and_then(Value::as_u64),
            raw: value.clone(),
        })
    }

    /// One-line human summary for the GUI/API, e.g.
    /// `tier pseudo-ai · mechanism symbolic-math · confidence 1.00 · expert wakes 0`.
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("tier {}", self.tier)];
        if !self.mechanism.is_empty() {
            parts.push(format!("mechanism {}", self.mechanism));
        }
        match self.confidence {
            Some(confidence) => parts.push(format!("confidence {confidence:.2}")),
            None => parts.push("confidence n/a (generated)".to_string()),
        }
        parts.push(format!("expert wakes {}", self.expert_wakes));
        if self.escalated {
            parts.push("escalated (pseudo-only declined)".to_string());
        }
        if let Some(latency_us) = self.latency_us {
            parts.push(format!("{:.1} ms", latency_us as f64 / 1000.0));
        }
        parts.join(" · ")
    }
}

/// A parsed `POST /v1/chat/completions` (or `/v1/completions`) reply.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatReply {
    pub content: String,
    pub model: String,
    pub finish_reason: Option<String>,
    pub attribution: Option<Attribution>,
    pub usage: Option<Value>,
    /// The runner's full response JSON, for proxying verbatim.
    pub raw: Value,
}

pub fn parse_chat_reply(value: &Value) -> Result<ChatReply, RunnerError> {
    let choice = value
        .pointer("/choices/0")
        .ok_or_else(|| RunnerError::Protocol("chat response has no choices[0]".to_string()))?;
    let content = choice
        .pointer("/message/content")
        .or_else(|| choice.get("text"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            RunnerError::Protocol("chat response choice has no message content".to_string())
        })?;
    Ok(ChatReply {
        content: content.to_string(),
        model: value
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_string),
        attribution: value.get("orion_synthexis").and_then(Attribution::parse),
        usage: value.get("usage").cloned(),
        raw: value.clone(),
    })
}

/// Parsed `GET /health`. Fields the runner may omit stay `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerHealth {
    pub status: String,
    pub service: Option<String>,
    pub checkpoint: Option<String>,
    pub learned_bytes: Option<u64>,
    pub state_bytes_per_agent: Option<u64>,
    pub requests: Option<u64>,
    pub expert_wakes: Option<u64>,
    pub expert_count: Option<u64>,
    pub raw: Value,
}

pub fn parse_health(value: &Value) -> Result<RunnerHealth, RunnerError> {
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| RunnerError::Protocol("health response has no status".to_string()))?;
    let number = |key: &str| value.get(key).and_then(Value::as_u64);
    Ok(RunnerHealth {
        status: status.to_string(),
        service: value
            .get("service")
            .and_then(Value::as_str)
            .map(str::to_string),
        checkpoint: value
            .get("checkpoint")
            .and_then(Value::as_str)
            .map(str::to_string),
        learned_bytes: number("learned_bytes"),
        state_bytes_per_agent: number("state_bytes_per_agent"),
        requests: number("requests"),
        expert_wakes: number("expert_wakes"),
        expert_count: number("expert_count"),
        raw: value.clone(),
    })
}

pub fn parse_models(value: &Value) -> Result<Vec<String>, RunnerError> {
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| RunnerError::Protocol("models response has no data array".to_string()))?;
    Ok(data
        .iter()
        .filter_map(|entry| entry.get("id").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// Loopback HTTP client for the Synthexis runner. Cheap to construct;
/// each call opens one short-lived connection (`Connection: close`).
#[derive(Debug, Clone)]
pub struct RunnerClient {
    addr: SocketAddr,
    base_url: String,
    token: Option<String>,
}

impl RunnerClient {
    pub fn new(base_url: &str, token: Option<String>) -> Result<RunnerClient, RunnerError> {
        let (addr, base_url) = parse_runner_url(base_url)?;
        Ok(RunnerClient {
            addr,
            base_url,
            token: token.filter(|token| !token.is_empty()),
        })
    }

    /// Client from the environment: `STANBEYOND_SYNTHEXIS_URL` /
    /// `STANBEYOND_SYNTHEXIS_TOKEN`, defaulting to `http://127.0.0.1:8765`.
    pub fn from_env() -> Result<RunnerClient, RunnerError> {
        let url = std::env::var(RUNNER_URL_ENV).unwrap_or_else(|_| DEFAULT_RUNNER_URL.to_string());
        let token = std::env::var(RUNNER_TOKEN_ENV).ok();
        RunnerClient::new(&url, token)
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn health(&self) -> Result<RunnerHealth, RunnerError> {
        let (_, value) = self.request("GET", "/health", None, SHORT_TIMEOUT)?;
        parse_health(&value)
    }

    pub fn models(&self) -> Result<Vec<String>, RunnerError> {
        let (_, value) = self.request("GET", "/v1/models", None, SHORT_TIMEOUT)?;
        parse_models(&value)
    }

    /// Raw models list JSON, for proxying without reshaping.
    pub fn models_raw(&self) -> Result<Value, RunnerError> {
        Ok(self.request("GET", "/v1/models", None, SHORT_TIMEOUT)?.1)
    }

    pub fn chat(
        &self,
        messages: &[ChatMessage],
        model: &str,
        options: &ChatOptions,
    ) -> Result<ChatReply, RunnerError> {
        let mut body = json!({
            "model": model,
            "messages": messages.iter().map(ChatMessage::to_json).collect::<Vec<_>>(),
            "stream": false,
        });
        apply_options(&mut body, options);
        let (_, value) = self.request("POST", "/v1/chat/completions", Some(&body), CHAT_TIMEOUT)?;
        parse_chat_reply(&value)
    }

    /// `POST /v1/completions` client call. The appliance API proxies
    /// this endpoint verbatim; the typed call is kept as client surface.
    #[allow(dead_code)]
    pub fn complete(
        &self,
        prompt: &str,
        model: &str,
        options: &ChatOptions,
    ) -> Result<ChatReply, RunnerError> {
        let mut body = json!({"model": model, "prompt": prompt, "stream": false});
        apply_options(&mut body, options);
        let (_, value) = self.request("POST", "/v1/completions", Some(&body), CHAT_TIMEOUT)?;
        parse_chat_reply(&value)
    }

    /// Verbatim JSON proxy to a runner path, returning (status, body).
    /// Used by the appliance API so runner endpoints (including the
    /// explicit `/v1/orion-synthexis/*` pseudo-AI routes) pass through
    /// with their attribution blocks intact. A runner HTTP error status
    /// is returned, not converted; only transport/protocol failures err.
    pub fn proxy(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), RunnerError> {
        let timeout = if method == "POST" {
            CHAT_TIMEOUT
        } else {
            SHORT_TIMEOUT
        };
        self.request_raw(method, path, body, timeout)
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<(u16, Value), RunnerError> {
        let (status, value) = self.request_raw(method, path, body, timeout)?;
        if (200..300).contains(&status) {
            Ok((status, value))
        } else {
            Err(RunnerError::Http {
                status,
                message: value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string()),
            })
        }
    }

    fn request_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<(u16, Value), RunnerError> {
        let down = |detail: String| RunnerError::Down {
            base_url: self.base_url.clone(),
            detail,
        };
        let mut stream = TcpStream::connect_timeout(&self.addr, CONNECT_TIMEOUT)
            .map_err(|error| down(error.to_string()))?;
        stream
            .set_read_timeout(Some(timeout))
            .and_then(|_| stream.set_write_timeout(Some(timeout)))
            .map_err(|error| down(error.to_string()))?;
        let payload = body.map(Value::to_string).unwrap_or_default();
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\n",
            self.addr
        );
        if let Some(token) = &self.token {
            request.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        if body.is_some() {
            request.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        request.push_str("\r\n");
        request.push_str(&payload);
        stream
            .write_all(request.as_bytes())
            .map_err(|error| down(error.to_string()))?;
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    bytes.extend_from_slice(&buffer[..read]);
                    if bytes.len() > MAX_RESPONSE_BYTES {
                        return Err(RunnerError::Protocol(format!(
                            "runner response exceeds the {MAX_RESPONSE_BYTES}-byte cap"
                        )));
                    }
                }
                Err(error) => return Err(down(error.to_string())),
            }
        }
        if bytes.is_empty() {
            return Err(down("connection closed with no response".to_string()));
        }
        parse_http_response(&bytes)
    }
}

fn apply_options(body: &mut Value, options: &ChatOptions) {
    if let Some(temperature) = options.temperature {
        body["temperature"] = json!(temperature);
    }
    if let Some(top_p) = options.top_p {
        body["top_p"] = json!(top_p);
    }
    if let Some(max_tokens) = options.max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(seed) = options.seed {
        body["seed"] = json!(seed);
    }
}

/// Parse one HTTP/1.1 response (status line, headers, JSON body).
/// Handles `Content-Length` bodies (the runner's shape) and chunked
/// transfer encoding. Pure over bytes so it is unit-testable with
/// canned responses.
pub fn parse_http_response(bytes: &[u8]) -> Result<(u16, Value), RunnerError> {
    let header_end = find_subslice(bytes, b"\r\n\r\n")
        .ok_or_else(|| RunnerError::Protocol("response has no header terminator".to_string()))?;
    let head = String::from_utf8_lossy(&bytes[..header_end]);
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| RunnerError::Protocol(format!("unparsable status line {status_line:?}")))?;
    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim();
            if name.eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            } else if name.eq_ignore_ascii_case("content-length") {
                content_length = value.parse().ok();
            }
        }
    }
    let body = &bytes[header_end + 4..];
    let body: Vec<u8> = if chunked {
        decode_chunked(body)?
    } else if let Some(length) = content_length {
        body.iter().take(length).copied().collect()
    } else {
        body.to_vec()
    };
    if body.is_empty() {
        return Ok((status, json!({})));
    }
    let value: Value = serde_json::from_slice(&body)
        .map_err(|error| RunnerError::Protocol(format!("response body is not JSON: {error}")))?;
    Ok((status, value))
}

fn decode_chunked(bytes: &[u8]) -> Result<Vec<u8>, RunnerError> {
    let mut decoded = Vec::new();
    let mut rest = bytes;
    loop {
        let line_end = find_subslice(rest, b"\r\n").ok_or_else(|| {
            RunnerError::Protocol("chunked body missing chunk size line".to_string())
        })?;
        let size_text = String::from_utf8_lossy(&rest[..line_end]);
        let size = usize::from_str_radix(size_text.trim().split(';').next().unwrap_or(""), 16)
            .map_err(|_| RunnerError::Protocol("chunked body has a bad chunk size".to_string()))?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(decoded);
        }
        if rest.len() < size {
            return Err(RunnerError::Protocol(
                "chunked body ends inside a chunk".to_string(),
            ));
        }
        decoded.extend_from_slice(&rest[..size]);
        rest = &rest[size..];
        if rest.starts_with(b"\r\n") {
            rest = &rest[2..];
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn canned(status: u16, body: &Value) -> Vec<u8> {
        let text = body.to_string();
        format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
            text.len()
        )
        .into_bytes()
    }

    #[test]
    fn loopback_urls_accepted_non_loopback_refused() {
        for url in [
            "http://127.0.0.1:8765",
            "http://127.0.0.1:8765/",
            "http://localhost:8765",
            "http://[::1]:8765",
            "http://127.0.0.2:9000",
        ] {
            assert!(parse_runner_url(url).is_ok(), "{url}");
        }
        let (addr, base) = parse_runner_url("http://localhost").unwrap();
        assert_eq!(addr.port(), 8765);
        assert_eq!(base, "http://127.0.0.1:8765");
        for url in [
            "http://192.168.1.10:8765",
            "http://0.0.0.0:8765",
            "http://example.com:8765",
            "https://127.0.0.1:8765",
            "http://127.0.0.1:8765/prefix",
            "127.0.0.1:8765",
            "http://user:pass@127.0.0.1:8765",
        ] {
            let error = parse_runner_url(url).unwrap_err();
            assert!(
                matches!(error, RunnerError::InvalidUrl(_)),
                "{url}: {error}"
            );
        }
    }

    #[test]
    fn health_parsing_matches_runner_shape() {
        let body = json!({
            "status": "ok", "service": "orion-synthexis-api",
            "checkpoint": "keimkern-scaled.ckpt", "learned_bytes": 582000,
            "state_bytes_per_agent": 4096, "pseudo_resident_bytes": 12345,
            "requests": 7, "expert_wakes": 2, "tiers": {"pseudo-ai": 5},
            "expert_count": 0
        });
        let (status, value) = parse_http_response(&canned(200, &body)).unwrap();
        assert_eq!(status, 200);
        let health = parse_health(&value).unwrap();
        assert_eq!(health.status, "ok");
        assert_eq!(health.checkpoint.as_deref(), Some("keimkern-scaled.ckpt"));
        assert_eq!(health.learned_bytes, Some(582000));
        assert_eq!(health.expert_wakes, Some(2));
        assert!(parse_health(&json!({"nope": true})).is_err());
    }

    #[test]
    fn models_parsing_matches_runner_shape() {
        let body = json!({"object": "list", "data": [
            {"id": "orion-synthexis", "object": "model", "owned_by": "orion-synthexis"},
            {"id": "orion-synthexis-pseudo", "object": "model"},
            {"id": "keimkern", "object": "model"},
            {"id": "keimkern-chat", "object": "model"}
        ]});
        let models = parse_models(&body).unwrap();
        assert_eq!(models[0], DEFAULT_MODEL);
        assert_eq!(models[1], PSEUDO_MODEL);
        assert_eq!(models.len(), 4);
    }

    #[test]
    fn chat_tier_attribution_parsed_for_pseudo_and_generated() {
        let pseudo = json!({
            "id": "chatcmpl-orion-synthexis-1", "object": "chat.completion",
            "model": "orion-synthexis",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "5"},
                         "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0},
            "orion_synthexis": {"service": "orion-synthexis", "tier": "pseudo-ai",
                "mechanism": "symbolic-math", "confidence": 1.0, "expert_wakes": 0,
                "resident_bytes": 12345, "bytes_touched": 12345, "latency_us": 42,
                "session": {"session_id": "default"}}
        });
        let reply = parse_chat_reply(&pseudo).unwrap();
        assert_eq!(reply.content, "5");
        let attribution = reply.attribution.unwrap();
        assert_eq!(attribution.tier, "pseudo-ai");
        assert_eq!(attribution.mechanism, "symbolic-math");
        assert_eq!(attribution.confidence, Some(1.0));
        assert_eq!(attribution.expert_wakes, 0);
        assert!(!attribution.escalated);
        assert!(attribution.summary().contains("tier pseudo-ai"));

        // Generated tier: confidence null, expert_wakes 1.
        let generated = json!({
            "model": "orion-synthexis",
            "choices": [{"message": {"role": "assistant", "content": "Once…"},
                         "finish_reason": "length"}],
            "keimkern": {"tok_per_sec": 45.5, "state_bytes": 4096},
            "orion_synthexis": {"service": "orion-synthexis", "tier": "keimkern-core",
                "mechanism": "generated", "confidence": null, "expert_wakes": 1,
                "learned_to_pseudo_memory": false}
        });
        let reply = parse_chat_reply(&generated).unwrap();
        let attribution = reply.attribution.unwrap();
        assert_eq!(attribution.tier, "keimkern-core");
        assert_eq!(attribution.confidence, None);
        assert_eq!(attribution.expert_wakes, 1);
        assert!(attribution.summary().contains("confidence n/a"));

        // Pseudo-only decline: escalated true, still a real reply.
        let declined = json!({
            "model": "orion-synthexis-pseudo",
            "choices": [{"message": {"role": "assistant",
                "content": "No deterministic tier can answer that exactly; escalate to orion-synthexis generation."},
                "finish_reason": "stop"}],
            "orion_synthexis": {"service": "orion-synthexis", "tier": "pseudo-ai",
                "mechanism": "declined", "expert_wakes": 0, "escalated": true}
        });
        let attribution = parse_chat_reply(&declined).unwrap().attribution.unwrap();
        assert!(attribution.escalated);
        assert_eq!(attribution.expert_wakes, 0);

        assert!(parse_chat_reply(&json!({"choices": []})).is_err());
    }

    #[test]
    fn chunked_and_error_responses_parse() {
        let body = json!({"status": "ok"}).to_string();
        let raw = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        );
        let (status, value) = parse_http_response(raw.as_bytes()).unwrap();
        assert_eq!(status, 200);
        assert_eq!(value["status"], "ok");

        let error_body =
            json!({"error": {"message": "bad request", "type": "keimkern_error", "code": 400}});
        let (status, value) = parse_http_response(&canned(400, &error_body)).unwrap();
        assert_eq!(status, 400);
        assert_eq!(value["error"]["message"], "bad request");
        assert!(parse_http_response(b"garbage").is_err());
    }

    /// One-shot loopback test server: answers each connection from a
    /// fixed route table and records request lines/bodies.
    fn test_server() -> (RunnerClient, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut text = String::new();
                let mut buffer = [0u8; 4096];
                // Read until headers + declared body arrive.
                loop {
                    let read = stream.read(&mut buffer).unwrap();
                    if read == 0 {
                        break;
                    }
                    text.push_str(&String::from_utf8_lossy(&buffer[..read]));
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let declared: usize = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|value| value.trim().parse().ok())
                            })
                            .unwrap_or(0);
                        if body.len() >= declared {
                            break;
                        }
                    }
                }
                requests.push(text.clone());
                let body = if text.starts_with("GET /health") {
                    json!({"status": "ok", "service": "orion-synthexis-api",
                           "checkpoint": "keimkern-scaled.ckpt", "learned_bytes": 1,
                           "state_bytes_per_agent": 2, "requests": 0, "expert_wakes": 0})
                } else if text.starts_with("GET /v1/models") {
                    json!({"object": "list", "data": [{"id": "orion-synthexis"}]})
                } else {
                    json!({"model": "orion-synthexis",
                           "choices": [{"message": {"role": "assistant", "content": "5"},
                                        "finish_reason": "stop"}],
                           "orion_synthexis": {"tier": "pseudo-ai",
                               "mechanism": "symbolic-math", "confidence": 1.0,
                               "expert_wakes": 0, "latency_us": 42}})
                };
                let _ = stream.write_all(&canned(200, &body));
            }
            requests
        });
        let client = RunnerClient::new(&format!("http://{addr}"), None).unwrap();
        (client, handle)
    }

    #[test]
    fn client_round_trips_against_local_test_server() {
        let (client, handle) = test_server();
        assert_eq!(client.health().unwrap().status, "ok");
        assert_eq!(client.models().unwrap(), vec![DEFAULT_MODEL.to_string()]);
        let reply = client
            .chat(
                &[ChatMessage::user("What is 2+3?")],
                DEFAULT_MODEL,
                &ChatOptions {
                    temperature: Some(0.0),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(reply.content, "5");
        assert_eq!(reply.attribution.unwrap().tier, "pseudo-ai");
        let requests = handle.join().unwrap();
        assert!(requests[2].starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(requests[2].contains("\"model\":\"orion-synthexis\""));
        assert!(requests[2].contains("What is 2+3?"));
    }

    #[test]
    fn runner_down_is_an_honest_error_not_a_fake_reply() {
        // Bind then drop: the port is closed, connect is refused.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let client = RunnerClient::new(&format!("http://{addr}"), None).unwrap();
        let error = client
            .chat(
                &[ChatMessage::user("hi")],
                DEFAULT_MODEL,
                &ChatOptions::default(),
            )
            .unwrap_err();
        assert!(error.is_down(), "{error}");
        assert_eq!(error.proxy_status(), 503);
        let text = error.to_string();
        assert!(text.contains("unreachable"), "{text}");
        assert!(text.contains("No answer was generated"), "{text}");
        assert!(text.contains("seedcore-lab --serve"), "{text}");
        assert!(client.health().unwrap_err().is_down());
    }
}
