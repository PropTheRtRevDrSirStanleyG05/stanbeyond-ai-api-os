//! Host cluster manager + inference routing (wired ADB only).
//!
//! A cluster node is a full Synthexis runner on an Android device: the
//! Android `seedcore-lab` binary and the scaled checkpoint are pushed
//! ephemerally to `/data/local/tmp/stanbeyond-synthexis/` (nothing is
//! installed on the phone), the runner serves `127.0.0.1:8765` *on the
//! device*, and the laptop reaches it through `adb forward tcp:18765
//! tcp:8765` at `http://127.0.0.1:18765`. Wired ADB only — there is
//! never a Wi-Fi/LAN listener, and the node URL is validated
//! loopback-only exactly like the local runner URL.
//!
//! The manager polls `adb devices -l` in the background and drives a
//! per-node state machine (detected → unauthorized/offline reported
//! with a reason and never pushed to; usable → pushing → starting →
//! forwarding → health-checking → healthy → lost). The on-device
//! runner is started as a foreground `adb shell` managed child, so
//! unplug / session end / manager stop kills it; stopping also removes
//! the adb forward.
//!
//! Routing (see [`plan_route`] / [`execute_routed`]):
//! * `orion-synthexis-pseudo` stays local (exact/fast tiers) unless the
//!   local runner fails pre-response and a cluster node is healthy.
//! * Every other chat/completions request prefers a healthy cluster
//!   node and falls back to local exactly once on a pre-response
//!   failure (non-streaming appliance path, so no duplicated output).
//! * Both down is an honest 503; nothing is fabricated.
//! * The routing decision is a snapshot at request start. A
//!   generation-active counter (RAII guard) defers attach/detach
//!   switches: while a generation is in flight the badge/API report
//!   `pending` for the cluster, and state changes apply to the next
//!   request, never the in-flight one.
//!
//! Mock/dev mode: if `STANBEYOND_CLUSTER_NODE_URL` is set (loopback
//! only) and its health check passes, it is treated as one healthy
//! node with serial `"mock"`, clearly labelled mock in every surface —
//! never claimed as a real device. This is how routing is proven
//! without a phone. Standalone works fully with no node, no adb, and
//! no staged worker binary, with honest reason strings throughout.
//!
//! No real phone was available while this was written: the adb argv
//! construction, state machine, and routing are unit-tested with an
//! injected command runner/clock/health checker, but a live push to
//! hardware is unproven until Stanley plugs one in.

use crate::runner::{
    parse_loopback_url, ChatMessage, ChatOptions, ChatReply, RunnerClient, RunnerError,
    PSEUDO_MODEL, RUNNER_TOKEN_ENV,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const ADB_TIMEOUT: Duration = Duration::from_secs(10);
const PUSH_TIMEOUT: Duration = Duration::from_secs(120);

/// Laptop-side forwarded port / node URL (adb forward tcp:18765).
pub const CLUSTER_FORWARD_PORT: u16 = 18765;
/// Port the runner serves on the device itself (loopback there too).
pub const CLUSTER_DEVICE_PORT: u16 = 8765;
pub const DEFAULT_CLUSTER_NODE_URL: &str = "http://127.0.0.1:18765";
pub const CLUSTER_NODE_URL_ENV: &str = "STANBEYOND_CLUSTER_NODE_URL";
pub const CLUSTER_NODE_LABEL_ENV: &str = "STANBEYOND_CLUSTER_NODE_LABEL";
pub const CLUSTER_WORKER_BIN_ENV: &str = "STANBEYOND_CLUSTER_WORKER_BIN";
pub const CLUSTER_CHECKPOINT_ENV: &str = "STANBEYOND_CLUSTER_CHECKPOINT";
pub const CLUSTER_POLL_SECS_ENV: &str = "STANBEYOND_CLUSTER_POLL_SECS";
/// Staged Android worker binary in the image.
pub const STAGED_WORKER_BIN: &str = "/usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android";
/// Checkpoint reused from the local runner staging.
pub const STAGED_CHECKPOINT: &str = "/usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt";
/// Ephemeral on-device directory (tmpfs-backed /data/local/tmp).
pub const DEVICE_DIR: &str = "/data/local/tmp/stanbeyond-synthexis";
pub const DEVICE_BIN: &str = "/data/local/tmp/stanbeyond-synthexis/seedcore-lab";
pub const DEVICE_CHECKPOINT: &str = "/data/local/tmp/stanbeyond-synthexis/keimkern-scaled.ckpt";
pub const DEVICE_LIBRARY: &str = "/data/local/tmp/stanbeyond-synthexis/library";
pub const MOCK_SERIAL: &str = "mock";

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------
// USB network interfaces (sysfs scan; pure over a directory)
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbNetInterface {
    pub name: String,
    pub operstate: String,
    pub carrier: bool,
}

impl UsbNetInterface {
    pub fn is_up(&self) -> bool {
        self.operstate == "up" || self.carrier
    }
}

pub fn scan_usb_net_interfaces(sysfs_net: &Path) -> Vec<UsbNetInterface> {
    let entries = match fs::read_dir(sysfs_net) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut interfaces = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("usb") || name.starts_with("enx")) {
            continue;
        }
        let dir = entry.path();
        let operstate = fs::read_to_string(dir.join("operstate"))
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        let carrier = fs::read_to_string(dir.join("carrier"))
            .map(|value| value.trim() == "1")
            .unwrap_or(false);
        interfaces.push(UsbNetInterface {
            name,
            operstate,
            carrier,
        });
    }
    interfaces.sort_by(|a, b| a.name.cmp(&b.name));
    interfaces
}

// ---------------------------------------------------------------------
// ADB device discovery (parsing is pure; running adb is fallible)
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    pub state: String,
    pub model: Option<String>,
    pub product: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
}

impl AdbDevice {
    pub fn is_usable(&self) -> bool {
        self.state == "device"
    }

    pub fn display_label(&self) -> String {
        self.model
            .clone()
            .or_else(|| self.product.clone())
            .unwrap_or_else(|| self.serial.clone())
    }
}

pub fn parse_adb_devices(output: &str) -> Vec<AdbDevice> {
    let mut devices = Vec::new();
    for line in output.lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(serial) = fields.next() else {
            continue;
        };
        let Some(state) = fields.next() else { continue };
        if serial == "List" {
            continue;
        }
        let mut device = AdbDevice {
            serial: serial.to_string(),
            state: state.to_string(),
            model: None,
            product: None,
            device: None,
            transport_id: None,
        };
        for field in fields {
            if let Some((key, value)) = field.split_once(':') {
                match key {
                    "model" => device.model = Some(value.to_string()),
                    "product" => device.product = Some(value.to_string()),
                    "device" => device.device = Some(value.to_string()),
                    "transport_id" => device.transport_id = Some(value.to_string()),
                    _ => {}
                }
            }
        }
        devices.push(device);
    }
    devices
}

/// A serial we are willing to hand to `adb -s`. Anything else (option
/// injection, shell metacharacters, whitespace) is reported and never
/// pushed to.
pub fn is_valid_serial(serial: &str) -> bool {
    !serial.is_empty()
        && !serial.starts_with('-')
        && serial
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

pub fn is_adb_installed() -> bool {
    env::var_os("PATH").map_or(false, |path| {
        env::split_paths(&path)
            .any(|dir| dir.join("adb").is_file() || dir.join("adb.exe").is_file())
    })
}

// ---------------------------------------------------------------------
// Pure adb argv construction
// ---------------------------------------------------------------------

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

pub fn adb_devices_argv(adb: &str) -> Vec<String> {
    argv(&[adb, "devices", "-l"])
}

/// Create the ephemeral dir + library first: `adb push` does not create
/// parent directories, so this must precede the pushes.
pub fn adb_mkdir_argv(adb: &str, serial: &str) -> Vec<String> {
    argv(&[
        adb,
        "-s",
        serial,
        "shell",
        &format!("mkdir -p {DEVICE_LIBRARY}"),
    ])
}

pub fn adb_push_worker_argv(adb: &str, serial: &str, local_bin: &Path) -> Vec<String> {
    argv(&[
        adb,
        "-s",
        serial,
        "push",
        &local_bin.to_string_lossy(),
        DEVICE_BIN,
    ])
}

pub fn adb_push_checkpoint_argv(adb: &str, serial: &str, local_checkpoint: &Path) -> Vec<String> {
    argv(&[
        adb,
        "-s",
        serial,
        "push",
        &local_checkpoint.to_string_lossy(),
        DEVICE_CHECKPOINT,
    ])
}

pub fn adb_chmod_argv(adb: &str, serial: &str) -> Vec<String> {
    argv(&[
        adb,
        "-s",
        serial,
        "shell",
        &format!("chmod 755 {DEVICE_BIN}"),
    ])
}

pub fn adb_forward_argv(adb: &str, serial: &str) -> Vec<String> {
    argv(&[
        adb,
        "-s",
        serial,
        "forward",
        &format!("tcp:{CLUSTER_FORWARD_PORT}"),
        &format!("tcp:{CLUSTER_DEVICE_PORT}"),
    ])
}

pub fn adb_forward_remove_argv(adb: &str, serial: &str) -> Vec<String> {
    argv(&[
        adb,
        "-s",
        serial,
        "forward",
        "--remove",
        &format!("tcp:{CLUSTER_FORWARD_PORT}"),
    ])
}

/// Foreground start: the managed child is this `adb shell` session, so
/// killing the child (unplug, stop, session end) ends the on-device
/// runner instead of leaving it orphaned on the phone.
pub fn adb_start_argv(adb: &str, serial: &str) -> Vec<String> {
    argv(&[
        adb,
        "-s",
        serial,
        "shell",
        &format!(
            "cd {DEVICE_DIR} && ./seedcore-lab --serve 127.0.0.1:{CLUSTER_DEVICE_PORT} \
             --checkpoint ./keimkern-scaled.ckpt --library ./library"
        ),
    ])
}

pub fn adb_getprop_argv(adb: &str, serial: &str, property: &str) -> Vec<String> {
    argv(&[adb, "-s", serial, "shell", &format!("getprop {property}")])
}

pub fn adb_meminfo_argv(adb: &str, serial: &str) -> Vec<String> {
    argv(&[adb, "-s", serial, "shell", "cat /proc/meminfo"])
}

pub fn adb_cpuinfo_argv(adb: &str, serial: &str) -> Vec<String> {
    argv(&[adb, "-s", serial, "shell", "cat /proc/cpuinfo"])
}

// ---------------------------------------------------------------------
// Honest device facts: pure parsers, None when not obtainable
// ---------------------------------------------------------------------

/// `MemTotal:       7627016 kB` → bytes. None if absent/unparsable.
pub fn parse_meminfo_total_bytes(output: &str) -> Option<u64> {
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let mut fields = rest.split_whitespace();
            let kib: u64 = fields.next()?.parse().ok()?;
            return kib.checked_mul(1024);
        }
    }
    None
}

/// Count `processor : N` stanzas in /proc/cpuinfo. None if none seen.
pub fn parse_cpuinfo_cores(output: &str) -> Option<u64> {
    let count = output
        .lines()
        .filter(|line| {
            line.split_once(':')
                .map(|(key, _)| key.trim() == "processor")
                .unwrap_or(false)
        })
        .count();
    (count > 0).then_some(count as u64)
}

/// A single getprop value; empty output means the property is unset.
pub fn parse_getprop(output: &str) -> Option<String> {
    let value = output.trim();
    (!value.is_empty()).then(|| value.to_string())
}

// ---------------------------------------------------------------------
// Injectable seams: clock, command runner, health checker
// ---------------------------------------------------------------------

pub trait Clock: Send + Sync {
    fn now_unix_secs(&self) -> u64;
    fn sleep(&self, duration: Duration);
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix_secs(&self) -> u64 {
        now_unix_secs()
    }
    fn sleep(&self, duration: Duration) {
        thread::sleep(duration);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }
}

/// A long-running managed child (the foreground `adb shell` runner).
pub trait ManagedChild: Send {
    fn is_running(&mut self) -> bool;
    fn kill(&mut self);
}

pub trait CommandRunner: Send + Sync {
    fn is_available(&self, program: &str) -> bool;
    fn run(&self, argv: &[String], timeout: Duration) -> Result<CommandOutput, String>;
    fn spawn_managed(&self, argv: &[String]) -> Result<Box<dyn ManagedChild>, String>;
}

pub struct RealCommandRunner;

struct RealChild(Option<Child>);

impl ManagedChild for RealChild {
    fn is_running(&mut self) -> bool {
        match self.0.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }
    fn kill(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for RealChild {
    fn drop(&mut self) {
        self.kill();
    }
}

impl CommandRunner for RealCommandRunner {
    fn is_available(&self, program: &str) -> bool {
        if program.contains('/') {
            return Path::new(program).is_file();
        }
        env::var_os("PATH").map_or(false, |path| {
            env::split_paths(&path).any(|dir| {
                dir.join(program).is_file() || dir.join(format!("{program}.exe")).is_file()
            })
        })
    }

    fn run(&self, argv: &[String], timeout: Duration) -> Result<CommandOutput, String> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| "empty command".to_string())?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("could not start {program}: {error}"))?;
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let stdout_thread = thread::spawn(move || {
            let mut text = String::new();
            if let Some(pipe) = stdout_pipe.as_mut() {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        });
        let stderr_thread = thread::spawn(move || {
            let mut text = String::new();
            if let Some(pipe) = stderr_pipe.as_mut() {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        });
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!("`{}` timed out after {timeout:?}", argv.join(" ")));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(format!("could not wait for {program}: {error}")),
            }
        };
        Ok(CommandOutput {
            status,
            stdout: stdout_thread.join().unwrap_or_default(),
            stderr: stderr_thread.join().unwrap_or_default(),
        })
    }

    fn spawn_managed(&self, argv: &[String]) -> Result<Box<dyn ManagedChild>, String> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| "empty command".to_string())?;
        let child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("could not start {program}: {error}"))?;
        Ok(Box::new(RealChild(Some(child))))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeHealth {
    pub expert_count: Option<u64>,
    pub learned_bytes: Option<u64>,
    pub models: Vec<String>,
}

pub trait NodeHealthChecker: Send + Sync {
    /// Healthy means `GET /health` reports ok AND `GET /v1/models`
    /// answers with a non-empty model list.
    fn check(&self, node_url: &str) -> Result<NodeHealth, String>;
}

pub struct RealHealthChecker;

impl NodeHealthChecker for RealHealthChecker {
    fn check(&self, node_url: &str) -> Result<NodeHealth, String> {
        let token = env::var(RUNNER_TOKEN_ENV).ok();
        let client = RunnerClient::new(node_url, token).map_err(|error| error.to_string())?;
        let health = client.health().map_err(|error| error.to_string())?;
        if !matches!(
            health.status.to_ascii_lowercase().as_str(),
            "ok" | "healthy" | "up"
        ) {
            return Err(format!(
                "node /health status is {:?}, not ok",
                health.status
            ));
        }
        let models = client.models().map_err(|error| error.to_string())?;
        if models.is_empty() {
            return Err("node /v1/models returned an empty model list".to_string());
        }
        Ok(NodeHealth {
            expert_count: health.expert_count,
            learned_bytes: health.learned_bytes,
            models,
        })
    }
}

// ---------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ClusterConfig {
    pub adb_program: String,
    pub worker_bin: PathBuf,
    pub checkpoint: PathBuf,
    /// Set → mock/dev mode (loopback-validated, labelled mock).
    pub node_url_override: Option<String>,
    pub node_label_override: Option<String>,
    pub poll_interval: Duration,
    pub health_attempts: usize,
    pub health_retry_delay: Duration,
    pub failure_backoff: Duration,
    pub sysfs_net: PathBuf,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            adb_program: "adb".to_string(),
            worker_bin: PathBuf::from(STAGED_WORKER_BIN),
            checkpoint: PathBuf::from(STAGED_CHECKPOINT),
            node_url_override: None,
            node_label_override: None,
            poll_interval: Duration::from_secs(3),
            health_attempts: 20,
            health_retry_delay: Duration::from_millis(500),
            failure_backoff: Duration::from_secs(15),
            sysfs_net: PathBuf::from("/sys/class/net"),
        }
    }
}

impl ClusterConfig {
    pub fn from_env() -> Self {
        let mut config = Self::default();
        if let Ok(value) = env::var(CLUSTER_WORKER_BIN_ENV) {
            if !value.trim().is_empty() {
                config.worker_bin = PathBuf::from(value.trim());
            }
        }
        if let Ok(value) = env::var(CLUSTER_CHECKPOINT_ENV) {
            if !value.trim().is_empty() {
                config.checkpoint = PathBuf::from(value.trim());
            }
        }
        if let Ok(value) = env::var(CLUSTER_NODE_URL_ENV) {
            if !value.trim().is_empty() {
                config.node_url_override = Some(value.trim().to_string());
            }
        }
        if let Ok(value) = env::var(CLUSTER_NODE_LABEL_ENV) {
            if !value.trim().is_empty() {
                config.node_label_override = Some(value.trim().to_string());
            }
        }
        if let Ok(value) = env::var(CLUSTER_POLL_SECS_ENV) {
            if let Ok(secs) = value.trim().parse::<u64>() {
                config.poll_interval = Duration::from_secs(secs.clamp(1, 60));
            }
        }
        config
    }

    pub fn is_mock_mode(&self) -> bool {
        self.node_url_override.is_some()
    }
}

// ---------------------------------------------------------------------
// Node + snapshot (the /v1/cluster contract)
// ---------------------------------------------------------------------

/// Node states: detected, unauthorized, offline, usable, pushing,
/// starting, forwarding, health_checking, healthy, lost, failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterNode {
    pub serial: String,
    pub label: String,
    pub state: String,
    pub healthy: bool,
    pub runner_url: Option<String>,
    pub expert_count: Option<u64>,
    pub learned_bytes: Option<u64>,
    pub cpu_cores: Option<u64>,
    pub ram_bytes: Option<u64>,
    pub mock: bool,
    pub reason: Option<String>,
}

impl ClusterNode {
    fn new(serial: &str, label: &str, state: &str) -> Self {
        Self {
            serial: serial.to_string(),
            label: label.to_string(),
            state: state.to_string(),
            healthy: false,
            runner_url: None,
            expert_count: None,
            learned_bytes: None,
            cpu_cores: None,
            ram_bytes: None,
            mock: false,
            reason: None,
        }
    }

    fn is_transitional(&self) -> bool {
        matches!(
            self.state.as_str(),
            "detected"
                | "unauthorized"
                | "offline"
                | "usable"
                | "pushing"
                | "starting"
                | "forwarding"
                | "health_checking"
        ) || (self.state == "failed" && !self.mock)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "serial": self.serial,
            "label": self.label,
            "state": self.state,
            "healthy": self.healthy,
            "runner_url": self.runner_url,
            "expert_count": self.expert_count,
            "learned_bytes": self.learned_bytes,
            "cpu_cores": self.cpu_cores,
            "ram_bytes": self.ram_bytes,
            "mock": self.mock,
            "reason": self.reason,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClusterSnapshot {
    pub nodes: Vec<ClusterNode>,
    pub usb_interfaces: Vec<UsbNetInterface>,
    pub adb_devices: Vec<AdbDevice>,
    pub adb_installed: bool,
    pub note: String,
    pub updated_unix_secs: u64,
    pub generation_active: usize,
    /// A node attach/detach/state change landed while a generation was
    /// in flight; it applies to the next request, not the in-flight one.
    pub pending_switch: bool,
}

impl ClusterSnapshot {
    pub fn healthy_nodes(&self) -> Vec<&ClusterNode> {
        self.nodes.iter().filter(|node| node.healthy).collect()
    }

    pub fn healthy_node(&self) -> Option<&ClusterNode> {
        self.nodes.iter().find(|node| node.healthy)
    }

    /// "standalone" | "cluster" | "pending". Pending while a switch is
    /// deferred behind an in-flight generation, while a generation is
    /// running against a cluster that could switch, or while a real
    /// device is attached but not yet healthy/serving.
    pub fn mode(&self) -> &'static str {
        let healthy = self.healthy_nodes().len();
        let transitional = self.nodes.iter().any(ClusterNode::is_transitional);
        if self.pending_switch
            || (self.generation_active > 0 && (healthy > 0 || transitional))
            || (healthy == 0 && transitional)
        {
            "pending"
        } else if healthy > 0 {
            "cluster"
        } else {
            "standalone"
        }
    }

    /// True only when a node is actually healthy/serving.
    pub fn inference_offload(&self) -> bool {
        self.healthy_node().is_some()
    }

    pub fn inference_offload_reason(&self) -> String {
        if let Some(node) = self.healthy_node() {
            if node.mock {
                return format!(
                    "mock node {} ({}) is healthy at {}; generation-capable requests route there. \
                     This is a mock/dev node from {CLUSTER_NODE_URL_ENV}, not a real device.",
                    node.serial,
                    node.label,
                    node.runner_url
                        .as_deref()
                        .unwrap_or(DEFAULT_CLUSTER_NODE_URL)
                );
            }
            return format!(
                "cluster node {} ({}) is healthy/serving via wired ADB forward tcp:{CLUSTER_FORWARD_PORT} \
                 → 127.0.0.1:{CLUSTER_DEVICE_PORT} on-device; generation-capable requests route there",
                node.serial, node.label
            );
        }
        if let Some(node) = self.nodes.iter().find(|node| node.reason.is_some()) {
            return format!(
                "no healthy cluster node: {} ({}) is {} — {}",
                node.serial,
                node.label,
                node.state,
                node.reason.as_deref().unwrap_or_default()
            );
        }
        if !self.note.is_empty() {
            return format!("no healthy cluster node: {}", self.note);
        }
        "no healthy cluster node; inference runs on the local Synthexis runner".to_string()
    }

    pub fn attached_count(&self) -> usize {
        self.adb_devices
            .iter()
            .filter(|device| device.is_usable())
            .count()
            + self
                .usb_interfaces
                .iter()
                .filter(|interface| interface.is_up())
                .count()
    }

    pub fn device_attached(&self) -> bool {
        self.attached_count() > 0
    }

    pub fn to_json(&self) -> Value {
        let reason = self.inference_offload_reason();
        json!({
            "object": "cluster_status",
            "mode": self.mode(),
            "nodes": self.nodes.iter().map(ClusterNode::to_json).collect::<Vec<_>>(),
            "inference_offload": self.inference_offload(),
            "inference_offload_reason": reason,
            "reason": reason,
            "generation_active": self.generation_active,
            "pending_switch": self.pending_switch,
            "device_attached": self.device_attached(),
            "attached_count": self.attached_count(),
            "adb_installed": self.adb_installed,
            "note": self.note,
            "updated_unix_secs": self.updated_unix_secs,
            "scope": "Wired ADB cluster only: a usable Android device gets the Synthexis runner pushed ephemerally to /data/local/tmp/stanbeyond-synthexis (nothing installed), serving 127.0.0.1:8765 on-device, reached via adb forward tcp:18765. Never Wi-Fi/LAN. inference_offload is true only when a node is actually healthy/serving; orion-synthexis-pseudo stays local unless the local runner is down.",
            "usb_net_interfaces": self.usb_interfaces.iter().map(|interface| json!({
                "name": interface.name,
                "operstate": interface.operstate,
                "carrier": interface.carrier,
                "up": interface.is_up(),
            })).collect::<Vec<_>>(),
            "adb_devices": self.adb_devices.iter().map(|device| json!({
                "serial": device.serial,
                "state": device.state,
                "usable": device.is_usable(),
                "label": device.display_label(),
                "model": device.model,
                "product": device.product,
            })).collect::<Vec<_>>(),
        })
    }
}

/// Badge text, truthful to the snapshot mode:
/// "● Standalone" / "● Cluster · N node(s)" / "● Cluster pending…".
pub fn cluster_badge_text(snapshot: &ClusterSnapshot) -> String {
    match snapshot.mode() {
        "cluster" => {
            let count = snapshot.healthy_nodes().len();
            format!(
                "● Cluster · {count} node{}",
                if count == 1 { "" } else { "s" }
            )
        }
        "pending" => "● Cluster pending…".to_string(),
        _ => "● Standalone".to_string(),
    }
}

// ---------------------------------------------------------------------
// Routing: plan (snapshot at request start) + one pre-response fallback
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteTarget {
    Local,
    Cluster(ClusterNode),
}

impl RouteTarget {
    pub fn routed_to(&self) -> &'static str {
        match self {
            RouteTarget::Local => "local",
            RouteTarget::Cluster(_) => "cluster",
        }
    }

    pub fn describe(&self) -> String {
        match self {
            RouteTarget::Local => "the local Synthexis runner".to_string(),
            RouteTarget::Cluster(node) => format!(
                "cluster node {} ({}{})",
                node.serial,
                node.label,
                if node.mock { ", mock" } else { "" }
            ),
        }
    }

    pub fn client(&self) -> Result<RunnerClient, RunnerError> {
        match self {
            RouteTarget::Local => RunnerClient::from_env(),
            RouteTarget::Cluster(node) => RunnerClient::new(
                node.runner_url
                    .as_deref()
                    .unwrap_or(DEFAULT_CLUSTER_NODE_URL),
                env::var(RUNNER_TOKEN_ENV).ok(),
            ),
        }
    }
}

/// The routing decision, frozen at request start. Attach/detach during
/// the generation never changes this plan for the in-flight request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePlan {
    pub model: String,
    pub primary: RouteTarget,
    pub fallback: Option<RouteTarget>,
    pub reason: String,
}

pub fn plan_route(model: &str, snapshot: &ClusterSnapshot) -> RoutePlan {
    let healthy = snapshot.healthy_node().cloned();
    if model == PSEUDO_MODEL {
        return RoutePlan {
            model: model.to_string(),
            primary: RouteTarget::Local,
            fallback: healthy.map(RouteTarget::Cluster),
            reason: format!(
                "{PSEUDO_MODEL} stays local (exact/fast pseudo tiers, no need to offload)"
            ),
        };
    }
    match healthy {
        Some(node) => RoutePlan {
            model: model.to_string(),
            primary: RouteTarget::Cluster(node.clone()),
            fallback: Some(RouteTarget::Local),
            reason: format!(
                "healthy cluster node {} ({}{}) preferred for generation-capable model {model}",
                node.serial,
                node.label,
                if node.mock { ", mock" } else { "" }
            ),
        },
        None => RoutePlan {
            model: model.to_string(),
            primary: RouteTarget::Local,
            fallback: None,
            reason: format!(
                "no healthy cluster node ({}); routing to the local runner",
                snapshot.inference_offload_reason()
            ),
        },
    }
}

/// Cluster attribution carried alongside the runner's `orion_synthexis`
/// tier attribution in API + MCP + GUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterAttribution {
    pub routed_to: String,
    pub node_serial: Option<String>,
    pub node_label: Option<String>,
    pub fallback: bool,
    pub reason: String,
}

impl ClusterAttribution {
    fn for_target(target: &RouteTarget, fallback: bool, reason: String) -> Self {
        let (node_serial, node_label) = match target {
            RouteTarget::Cluster(node) => (Some(node.serial.clone()), Some(node.label.clone())),
            RouteTarget::Local => (None, None),
        };
        Self {
            routed_to: target.routed_to().to_string(),
            node_serial,
            node_label,
            fallback,
            reason,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "routed_to": self.routed_to,
            "node_serial": self.node_serial,
            "node_label": self.node_label,
            "fallback": self.fallback,
            "reason": self.reason,
        })
    }

    pub fn summary(&self) -> String {
        let mut text = match (&self.node_serial, &self.node_label) {
            (Some(serial), Some(label)) => {
                format!("routed to cluster node {serial} ({label})")
            }
            _ => "routed to local runner".to_string(),
        };
        if self.fallback {
            text.push_str(" (fallback)");
        }
        text
    }
}

pub fn inject_cluster_attribution(value: &mut Value, attribution: &ClusterAttribution) {
    if let Some(object) = value.as_object_mut() {
        object.insert("cluster".to_string(), attribution.to_json());
    }
}

#[derive(Debug)]
pub struct Routed<T> {
    pub value: T,
    pub attribution: ClusterAttribution,
}

#[derive(Debug)]
pub struct RoutedError {
    pub message: String,
    pub status: u16,
    pub attribution: ClusterAttribution,
}

impl fmt::Display for RoutedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for RoutedError {}

/// A failure before any response/output existed, so one retry on the
/// other target cannot duplicate output. An HTTP error status or a
/// malformed response means the runner answered — no fallback.
fn is_pre_response_failure(error: &RunnerError) -> bool {
    matches!(error, RunnerError::Down { .. } | RunnerError::InvalidUrl(_))
}

/// Execute one non-streaming request under the routing contract. The
/// plan is snapshotted under the generation guard; the guard is held
/// for the whole attempt sequence so the badge/API report the switch
/// as pending until this generation finishes.
pub fn execute_routed<T>(
    manager: &Arc<ClusterManager>,
    model: &str,
    mut attempt: impl FnMut(&RouteTarget) -> Result<T, RunnerError>,
) -> Result<Routed<T>, RoutedError> {
    let _generation = manager.begin_generation();
    let snapshot = manager.snapshot();
    let plan = plan_route(model, &snapshot);
    match attempt(&plan.primary) {
        Ok(value) => Ok(Routed {
            value,
            attribution: ClusterAttribution::for_target(&plan.primary, false, plan.reason),
        }),
        Err(error) if is_pre_response_failure(&error) => match &plan.fallback {
            Some(fallback) => match attempt(fallback) {
                Ok(value) => Ok(Routed {
                    value,
                    attribution: ClusterAttribution::for_target(
                        fallback,
                        true,
                        format!(
                            "{}; {} failed pre-response ({error}); fell back once to {} — \
                             no output had been produced, so nothing is duplicated",
                            plan.reason,
                            plan.primary.describe(),
                            fallback.describe()
                        ),
                    ),
                }),
                Err(fallback_error) => {
                    let both_pre_response = is_pre_response_failure(&fallback_error);
                    Err(RoutedError {
                        message: if both_pre_response {
                            format!(
                                "Both {} and {} are unreachable. Primary: {error} \
                                 Fallback: {fallback_error} No answer was generated.",
                                plan.primary.describe(),
                                fallback.describe()
                            )
                        } else {
                            format!(
                                "{} failed pre-response ({error}); fallback to {} also failed: \
                                 {fallback_error}",
                                plan.primary.describe(),
                                fallback.describe()
                            )
                        },
                        status: if both_pre_response {
                            503
                        } else {
                            fallback_error.proxy_status()
                        },
                        attribution: ClusterAttribution::for_target(
                            fallback,
                            true,
                            format!(
                                "{}; {} failed pre-response and the one fallback to {} also failed",
                                plan.reason,
                                plan.primary.describe(),
                                fallback.describe()
                            ),
                        ),
                    })
                }
            },
            None => Err(RoutedError {
                message: error.to_string(),
                status: error.proxy_status(),
                attribution: ClusterAttribution::for_target(
                    &plan.primary,
                    false,
                    format!("{}; no fallback target was healthy", plan.reason),
                ),
            }),
        },
        Err(error) => Err(RoutedError {
            message: error.to_string(),
            status: error.proxy_status(),
            attribution: ClusterAttribution::for_target(
                &plan.primary,
                false,
                format!(
                    "{}; {} answered with an error, so no fallback was attempted",
                    plan.reason,
                    plan.primary.describe()
                ),
            ),
        }),
    }
}

/// Typed chat through the routing contract (GUI + MCP).
pub fn chat_routed(
    manager: &Arc<ClusterManager>,
    messages: &[ChatMessage],
    model: &str,
    options: &ChatOptions,
) -> Result<Routed<ChatReply>, RoutedError> {
    execute_routed(manager, model, |target| {
        target.client()?.chat(messages, model, options)
    })
}

/// Verbatim JSON proxy through the routing contract (appliance API).
/// The `cluster` attribution block is injected alongside the runner's
/// `orion_synthexis` block; a runner HTTP error status is a response
/// and is returned as-is (with attribution), never retried.
pub fn proxy_routed(
    manager: &Arc<ClusterManager>,
    model: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Routed<(u16, Value)>, RoutedError> {
    let mut routed = execute_routed(manager, model, |target| {
        target.client()?.proxy(method, path, body)
    })?;
    inject_cluster_attribution(&mut routed.value.1, &routed.attribution);
    Ok(routed)
}

// ---------------------------------------------------------------------
// Manager: background polling + per-node state machine
// ---------------------------------------------------------------------

struct NodeRecord {
    node: ClusterNode,
    child: Option<Box<dyn ManagedChild>>,
    forwarded: bool,
    retry_at_unix_secs: u64,
}

#[derive(Default)]
struct Inner {
    records: BTreeMap<String, NodeRecord>,
    usb_interfaces: Vec<UsbNetInterface>,
    adb_devices: Vec<AdbDevice>,
    adb_installed: bool,
    note: String,
    updated_unix_secs: u64,
    generation_active: usize,
    pending_switch: bool,
    signature: Vec<(String, String, bool)>,
}

impl Inner {
    fn signature(&self) -> Vec<(String, String, bool)> {
        self.records
            .values()
            .map(|record| {
                (
                    record.node.serial.clone(),
                    record.node.state.clone(),
                    record.node.healthy,
                )
            })
            .collect()
    }
}

pub struct ClusterManager {
    config: ClusterConfig,
    runner: Arc<dyn CommandRunner>,
    clock: Arc<dyn Clock>,
    health: Arc<dyn NodeHealthChecker>,
    inner: Mutex<Inner>,
    poll_lock: Mutex<()>,
    stop: AtomicBool,
}

/// RAII generation counter: while held, attach/detach state changes
/// are reported as a pending switch and apply to the next request.
pub struct GenerationGuard {
    manager: Arc<ClusterManager>,
}

impl Drop for GenerationGuard {
    fn drop(&mut self) {
        let mut inner = self.manager.inner.lock().unwrap();
        inner.generation_active = inner.generation_active.saturating_sub(1);
        if inner.generation_active == 0 {
            inner.pending_switch = false;
        }
    }
}

impl ClusterManager {
    pub fn new(
        config: ClusterConfig,
        runner: Arc<dyn CommandRunner>,
        clock: Arc<dyn Clock>,
        health: Arc<dyn NodeHealthChecker>,
    ) -> Self {
        Self {
            config,
            runner,
            clock,
            health,
            inner: Mutex::new(Inner {
                note: "cluster manager has not polled yet".to_string(),
                ..Inner::default()
            }),
            poll_lock: Mutex::new(()),
            stop: AtomicBool::new(false),
        }
    }

    pub fn from_env() -> Self {
        Self::new(
            ClusterConfig::from_env(),
            Arc::new(RealCommandRunner),
            Arc::new(SystemClock),
            Arc::new(RealHealthChecker),
        )
    }

    pub fn begin_generation(self: &Arc<Self>) -> GenerationGuard {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.generation_active += 1;
        }
        GenerationGuard {
            manager: Arc::clone(self),
        }
    }

    pub fn snapshot(&self) -> ClusterSnapshot {
        let inner = self.inner.lock().unwrap();
        ClusterSnapshot {
            nodes: inner
                .records
                .values()
                .map(|record| record.node.clone())
                .collect(),
            usb_interfaces: inner.usb_interfaces.clone(),
            adb_devices: inner.adb_devices.clone(),
            adb_installed: inner.adb_installed,
            note: inner.note.clone(),
            updated_unix_secs: inner.updated_unix_secs,
            generation_active: inner.generation_active,
            pending_switch: inner.pending_switch,
        }
    }

    /// Start the background polling thread (first poll immediate).
    pub fn start_background(self: &Arc<Self>) {
        let manager = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("cluster-manager".to_string())
            .spawn(move || {
                while !manager.stop.load(Ordering::SeqCst) {
                    manager.poll_once();
                    manager.clock.sleep(manager.config.poll_interval);
                }
            });
    }

    /// Stop the background polling thread (process shutdown / tests).
    #[allow(dead_code)]
    pub fn stop_background(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    fn mutate(&self, change: impl FnOnce(&mut Inner)) {
        let mut inner = self.inner.lock().unwrap();
        change(&mut inner);
        inner.updated_unix_secs = self.clock.now_unix_secs();
        let signature = inner.signature();
        if signature != inner.signature {
            if inner.generation_active > 0 {
                inner.pending_switch = true;
            }
            inner.signature = signature;
        }
    }

    fn upsert_node(&self, node: ClusterNode) {
        self.mutate(|inner| {
            let record = inner
                .records
                .entry(node.serial.clone())
                .or_insert_with(|| NodeRecord {
                    node: node.clone(),
                    child: None,
                    forwarded: false,
                    retry_at_unix_secs: 0,
                });
            record.node = node;
        });
    }

    fn set_node_state(&self, serial: &str, state: &str, reason: Option<String>) {
        self.mutate(|inner| {
            if let Some(record) = inner.records.get_mut(serial) {
                record.node.state = state.to_string();
                record.node.healthy = state == "healthy";
                if reason.is_some() {
                    record.node.reason = reason;
                }
            }
        });
    }

    /// Kill the managed child and remove the forward, if any. Safe to
    /// call for a node that never got that far.
    fn stop_node(&self, serial: &str) {
        let (child, forwarded) = {
            let mut inner = self.inner.lock().unwrap();
            match inner.records.get_mut(serial) {
                Some(record) => {
                    let forwarded = record.forwarded;
                    record.forwarded = false;
                    (record.child.take(), forwarded)
                }
                None => (None, false),
            }
        };
        if let Some(mut child) = child {
            child.kill();
        }
        if forwarded {
            let _ = self.runner.run(
                &adb_forward_remove_argv(&self.config.adb_program, serial),
                ADB_TIMEOUT,
            );
        }
    }

    fn run_step(&self, argv: &[String], timeout: Duration) -> Result<CommandOutput, String> {
        let output = self.runner.run(argv, timeout)?;
        if output.success() {
            Ok(output)
        } else {
            let detail = if !output.stderr.trim().is_empty() {
                output.stderr.trim()
            } else {
                output.stdout.trim()
            };
            let detail: String = detail.chars().take(300).collect();
            Err(format!(
                "`{}` failed (exit {}): {detail}",
                argv.join(" "),
                output
                    .status
                    .map(|status| status.to_string())
                    .unwrap_or_else(|| "signal".to_string())
            ))
        }
    }

    /// One polling pass. Serialized: a manual rescan and the
    /// background thread can never push to the same device twice.
    pub fn poll_once(&self) {
        let _poll = self.poll_lock.lock().unwrap();
        if self.config.is_mock_mode() {
            self.poll_mock();
        } else {
            self.poll_adb();
        }
    }

    fn poll_mock(&self) {
        // Deferred switch: never health-check/tear down a healthy node
        // while a generation is in flight (the runner may be busy
        // generating); the next poll after it ends rechecks.
        {
            let inner = self.inner.lock().unwrap();
            if inner.generation_active > 0
                && inner.records.values().any(|record| record.node.healthy)
            {
                return;
            }
        }
        let usb_interfaces = scan_usb_net_interfaces(&self.config.sysfs_net);
        let raw_url = self.config.node_url_override.clone().unwrap_or_default();
        let label = self
            .config
            .node_label_override
            .clone()
            .unwrap_or_else(|| format!("mock node ({CLUSTER_NODE_URL_ENV})"));
        let mut node = ClusterNode::new(MOCK_SERIAL, &label, "failed");
        node.mock = true;
        let note = match parse_loopback_url(
            &raw_url,
            CLUSTER_NODE_URL_ENV,
            DEFAULT_CLUSTER_NODE_URL,
            CLUSTER_FORWARD_PORT,
        ) {
            Err(error) => {
                node.reason = Some(format!(
                    "{error} Mock node refused; standalone on the local runner."
                ));
                format!("mock node URL refused: {error}")
            }
            Ok((_, url)) => {
                node.runner_url = Some(url.clone());
                match self.health.check(&url) {
                    Ok(health) => {
                        node.state = "healthy".to_string();
                        node.healthy = true;
                        node.expert_count = health.expert_count;
                        node.learned_bytes = health.learned_bytes;
                        node.reason = Some(format!(
                            "mock/dev node via {CLUSTER_NODE_URL_ENV}={url} — not a real device; \
                             no adb push happened"
                        ));
                        format!("mock cluster node healthy at {url} (not a real device)")
                    }
                    Err(error) => {
                        let was_healthy = self
                            .snapshot()
                            .nodes
                            .iter()
                            .any(|existing| existing.serial == MOCK_SERIAL && existing.healthy);
                        node.state = if was_healthy { "lost" } else { "failed" }.to_string();
                        node.reason = Some(format!(
                            "mock node at {url} health check failed: {error} Standalone on the local runner."
                        ));
                        format!("mock cluster node unreachable at {url}; standalone")
                    }
                }
            }
        };
        self.mutate(|inner| {
            inner.usb_interfaces = usb_interfaces;
            inner.adb_installed = is_adb_installed();
            inner.note = note;
        });
        self.upsert_node(node);
    }

    fn poll_adb(&self) {
        let usb_interfaces = scan_usb_net_interfaces(&self.config.sysfs_net);
        let adb = self.config.adb_program.clone();
        if !self.runner.is_available(&adb) {
            let serials: Vec<String> = self
                .snapshot()
                .nodes
                .iter()
                .map(|node| node.serial.clone())
                .collect();
            for serial in &serials {
                self.stop_node(serial);
                self.set_node_state(
                    serial,
                    "lost",
                    Some("adb is not installed; cluster node cannot be reached".to_string()),
                );
            }
            self.mutate(|inner| {
                inner.usb_interfaces = usb_interfaces;
                inner.adb_devices = Vec::new();
                inner.adb_installed = false;
                inner.note = "adb is not installed; standalone on the local runner until the \
                              android-tools-adb package is installed"
                    .to_string();
            });
            return;
        }
        let devices = match self.run_step(&adb_devices_argv(&adb), ADB_TIMEOUT) {
            Ok(output) if !output.stdout.contains("error:") => parse_adb_devices(&output.stdout),
            Ok(output) => {
                self.mark_all_lost(&format!("adb devices failed: {}", output.stdout.trim()));
                return;
            }
            Err(error) => {
                self.mark_all_lost(&error);
                return;
            }
        };
        self.mutate(|inner| {
            inner.usb_interfaces = usb_interfaces;
            inner.adb_devices = devices.clone();
            inner.adb_installed = true;
        });

        let seen: BTreeSet<String> = devices.iter().map(|device| device.serial.clone()).collect();
        // A healthy node that is still present gets a health recheck;
        // only one node can serve (single tcp:18765 forward).
        let mut serving: Option<String> = None;
        for device in &devices {
            if device.is_usable() && self.recheck_healthy(&device.serial) {
                serving = Some(device.serial.clone());
                break;
            }
        }
        let mut bring_up_attempted = false;
        for device in &devices {
            let label = device.display_label();
            if !is_valid_serial(&device.serial) {
                self.stop_node(&device.serial);
                let mut node = ClusterNode::new(&device.serial, &label, "detected");
                node.reason = Some(
                    "serial is not a safe adb target; reported only, never pushed to".to_string(),
                );
                self.upsert_node(node);
                continue;
            }
            match device.state.as_str() {
                "unauthorized" => {
                    self.stop_node(&device.serial);
                    let mut node = ClusterNode::new(&device.serial, &label, "unauthorized");
                    node.reason = Some(
                        "USB debugging is not authorized on this device; approve the \
                         authorization prompt on the phone. Nothing was pushed."
                            .to_string(),
                    );
                    self.upsert_node(node);
                }
                "offline" => {
                    self.stop_node(&device.serial);
                    let mut node = ClusterNode::new(&device.serial, &label, "offline");
                    node.reason = Some(
                        "device is offline to adb; reconnect the USB cable. Nothing was pushed."
                            .to_string(),
                    );
                    self.upsert_node(node);
                }
                "device" => {
                    if serving.as_deref() == Some(device.serial.as_str()) {
                        continue;
                    }
                    if serving.is_some() || bring_up_attempted {
                        let mut node = ClusterNode::new(&device.serial, &label, "usable");
                        node.reason = Some(
                            "another node is already serving on the single tcp:18765 forward; \
                             this device is queued, not pushed to"
                                .to_string(),
                        );
                        self.upsert_node(node);
                        continue;
                    }
                    bring_up_attempted = true;
                    if self.bring_up(device) {
                        serving = Some(device.serial.clone());
                    }
                }
                other => {
                    self.stop_node(&device.serial);
                    let mut node = ClusterNode::new(&device.serial, &label, "detected");
                    node.reason = Some(format!(
                        "adb state {other:?} is not usable; reported only, never pushed to"
                    ));
                    self.upsert_node(node);
                }
            }
        }
        // Disappeared devices: lost (unplug), child killed, forward removed.
        let known: Vec<String> = self
            .snapshot()
            .nodes
            .iter()
            .map(|node| node.serial.clone())
            .collect();
        for serial in known {
            if !seen.contains(&serial) {
                let was_lost = self
                    .snapshot()
                    .nodes
                    .iter()
                    .any(|node| node.serial == serial && node.state == "lost");
                if !was_lost {
                    self.stop_node(&serial);
                    self.mutate(|inner| {
                        if let Some(record) = inner.records.get_mut(&serial) {
                            record.node.state = "lost".to_string();
                            record.node.healthy = false;
                            record.node.runner_url = None;
                            record.node.reason = Some(
                                "device disappeared from adb (unplugged or adb lost it); \
                                 managed runner child killed and forward removed"
                                    .to_string(),
                            );
                            record.retry_at_unix_secs = 0;
                        }
                    });
                }
            }
        }
        let snapshot = self.snapshot();
        let note = if let Some(node) = snapshot.healthy_node() {
            format!(
                "cluster node {} ({}) serving via wired ADB forward tcp:{CLUSTER_FORWARD_PORT}",
                node.serial, node.label
            )
        } else if devices.is_empty() {
            "no ADB devices attached; standalone on the local runner".to_string()
        } else {
            snapshot.inference_offload_reason()
        };
        self.mutate(|inner| inner.note = note);
    }

    fn mark_all_lost(&self, reason: &str) {
        let serials: Vec<String> = self
            .snapshot()
            .nodes
            .iter()
            .map(|node| node.serial.clone())
            .collect();
        for serial in &serials {
            self.stop_node(serial);
            self.set_node_state(serial, "lost", Some(reason.to_string()));
        }
        self.mutate(|inner| {
            inner.adb_devices = Vec::new();
            inner.note = format!("{reason}; standalone on the local runner");
        });
    }

    /// If `serial` is currently healthy with a live child, recheck its
    /// health. Returns true only if it is still serving.
    fn recheck_healthy(&self, serial: &str) -> bool {
        // Deferred switch: while a generation is in flight, a healthy
        // node keeps serving untouched — no health probe that could
        // time out behind a busy runner and no teardown. The first
        // poll after the generation ends rechecks for real.
        {
            let inner = self.inner.lock().unwrap();
            if inner.generation_active > 0 {
                return inner
                    .records
                    .get(serial)
                    .map(|record| record.node.healthy)
                    .unwrap_or(false);
            }
        }
        let (is_healthy, child_running) = {
            let mut inner = self.inner.lock().unwrap();
            match inner.records.get_mut(serial) {
                Some(record) if record.node.healthy => {
                    let running = record
                        .child
                        .as_mut()
                        .map(|child| child.is_running())
                        .unwrap_or(false);
                    (true, running)
                }
                _ => return false,
            }
        };
        debug_assert!(is_healthy);
        if !child_running {
            self.stop_node(serial);
            self.fail_node(
                serial,
                "on-device runner process exited; will retry after backoff".to_string(),
            );
            return false;
        }
        match self.health.check(DEFAULT_CLUSTER_NODE_URL) {
            Ok(health) => {
                self.mutate(|inner| {
                    if let Some(record) = inner.records.get_mut(serial) {
                        record.node.expert_count = health.expert_count;
                        record.node.learned_bytes = health.learned_bytes;
                    }
                });
                true
            }
            Err(error) => {
                self.stop_node(serial);
                self.fail_node(
                    serial,
                    format!(
                        "node health check failed ({error}); managed child killed, forward \
                         removed, will retry after backoff"
                    ),
                );
                false
            }
        }
    }

    fn fail_node(&self, serial: &str, reason: String) {
        let retry_at = self.clock.now_unix_secs() + self.config.failure_backoff.as_secs();
        self.mutate(|inner| {
            if let Some(record) = inner.records.get_mut(serial) {
                record.node.state = "failed".to_string();
                record.node.healthy = false;
                record.node.runner_url = None;
                record.node.reason = Some(reason);
                record.retry_at_unix_secs = retry_at;
            }
        });
    }

    /// Push + forward + start + health-check one usable device.
    /// Returns true only when the node is healthy/serving.
    fn bring_up(&self, device: &AdbDevice) -> bool {
        let serial = device.serial.clone();
        let label = device.display_label();
        let adb = self.config.adb_program.clone();
        // Backoff after a failure: report, don't hammer the phone.
        let retry_at = {
            let inner = self.inner.lock().unwrap();
            inner
                .records
                .get(&serial)
                .map(|record| record.retry_at_unix_secs)
                .unwrap_or(0)
        };
        let now = self.clock.now_unix_secs();
        if retry_at > now {
            let last_reason = self
                .snapshot()
                .nodes
                .iter()
                .find(|node| node.serial == serial)
                .and_then(|node| node.reason.clone())
                .unwrap_or_else(|| "previous bring-up failed".to_string());
            let mut node = ClusterNode::new(&serial, &label, "failed");
            node.reason = Some(format!("{last_reason} (retry in {}s)", retry_at - now));
            self.upsert_node(node);
            return false;
        }
        if !self.config.worker_bin.is_file() {
            let mut node = ClusterNode::new(&serial, &label, "usable");
            node.reason = Some(format!(
                "Android worker binary is not staged at {} (override with {CLUSTER_WORKER_BIN_ENV}); \
                 device detected but nothing pushed — standalone until it is staged",
                self.config.worker_bin.display()
            ));
            self.upsert_node(node);
            return false;
        }
        if !self.config.checkpoint.is_file() {
            let mut node = ClusterNode::new(&serial, &label, "usable");
            node.reason = Some(format!(
                "checkpoint is not staged at {} (override with {CLUSTER_CHECKPOINT_ENV}); \
                 device detected but nothing pushed — standalone until it is staged",
                self.config.checkpoint.display()
            ));
            self.upsert_node(node);
            return false;
        }

        let mut node = ClusterNode::new(&serial, &label, "pushing");
        node.reason = Some(format!(
            "pushing Synthexis runner ephemerally to {DEVICE_DIR} over wired ADB"
        ));
        self.upsert_node(node);

        let push_steps: Vec<(Vec<String>, Duration)> = vec![
            (adb_mkdir_argv(&adb, &serial), ADB_TIMEOUT),
            (
                adb_push_worker_argv(&adb, &serial, &self.config.worker_bin),
                PUSH_TIMEOUT,
            ),
            (
                adb_push_checkpoint_argv(&adb, &serial, &self.config.checkpoint),
                PUSH_TIMEOUT,
            ),
            (adb_chmod_argv(&adb, &serial), ADB_TIMEOUT),
        ];
        for (argv, timeout) in &push_steps {
            if let Err(error) = self.run_step(argv, *timeout) {
                self.fail_node(&serial, error);
                return false;
            }
        }

        self.set_node_state(
            &serial,
            "forwarding",
            Some(format!(
                "adb forward tcp:{CLUSTER_FORWARD_PORT} tcp:{CLUSTER_DEVICE_PORT}"
            )),
        );
        if let Err(error) = self.run_step(&adb_forward_argv(&adb, &serial), ADB_TIMEOUT) {
            self.fail_node(&serial, error);
            return false;
        }
        self.mutate(|inner| {
            if let Some(record) = inner.records.get_mut(&serial) {
                record.forwarded = true;
            }
        });

        self.set_node_state(
            &serial,
            "starting",
            Some(
                "starting seedcore-lab on-device as a managed foreground adb shell child"
                    .to_string(),
            ),
        );
        match self.runner.spawn_managed(&adb_start_argv(&adb, &serial)) {
            Ok(child) => {
                self.mutate(|inner| {
                    if let Some(record) = inner.records.get_mut(&serial) {
                        record.child = Some(child);
                    }
                });
            }
            Err(error) => {
                self.stop_node(&serial);
                self.fail_node(
                    &serial,
                    format!("could not start on-device runner: {error}"),
                );
                return false;
            }
        }

        self.mutate(|inner| {
            if let Some(record) = inner.records.get_mut(&serial) {
                record.node.state = "health_checking".to_string();
                record.node.runner_url = Some(DEFAULT_CLUSTER_NODE_URL.to_string());
                record.node.reason = Some(
                    "waiting for node GET /health + GET /v1/models via the adb forward".to_string(),
                );
            }
        });
        let mut last_error = String::new();
        let mut healthy: Option<NodeHealth> = None;
        for attempt in 0..self.config.health_attempts.max(1) {
            match self.health.check(DEFAULT_CLUSTER_NODE_URL) {
                Ok(health) => {
                    healthy = Some(health);
                    break;
                }
                Err(error) => {
                    last_error = error;
                    let child_running = {
                        let mut inner = self.inner.lock().unwrap();
                        inner
                            .records
                            .get_mut(&serial)
                            .and_then(|record| record.child.as_mut())
                            .map(|child| child.is_running())
                            .unwrap_or(false)
                    };
                    if !child_running {
                        last_error = format!(
                            "on-device runner exited during startup (last health error: {last_error})"
                        );
                        break;
                    }
                    if attempt + 1 < self.config.health_attempts.max(1) {
                        self.clock.sleep(self.config.health_retry_delay);
                    }
                }
            }
        }
        let Some(health) = healthy else {
            self.stop_node(&serial);
            self.fail_node(
                &serial,
                format!("node did not become healthy: {last_error}"),
            );
            return false;
        };

        // Best-effort honest device facts; failure leaves them unknown.
        let model = self
            .run_step(
                &adb_getprop_argv(&adb, &serial, "ro.product.model"),
                ADB_TIMEOUT,
            )
            .ok()
            .and_then(|output| parse_getprop(&output.stdout));
        let ram_bytes = self
            .run_step(&adb_meminfo_argv(&adb, &serial), ADB_TIMEOUT)
            .ok()
            .and_then(|output| parse_meminfo_total_bytes(&output.stdout));
        let cpu_cores = self
            .run_step(&adb_cpuinfo_argv(&adb, &serial), ADB_TIMEOUT)
            .ok()
            .and_then(|output| parse_cpuinfo_cores(&output.stdout));

        self.mutate(|inner| {
            if let Some(record) = inner.records.get_mut(&serial) {
                record.node.state = "healthy".to_string();
                record.node.healthy = true;
                record.node.runner_url = Some(DEFAULT_CLUSTER_NODE_URL.to_string());
                record.node.expert_count = health.expert_count;
                record.node.learned_bytes = health.learned_bytes;
                record.node.cpu_cores = cpu_cores;
                record.node.ram_bytes = ram_bytes;
                if let Some(model) = model {
                    record.node.label = model;
                }
                record.node.reason = Some(format!(
                    "serving via wired ADB forward tcp:{CLUSTER_FORWARD_PORT} → \
                     127.0.0.1:{CLUSTER_DEVICE_PORT} on-device (ephemeral push to {DEVICE_DIR}, \
                     nothing installed)"
                ));
                record.retry_at_unix_secs = 0;
            }
        });
        true
    }
}

// ---------------------------------------------------------------------
// Process-global manager + detection-only fallback snapshot
// ---------------------------------------------------------------------

static GLOBAL_MANAGER: OnceLock<Arc<ClusterManager>> = OnceLock::new();

/// The process-global manager, started on first use. In mock mode the
/// first health check runs synchronously so a freshly started API
/// reports the mock node truthfully right away; real-device bring-up
/// (push/start) always happens on the background polling thread.
pub fn manager() -> Arc<ClusterManager> {
    GLOBAL_MANAGER
        .get_or_init(|| {
            let manager = Arc::new(ClusterManager::from_env());
            if manager.config.is_mock_mode() {
                manager.poll_once();
            }
            manager.start_background();
            manager
        })
        .clone()
}

pub fn manager_if_started() -> Option<Arc<ClusterManager>> {
    GLOBAL_MANAGER.get().cloned()
}

/// Snapshot for display/API: the manager's if it is running in this
/// process, otherwise a detection-only snapshot that says so (never
/// starts polling/pushing as a side effect of a read).
pub fn status_snapshot() -> ClusterSnapshot {
    match manager_if_started() {
        Some(manager) => manager.snapshot(),
        None => {
            let mut snapshot = observe();
            snapshot.note = format!(
                "{} Cluster manager is not started in this process; detection only, no offload.",
                snapshot.note
            );
            snapshot
        }
    }
}

/// Detection pass without the manager: sysfs USB interfaces +
/// `adb devices -l`, nodes reported but never pushed to.
pub fn observe() -> ClusterSnapshot {
    let usb_interfaces = scan_usb_net_interfaces(Path::new("/sys/class/net"));
    let (adb_devices, adb_note) = list_adb_devices();
    let nodes = adb_devices
        .iter()
        .map(|device| {
            let state = match device.state.as_str() {
                "unauthorized" => "unauthorized",
                "offline" => "offline",
                "device" => "usable",
                _ => "detected",
            };
            let mut node = ClusterNode::new(&device.serial, &device.display_label(), state);
            node.reason = Some(
                "detected only in this snapshot; the cluster manager has not brought this node up"
                    .to_string(),
            );
            node
        })
        .collect();
    let mut snapshot = ClusterSnapshot {
        nodes,
        usb_interfaces,
        adb_devices,
        adb_installed: is_adb_installed(),
        note: adb_note,
        updated_unix_secs: now_unix_secs(),
        generation_active: 0,
        pending_switch: false,
    };
    if snapshot.usb_interfaces.is_empty() && snapshot.adb_devices.is_empty() {
        snapshot.note = "No USB network interface or ADB device visible.".to_string();
    }
    snapshot
}

/// `adb devices -l` via the real runner; failure is a note, not an error.
pub fn list_adb_devices() -> (Vec<AdbDevice>, String) {
    if !is_adb_installed() {
        return (
            Vec::new(),
            "adb is not installed; ADB device detection is unavailable until the \
             android-tools-adb package is installed"
                .to_string(),
        );
    }
    match RealCommandRunner.run(&adb_devices_argv("adb"), ADB_TIMEOUT) {
        Ok(output) if output.success() && !output.stdout.contains("error:") => {
            let devices = parse_adb_devices(&output.stdout);
            let note = if devices.is_empty() {
                "no ADB devices attached".to_string()
            } else {
                format!("{} ADB device(s) listed", devices.len())
            };
            (devices, note)
        }
        Ok(output) => (
            Vec::new(),
            format!("adb devices failed: {}", output.stdout.trim()),
        ),
        Err(error) => (Vec::new(), format!("adb devices failed: {error}")),
    }
}

// ---------------------------------------------------------------------
// Tests (injected runner/clock/health — no phone, no adb, no network)
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

    static TEST_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn fake_sysfs(interfaces: &[(&str, &str, bool)]) -> PathBuf {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = env::temp_dir().join(format!("stanbeyond-cluster-test-{id}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create temp dir");
        for (name, operstate, carrier) in interfaces {
            let dir = root.join(name);
            fs::create_dir_all(&dir).expect("create iface dir");
            fs::write(dir.join("operstate"), operstate).expect("write operstate");
            fs::write(dir.join("carrier"), if *carrier { "1" } else { "0" })
                .expect("write carrier");
        }
        let eth = root.join("eth0");
        fs::create_dir_all(&eth).expect("create eth0");
        fs::write(eth.join("operstate"), "up").expect("write eth0 operstate");
        root
    }

    fn staged_files() -> (PathBuf, PathBuf, PathBuf) {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = env::temp_dir().join(format!("stanbeyond-cluster-staged-{id}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create staged dir");
        let worker = root.join("seedcore-lab-android");
        let checkpoint = root.join("keimkern-scaled.ckpt");
        fs::write(&worker, b"fake android binary").unwrap();
        fs::write(&checkpoint, b"fake checkpoint").unwrap();
        (root, worker, checkpoint)
    }

    #[derive(Default)]
    struct FakeClock {
        millis: Mutex<u64>,
    }

    impl FakeClock {
        fn advance_secs(&self, secs: u64) {
            *self.millis.lock().unwrap() += secs * 1000;
        }
    }

    impl Clock for FakeClock {
        fn now_unix_secs(&self) -> u64 {
            1_700_000_000 + *self.millis.lock().unwrap() / 1000
        }
        fn sleep(&self, duration: Duration) {
            *self.millis.lock().unwrap() += duration.as_millis() as u64;
        }
    }

    struct FakeChild {
        running: Arc<AtomicBool>,
        killed: Arc<AtomicBool>,
    }

    impl ManagedChild for FakeChild {
        fn is_running(&mut self) -> bool {
            self.running.load(Ordering::SeqCst)
        }
        fn kill(&mut self) {
            self.killed.store(true, Ordering::SeqCst);
            self.running.store(false, Ordering::SeqCst);
        }
    }

    #[derive(Default)]
    struct FakeRunner {
        available: AtomicBool,
        devices_output: Mutex<String>,
        recorded: Mutex<Vec<Vec<String>>>,
        spawned: Mutex<Vec<Vec<String>>>,
        fail_substring: Mutex<Option<String>>,
        child_running: Arc<AtomicBool>,
        child_killed: Arc<AtomicBool>,
    }

    impl FakeRunner {
        fn new(devices_output: &str) -> Arc<Self> {
            Arc::new(Self {
                available: AtomicBool::new(true),
                devices_output: Mutex::new(devices_output.to_string()),
                child_running: Arc::new(AtomicBool::new(true)),
                ..Self::default()
            })
        }
        fn recorded(&self) -> Vec<Vec<String>> {
            self.recorded.lock().unwrap().clone()
        }
        fn set_devices(&self, output: &str) {
            *self.devices_output.lock().unwrap() = output.to_string();
        }
    }

    impl CommandRunner for FakeRunner {
        fn is_available(&self, _program: &str) -> bool {
            self.available.load(Ordering::SeqCst)
        }
        fn run(&self, argv: &[String], _timeout: Duration) -> Result<CommandOutput, String> {
            self.recorded.lock().unwrap().push(argv.to_vec());
            let joined = argv.join(" ");
            if let Some(fail) = self.fail_substring.lock().unwrap().as_ref() {
                if joined.contains(fail.as_str()) {
                    return Ok(CommandOutput {
                        status: Some(1),
                        stdout: String::new(),
                        stderr: "injected failure".to_string(),
                    });
                }
            }
            let stdout = if joined.contains("devices -l") {
                self.devices_output.lock().unwrap().clone()
            } else if joined.contains("getprop ro.product.model") {
                "Pixel 7 Pro\n".to_string()
            } else if joined.contains("/proc/meminfo") {
                "MemTotal:        7627016 kB\nMemFree:          123456 kB\n".to_string()
            } else if joined.contains("/proc/cpuinfo") {
                "processor\t: 0\nprocessor\t: 1\nprocessor\t: 2\nprocessor\t: 3\n".to_string()
            } else {
                String::new()
            };
            Ok(CommandOutput {
                status: Some(0),
                stdout,
                stderr: String::new(),
            })
        }
        fn spawn_managed(&self, argv: &[String]) -> Result<Box<dyn ManagedChild>, String> {
            self.spawned.lock().unwrap().push(argv.to_vec());
            self.child_running.store(true, Ordering::SeqCst);
            Ok(Box::new(FakeChild {
                running: Arc::clone(&self.child_running),
                killed: Arc::clone(&self.child_killed),
            }))
        }
    }

    #[derive(Default)]
    struct FakeHealth {
        results: Mutex<VecDeque<Result<NodeHealth, String>>>,
        fallback: Mutex<Option<Result<NodeHealth, String>>>,
    }

    impl FakeHealth {
        fn ok() -> Arc<Self> {
            Arc::new(Self {
                fallback: Mutex::new(Some(Ok(NodeHealth {
                    expert_count: Some(3),
                    learned_bytes: Some(582_000),
                    models: vec!["orion-synthexis".to_string()],
                }))),
                ..Self::default()
            })
        }
        fn down() -> Arc<Self> {
            Arc::new(Self {
                fallback: Mutex::new(Some(Err("connection refused".to_string()))),
                ..Self::default()
            })
        }
    }

    impl NodeHealthChecker for FakeHealth {
        fn check(&self, _node_url: &str) -> Result<NodeHealth, String> {
            if let Some(result) = self.results.lock().unwrap().pop_front() {
                return result;
            }
            self.fallback
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| Err("no fake health configured".to_string()))
        }
    }

    fn test_config(worker: &Path, checkpoint: &Path) -> ClusterConfig {
        ClusterConfig {
            worker_bin: worker.to_path_buf(),
            checkpoint: checkpoint.to_path_buf(),
            sysfs_net: PathBuf::from("/nonexistent/sys/class/net"),
            health_attempts: 3,
            ..ClusterConfig::default()
        }
    }

    fn test_manager(
        config: ClusterConfig,
        runner: Arc<FakeRunner>,
        clock: Arc<FakeClock>,
        health: Arc<FakeHealth>,
    ) -> Arc<ClusterManager> {
        Arc::new(ClusterManager::new(config, runner, clock, health))
    }

    const USABLE: &str = "List of devices attached\n\
        ABC123\tdevice usb:1-1 product:panther model:Pixel_7_Pro device:panther transport_id:1\n";

    #[test]
    fn usb_net_scan_finds_only_usb_interfaces_and_reports_state() {
        let root = fake_sysfs(&[("usb0", "up", true), ("enx001122334455", "down", false)]);
        let interfaces = scan_usb_net_interfaces(&root);
        assert_eq!(interfaces.len(), 2);
        assert_eq!(interfaces[0].name, "enx001122334455");
        assert!(!interfaces[0].is_up());
        assert_eq!(interfaces[1].name, "usb0");
        assert!(interfaces[1].is_up());
        let _ = fs::remove_dir_all(&root);
        assert!(scan_usb_net_interfaces(Path::new("/nonexistent/sys/class/net")).is_empty());
    }

    #[test]
    fn adb_devices_parsing_keeps_states_and_labels() {
        let output = "List of devices attached\n\
                      ABC123\tdevice usb:1-1 product:panther model:Pixel_7_Pro device:panther transport_id:1\n\
                      DEF456\tunauthorized usb:1-2\n\n";
        let devices = parse_adb_devices(output);
        assert_eq!(devices.len(), 2);
        assert!(devices[0].is_usable());
        assert_eq!(devices[0].display_label(), "Pixel_7_Pro");
        assert!(!devices[1].is_usable());
        assert_eq!(devices[1].state, "unauthorized");
        assert!(parse_adb_devices("List of devices attached\n\n").is_empty());
        assert!(parse_adb_devices("* daemon started successfully\n").is_empty());
    }

    #[test]
    fn adb_argv_construction_is_exact() {
        assert_eq!(adb_devices_argv("adb"), ["adb", "devices", "-l"]);
        assert_eq!(
            adb_mkdir_argv("adb", "ABC123"),
            [
                "adb",
                "-s",
                "ABC123",
                "shell",
                "mkdir -p /data/local/tmp/stanbeyond-synthexis/library"
            ]
        );
        assert_eq!(
            adb_push_worker_argv("adb", "ABC123", Path::new(STAGED_WORKER_BIN)),
            [
                "adb",
                "-s",
                "ABC123",
                "push",
                "/usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android",
                "/data/local/tmp/stanbeyond-synthexis/seedcore-lab"
            ]
        );
        assert_eq!(
            adb_push_checkpoint_argv("adb", "ABC123", Path::new(STAGED_CHECKPOINT)),
            [
                "adb",
                "-s",
                "ABC123",
                "push",
                "/usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt",
                "/data/local/tmp/stanbeyond-synthexis/keimkern-scaled.ckpt"
            ]
        );
        assert_eq!(
            adb_chmod_argv("adb", "ABC123"),
            [
                "adb",
                "-s",
                "ABC123",
                "shell",
                "chmod 755 /data/local/tmp/stanbeyond-synthexis/seedcore-lab"
            ]
        );
        assert_eq!(
            adb_forward_argv("adb", "ABC123"),
            ["adb", "-s", "ABC123", "forward", "tcp:18765", "tcp:8765"]
        );
        assert_eq!(
            adb_forward_remove_argv("adb", "ABC123"),
            ["adb", "-s", "ABC123", "forward", "--remove", "tcp:18765"]
        );
        assert_eq!(
            adb_start_argv("adb", "ABC123"),
            [
                "adb",
                "-s",
                "ABC123",
                "shell",
                "cd /data/local/tmp/stanbeyond-synthexis && ./seedcore-lab \
                 --serve 127.0.0.1:8765 --checkpoint ./keimkern-scaled.ckpt \
                 --library ./library"
            ]
        );
    }

    #[test]
    fn device_fact_parsers_never_fabricate() {
        assert_eq!(
            parse_meminfo_total_bytes("MemTotal:        7627016 kB\nMemFree: 1 kB\n"),
            Some(7627016 * 1024)
        );
        assert_eq!(parse_meminfo_total_bytes("MemFree: 1 kB\n"), None);
        assert_eq!(parse_meminfo_total_bytes(""), None);
        assert_eq!(
            parse_cpuinfo_cores("processor\t: 0\nmodel name: x\nprocessor\t: 1\n"),
            Some(2)
        );
        assert_eq!(parse_cpuinfo_cores("model name: x\n"), None);
        assert_eq!(
            parse_getprop("Pixel 7 Pro\n").as_deref(),
            Some("Pixel 7 Pro")
        );
        assert_eq!(parse_getprop("\n"), None);
        assert!(is_valid_serial("ABC123"));
        assert!(is_valid_serial("192.168.1.5:5555"));
        assert!(!is_valid_serial("-s"));
        assert!(!is_valid_serial("a;rm -rf /"));
        assert!(!is_valid_serial(""));
    }

    #[test]
    fn unauthorized_and_offline_are_reported_never_pushed() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new(
            "List of devices attached\nDEF456\tunauthorized usb:1-2\nGHI789\toffline usb:1-3\n",
        );
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mode(), "pending");
        assert!(!snapshot.inference_offload());
        assert_eq!(cluster_badge_text(&snapshot), "● Cluster pending…");
        let states: Vec<&str> = snapshot
            .nodes
            .iter()
            .map(|node| node.state.as_str())
            .collect();
        assert_eq!(states, ["unauthorized", "offline"]);
        assert!(snapshot.nodes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("Nothing was pushed"));
        // The only adb command run was the device listing.
        assert_eq!(runner.recorded(), vec![adb_devices_argv("adb")]);
        assert!(runner.spawned.lock().unwrap().is_empty());
    }

    #[test]
    fn usable_device_is_pushed_forwarded_started_and_healthy() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new(USABLE);
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mode(), "cluster");
        assert!(snapshot.inference_offload());
        assert_eq!(cluster_badge_text(&snapshot), "● Cluster · 1 node");
        let node = &snapshot.nodes[0];
        assert_eq!(node.state, "healthy");
        assert!(node.healthy);
        assert_eq!(node.runner_url.as_deref(), Some(DEFAULT_CLUSTER_NODE_URL));
        assert_eq!(node.expert_count, Some(3));
        assert_eq!(node.learned_bytes, Some(582_000));
        assert_eq!(node.cpu_cores, Some(4));
        assert_eq!(node.ram_bytes, Some(7627016 * 1024));
        assert_eq!(node.label, "Pixel 7 Pro");
        assert!(!node.mock);
        let recorded = runner.recorded();
        let joined: Vec<String> = recorded.iter().map(|argv| argv.join(" ")).collect();
        // mkdir precedes pushes (adb push creates no parent dirs).
        let position = |needle: &str| {
            joined
                .iter()
                .position(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle} in {joined:?}"))
        };
        assert!(position("mkdir -p") < position("push"));
        assert!(position("seedcore-lab-android") < position("keimkern-scaled.ckpt"));
        assert!(position("chmod 755") < position("forward tcp:18765"));
        assert_eq!(
            runner.spawned.lock().unwrap().clone(),
            vec![adb_start_argv("adb", "ABC123")]
        );
        let value = snapshot.to_json();
        assert_eq!(value["mode"], "cluster");
        assert_eq!(value["inference_offload"], true);
        assert_eq!(value["nodes"][0]["serial"], "ABC123");
        assert_eq!(value["nodes"][0]["healthy"], true);
    }

    #[test]
    fn missing_worker_binary_is_standalone_with_honest_reason() {
        let runner = FakeRunner::new(USABLE);
        let manager = test_manager(
            test_config(
                Path::new("/nonexistent/seedcore-lab-android"),
                Path::new("/nonexistent/keimkern-scaled.ckpt"),
            ),
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mode(), "pending");
        assert!(!snapshot.inference_offload());
        assert_eq!(snapshot.nodes[0].state, "usable");
        assert!(snapshot.nodes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("not staged"));
        assert_eq!(runner.recorded(), vec![adb_devices_argv("adb")]);
    }

    #[test]
    fn no_adb_and_no_device_are_standalone() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new("List of devices attached\n\n");
        runner.available.store(false, Ordering::SeqCst);
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mode(), "standalone");
        assert_eq!(cluster_badge_text(&snapshot), "● Standalone");
        assert!(!snapshot.inference_offload());
        assert!(snapshot
            .inference_offload_reason()
            .contains("adb is not installed"));
        assert!(runner.recorded().is_empty());

        runner.available.store(true, Ordering::SeqCst);
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mode(), "standalone");
        assert!(snapshot.note.contains("no ADB devices"));
    }

    #[test]
    fn unplug_marks_lost_kills_child_and_removes_forward() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new(USABLE);
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        assert_eq!(manager.snapshot().mode(), "cluster");
        runner.set_devices("List of devices attached\n\n");
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mode(), "standalone");
        assert!(!snapshot.inference_offload());
        assert_eq!(snapshot.nodes[0].state, "lost");
        assert!(snapshot.nodes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("unplugged"));
        assert!(runner.child_killed.load(Ordering::SeqCst));
        assert!(runner
            .recorded()
            .contains(&adb_forward_remove_argv("adb", "ABC123")));
    }

    #[test]
    fn push_failure_backs_off_then_retries_after_clock_advances() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new(USABLE);
        *runner.fail_substring.lock().unwrap() = Some("push".to_string());
        let clock = Arc::new(FakeClock::default());
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            Arc::clone(&runner),
            Arc::clone(&clock),
            FakeHealth::ok(),
        );
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.nodes[0].state, "failed");
        assert!(!snapshot.inference_offload());
        assert!(runner.spawned.lock().unwrap().is_empty());
        // Immediate re-poll does not hammer the phone during backoff.
        let recorded_before = runner.recorded().len();
        manager.poll_once();
        assert_eq!(runner.recorded().len(), recorded_before + 1); // devices only
        assert!(manager.snapshot().nodes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("retry in"));
        *runner.fail_substring.lock().unwrap() = None;
        clock.advance_secs(16);
        manager.poll_once();
        assert_eq!(manager.snapshot().mode(), "cluster");
    }

    #[test]
    fn unhealthy_node_is_torn_down_not_claimed() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new(USABLE);
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            FakeHealth::down(),
        );
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.nodes[0].state, "failed");
        assert!(!snapshot.nodes[0].healthy);
        assert!(!snapshot.inference_offload());
        assert!(runner.child_killed.load(Ordering::SeqCst));
        assert!(runner
            .recorded()
            .contains(&adb_forward_remove_argv("adb", "ABC123")));
    }

    #[test]
    fn mock_node_is_healthy_labelled_and_never_a_real_device() {
        let runner = FakeRunner::new("");
        let mut config = test_config(
            Path::new("/nonexistent/bin"),
            Path::new("/nonexistent/ckpt"),
        );
        config.node_url_override = Some("http://127.0.0.1:18765".to_string());
        config.node_label_override = Some("coordinator mock".to_string());
        let manager = test_manager(
            config,
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mode(), "cluster");
        assert!(snapshot.inference_offload());
        let node = &snapshot.nodes[0];
        assert_eq!(node.serial, "mock");
        assert_eq!(node.label, "coordinator mock");
        assert!(node.mock);
        assert!(node
            .reason
            .as_deref()
            .unwrap()
            .contains("not a real device"));
        assert!(snapshot
            .inference_offload_reason()
            .contains("not a real device"));
        // Mock mode runs no adb commands at all.
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn mock_down_and_mock_non_loopback_are_standalone() {
        let runner = FakeRunner::new("");
        let mut config = test_config(
            Path::new("/nonexistent/bin"),
            Path::new("/nonexistent/ckpt"),
        );
        config.node_url_override = Some("http://127.0.0.1:18765".to_string());
        let manager = test_manager(
            config.clone(),
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            FakeHealth::down(),
        );
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mode(), "standalone");
        assert!(!snapshot.inference_offload());
        assert_eq!(snapshot.nodes[0].state, "failed");
        assert!(snapshot.nodes[0].mock);

        config.node_url_override = Some("http://192.168.1.10:18765".to_string());
        let manager = test_manager(
            config,
            runner,
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mode(), "standalone");
        assert!(!snapshot.nodes[0].healthy);
        assert!(snapshot.nodes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("not loopback"));
    }

    fn healthy_snapshot() -> ClusterSnapshot {
        let mut node = ClusterNode::new("ABC123", "Pixel 7 Pro", "healthy");
        node.healthy = true;
        node.runner_url = Some(DEFAULT_CLUSTER_NODE_URL.to_string());
        ClusterSnapshot {
            nodes: vec![node],
            ..ClusterSnapshot::default()
        }
    }

    fn down_error(url: &str) -> RunnerError {
        RunnerError::Down {
            base_url: url.to_string(),
            detail: "Connection refused".to_string(),
        }
    }

    #[test]
    fn routing_plan_pseudo_local_generation_cluster() {
        let snapshot = healthy_snapshot();
        let pseudo = plan_route(PSEUDO_MODEL, &snapshot);
        assert_eq!(pseudo.primary, RouteTarget::Local);
        assert!(matches!(pseudo.fallback, Some(RouteTarget::Cluster(_))));
        let generation = plan_route("orion-synthexis", &snapshot);
        assert!(matches!(generation.primary, RouteTarget::Cluster(_)));
        assert_eq!(generation.fallback, Some(RouteTarget::Local));
        let standalone = plan_route("keimkern-chat", &ClusterSnapshot::default());
        assert_eq!(standalone.primary, RouteTarget::Local);
        assert_eq!(standalone.fallback, None);
    }

    #[test]
    fn cluster_failure_falls_back_to_local_exactly_once() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new(USABLE);
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            runner,
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        let mut attempts: Vec<String> = Vec::new();
        let routed = execute_routed(&manager, "orion-synthexis", |target| {
            attempts.push(target.routed_to().to_string());
            match target {
                RouteTarget::Cluster(_) => Err(down_error(DEFAULT_CLUSTER_NODE_URL)),
                RouteTarget::Local => Ok("local answer"),
            }
        })
        .unwrap();
        assert_eq!(routed.value, "local answer");
        assert_eq!(attempts, ["cluster", "local"]);
        assert_eq!(routed.attribution.routed_to, "local");
        assert!(routed.attribution.fallback);
        assert!(routed.attribution.reason.contains("fell back once"));
        assert_eq!(manager.snapshot().generation_active, 0);
    }

    #[test]
    fn pseudo_stays_local_and_only_falls_back_when_local_is_down() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new(USABLE);
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            runner,
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        // Local answers: cluster is never attempted.
        let mut attempts = 0;
        let routed = execute_routed(&manager, PSEUDO_MODEL, |target| {
            attempts += 1;
            assert_eq!(target.routed_to(), "local");
            Ok("5")
        })
        .unwrap();
        assert_eq!(attempts, 1);
        assert!(!routed.attribution.fallback);
        // Local down pre-response: one cluster fallback.
        let routed = execute_routed(&manager, PSEUDO_MODEL, |target| match target {
            RouteTarget::Local => Err(down_error("http://127.0.0.1:8765")),
            RouteTarget::Cluster(_) => Ok("5 from cluster"),
        })
        .unwrap();
        assert_eq!(routed.value, "5 from cluster");
        assert_eq!(routed.attribution.routed_to, "cluster");
        assert_eq!(routed.attribution.node_serial.as_deref(), Some("ABC123"));
        assert!(routed.attribution.fallback);
        // Local HTTP error is a response: no fallback, no duplication.
        let error = execute_routed::<()>(&manager, PSEUDO_MODEL, |target| {
            assert_eq!(target.routed_to(), "local");
            Err(RunnerError::Http {
                status: 400,
                message: "bad request".to_string(),
            })
        })
        .unwrap_err();
        assert_eq!(error.status, 400);
        assert!(!error.attribution.fallback);
    }

    #[test]
    fn both_down_is_honest_503_with_attribution_shape() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new(USABLE);
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            runner,
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        let error = execute_routed::<()>(&manager, "orion-synthexis", |target| match target {
            RouteTarget::Cluster(_) => Err(down_error(DEFAULT_CLUSTER_NODE_URL)),
            RouteTarget::Local => Err(down_error("http://127.0.0.1:8765")),
        })
        .unwrap_err();
        assert_eq!(error.status, 503);
        assert!(error.message.contains("Both"), "{}", error.message);
        assert!(error.message.contains("No answer was generated"));
        let value = error.attribution.to_json();
        assert_eq!(value["routed_to"], "local");
        assert_eq!(value["node_serial"], Value::Null);
        assert_eq!(value["node_label"], Value::Null);
        assert_eq!(value["fallback"], true);
        assert!(value["reason"].as_str().unwrap().contains("also failed"));

        // Cluster attribution shape on the happy path.
        let routed = execute_routed(&manager, "keimkern", |_| Ok(())).unwrap();
        let value = routed.attribution.to_json();
        assert_eq!(value["routed_to"], "cluster");
        assert_eq!(value["node_serial"], "ABC123");
        assert_eq!(value["node_label"], "Pixel 7 Pro");
        assert_eq!(value["fallback"], false);
        assert!(routed
            .attribution
            .summary()
            .contains("routed to cluster node ABC123"));
    }

    #[test]
    fn deferred_switch_during_generation_applies_to_next_request() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new("List of devices attached\n\n");
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            FakeHealth::ok(),
        );
        manager.poll_once();
        assert_eq!(manager.snapshot().mode(), "standalone");
        // In-flight request: plan snapshotted before the device appears.
        let generation = manager.begin_generation();
        let in_flight_plan = plan_route("orion-synthexis", &manager.snapshot());
        assert_eq!(in_flight_plan.primary, RouteTarget::Local);
        // Device attaches and becomes healthy mid-generation.
        runner.set_devices(USABLE);
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert!(snapshot.healthy_node().is_some());
        assert_eq!(snapshot.generation_active, 1);
        assert!(snapshot.pending_switch);
        assert_eq!(snapshot.mode(), "pending");
        assert_eq!(cluster_badge_text(&snapshot), "● Cluster pending…");
        // The in-flight plan is untouched by the attach.
        assert_eq!(in_flight_plan.primary, RouteTarget::Local);
        assert_eq!(in_flight_plan.fallback, None);
        // After the generation ends, the switch applies.
        drop(generation);
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.generation_active, 0);
        assert!(!snapshot.pending_switch);
        assert_eq!(snapshot.mode(), "cluster");
        let next_plan = plan_route("orion-synthexis", &snapshot);
        assert!(matches!(next_plan.primary, RouteTarget::Cluster(_)));
    }

    #[test]
    fn healthy_node_is_not_torn_down_mid_generation() {
        let (_root, worker, checkpoint) = staged_files();
        let runner = FakeRunner::new(USABLE);
        let health = FakeHealth::ok();
        let manager = test_manager(
            test_config(&worker, &checkpoint),
            Arc::clone(&runner),
            Arc::new(FakeClock::default()),
            Arc::clone(&health),
        );
        manager.poll_once();
        assert_eq!(manager.snapshot().mode(), "cluster");
        // Health starts failing while a generation is in flight: the
        // node keeps serving untouched and the mode reports pending.
        *health.fallback.lock().unwrap() = Some(Err("busy generating".to_string()));
        let generation = manager.begin_generation();
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert!(snapshot.nodes[0].healthy);
        assert_eq!(snapshot.mode(), "pending");
        assert!(!runner.child_killed.load(Ordering::SeqCst));
        // After the generation, the next poll rechecks and tears down.
        drop(generation);
        manager.poll_once();
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.nodes[0].state, "failed");
        assert!(!snapshot.inference_offload());
        assert!(runner.child_killed.load(Ordering::SeqCst));
    }

    #[test]
    fn snapshot_json_contract_standalone_and_pending() {
        let standalone = ClusterSnapshot::default();
        assert_eq!(cluster_badge_text(&standalone), "● Standalone");
        let value = standalone.to_json();
        assert_eq!(value["mode"], "standalone");
        assert_eq!(value["inference_offload"], false);
        assert!(value["nodes"].as_array().unwrap().is_empty());
        assert!(value["reason"].as_str().unwrap().contains("no healthy"));

        let mut node = ClusterNode::new("DEF456", "DEF456", "unauthorized");
        node.reason = Some("approve USB debugging".to_string());
        let pending = ClusterSnapshot {
            nodes: vec![node],
            ..ClusterSnapshot::default()
        };
        assert_eq!(pending.mode(), "pending");
        let value = pending.to_json();
        assert_eq!(value["nodes"][0]["state"], "unauthorized");
        assert_eq!(value["nodes"][0]["healthy"], false);
        assert_eq!(value["nodes"][0]["runner_url"], Value::Null);
        assert_eq!(value["inference_offload"], false);
    }
}
