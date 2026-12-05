//! `ai_worker` — the ephemeral Android/ChromeOS cluster worker.
//! (Crate `worker/`; see `docs/USB_CLUSTERING.md`.)
//!
//! Pushed by the host with `adb push` to `/data/local/tmp/ai_worker`
//! and run in the foreground of an `adb shell` session. No app is
//! installed, nothing is written to the device outside
//! `/data/local/tmp`, and the worker exits when the shell ends
//! (unplug), when its stdin closes, or when it receives a
//! `shutdown` request.
//!
//! Protocol v1 (newline-delimited JSON over a loopback TCP
//! connection, reached from the host through `adb forward
//! tcp:18080 tcp:18080`):
//!
//! * `{"op":"ping"}` → `{"ok":true,"op":"ping","protocol":1,...}`
//! * `{"op":"info"}` → `{"ok":true,"op":"info","model":…,
//!   "cores":…,"mem_total_kib":…}`
//! * `{"op":"shutdown"}` → `{"ok":true,"op":"shutdown"}` then exit 0
//! * anything else → `{"ok":false,"error":"unknown op: …"}`
//!
//! This is deliberately ping/info/shutdown only. It does not run
//! inference: distributed inference is a later step, gated on a
//! real-device test of this stream. The binary is std-only so the
//! Android cross-build needs nothing beyond the Rust target.
//!
//! Build for a phone (aarch64 Android):
//!
//! ```sh
//! scripts/build-ai-worker-android.sh   # cargo ndk, stages local/ai_worker
//! ```
//!
//! The worker is a separate workspace member (`worker/`) with only
//! `serde_json` as a dependency, so the Android cross-build never
//! compiles the GUI's eframe/winit tree for Android.

use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process;
use std::thread;

pub const WORKER_PORT: u16 = 18080;
pub const WORKER_PROTOCOL_VERSION: u32 = 1;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut port = WORKER_PORT;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(value) = arg.strip_prefix("--port=") {
            if let Ok(parsed) = value.parse() {
                port = parsed;
            }
        } else if arg == "--port" {
            if let Some(value) = args.get(index + 1).and_then(|v| v.parse().ok()) {
                port = value;
                index += 1;
            }
        }
        index += 1;
    }

    // Self-terminate when the adb shell that launched us ends: its
    // stdin closes, which we observe on a watcher thread. The shell
    // also delivers SIGHUP on unplug, which terminates us by default.
    thread::spawn(|| {
        let mut stdin = std::io::stdin().lock();
        let mut byte = [0u8; 1];
        use std::io::Read;
        loop {
            match stdin.read(&mut byte) {
                Ok(0) | Err(_) => process::exit(0),
                Ok(_) => continue,
            }
        }
    });

    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("ai_worker: could not bind 127.0.0.1:{port}: {error}");
            process::exit(1);
        }
    };
    eprintln!("ai_worker: listening on 127.0.0.1:{port} (protocol {WORKER_PROTOCOL_VERSION})");
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
        let mut reader = BufReader::new(match stream.try_clone() {
            Ok(clone) => clone,
            Err(_) => continue,
        });
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => continue,
            Ok(_) => {}
            Err(_) => continue,
        }
        let (reply, should_exit) = handle_request(line.trim());
        let _ = stream.write_all(reply.as_bytes());
        let _ = stream.write_all(b"\n");
        let _ = stream.flush();
        if should_exit {
            eprintln!("ai_worker: shutdown requested; exiting");
            process::exit(0);
        }
    }
}

/// Handle one protocol line. Returns the reply line (without the
/// trailing newline) and whether the worker should exit afterwards.
fn handle_request(line: &str) -> (String, bool) {
    let request: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => {
            return (
                json!({"ok": false, "error": "request was not JSON"}).to_string(),
                false,
            )
        }
    };
    let op = request.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "ping" => (
            json!({
                "ok": true,
                "op": "ping",
                "protocol": WORKER_PROTOCOL_VERSION,
                "worker": "stanbeyond-ai-worker",
                "version": env!("CARGO_PKG_VERSION"),
            })
            .to_string(),
            false,
        ),
        "info" => {
            let info = collect_info();
            (
                json!({
                    "ok": true,
                    "op": "info",
                    "protocol": WORKER_PROTOCOL_VERSION,
                    "model": info.model,
                    "cores": info.cores,
                    "mem_total_kib": info.mem_total_kib,
                })
                .to_string(),
                false,
            )
        }
        "shutdown" => (json!({"ok": true, "op": "shutdown"}).to_string(), true),
        _ => (
            json!({"ok": false, "error": format!("unknown op: {op}")}).to_string(),
            false,
        ),
    }
}

struct DeviceInfo {
    model: String,
    cores: u32,
    mem_total_kib: u64,
}

fn collect_info() -> DeviceInfo {
    let build_prop = fs::read_to_string("/system/build.prop").unwrap_or_default();
    let model = parse_build_prop_model(&build_prop).unwrap_or_else(|| "unknown".to_string());
    let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let cores = count_processors(&cpuinfo);
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mem_total_kib = parse_mem_total(&meminfo).unwrap_or(0);
    DeviceInfo {
        model,
        cores,
        mem_total_kib,
    }
}

/// `ro.product.model` from build.prop text, if present.
fn parse_build_prop_model(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        line.strip_prefix("ro.product.model=")
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

/// Number of `processor` entries in /proc/cpuinfo; falls back to the
/// runtime's parallelism count when cpuinfo is unreadable/empty.
fn count_processors(cpuinfo: &str) -> u32 {
    let count = cpuinfo
        .lines()
        .filter(|line| line.starts_with("processor"))
        .count();
    if count > 0 {
        count as u32
    } else {
        thread::available_parallelism()
            .map(|value| value.get() as u32)
            .unwrap_or(1)
    }
}

/// `MemTotal` (KiB) from /proc/meminfo text, if present.
fn parse_mem_total(meminfo: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        let rest = line.strip_prefix("MemTotal:")?;
        rest.split_whitespace()
            .next()
            .and_then(|value| value.parse().ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_replies_ok_with_protocol_version() {
        let (reply, exit) = handle_request(r#"{"op":"ping"}"#);
        assert!(!exit);
        let value: Value = serde_json::from_str(&reply).expect("reply is JSON");
        assert_eq!(value["ok"], true);
        assert_eq!(value["protocol"], WORKER_PROTOCOL_VERSION);
        assert_eq!(value["worker"], "stanbeyond-ai-worker");
    }

    #[test]
    fn info_replies_ok_with_device_fields() {
        let (reply, exit) = handle_request(r#"{"op":"info"}"#);
        assert!(!exit);
        let value: Value = serde_json::from_str(&reply).expect("reply is JSON");
        assert_eq!(value["ok"], true);
        assert_eq!(value["op"], "info");
        assert!(value["model"].is_string());
        assert!(value["cores"].as_u64().unwrap_or(0) >= 1);
        assert!(value["mem_total_kib"].as_u64().is_some());
    }

    #[test]
    fn shutdown_replies_ok_and_signals_exit() {
        let (reply, exit) = handle_request(r#"{"op":"shutdown"}"#);
        assert!(exit);
        let value: Value = serde_json::from_str(&reply).expect("reply is JSON");
        assert_eq!(value["ok"], true);
    }

    #[test]
    fn unknown_op_and_bad_json_are_rejected_without_exit() {
        let (reply, exit) = handle_request(r#"{"op":"dance"}"#);
        assert!(!exit);
        let value: Value = serde_json::from_str(&reply).expect("reply is JSON");
        assert_eq!(value["ok"], false);
        let (reply, exit) = handle_request("not json at all");
        assert!(!exit);
        let value: Value = serde_json::from_str(&reply).expect("reply is JSON");
        assert_eq!(value["ok"], false);
    }

    #[test]
    fn build_prop_model_parsing() {
        let text = "ro.product.brand=google\nro.product.model=Pixel 8\nro.build.id=AP1A\n";
        assert_eq!(parse_build_prop_model(text).as_deref(), Some("Pixel 8"));
        assert_eq!(parse_build_prop_model("ro.product.model=\n"), None);
        assert_eq!(parse_build_prop_model(""), None);
    }

    #[test]
    fn cpuinfo_processor_count_and_mem_total_parsing() {
        let cpuinfo = "processor\t: 0\nprocessor\t: 1\nprocessor\t: 2\n";
        assert_eq!(count_processors(cpuinfo), 3);
        let meminfo = "MemTotal:        7999488 kB\nMemFree:  123456 kB\n";
        assert_eq!(parse_mem_total(meminfo), Some(7_999_488));
        assert_eq!(parse_mem_total(""), None);
    }
}
