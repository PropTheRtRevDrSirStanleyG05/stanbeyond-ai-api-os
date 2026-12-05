//! USB clustering: wired ADB zero-install worker push + USB-network
//! discovery, with safe standalone/cluster auto-switching.
//!
//! Final clustering decision (Chat 2, Dec 3): wired clustering for
//! Android/ChromeOS devices over ADB, ending on an ephemeral push — a
//! small Rust worker is pushed to `/data/local/tmp/ai_worker`, runs in
//! the foreground of an `adb shell` session, and dies with that session
//! when the cable is unplugged. No installed app; a companion APK is a
//! fallback only, documented in `docs/USB_CLUSTERING.md` and not built
//! here. Earlier Wi-Fi / generic RPC clustering was overruled and is
//! not implemented.
//!
//! What this module does and does not do:
//!
//! * It discovers USB network interfaces (`usb*` / `enx*` under
//!   `/sys/class/net`) and ADB devices (`adb devices -l`).
//! * It pushes/starts the worker, forwards its port, pings it, and
//!   cleans up (best effort) when the device goes away.
//! * It owns the standalone/cluster state machine. A mode switch is
//!   never applied while a generation is running: it is deferred until
//!   the generation finishes (or the user stops it), and the GUI/API
//!   report the pending switch. A running generation is never killed
//!   by a plug/unplug event.
//! * It does NOT run inference itself. Inference offload is a
//!   separate layer on top (see "Inference offload" below): the
//!   worker protocol (v1) stays ping/info/shutdown only, and a
//!   `llama-rpc-server` binary is pushed alongside it to serve
//!   llama.cpp RPC compute. Generation still runs locally unless
//!   the user opts into offload and a live RPC peer is reachable.
//!
//! Inference offload (llama.cpp RPC, v1.1.0):
//!
//! * The phone runs `llama-rpc-server` (CMake target
//!   `ggml-rpc-server`, `tools/rpc/rpc-server.cpp` at v1.1.0), built
//!   for aarch64 Android with `scripts/build-rpc-server-android.sh`
//!   and pushed ephemerally to `/data/local/tmp/llama-rpc-server`
//!   next to the Rust worker. It takes NO model file: the laptop's
//!   llama-cli uploads the offloaded layers' weights to it over the
//!   adb forward, and it serves CPU compute on the phone.
//! * The server binds `127.0.0.1:50052` on the device (its default);
//!   the host forwards `tcp:50052` to the host loopback, so the RPC
//!   port is never exposed beyond the USB link / loopback. The host
//!   passes `--rpc 127.0.0.1:50052` plus `--ngl 99`, which sends the
//!   last `--ngl` layers to the RPC peer (RPC devices are first in
//!   llama.cpp's device list, so with one peer all offloaded layers
//!   go to it). Weights are re-uploaded on every run unless the
//!   server runs with `--cache` (it does here, with
//!   `LLAMA_CACHE=/data/local/tmp/llama-rpc-cache` on the device),
//!   in which case repeat runs of the same model reuse the
//!   on-device weight cache.
//! * Only ONE peer can hold the `tcp:50052` forward at a time, so
//!   the supervisor gives the RPC slot to the first eligible
//!   device; other eligible devices report `standby`.
//! * Liveness is a real protocol probe, not just a TCP connect: the
//!   host performs the ggml RPC HELLO handshake (command 14,
//!   protocol v10.0) and checks the server's reported version.
//! * Offload is opt-in (off by default) in the GUI and the API.
//!   When it is on and a live peer exists, the generation request
//!   uses the peer; when the peer is gone, generation runs locally
//!   and says so. If the peer drops mid-generation, the run fails
//!   cleanly (never hangs, never silently continues locally with
//!   partial output) and the next run is local-only unless the peer
//!   is back — see `inference::run_generation` for the retry rules.
//!
//! Safe defaults: every fallible step logs and skips. No `adb`
//! binary, no worker binary, no device, no sysfs entry — the
//! appliance keeps running standalone. Nothing here runs at boot
//! except the udev-triggered oneshot helpers, which always exit 0.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Path on the Android/ChromeOS device where the worker is pushed.
/// `/data/local/tmp` is world-writable on stock Android and needs no
/// installed app; the file is removed again on clean disconnect.
pub const WORKER_DEVICE_PATH: &str = "/data/local/tmp/ai_worker";
/// Local TCP port the worker listens on (device side) and the host
/// forwards to. Loopback only on both ends.
pub const WORKER_PORT: u16 = 18080;
/// Worker protocol version. Host and worker must agree; a mismatch is
/// reported, never silently accepted.
pub const WORKER_PROTOCOL_VERSION: u32 = 1;
/// Path on the device where the llama.cpp RPC server is pushed,
/// next to the Rust worker. Same ephemeral rules: world-writable
/// tmp path, no installed app, removed on clean disconnect.
pub const RPC_SERVER_DEVICE_PATH: &str = "/data/local/tmp/llama-rpc-server";
/// Default llama.cpp RPC port (`llama-rpc-server --port` default,
/// v1.1.0). The host forwards this port to its own loopback, so the
/// `--rpc` endpoint the laptop passes is always the loopback
/// address below — never a LAN address.
pub const RPC_PORT: u16 = 50052;
/// Host-side `--rpc` endpoint for a peer reached through the adb
/// forward. Loopback only on both ends.
pub const RPC_HOST_ENDPOINT: &str = "127.0.0.1:50052";
/// On-device weight-cache directory for the RPC server
/// (`LLAMA_CACHE`, used with the server's `--cache` flag). Repeat
/// runs of the same model reuse cached weights instead of
/// re-uploading them; `/data/local/tmp` is cleared on phone reboot.
pub const RPC_CACHE_DEVICE_PATH: &str = "/data/local/tmp/llama-rpc-cache";
/// ggml RPC protocol version the host probes for
/// (`RPC_PROTO_MAJOR_VERSION` / `RPC_PROTO_MINOR_VERSION` in
/// `ggml/include/ggml-rpc.h` at v1.1.0).
pub const RPC_PROTO_MAJOR_VERSION: u8 = 10;
pub const RPC_PROTO_MINOR_VERSION: u8 = 0;
/// Layers offloaded to the RPC peer when offload is on
/// (`--ngl`). 99 is `inference::MAX_GPU_LAYERS`: with a single RPC
/// peer, llama.cpp sends the last `--ngl` layers to it, so 99 means
/// "all layers the model has". A peer that cannot hold them fails
/// the run at load time, and the inference layer retries locally
/// (see `inference::run_generation`).
pub const OFFLOAD_GPU_LAYERS: u32 = 99;
/// Flag file a udev-triggered helper touches to ask the GUI for an
/// immediate rescan. World-readable; the GUI also polls on a timer,
/// so a stale/missing flag only costs a few seconds.
pub const RESCAN_FLAG_PATH: &str = "/run/stanbeyond/cluster-rescan";
/// How long the supervisor waits between discovery cycles.
pub const DISCOVERY_INTERVAL: Duration = Duration::from_secs(5);
/// How long a subprocess (`adb ...`) may take before it is killed.
pub const ADB_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a worker ping may take before the node counts unreachable.
pub const WORKER_PING_TIMEOUT: Duration = Duration::from_secs(3);
/// Minimum gap between push retries for the same device serial.
pub const PUSH_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// Where the host looks for the Android worker binary, in order.
/// The env var wins so a staged/test binary can be pointed at
/// without touching the image.
pub fn worker_binary_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(path) = env::var("STANBEYOND_AI_WORKER") {
        if !path.trim().is_empty() {
            candidates.push(PathBuf::from(path));
        }
    }
    candidates.push(PathBuf::from("/usr/share/stanbeyond/ai_worker"));
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            candidates.push(PathBuf::from(home).join(".local/share/stanbeyond/ai_worker"));
        }
    }
    // A worker staged on a mounted USB model drive (read-only mount).
    candidates.push(PathBuf::from("/mnt/usb_models/ai_worker"));
    candidates
}

/// First candidate that exists and is a file. `None` means the push
/// path is unavailable; discovery still runs and reports the device.
pub fn find_worker_binary() -> Option<PathBuf> {
    find_worker_binary_in(&worker_binary_candidates())
}

pub(crate) fn find_worker_binary_in(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|path| path.is_file()).cloned()
}

/// Where the host looks for the llama.cpp RPC server binary
/// (`llama-rpc-server`, aarch64 Android), in order. Same lookup
/// shape as the worker binary: env var wins, then the image install
/// location, then the per-user staging dir, then a mounted USB
/// model drive.
pub fn rpc_server_binary_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(path) = env::var("STANBEYOND_RPC_SERVER") {
        if !path.trim().is_empty() {
            candidates.push(PathBuf::from(path));
        }
    }
    candidates.push(PathBuf::from("/usr/share/stanbeyond/llama-rpc-server"));
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            candidates.push(PathBuf::from(home).join(".local/share/stanbeyond/llama-rpc-server"));
        }
    }
    candidates.push(PathBuf::from("/mnt/usb_models/llama-rpc-server"));
    candidates
}

/// First candidate that exists and is a file. `None` means the
/// offload path is unavailable; discovery and the Rust worker still
/// run, and generation stays local.
pub fn find_rpc_server_binary() -> Option<PathBuf> {
    find_rpc_server_binary_in(&rpc_server_binary_candidates())
}

pub(crate) fn find_rpc_server_binary_in(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|path| path.is_file()).cloned()
}

/// Kind of cluster peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    /// Android/ChromeOS device reached over ADB.
    AdbWorker,
    /// USB network interface (RNDIS/ECM tether) that is up. A link,
    /// not a worker: it shows a peer is attached, but no compute is
    /// offered until a worker answers on it.
    UsbNet,
}

impl NodeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::AdbWorker => "ADB worker",
            Self::UsbNet => "USB network",
        }
    }
}

/// Lifecycle of one node. `Detected` never contributes compute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeState {
    /// Seen by discovery, nothing else established.
    Detected,
    /// Eligible ADB device, but no worker binary is installed on the
    /// host, so nothing was pushed.
    WorkerMissing,
    /// Push/forward in progress (transient; never stuck: a cycle that
    /// sees the same node still pushing re-drives it).
    Pushing,
    /// Worker process running and answering pings.
    WorkerRunning,
    /// Worker was running but the last ping failed.
    Unreachable,
}

impl NodeState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Detected => "detected",
            Self::WorkerMissing => "worker not installed",
            Self::Pushing => "starting worker",
            Self::WorkerRunning => "worker running",
            Self::Unreachable => "unreachable",
        }
    }
}

/// One discovered peer.
#[derive(Debug, Clone)]
pub struct ClusterNode {
    /// Stable id: ADB serial, or interface name for USB net.
    pub id: String,
    pub kind: NodeKind,
    /// Human label: device model / product, or interface name.
    pub label: String,
    pub state: NodeState,
    /// Extra detail: eligibility reason, push error, worker model…
    pub detail: String,
    /// Worker-reported info, once it answers `info`.
    pub worker: Option<WorkerInfo>,
    /// RPC server state on this node. Independent of the worker
    /// state: a node can serve RPC compute without the Rust worker,
    /// and vice versa.
    pub rpc: RpcState,
    /// Extra detail for the RPC state: push error, probe failure…
    pub rpc_detail: String,
    /// HELLO info from the live RPC server, once it answers.
    pub rpc_server: Option<RpcServerInfo>,
    pub last_seen_unix_secs: u64,
}

/// Info a running worker reports about its device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerInfo {
    pub model: String,
    pub cores: u32,
    pub mem_total_kib: u64,
}

/// Lifecycle of the llama.cpp RPC server on one node. Only one node
/// can hold the `tcp:50052` forward at a time, so at most one node
/// is `Running`; other eligible nodes are `Standby`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcState {
    /// No RPC server binary is installed on the host, so nothing
    /// was pushed.
    NotInstalled,
    /// This observation did not establish RPC state (the read-only
    /// API scan: it probes the shared endpoint but cannot attribute
    /// the server to one node when several devices are attached).
    Unknown,
    /// Eligible, but another node already holds the RPC slot.
    Standby,
    /// Push/forward in progress (transient).
    Pushing,
    /// RPC server running and answering the HELLO handshake.
    Running,
    /// RPC server was pushed/started but the HELLO probe failed, or
    /// the push failed.
    Unreachable,
}

impl RpcState {
    pub fn label(self) -> &'static str {
        match self {
            Self::NotInstalled => "rpc server not installed",
            Self::Unknown => "rpc state unknown",
            Self::Standby => "rpc standby",
            Self::Pushing => "starting rpc server",
            Self::Running => "rpc server running",
            Self::Unreachable => "rpc unreachable",
        }
    }
}

/// What a live RPC server reported in the HELLO handshake
/// (`rpc_msg_hello_rsp` in `ggml/src/ggml-rpc/ggml-rpc.cpp` at
/// v1.1.0: protocol v10.0, `flags` bit 0 set when the server has a
/// weight cache directory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcServerInfo {
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
    /// True when the server was started with `--cache`: repeat runs
    /// of the same model reuse its on-device weight cache instead
    /// of re-uploading weights.
    pub hash_cache: bool,
}

impl RpcServerInfo {
    pub fn version_string(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Appliance mode. Cluster means at least one live node; it does not
/// by itself mean inference is offloaded (see module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterMode {
    Standalone,
    Cluster,
}

impl ClusterMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standalone => "Standalone",
            Self::Cluster => "Cluster",
        }
    }
}

/// Point-in-time view of clustering, shared with the GUI and API.
#[derive(Debug, Clone)]
pub struct ClusterSnapshot {
    pub mode: ClusterMode,
    /// Mode the state machine wants, once the running generation (if
    /// any) finishes. `None` means no switch is pending.
    pub pending_mode: Option<ClusterMode>,
    pub nodes: Vec<ClusterNode>,
    /// One-line human note: why this mode, what is pending, what failed.
    pub note: String,
    pub updated_unix_secs: u64,
    pub generation_running: bool,
    pub adb_installed: bool,
    pub worker_binary_installed: bool,
    pub rpc_server_binary_installed: bool,
    /// True when a node reports a live RPC server (HELLO handshake
    /// succeeded). Offload is only ever offered when this is true.
    pub offload_available: bool,
    /// HELLO info from the live RPC peer, when one is reachable.
    /// `None` means no peer answered, even if nodes are attached.
    pub offload_server: Option<RpcServerInfo>,
}

impl Default for ClusterSnapshot {
    fn default() -> Self {
        Self {
            mode: ClusterMode::Standalone,
            pending_mode: None,
            nodes: Vec::new(),
            note: "Cluster discovery starting…".to_string(),
            updated_unix_secs: now_unix_secs(),
            generation_running: false,
            adb_installed: false,
            worker_binary_installed: false,
            rpc_server_binary_installed: false,
            offload_available: false,
            offload_server: None,
        }
    }
}

impl ClusterSnapshot {
    /// Nodes currently contributing to cluster mode.
    pub fn live_nodes(&self) -> Vec<&ClusterNode> {
        self.nodes
            .iter()
            .filter(|node| node.state == NodeState::WorkerRunning)
            .collect()
    }

    /// Nodes with a live RPC server (at most one: the `tcp:50052`
    /// forward is a single host port).
    pub fn live_rpc_nodes(&self) -> Vec<&ClusterNode> {
        self.nodes
            .iter()
            .filter(|node| node.rpc == RpcState::Running)
            .collect()
    }

    /// The `--rpc` value to pass when offload is requested and a
    /// live peer exists. `None` means generation must run locally.
    /// Always the loopback endpoint: the peer is reached through
    /// the adb forward, never over a LAN.
    pub fn offload_rpc_servers(&self) -> Option<&'static str> {
        if self.offload_available {
            Some(RPC_HOST_ENDPOINT)
        } else {
            None
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "object": "cluster_status",
            "mode": self.mode.label(),
            "pending_mode": self.pending_mode.map(|mode| mode.label()),
            "generation_running": self.generation_running,
            "node_count": self.nodes.len(),
            "live_node_count": self.live_nodes().len(),
            "adb_installed": self.adb_installed,
            "worker_binary_installed": self.worker_binary_installed,
            "worker_device_path": WORKER_DEVICE_PATH,
            "worker_port": WORKER_PORT,
            "worker_protocol_version": WORKER_PROTOCOL_VERSION,
            "note": self.note,
            "updated_unix_secs": self.updated_unix_secs,
            "offload": {
                "available": self.offload_available,
                "endpoint": self.offload_rpc_servers(),
                "rpc_server_binary_installed": self.rpc_server_binary_installed,
                "rpc_device_path": RPC_SERVER_DEVICE_PATH,
                "rpc_port": RPC_PORT,
                "rpc_protocol": format!("{RPC_PROTO_MAJOR_VERSION}.{RPC_PROTO_MINOR_VERSION}"),
                "offload_gpu_layers": OFFLOAD_GPU_LAYERS,
                "server": self.offload_server.as_ref().map(|server| json!({
                    "protocol": server.version_string(),
                    "hash_cache": server.hash_cache,
                })),
                "scope": "Inference offload is opt-in (off by default) and only happens when a live RPC peer is reachable and the user enabled it; otherwise generation runs locally. When active, the last --ngl layers run on the peer (RPC devices are first in llama.cpp's device list) and weights are uploaded per run unless the peer's --cache is on. The RPC port is loopback-only on both ends (adb forward); it is never exposed on a LAN.",
            },
            "scope": "Live USB/ADB discovery observation. Cluster mode means at least one worker node is answering. It does not by itself mean inference is offloaded — offload is opt-in and needs a live RPC peer (see the offload block). No speed, memory-fit, or quality claim is made for any node.",
            "nodes": self.nodes.iter().map(|node| json!({
                "id": node.id,
                "kind": node.kind.label(),
                "label": node.label,
                "state": node.state.label(),
                "detail": node.detail,
                "last_seen_unix_secs": node.last_seen_unix_secs,
                "worker": node.worker.as_ref().map(|worker| json!({
                    "model": worker.model,
                    "cores": worker.cores,
                    "mem_total_kib": worker.mem_total_kib,
                })),
                "rpc": {
                    "state": node.rpc.label(),
                    "detail": node.rpc_detail,
                    "server": node.rpc_server.as_ref().map(|server| json!({
                        "protocol": server.version_string(),
                        "hash_cache": server.hash_cache,
                    })),
                },
            })).collect::<Vec<_>>(),
        })
    }
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------
// USB network discovery (sysfs, no subprocess)
// ---------------------------------------------------------------------

/// One USB network interface seen under `/sys/class/net`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbNetInterface {
    pub name: String,
    /// `operstate` content, e.g. "up" / "down" / "unknown".
    pub operstate: String,
    /// Whether the kernel reports a carrier.
    pub carrier: bool,
}

impl UsbNetInterface {
    pub fn is_up(&self) -> bool {
        self.operstate == "up" || self.carrier
    }
}

/// Scan `/sys/class/net` (or a test double) for `usb*` / `enx*`
/// interfaces. Missing directory or unreadable entries yield an
/// empty list, never an error: discovery must not fail the caller.
pub fn scan_usb_net_interfaces(sysfs_net: &Path) -> Vec<UsbNetInterface> {
    scan_usb_net_interfaces_at(sysfs_net)
}

fn scan_usb_net_interfaces_at(sysfs_net: &Path) -> Vec<UsbNetInterface> {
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

/// One device line from `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    /// Raw state field: "device", "unauthorized", "offline", …
    pub state: String,
    pub model: Option<String>,
    pub product: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
}

impl AdbDevice {
    /// Only `device` state is authorized and usable. Everything else
    /// is reported with its reason, never treated as a node.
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

/// Parse `adb devices [-l]` output. The first line is the
/// "* daemon …" / "List of devices attached" header and is skipped;
/// blank lines and daemon chatter are ignored. Returns only lines
/// with a serial and a state field.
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
        let Some(state) = fields.next() else {
            continue;
        };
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

/// Whether an `adb` executable is findable on PATH. Pure lookup, no
/// subprocess: the daemon is not started by this check.
pub fn is_adb_installed() -> bool {
    env::var_os("PATH").map_or(false, |path| {
        env::split_paths(&path)
            .any(|dir| dir.join("adb").is_file() || dir.join("adb.exe").is_file())
    })
}

/// Run a command with a timeout. On timeout the child is killed and
/// an error is returned. Stdout is captured; stderr is discarded
/// (callers that need it use `run_adb`'s logging instead).
fn run_with_timeout(mut command: Command, timeout: Duration) -> Result<String, String> {
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start command: {error}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "could not capture command output".to_string())?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut output = String::new();
        let _ = stdout.read_to_string(&mut output);
        let _ = sender.send(output);
    });
    match receiver.recv_timeout(timeout) {
        Ok(output) => {
            let _ = child.wait();
            Ok(output)
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(format!("command timed out after {timeout:?}"))
        }
    }
}

/// argv for `adb devices -l`, as plain strings for testability.
pub fn adb_devices_argv() -> Vec<String> {
    vec!["adb".into(), "devices".into(), "-l".into()]
}

/// argv for pushing the worker to a device.
pub fn adb_push_argv(serial: &str, local_path: &Path) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "push".into(),
        local_path.to_string_lossy().into_owned(),
        WORKER_DEVICE_PATH.into(),
    ]
}

/// argv for making the pushed worker executable on the device.
pub fn adb_chmod_argv(serial: &str) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "shell".into(),
        "chmod".into(),
        "755".into(),
        WORKER_DEVICE_PATH.into(),
    ]
}

/// argv for forwarding the worker port to the host loopback.
pub fn adb_forward_argv(serial: &str) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "forward".into(),
        format!("tcp:{}", WORKER_PORT),
        format!("tcp:{}", WORKER_PORT),
    ]
}

/// argv for removing the pushed worker from a device (best effort).
pub fn adb_remove_argv(serial: &str) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "shell".into(),
        "rm".into(),
        "-f".into(),
        WORKER_DEVICE_PATH.into(),
    ]
}

/// argv for running the worker in the foreground of an adb shell.
/// The worker dies with the shell (SIGHUP / stdin EOF) on unplug.
pub fn adb_shell_worker_argv(serial: &str) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "shell".into(),
        WORKER_DEVICE_PATH.into(),
    ]
}

/// argv for pushing the llama.cpp RPC server to a device.
pub fn adb_push_rpc_argv(serial: &str, local_path: &Path) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "push".into(),
        local_path.to_string_lossy().into_owned(),
        RPC_SERVER_DEVICE_PATH.into(),
    ]
}

/// argv for making the pushed RPC server executable on the device.
pub fn adb_chmod_rpc_argv(serial: &str) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "shell".into(),
        "chmod".into(),
        "755".into(),
        RPC_SERVER_DEVICE_PATH.into(),
    ]
}

/// argv for forwarding the RPC port to the host loopback. The
/// forward is `tcp:50052` on both ends: the server binds
/// `127.0.0.1:50052` on the device, and the host reaches it on its
/// own loopback. Only one device can hold this forward at a time.
pub fn adb_forward_rpc_argv(serial: &str) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "forward".into(),
        format!("tcp:{RPC_PORT}"),
        format!("tcp:{RPC_PORT}"),
    ]
}

/// argv for removing the pushed RPC server from a device (best effort).
pub fn adb_remove_rpc_argv(serial: &str) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "shell".into(),
        "rm".into(),
        "-f".into(),
        RPC_SERVER_DEVICE_PATH.into(),
    ]
}

/// argv for running the RPC server in the foreground of an adb
/// shell, with its on-device weight cache enabled. The server dies
/// with the shell (SIGHUP / stdin EOF) on unplug, like the worker.
/// `LLAMA_CACHE` points at the tmp cache dir so `--cache` never
/// writes into the device's home directory (which may not exist for
/// the `shell` user); the cache is keyed by tensor hash, so a
/// changed model cannot be served stale weights.
pub fn adb_shell_rpc_argv(serial: &str) -> Vec<String> {
    vec![
        "adb".into(),
        "-s".into(),
        serial.into(),
        "shell".into(),
        format!("LLAMA_CACHE={RPC_CACHE_DEVICE_PATH}"),
        RPC_SERVER_DEVICE_PATH.into(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        RPC_PORT.to_string(),
        "--cache".into(),
    ]
}

fn run_adb_argv(argv: &[String]) -> Result<String, String> {
    if argv.is_empty() {
        return Err("empty adb command".to_string());
    }
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    run_with_timeout(command, ADB_TIMEOUT).and_then(|output| {
        // `adb push`/`forward` report failures on stdout/stderr text
        // even with a zero exit code in some versions; treat the
        // well-known failure markers as errors.
        if output.contains("error:") || output.contains("failed to") {
            Err(output.trim().to_string())
        } else {
            Ok(output)
        }
    })
}

/// Run `adb devices -l` and parse it. Missing adb or any failure
/// yields an empty list plus a note; discovery never errors out.
pub fn list_adb_devices() -> (Vec<AdbDevice>, String) {
    if !is_adb_installed() {
        return (Vec::new(), "adb is not installed; USB clustering is unavailable until the android-tools-adb package is installed".to_string());
    }
    match run_adb_argv(&adb_devices_argv()) {
        Ok(output) => {
            let devices = parse_adb_devices(&output);
            let note = if devices.is_empty() {
                "no ADB devices attached".to_string()
            } else {
                format!("{} ADB device(s) listed", devices.len())
            };
            (devices, note)
        }
        Err(error) => (Vec::new(), format!("adb devices failed: {error}")),
    }
}

// ---------------------------------------------------------------------
// Worker push / start / ping
// ---------------------------------------------------------------------

/// Push the worker binary to a device, make it executable, and
/// forward its port. Returns the first failing step; nothing is
/// left half-done silently because each step is checked.
pub fn push_worker(serial: &str, local_path: &Path) -> Result<(), String> {
    run_adb_argv(&adb_push_argv(serial, local_path))
        .map_err(|error| format!("adb push failed: {error}"))?;
    run_adb_argv(&adb_chmod_argv(serial)).map_err(|error| format!("adb chmod failed: {error}"))?;
    run_adb_argv(&adb_forward_argv(serial))
        .map_err(|error| format!("adb forward failed: {error}"))?;
    Ok(())
}

/// Spawn the worker in the foreground of an `adb shell` session.
/// The returned child is owned by the supervisor: killing it (or
/// the cable going away, which ends the shell) ends the worker.
/// No output is captured; the worker logs to the device only.
pub fn start_worker(serial: &str) -> Result<Child, String> {
    let argv = adb_shell_worker_argv(serial);
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .spawn()
        .map_err(|error| format!("could not start worker shell for {serial}: {error}"))
}

/// Best-effort cleanup of a pushed worker. Always returns Ok: a
/// missing device or a failed `rm` is logged by the caller, never
/// treated as a fatal error.
pub fn remove_worker(serial: &str) {
    let _ = run_adb_argv(&adb_remove_argv(serial));
}

/// Push the llama.cpp RPC server to a device, make it executable,
/// and forward its port. Mirrors `push_worker`; same failure
/// reporting (first failing step wins).
pub fn push_rpc_server(serial: &str, local_path: &Path) -> Result<(), String> {
    run_adb_argv(&adb_push_rpc_argv(serial, local_path))
        .map_err(|error| format!("adb push failed: {error}"))?;
    run_adb_argv(&adb_chmod_rpc_argv(serial))
        .map_err(|error| format!("adb chmod failed: {error}"))?;
    run_adb_argv(&adb_forward_rpc_argv(serial))
        .map_err(|error| format!("adb forward failed: {error}"))?;
    Ok(())
}

/// Spawn the RPC server in the foreground of an `adb shell`
/// session. The returned child is owned by the supervisor, like the
/// worker shell: killing it (or the cable going away) ends the
/// server.
pub fn start_rpc_server(serial: &str) -> Result<Child, String> {
    let argv = adb_shell_rpc_argv(serial);
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .spawn()
        .map_err(|error| format!("could not start RPC server shell for {serial}: {error}"))
}

/// Best-effort cleanup of a pushed RPC server. Always returns Ok.
pub fn remove_rpc_server(serial: &str) {
    let _ = run_adb_argv(&adb_remove_rpc_argv(serial));
}

/// Send one JSON line to the worker on the host loopback (reached
/// through the `adb forward`) and parse one JSON reply line.
pub fn worker_request(request: &Value) -> Result<Value, String> {
    let address = format!("127.0.0.1:{WORKER_PORT}");
    let mut stream = TcpStream::connect_timeout(
        &address
            .parse()
            .map_err(|error| format!("bad worker address: {error}"))?,
        WORKER_PING_TIMEOUT,
    )
    .map_err(|error| format!("could not connect to worker on {address}: {error}"))?;
    stream
        .set_read_timeout(Some(WORKER_PING_TIMEOUT))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(WORKER_PING_TIMEOUT))
        .map_err(|error| error.to_string())?;
    let line = format!("{}\n", serde_json::to_string(request).unwrap_or_default());
    stream
        .write_all(line.as_bytes())
        .map_err(|error| format!("could not write to worker: {error}"))?;
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    reader
        .read_line(&mut reply)
        .map_err(|error| format!("could not read worker reply: {error}"))?;
    if reply.trim().is_empty() {
        return Err("worker closed the connection without a reply".to_string());
    }
    serde_json::from_str(reply.trim())
        .map_err(|error| format!("worker reply was not JSON: {error}"))
}

/// Ping a running worker and check the protocol version. Returns the
/// worker's info on success.
pub fn ping_worker() -> Result<WorkerInfo, String> {
    let reply = worker_request(&json!({"op": "ping"}))?;
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("worker ping rejected: {reply}"));
    }
    if reply.get("protocol").and_then(Value::as_u64) != Some(WORKER_PROTOCOL_VERSION as u64) {
        return Err(format!(
            "worker protocol mismatch: expected {}, got {}",
            WORKER_PROTOCOL_VERSION,
            reply.get("protocol").unwrap_or(&Value::Null)
        ));
    }
    let info = worker_request(&json!({"op": "info"}))?;
    if info.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("worker info rejected: {info}"));
    }
    Ok(WorkerInfo {
        model: info
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        cores: info.get("cores").and_then(Value::as_u64).unwrap_or(0) as u32,
        mem_total_kib: info
            .get("mem_total_kib")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    })
}

// ---------------------------------------------------------------------
// RPC server probe: the real ggml RPC HELLO handshake
// ---------------------------------------------------------------------

/// HELLO command id (`RPC_CMD_HELLO` in ggml-rpc.cpp; the comment
/// there pins it: "HELLO must be always 14").
pub const RPC_CMD_HELLO: u8 = 14;
/// Connection-capabilities block size (`RPC_CONN_CAPS_SIZE` in
/// `ggml/src/ggml-rpc/transport.h` at v1.1.0).
pub const RPC_CONN_CAPS_SIZE: usize = 24;
/// HELLO request body size: one caps block. HELLO response body
/// size: major/minor/patch/flags (4 bytes) plus one caps block.
pub const RPC_HELLO_REQUEST_SIZE: u64 = RPC_CONN_CAPS_SIZE as u64;
pub const RPC_HELLO_RESPONSE_SIZE: u64 = 4 + RPC_CONN_CAPS_SIZE as u64;

/// Perform the ggml RPC HELLO handshake against one endpoint and
/// return what the server reported. This is a real protocol probe,
/// not just a TCP connect: a port that accepts connections but does
/// not speak ggml RPC (or speaks another protocol version) is
/// reported as a failure, never as a live peer.
///
/// Wire format (`ggml/src/ggml-rpc/ggml-rpc.cpp` at v1.1.0):
/// request  = 1-byte command (14) | u64 LE size (24) | 24 zero caps
///            bytes (no transport upgrade requested);
/// response = u64 LE size (28) | major, minor, patch, flags, 24
///            caps bytes. Flags bit 0 means the server has a weight
///            cache directory (`--cache`).
/// The connection is closed after the handshake; the server treats
/// that as a normal client disconnect.
pub fn probe_rpc_server_at(endpoint: &str, timeout: Duration) -> Result<RpcServerInfo, String> {
    let address: std::net::SocketAddr = endpoint
        .parse()
        .map_err(|error| format!("bad RPC endpoint {endpoint}: {error}"))?;
    let mut stream = TcpStream::connect_timeout(&address, timeout)
        .map_err(|error| format!("could not connect to RPC server on {endpoint}: {error}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|error| error.to_string())?;
    let mut request = Vec::with_capacity(1 + 8 + RPC_CONN_CAPS_SIZE);
    request.push(RPC_CMD_HELLO);
    request.extend_from_slice(&RPC_HELLO_REQUEST_SIZE.to_le_bytes());
    request.extend_from_slice(&[0u8; RPC_CONN_CAPS_SIZE]);
    stream
        .write_all(&request)
        .map_err(|error| format!("could not send RPC HELLO to {endpoint}: {error}"))?;
    let mut size_bytes = [0u8; 8];
    stream
        .read_exact(&mut size_bytes)
        .map_err(|error| format!("could not read RPC HELLO reply size from {endpoint}: {error}"))?;
    let size = u64::from_le_bytes(size_bytes);
    if size != RPC_HELLO_RESPONSE_SIZE {
        return Err(format!(
            "RPC server on {endpoint} replied with an unexpected HELLO size ({size} bytes, expected {RPC_HELLO_RESPONSE_SIZE}); it is not a ggml RPC server"
        ));
    }
    let mut reply = [0u8; RPC_HELLO_RESPONSE_SIZE as usize];
    stream
        .read_exact(&mut reply)
        .map_err(|error| format!("could not read RPC HELLO reply from {endpoint}: {error}"))?;
    let (major, minor, patch, flags) = (reply[0], reply[1], reply[2], reply[3]);
    if major != RPC_PROTO_MAJOR_VERSION || minor > RPC_PROTO_MINOR_VERSION {
        return Err(format!(
            "RPC server protocol mismatch on {endpoint}: server speaks {major}.{minor}.{patch}, host expects {RPC_PROTO_MAJOR_VERSION}.{RPC_PROTO_MINOR_VERSION}.x"
        ));
    }
    Ok(RpcServerInfo {
        major,
        minor,
        patch,
        hash_cache: flags & 1 != 0,
    })
}

/// Probe the RPC peer reachable through the adb forward
/// (`127.0.0.1:50052` on the host loopback).
pub fn probe_rpc_server() -> Result<RpcServerInfo, String> {
    probe_rpc_server_at(RPC_HOST_ENDPOINT, WORKER_PING_TIMEOUT)
}

/// Result of resolving "should this generation offload?" — one
/// place, used by the GUI and the API so they cannot disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffloadResolution {
    /// True when the run will pass `--rpc` to a peer.
    pub active: bool,
    /// The `--rpc` value to pass, if any.
    pub rpc_servers: Option<String>,
    /// The `--ngl` override to pass, if any (`Some(99)` when the
    /// cluster peer is used: all layers go to it).
    pub gpu_layers: Option<u32>,
    /// One-line note for the GUI/API: what was decided and why.
    pub note: String,
}

/// Decide the offload for one generation. `requested` is the user's
/// opt-in toggle; `manual` is an explicitly typed `--rpc` value
/// (it wins over the cluster peer); `peer` is the live peer's HELLO
/// info, when one answered the probe.
pub fn resolve_offload(
    requested: bool,
    manual: Option<&str>,
    peer: Option<&RpcServerInfo>,
) -> OffloadResolution {
    if !requested {
        return OffloadResolution {
            active: manual.is_some(),
            rpc_servers: manual.map(str::to_string),
            gpu_layers: None,
            note: String::new(),
        };
    }
    if let Some(manual) = manual.filter(|value| !value.trim().is_empty()) {
        return OffloadResolution {
            active: true,
            rpc_servers: Some(manual.to_string()),
            gpu_layers: None,
            note: format!(
                "Using the manually paired RPC servers ({manual}); the cluster offload toggle is on but the manual value wins, with your own --ngl."
            ),
        };
    }
    match peer {
        Some(server) => OffloadResolution {
            active: true,
            rpc_servers: Some(RPC_HOST_ENDPOINT.to_string()),
            gpu_layers: Some(OFFLOAD_GPU_LAYERS),
            note: format!(
                "Offloading all layers (--ngl {OFFLOAD_GPU_LAYERS}) to the RPC peer at {RPC_HOST_ENDPOINT} (protocol {}, weight cache {}).",
                server.version_string(),
                if server.hash_cache { "on" } else { "off" }
            ),
        },
        None => OffloadResolution {
            active: false,
            rpc_servers: None,
            gpu_layers: None,
            note: "Offload requested but no RPC peer answered; running locally."
                .to_string(),
        },
    }
}

// ---------------------------------------------------------------------
// State machine: standalone/cluster switching, never mid-generation
// ---------------------------------------------------------------------

/// Owns the mode decision. Discovery feeds it node lists; the GUI
/// feeds it the generation flag. A requested switch while a
/// generation runs is stored as pending and applied when the
/// generation ends — the machine never kills a running generation.
#[derive(Debug)]
pub struct ClusterStateMachine {
    snapshot: ClusterSnapshot,
}

impl Default for ClusterStateMachine {
    fn default() -> Self {
        Self {
            snapshot: ClusterSnapshot::default(),
        }
    }
}

impl ClusterStateMachine {
    pub fn snapshot(&self) -> ClusterSnapshot {
        self.snapshot.clone()
    }

    /// Feed fresh discovery results. `nodes` are the currently
    /// visible nodes with their states already established by the
    /// supervisor (push/ping). The machine decides the desired mode
    /// and either applies it or defers it.
    pub fn apply_discovery(&mut self, nodes: Vec<ClusterNode>, generation_running: bool) {
        let desired = if nodes
            .iter()
            .any(|node| node.state == NodeState::WorkerRunning)
        {
            ClusterMode::Cluster
        } else {
            ClusterMode::Standalone
        };
        self.snapshot.nodes = nodes;
        self.snapshot.generation_running = generation_running;
        self.snapshot.updated_unix_secs = now_unix_secs();
        // Offload availability is derived from the nodes, not the
        // mode: a live RPC peer is what a generation can use.
        let live_rpc = self
            .snapshot
            .nodes
            .iter()
            .find(|node| node.rpc == RpcState::Running);
        self.snapshot.offload_available = live_rpc.is_some();
        self.snapshot.offload_server = live_rpc.and_then(|node| node.rpc_server.clone());
        if desired == self.snapshot.mode {
            self.snapshot.pending_mode = None;
            self.refresh_note();
            return;
        }
        if generation_running {
            self.snapshot.pending_mode = Some(desired);
            self.snapshot.note = format!(
                "Switch to {} deferred: a generation is running. It will apply when the generation finishes (or is stopped).",
                desired.label()
            );
            return;
        }
        self.apply_mode(desired);
    }

    fn apply_mode(&mut self, mode: ClusterMode) {
        self.snapshot.mode = mode;
        self.snapshot.pending_mode = None;
        self.snapshot.updated_unix_secs = now_unix_secs();
        self.refresh_note();
    }

    fn refresh_note(&mut self) {
        let live = self
            .snapshot
            .nodes
            .iter()
            .filter(|node| node.state == NodeState::WorkerRunning)
            .count();
        self.snapshot.note = match self.snapshot.mode {
            ClusterMode::Cluster => {
                let offload = if self.snapshot.offload_available {
                    " A live RPC peer is answering, so inference offload is available (opt-in)."
                } else {
                    " No RPC peer is live, so generation runs locally."
                };
                format!("Cluster mode: {live} worker node(s) answering.{offload}")
            }
            ClusterMode::Standalone => {
                if self.snapshot.nodes.is_empty() {
                    "Standalone: no cluster node attached. Plug in an Android/ChromeOS device with USB debugging on to cluster.".to_string()
                } else {
                    "Standalone: nodes are visible but none is running a worker yet.".to_string()
                }
            }
        };
    }
}

/// Read-only observation for the API: a fresh scan with no push, no
/// state machine, no side effects beyond running `adb devices`.
pub fn observe() -> ClusterSnapshot {
    let interfaces = scan_usb_net_interfaces(Path::new("/sys/class/net"));
    let (devices, adb_note) = list_adb_devices();
    let worker_binary = find_worker_binary();
    let rpc_binary = find_rpc_server_binary();
    // The read-only scan probes the shared RPC endpoint (a loopback
    // HELLO handshake, no subprocess), but it cannot attribute a
    // live peer to one node when several devices are attached — that
    // attribution lives with the GUI supervisor. Per-node RPC state
    // here is therefore Unknown unless the binary is missing.
    let rpc_probe = rpc_binary.as_ref().and_then(|_| probe_rpc_server().ok());
    let mut nodes = Vec::new();
    for interface in &interfaces {
        nodes.push(ClusterNode {
            id: interface.name.clone(),
            kind: NodeKind::UsbNet,
            label: interface.name.clone(),
            state: NodeState::Detected,
            detail: format!(
                "USB network interface {} ({}), carrier {}",
                interface.name,
                if interface.operstate.is_empty() {
                    "unknown state"
                } else {
                    &interface.operstate
                },
                if interface.carrier { "up" } else { "down" }
            ),
            worker: None,
            rpc: RpcState::Unknown,
            rpc_detail: "RPC is served by ADB worker nodes, not USB network interfaces."
                .to_string(),
            rpc_server: None,
            last_seen_unix_secs: now_unix_secs(),
        });
    }
    for device in &devices {
        let (state, detail) = if device.is_usable() {
            (
                if worker_binary.is_some() {
                    NodeState::Detected
                } else {
                    NodeState::WorkerMissing
                },
                format!("ADB device {} ({})", device.serial, device.display_label()),
            )
        } else {
            (
                NodeState::Detected,
                format!(
                    "ADB device {} is not usable (state: {}); authorize USB debugging on the device",
                    device.serial, device.state
                ),
            )
        };
        let (rpc, rpc_detail) = if rpc_binary.is_none() {
            (
                RpcState::NotInstalled,
                "No llama-rpc-server binary is installed on the host (see docs/USB_CLUSTERING.md)."
                    .to_string(),
            )
        } else {
            (
                RpcState::Unknown,
                "RPC state is tracked by the GUI supervisor; this read-only scan only probes the shared endpoint (see the offload block)."
                    .to_string(),
            )
        };
        nodes.push(ClusterNode {
            id: device.serial.clone(),
            kind: NodeKind::AdbWorker,
            label: device.display_label(),
            state,
            detail,
            worker: None,
            rpc,
            rpc_detail,
            rpc_server: None,
            last_seen_unix_secs: now_unix_secs(),
        });
    }
    let mut snapshot = ClusterSnapshot {
        mode: if nodes
            .iter()
            .any(|node| node.state == NodeState::WorkerRunning)
        {
            ClusterMode::Cluster
        } else {
            ClusterMode::Standalone
        },
        pending_mode: None,
        nodes,
        note: adb_note,
        updated_unix_secs: now_unix_secs(),
        generation_running: false,
        adb_installed: is_adb_installed(),
        worker_binary_installed: worker_binary.is_some(),
        rpc_server_binary_installed: rpc_binary.is_some(),
        offload_available: rpc_probe.is_some(),
        offload_server: rpc_probe,
    };
    if snapshot.nodes.is_empty() {
        snapshot.note = "No USB network interface or ADB device visible.".to_string();
    }
    snapshot
}

// ---------------------------------------------------------------------
// Supervisor: the background discovery/push/ping loop (GUI thread)
// ---------------------------------------------------------------------

/// Background worker owned by the GUI. One `poll()` call is one
/// discovery cycle: scan, push/start workers for new eligible
/// devices, ping running workers, drop gone nodes, feed the state
/// machine. All failures are recorded on the nodes, never raised.
pub struct ClusterSupervisor {
    machine: ClusterStateMachine,
    /// adb shell children for running workers, keyed by serial.
    workers: HashMap<String, Child>,
    /// Last push attempt per serial (rate-limits retries).
    push_attempted: HashMap<String, Instant>,
    /// adb shell children for running RPC servers, keyed by serial.
    rpc_children: HashMap<String, Child>,
    /// Last RPC push attempt per serial (rate-limits retries).
    rpc_push_attempted: HashMap<String, Instant>,
    /// Serial holding the single `tcp:50052` forward, if any.
    rpc_slot: Option<String>,
    last_snapshot: ClusterSnapshot,
    rescan_flag_seen: Option<SystemTime>,
}

impl Default for ClusterSupervisor {
    fn default() -> Self {
        Self {
            machine: ClusterStateMachine::default(),
            workers: HashMap::new(),
            push_attempted: HashMap::new(),
            rpc_children: HashMap::new(),
            rpc_push_attempted: HashMap::new(),
            rpc_slot: None,
            last_snapshot: ClusterSnapshot::default(),
            rescan_flag_seen: None,
        }
    }
}

impl ClusterSupervisor {
    /// One discovery cycle. Returns the new snapshot. `generation_running`
    /// is read by the caller (GUI) from its own state each cycle.
    pub fn poll(&mut self, generation_running: bool) -> ClusterSnapshot {
        let interfaces = scan_usb_net_interfaces(Path::new("/sys/class/net"));
        let (devices, _) = list_adb_devices();
        let worker_binary = find_worker_binary();
        let mut nodes: Vec<ClusterNode> = Vec::new();
        let now = now_unix_secs();

        for interface in &interfaces {
            nodes.push(ClusterNode {
                id: interface.name.clone(),
                kind: NodeKind::UsbNet,
                label: interface.name.clone(),
                state: NodeState::Detected,
                detail: format!(
                    "USB network interface {} ({}), carrier {}",
                    interface.name,
                    if interface.operstate.is_empty() {
                        "unknown state"
                    } else {
                        &interface.operstate
                    },
                    if interface.carrier { "up" } else { "down" }
                ),
                worker: None,
                rpc: RpcState::Unknown,
                rpc_detail: "RPC is served by ADB worker nodes, not USB network interfaces."
                    .to_string(),
                rpc_server: None,
                last_seen_unix_secs: now,
            });
        }

        let rpc_binary = find_rpc_server_binary();
        for device in &devices {
            if !device.is_usable() {
                nodes.push(adb_node(
                    device,
                    NodeState::Detected,
                    format!(
                        "ADB device {} is not usable (state: {}); authorize USB debugging on the device",
                        device.serial, device.state
                    ),
                    None,
                    RpcState::Unknown,
                    "Device is not usable, so no RPC server was pushed.".to_string(),
                    None,
                    now,
                ));
                continue;
            }
            let serial = device.serial.clone();
            // Phase 1: Rust worker (ping/info). Phase 2: RPC server
            // (inference offload). The two are independent: a device
            // can serve RPC compute without the Rust worker, and
            // vice versa.
            let (worker_state, worker_detail, worker_info) =
                self.drive_worker(&serial, worker_binary.as_ref());
            let (rpc_state, rpc_detail, rpc_server) =
                self.drive_rpc_server(&serial, rpc_binary.as_ref());
            nodes.push(adb_node(
                device,
                worker_state,
                worker_detail,
                worker_info,
                rpc_state,
                rpc_detail,
                rpc_server,
                now,
            ));
        }

        // Drop workers whose device is gone: kill the shell (best
        // effort) and try to remove the pushed binary (best effort;
        // the device is gone, so this usually no-ops).
        let visible_serials: Vec<String> =
            devices.iter().map(|device| device.serial.clone()).collect();
        let gone: Vec<String> = self
            .workers
            .keys()
            .filter(|serial| !visible_serials.contains(serial))
            .cloned()
            .collect();
        for serial in gone {
            if let Some(mut child) = self.workers.remove(&serial) {
                let _ = child.kill();
                let _ = child.wait();
            }
            remove_worker(&serial);
            eprintln!(
                "stanbeyond-cluster: device {serial} gone; worker stopped and cleanup attempted"
            );
        }
        // Reap workers whose shell exited on its own (unplug kills
        // the adb shell, which ends the worker with it).
        let mut exited = Vec::new();
        for (serial, child) in self.workers.iter_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                exited.push(serial.clone());
            }
        }
        for serial in exited {
            self.workers.remove(&serial);
            eprintln!("stanbeyond-cluster: worker shell for {serial} exited; node will be re-driven next cycle");
        }

        // Drop RPC servers whose device is gone: same cleanup as the
        // worker, and free the RPC slot if this device held it.
        let rpc_gone: Vec<String> = self
            .rpc_children
            .keys()
            .filter(|serial| !visible_serials.contains(serial))
            .cloned()
            .collect();
        for serial in rpc_gone {
            if let Some(mut child) = self.rpc_children.remove(&serial) {
                let _ = child.kill();
                let _ = child.wait();
            }
            remove_rpc_server(&serial);
            if self.rpc_slot.as_deref() == Some(serial.as_str()) {
                self.rpc_slot = None;
            }
            eprintln!(
                "stanbeyond-cluster: device {serial} gone; RPC server stopped and cleanup attempted"
            );
        }
        // Reap RPC servers whose shell exited on its own, and free
        // the slot so another device can take it next cycle.
        let mut rpc_exited = Vec::new();
        for (serial, child) in self.rpc_children.iter_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                rpc_exited.push(serial.clone());
            }
        }
        for serial in rpc_exited {
            self.rpc_children.remove(&serial);
            if self.rpc_slot.as_deref() == Some(serial.as_str()) {
                self.rpc_slot = None;
            }
            eprintln!("stanbeyond-cluster: RPC server shell for {serial} exited; node will be re-driven next cycle");
        }

        self.machine.apply_discovery(nodes, generation_running);
        let mut snapshot = self.machine.snapshot();
        snapshot.adb_installed = is_adb_installed();
        snapshot.worker_binary_installed = worker_binary.is_some();
        snapshot.rpc_server_binary_installed = rpc_binary.is_some();
        self.last_snapshot = snapshot.clone();
        snapshot
    }

    /// Drive one device's Rust worker for this cycle. Returns the
    /// node state, detail, and worker info (if it answered). This is
    /// the pre-offload worker logic, unchanged in behaviour, pulled
    /// out of `poll` so the worker and RPC phases stay separate.
    fn drive_worker(
        &mut self,
        serial: &str,
        worker_binary: Option<&PathBuf>,
    ) -> (NodeState, String, Option<WorkerInfo>) {
        let Some(binary) = worker_binary else {
            return (
                NodeState::WorkerMissing,
                "Device is authorized, but no ai_worker binary is installed on the host (see docs/USB_CLUSTERING.md)."
                    .to_string(),
                None,
            );
        };
        if !self.workers.contains_key(serial) {
            let due = self
                .push_attempted
                .get(serial)
                .map(|at| at.elapsed() >= PUSH_RETRY_INTERVAL)
                .unwrap_or(true);
            if due {
                self.push_attempted
                    .insert(serial.to_string(), Instant::now());
                match push_worker(serial, binary) {
                    Ok(()) => match start_worker(serial) {
                        Ok(child) => {
                            self.workers.insert(serial.to_string(), child);
                        }
                        Err(error) => {
                            return (
                                NodeState::Unreachable,
                                format!("Worker pushed but could not start: {error}"),
                                None,
                            );
                        }
                    },
                    Err(error) => {
                        return (
                            NodeState::Unreachable,
                            format!("Worker push failed: {error}"),
                            None,
                        );
                    }
                }
            }
        }
        if self.workers.contains_key(serial) {
            match ping_worker() {
                Ok(info) => (
                    NodeState::WorkerRunning,
                    "Worker answering on 127.0.0.1:18080 (adb forward).".to_string(),
                    Some(info),
                ),
                Err(error) => (
                    NodeState::Unreachable,
                    format!("Worker started but not answering: {error}"),
                    None,
                ),
            }
        } else {
            (
                NodeState::Pushing,
                "Worker push scheduled; retrying shortly.".to_string(),
                None,
            )
        }
    }

    /// Drive one device's RPC server for this cycle. Returns the RPC
    /// state, detail, and HELLO info (if it answered). Independent
    /// of the worker: a device can serve RPC compute without the
    /// Rust worker, and vice versa. Only one device can hold the
    /// `tcp:50052` forward, so the first eligible device takes the
    /// slot and the rest report Standby.
    fn drive_rpc_server(
        &mut self,
        serial: &str,
        rpc_binary: Option<&PathBuf>,
    ) -> (RpcState, String, Option<RpcServerInfo>) {
        let Some(binary) = rpc_binary else {
            return (
                RpcState::NotInstalled,
                "No llama-rpc-server binary is installed on the host (see docs/USB_CLUSTERING.md)."
                    .to_string(),
                None,
            );
        };
        if let Some(holder) = &self.rpc_slot {
            if holder != serial {
                return (
                    RpcState::Standby,
                    format!(
                        "RPC slot is held by device {holder}; only one peer can hold the tcp:{RPC_PORT} forward at a time."
                    ),
                    None,
                );
            }
        }
        if !self.rpc_children.contains_key(serial) {
            let due = self
                .rpc_push_attempted
                .get(serial)
                .map(|at| at.elapsed() >= PUSH_RETRY_INTERVAL)
                .unwrap_or(true);
            if due {
                self.rpc_push_attempted
                    .insert(serial.to_string(), Instant::now());
                match push_rpc_server(serial, binary) {
                    Ok(()) => match start_rpc_server(serial) {
                        Ok(child) => {
                            self.rpc_children.insert(serial.to_string(), child);
                            self.rpc_slot = Some(serial.to_string());
                        }
                        Err(error) => {
                            return (
                                RpcState::Unreachable,
                                format!("RPC server pushed but could not start: {error}"),
                                None,
                            );
                        }
                    },
                    Err(error) => {
                        return (
                            RpcState::Unreachable,
                            format!("RPC server push failed: {error}"),
                            None,
                        );
                    }
                }
            }
        }
        if self.rpc_children.contains_key(serial) {
            match probe_rpc_server() {
                Ok(info) => (
                    RpcState::Running,
                    format!(
                        "RPC server answering on {RPC_HOST_ENDPOINT} (adb forward), protocol {}.",
                        info.version_string()
                    ),
                    Some(info),
                ),
                Err(error) => (
                    RpcState::Unreachable,
                    format!("RPC server started but not answering: {error}"),
                    None,
                ),
            }
        } else {
            (
                RpcState::Pushing,
                "RPC server push scheduled; retrying shortly.".to_string(),
                None,
            )
        }
    }

    /// Whether the udev rescan flag file changed since last check.
    /// The GUI polls this cheaply; a changed flag means "scan now".
    pub fn rescan_requested(&mut self) -> bool {
        let changed = fs::metadata(RESCAN_FLAG_PATH)
            .and_then(|metadata| metadata.modified())
            .ok();
        match (changed, self.rescan_flag_seen) {
            (Some(modified), Some(seen)) if modified > seen => {
                self.rescan_flag_seen = Some(modified);
                true
            }
            (Some(modified), None) => {
                self.rescan_flag_seen = Some(modified);
                // First sighting is the flag already existing, not a
                // new request.
                false
            }
            _ => false,
        }
    }
}

fn adb_node(
    device: &AdbDevice,
    state: NodeState,
    detail: String,
    worker: Option<WorkerInfo>,
    rpc: RpcState,
    rpc_detail: String,
    rpc_server: Option<RpcServerInfo>,
    now: u64,
) -> ClusterNode {
    ClusterNode {
        id: device.serial.clone(),
        kind: NodeKind::AdbWorker,
        label: device.display_label(),
        state,
        detail,
        worker,
        rpc,
        rpc_detail,
        rpc_server,
        last_seen_unix_secs: now,
    }
}

/// Badge text for the GUI header, derived from the snapshot only.
/// A live RPC peer appends "· offload" so the header shows at a
/// glance whether inference offload is available (it is still
/// opt-in per generation; the badge never means a run is offloaded).
pub fn cluster_badge_text(snapshot: &ClusterSnapshot) -> String {
    let live = snapshot.live_nodes().len();
    let base = match snapshot.mode {
        ClusterMode::Cluster => format!(
            "Cluster · {} node{}",
            live,
            if live == 1 { "" } else { "s" }
        ),
        ClusterMode::Standalone => "Standalone".to_string(),
    };
    let base = if snapshot.offload_available {
        format!("{base} · offload")
    } else {
        base
    };
    match snapshot.pending_mode {
        Some(pending) => format!("{base} → {} pending", pending.label()),
        None => base,
    }
}

/// One-line offload status for the GUI cluster section and the API.
/// Names the peer endpoint when one is live; otherwise says why
/// offload is not available right now.
pub fn offload_status_text(snapshot: &ClusterSnapshot) -> String {
    if snapshot.offload_available {
        let server = snapshot.offload_server.as_ref().map_or_else(
            || "unknown protocol".to_string(),
            |server| format!("protocol {}", server.version_string()),
        );
        format!(
            "Offload available: RPC peer at {RPC_HOST_ENDPOINT} ({server}; --ngl {OFFLOAD_GPU_LAYERS} when enabled). Enable it below to send layers to the peer; otherwise generation runs locally."
        )
    } else if !snapshot.rpc_server_binary_installed {
        "Offload unavailable: no llama-rpc-server binary is installed on the host (see docs/USB_CLUSTERING.md)."
            .to_string()
    } else if snapshot.nodes.is_empty() {
        "Offload unavailable: no cluster node attached.".to_string()
    } else {
        "Offload unavailable: no RPC peer is answering yet.".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir() -> PathBuf {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = env::temp_dir().join(format!("stanbeyond-cluster-test-{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    fn fake_sysfs(interfaces: &[(&str, &str, bool)]) -> PathBuf {
        let root = temp_dir();
        for (name, operstate, carrier) in interfaces {
            let dir = root.join(name);
            fs::create_dir_all(&dir).expect("create iface dir");
            fs::write(dir.join("operstate"), operstate).expect("write operstate");
            fs::write(dir.join("carrier"), if *carrier { "1" } else { "0" })
                .expect("write carrier");
        }
        // Non-USB interfaces must be ignored.
        let eth = root.join("eth0");
        fs::create_dir_all(&eth).expect("create eth0");
        fs::write(eth.join("operstate"), "up").expect("write eth0 operstate");
        root
    }

    #[test]
    fn usb_net_scan_finds_only_usb_interfaces_and_reports_state() {
        let root = fake_sysfs(&[("usb0", "up", true), ("enx001122334455", "down", false)]);
        let found = scan_usb_net_interfaces(&root);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "enx001122334455");
        assert!(!found[0].is_up());
        assert_eq!(found[1].name, "usb0");
        assert!(found[1].is_up());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn usb_net_scan_on_missing_directory_is_empty_not_an_error() {
        let found = scan_usb_net_interfaces(Path::new("/nonexistent/sys/class/net"));
        assert!(found.is_empty());
    }

    #[test]
    fn adb_devices_parses_authorized_unauthorized_and_offline() {
        let output = "List of devices attached\n\
            emulator-5554\tdevice product:sdk model:Pixel_8 device:husky transport_id:1\n\
            1234567890ABCDEF\tunauthorized\n\
            0987654321FEDCBA\toffline\n\
            \n\
            * daemon started successfully\n";
        let devices = parse_adb_devices(output);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].serial, "emulator-5554");
        assert!(devices[0].is_usable());
        assert_eq!(devices[0].model.as_deref(), Some("Pixel_8"));
        assert_eq!(devices[0].transport_id.as_deref(), Some("1"));
        assert_eq!(devices[1].state, "unauthorized");
        assert!(!devices[1].is_usable());
        assert_eq!(devices[2].state, "offline");
        assert!(!devices[2].is_usable());
    }

    #[test]
    fn adb_devices_parses_empty_list() {
        let devices = parse_adb_devices("List of devices attached\n\n");
        assert!(devices.is_empty());
    }

    #[test]
    fn adb_command_construction_is_exact() {
        let local = Path::new("/usr/share/stanbeyond/ai_worker");
        assert_eq!(
            adb_push_argv("ABC123", local),
            vec![
                "adb",
                "-s",
                "ABC123",
                "push",
                "/usr/share/stanbeyond/ai_worker",
                "/data/local/tmp/ai_worker"
            ]
        );
        assert_eq!(
            adb_forward_argv("ABC123"),
            vec!["adb", "-s", "ABC123", "forward", "tcp:18080", "tcp:18080"]
        );
        assert_eq!(
            adb_chmod_argv("ABC123"),
            vec![
                "adb",
                "-s",
                "ABC123",
                "shell",
                "chmod",
                "755",
                "/data/local/tmp/ai_worker"
            ]
        );
        assert_eq!(
            adb_remove_argv("ABC123"),
            vec![
                "adb",
                "-s",
                "ABC123",
                "shell",
                "rm",
                "-f",
                "/data/local/tmp/ai_worker"
            ]
        );
        assert_eq!(
            adb_shell_worker_argv("ABC123"),
            vec!["adb", "-s", "ABC123", "shell", "/data/local/tmp/ai_worker"]
        );
        assert_eq!(adb_devices_argv(), vec!["adb", "devices", "-l"]);
    }

    #[test]
    fn adb_command_construction_never_targets_a_system_path() {
        // The push target must always be the ephemeral tmp path, never
        // a system/app directory, and the forward must stay loopback.
        for serial in ["ABC", "emulator-5554"] {
            let argv = adb_push_argv(serial, Path::new("/tmp/ai_worker"));
            assert_eq!(argv[5], "/data/local/tmp/ai_worker");
            assert!(!argv[5].starts_with("/system"));
            assert!(!argv[5].starts_with("/data/app"));
            let forward = adb_forward_argv(serial);
            assert!(forward[4].starts_with("tcp:"));
            assert!(!forward[4].contains("0.0.0.0"));
        }
    }

    fn running_node(id: &str) -> ClusterNode {
        ClusterNode {
            id: id.to_string(),
            kind: NodeKind::AdbWorker,
            label: "Pixel".to_string(),
            state: NodeState::WorkerRunning,
            detail: String::new(),
            worker: Some(WorkerInfo {
                model: "Pixel".to_string(),
                cores: 8,
                mem_total_kib: 8_000_000,
            }),
            rpc: RpcState::Running,
            rpc_detail: "RPC server answering on 127.0.0.1:50052 (adb forward), protocol 10.0.0."
                .to_string(),
            rpc_server: Some(RpcServerInfo {
                major: 10,
                minor: 0,
                patch: 0,
                hash_cache: true,
            }),
            last_seen_unix_secs: now_unix_secs(),
        }
    }

    #[test]
    fn state_machine_switches_to_cluster_when_a_worker_appears() {
        let mut machine = ClusterStateMachine::default();
        assert_eq!(machine.snapshot().mode, ClusterMode::Standalone);
        machine.apply_discovery(vec![running_node("ABC")], false);
        let snapshot = machine.snapshot();
        assert_eq!(snapshot.mode, ClusterMode::Cluster);
        assert_eq!(snapshot.pending_mode, None);
        assert_eq!(snapshot.live_nodes().len(), 1);
    }

    #[test]
    fn state_machine_switches_back_when_the_last_node_leaves() {
        let mut machine = ClusterStateMachine::default();
        machine.apply_discovery(vec![running_node("ABC")], false);
        assert_eq!(machine.snapshot().mode, ClusterMode::Cluster);
        machine.apply_discovery(Vec::new(), false);
        assert_eq!(machine.snapshot().mode, ClusterMode::Standalone);
    }

    #[test]
    fn state_machine_defers_switch_while_a_generation_runs() {
        let mut machine = ClusterStateMachine::default();
        machine.apply_discovery(vec![running_node("ABC")], true);
        let snapshot = machine.snapshot();
        assert_eq!(snapshot.mode, ClusterMode::Standalone);
        assert_eq!(snapshot.pending_mode, Some(ClusterMode::Cluster));
        // Still deferred on a second discovery cycle.
        machine.apply_discovery(vec![running_node("ABC")], true);
        assert_eq!(machine.snapshot().mode, ClusterMode::Standalone);
        // Generation ends: the next discovery cycle applies the
        // pending switch.
        machine.apply_discovery(vec![running_node("ABC")], false);
        let snapshot = machine.snapshot();
        assert_eq!(snapshot.mode, ClusterMode::Cluster);
        assert_eq!(snapshot.pending_mode, None);
    }

    #[test]
    fn state_machine_defers_disconnect_switch_the_same_way() {
        let mut machine = ClusterStateMachine::default();
        machine.apply_discovery(vec![running_node("ABC")], false);
        assert_eq!(machine.snapshot().mode, ClusterMode::Cluster);
        machine.apply_discovery(Vec::new(), true);
        assert_eq!(machine.snapshot().mode, ClusterMode::Cluster);
        assert_eq!(
            machine.snapshot().pending_mode,
            Some(ClusterMode::Standalone)
        );
        machine.apply_discovery(Vec::new(), false);
        assert_eq!(machine.snapshot().mode, ClusterMode::Standalone);
    }

    #[test]
    fn state_machine_does_not_switch_for_a_detected_but_not_running_node() {
        let mut machine = ClusterStateMachine::default();
        let mut node = running_node("ABC");
        node.state = NodeState::Detected;
        machine.apply_discovery(vec![node], false);
        assert_eq!(machine.snapshot().mode, ClusterMode::Standalone);
    }

    #[test]
    fn badge_text_covers_standalone_cluster_and_pending() {
        let mut snapshot = ClusterSnapshot::default();
        assert_eq!(cluster_badge_text(&snapshot), "Standalone");
        snapshot.nodes = vec![running_node("ABC")];
        snapshot.mode = ClusterMode::Cluster;
        assert_eq!(cluster_badge_text(&snapshot), "Cluster · 1 node");
        snapshot.nodes.push(running_node("DEF"));
        assert_eq!(cluster_badge_text(&snapshot), "Cluster · 2 nodes");
        snapshot.pending_mode = Some(ClusterMode::Standalone);
        assert_eq!(
            cluster_badge_text(&snapshot),
            "Cluster · 2 nodes → Standalone pending"
        );
        snapshot.pending_mode = None;
        snapshot.offload_available = true;
        snapshot.offload_server = Some(RpcServerInfo {
            major: 10,
            minor: 0,
            patch: 0,
            hash_cache: true,
        });
        assert_eq!(cluster_badge_text(&snapshot), "Cluster · 2 nodes · offload");
    }

    #[test]
    fn state_machine_derives_offload_availability_from_rpc_nodes() {
        let mut machine = ClusterStateMachine::default();
        let mut node = running_node("ABC");
        node.rpc = RpcState::Unreachable;
        node.rpc_server = None;
        machine.apply_discovery(vec![node], false);
        let snapshot = machine.snapshot();
        assert_eq!(snapshot.mode, ClusterMode::Cluster);
        assert!(!snapshot.offload_available);
        assert_eq!(snapshot.offload_server, None);
        assert_eq!(snapshot.offload_rpc_servers(), None);

        machine.apply_discovery(vec![running_node("ABC")], false);
        let snapshot = machine.snapshot();
        assert!(snapshot.offload_available);
        assert_eq!(snapshot.offload_rpc_servers(), Some(RPC_HOST_ENDPOINT));
        assert_eq!(
            snapshot.offload_server,
            Some(RpcServerInfo {
                major: 10,
                minor: 0,
                patch: 0,
                hash_cache: true,
            })
        );
        assert_eq!(snapshot.live_rpc_nodes().len(), 1);
    }

    #[test]
    fn snapshot_json_has_the_documented_shape() {
        let mut snapshot = ClusterSnapshot::default();
        snapshot.nodes = vec![running_node("ABC")];
        snapshot.mode = ClusterMode::Cluster;
        snapshot.offload_available = true;
        snapshot.offload_server = Some(RpcServerInfo {
            major: 10,
            minor: 0,
            patch: 0,
            hash_cache: true,
        });
        let value = snapshot.to_json();
        assert_eq!(value["object"], "cluster_status");
        assert_eq!(value["mode"], "Cluster");
        assert_eq!(value["node_count"], 1);
        assert_eq!(value["live_node_count"], 1);
        assert_eq!(value["worker_port"], 18080);
        assert_eq!(value["nodes"][0]["id"], "ABC");
        assert_eq!(value["nodes"][0]["state"], "worker running");
        assert_eq!(value["nodes"][0]["worker"]["model"], "Pixel");
        assert_eq!(value["offload"]["available"], true);
        assert_eq!(value["offload"]["endpoint"], "127.0.0.1:50052");
        assert_eq!(value["offload"]["rpc_port"], 50052);
        assert_eq!(value["offload"]["rpc_protocol"], "10.0");
        assert_eq!(value["offload"]["server"]["protocol"], "10.0.0");
        assert_eq!(value["offload"]["server"]["hash_cache"], true);
        assert_eq!(value["nodes"][0]["rpc"]["state"], "rpc server running");
        assert_eq!(value["nodes"][0]["rpc"]["server"]["protocol"], "10.0.0");
    }

    #[test]
    fn worker_binary_lookup_uses_first_existing_candidate() {
        let dir = temp_dir();
        let first = dir.join("first");
        let second = dir.join("second");
        fs::write(&second, b"fake worker").expect("write second");
        let found = find_worker_binary_in(&[first.clone(), second.clone()]);
        assert_eq!(found, Some(second));
        assert_eq!(find_worker_binary_in(&[first]), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rpc_server_binary_lookup_uses_first_existing_candidate() {
        let dir = temp_dir();
        let first = dir.join("first");
        let second = dir.join("second");
        fs::write(&second, b"fake rpc server").expect("write second");
        let found = find_rpc_server_binary_in(&[first.clone(), second.clone()]);
        assert_eq!(found, Some(second));
        assert_eq!(find_rpc_server_binary_in(&[first]), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rpc_command_construction_is_exact_and_loopback_only() {
        let local = Path::new("/usr/share/stanbeyond/llama-rpc-server");
        assert_eq!(
            adb_push_rpc_argv("ABC123", local),
            vec![
                "adb",
                "-s",
                "ABC123",
                "push",
                "/usr/share/stanbeyond/llama-rpc-server",
                "/data/local/tmp/llama-rpc-server"
            ]
        );
        assert_eq!(
            adb_forward_rpc_argv("ABC123"),
            vec!["adb", "-s", "ABC123", "forward", "tcp:50052", "tcp:50052"]
        );
        assert_eq!(
            adb_chmod_rpc_argv("ABC123"),
            vec![
                "adb",
                "-s",
                "ABC123",
                "shell",
                "chmod",
                "755",
                "/data/local/tmp/llama-rpc-server"
            ]
        );
        assert_eq!(
            adb_remove_rpc_argv("ABC123"),
            vec![
                "adb",
                "-s",
                "ABC123",
                "shell",
                "rm",
                "-f",
                "/data/local/tmp/llama-rpc-server"
            ]
        );
        let shell = adb_shell_rpc_argv("ABC123");
        assert_eq!(shell[0], "adb");
        assert_eq!(shell[1], "-s");
        assert_eq!(shell[2], "ABC123");
        assert_eq!(shell[3], "shell");
        // The server binds loopback only, with its on-device weight
        // cache under /data/local/tmp (never the device home dir).
        assert!(shell.contains(&"LLAMA_CACHE=/data/local/tmp/llama-rpc-cache".to_string()));
        assert!(shell.contains(&"/data/local/tmp/llama-rpc-server".to_string()));
        assert!(shell.contains(&"--host".to_string()));
        assert!(shell.contains(&"127.0.0.1".to_string()));
        assert!(shell.contains(&"--port".to_string()));
        assert!(shell.contains(&"50052".to_string()));
        assert!(shell.contains(&"--cache".to_string()));
        // Never a LAN/wildcard bind, never a system path.
        assert!(!shell.iter().any(|arg| arg == "0.0.0.0"));
        assert!(!shell
            .iter()
            .any(|arg| arg.starts_with("/system") || arg.starts_with("/data/app")));
    }

    /// Spawn a one-shot fake ggml RPC server on an ephemeral
    /// loopback port. It speaks the real HELLO wire format: reads
    /// 1-byte command + u64 LE size + caps, then replies with u64 LE
    /// size + version/flags/caps. Returns the endpoint string.
    fn fake_rpc_server(
        major: u8,
        minor: u8,
        patch: u8,
        flags: u8,
    ) -> (String, thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake rpc server");
        let endpoint = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        let handle = thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            let mut cmd = [0u8; 1];
            if stream.read_exact(&mut cmd).is_err() {
                return;
            }
            assert_eq!(cmd[0], RPC_CMD_HELLO);
            let mut size = [0u8; 8];
            if stream.read_exact(&mut size).is_err() {
                return;
            }
            let size = u64::from_le_bytes(size) as usize;
            let mut caps = vec![0u8; size];
            if stream.read_exact(&mut caps).is_err() {
                return;
            }
            let mut reply = Vec::with_capacity(8 + RPC_HELLO_RESPONSE_SIZE as usize);
            reply.extend_from_slice(&RPC_HELLO_RESPONSE_SIZE.to_le_bytes());
            reply.extend_from_slice(&[major, minor, patch, flags]);
            reply.extend_from_slice(&[0u8; RPC_CONN_CAPS_SIZE]);
            let _ = stream.write_all(&reply);
            let _ = stream.flush();
        });
        (endpoint, handle)
    }

    #[test]
    fn rpc_hello_probe_accepts_a_real_handshake_and_reports_version_and_cache() {
        let (endpoint, handle) = fake_rpc_server(10, 0, 3, 1);
        let info = probe_rpc_server_at(&endpoint, Duration::from_secs(5)).expect("probe succeeds");
        assert_eq!(
            info,
            RpcServerInfo {
                major: 10,
                minor: 0,
                patch: 3,
                hash_cache: true,
            }
        );
        handle.join().unwrap();
    }

    #[test]
    fn rpc_hello_probe_rejects_a_wrong_protocol_version() {
        let (endpoint, handle) = fake_rpc_server(9, 0, 0, 0);
        let error = probe_rpc_server_at(&endpoint, Duration::from_secs(5)).unwrap_err();
        assert!(error.contains("protocol mismatch"), "{error}");
        handle.join().unwrap();
    }

    #[test]
    fn rpc_hello_probe_rejects_a_port_that_is_not_an_rpc_server() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let endpoint = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        let handle = thread::spawn(move || {
            // Accept and immediately close: the probe must fail, not hang.
            let _ = listener.accept();
        });
        let error = probe_rpc_server_at(&endpoint, Duration::from_secs(5)).unwrap_err();
        assert!(!error.is_empty());
        handle.join().unwrap();
    }

    #[test]
    fn rpc_hello_probe_fails_cleanly_when_nothing_listens() {
        // Port 1 on loopback is (near-)always closed; the probe must
        // fail fast with a connect error, never hang.
        let error = probe_rpc_server_at("127.0.0.1:1", Duration::from_secs(2)).unwrap_err();
        assert!(error.contains("could not connect"), "{error}");
    }

    #[test]
    fn resolve_offload_covers_toggle_manual_and_peer() {
        let peer = RpcServerInfo {
            major: 10,
            minor: 0,
            patch: 0,
            hash_cache: true,
        };
        // Off: a manual value passes through untouched, no --ngl override.
        let resolved = resolve_offload(false, Some("192.168.1.2:50052"), Some(&peer));
        assert!(resolved.active);
        assert_eq!(resolved.rpc_servers.as_deref(), Some("192.168.1.2:50052"));
        assert_eq!(resolved.gpu_layers, None);
        // Off, nothing set: local.
        let resolved = resolve_offload(false, None, Some(&peer));
        assert!(!resolved.active);
        assert_eq!(resolved.rpc_servers, None);
        assert_eq!(resolved.gpu_layers, None);
        // On + live peer: loopback endpoint, all layers.
        let resolved = resolve_offload(true, None, Some(&peer));
        assert!(resolved.active);
        assert_eq!(resolved.rpc_servers.as_deref(), Some(RPC_HOST_ENDPOINT));
        assert_eq!(resolved.gpu_layers, Some(OFFLOAD_GPU_LAYERS));
        assert!(resolved.note.contains("10.0.0"), "{}", resolved.note);
        // On + no peer: local, with a note saying why.
        let resolved = resolve_offload(true, None, None);
        assert!(!resolved.active);
        assert_eq!(resolved.rpc_servers, None);
        assert_eq!(resolved.gpu_layers, None);
        assert!(resolved.note.contains("no RPC peer"), "{}", resolved.note);
        // On + manual: the manual value wins, no --ngl override.
        let resolved = resolve_offload(true, Some("192.168.1.2:50052"), Some(&peer));
        assert!(resolved.active);
        assert_eq!(resolved.rpc_servers.as_deref(), Some("192.168.1.2:50052"));
        assert_eq!(resolved.gpu_layers, None);
        assert!(resolved.note.contains("manual"), "{}", resolved.note);
    }

    #[test]
    fn offload_status_text_names_the_peer_or_the_reason() {
        let mut snapshot = ClusterSnapshot::default();
        assert!(
            offload_status_text(&snapshot).contains("no llama-rpc-server binary"),
            "{}",
            offload_status_text(&snapshot)
        );
        snapshot.rpc_server_binary_installed = true;
        assert!(
            offload_status_text(&snapshot).contains("no cluster node"),
            "{}",
            offload_status_text(&snapshot)
        );
        snapshot.nodes = vec![running_node("ABC")];
        assert!(
            offload_status_text(&snapshot).contains("no RPC peer"),
            "{}",
            offload_status_text(&snapshot)
        );
        snapshot.offload_available = true;
        snapshot.offload_server = Some(RpcServerInfo {
            major: 10,
            minor: 0,
            patch: 0,
            hash_cache: false,
        });
        let text = offload_status_text(&snapshot);
        assert!(text.contains("127.0.0.1:50052"), "{text}");
        assert!(text.contains("10.0.0"), "{text}");
    }

    #[test]
    fn kiosk_image_build_stages_the_rpc_server_binary() {
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/build-wayland-kiosk-image.sh");
        let text = fs::read_to_string(&script).expect("read image build script");
        assert!(
            text.contains("local/llama-rpc-server"),
            "image build must stage local/llama-rpc-server"
        );
        assert!(
            text.contains("/usr/share/stanbeyond/llama-rpc-server"),
            "image build must install the RPC server at /usr/share/stanbeyond/llama-rpc-server"
        );
    }

    #[test]
    fn helper_script_is_valid_shell() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("variants/wayland-kiosk/files/usr/local/bin/stanbeyond-cluster-net");
        let output = Command::new("sh")
            .arg("-n")
            .arg(&script)
            .output()
            .expect("run sh -n on helper");
        assert!(
            output.status.success(),
            "stanbeyond-cluster-net has a shell syntax error: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn udev_rule_and_units_exist_in_the_kiosk_variant() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("variants/wayland-kiosk/files");
        assert!(base
            .join("etc/udev/rules.d/99-stanbeyond-cluster.rules")
            .is_file());
        assert!(base
            .join("etc/systemd/system/stanbeyond-cluster-link@.service")
            .is_file());
        assert!(base
            .join("etc/systemd/system/stanbeyond-cluster-scan.service")
            .is_file());
    }
}
