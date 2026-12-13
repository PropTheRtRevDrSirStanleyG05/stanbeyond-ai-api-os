//! STANBEYOND USB cluster worker: the full Synthexis KeimKern runner
//! serving headlessly on an attached Android device.
//!
//! The appliance pushes this binary ephemerally over wired ADB to
//! `/data/local/tmp/stanbeyond-synthexis/seedcore-lab-android`
//! (together with the KeimKern core checkpoint reused from
//! `/usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt`), starts it
//! with `--serve 127.0.0.1:8765 --checkpoint <path> --library <dir>`,
//! and reaches it through `adb forward tcp:18765 tcp:8765`. Nothing
//! is installed on the device; killing the process and removing the
//! directory leaves no trace. Wired only: this worker refuses any
//! non-loopback bind, so it can never become a Wi-Fi/LAN service.
//!
//! Why this crate exists: Synthexis' own `--bin seedcore-lab` cannot
//! serve on Android at the pinned commit — its Android `main` is
//! empty and the `--serve` CLI (`desktop_main`) is
//! `cfg(not(target_os = "android"))`; the lib's Android entry point
//! is the eframe GUI (`android_main`). This is the minimal headless
//! entry point over the lib's public `api::serve` surface, with
//! argument parsing mirroring `desktop_main`'s `--serve` branch.

use std::net::IpAddr;
use std::process::ExitCode;

fn usage() -> &'static str {
    "Usage: seedcore-lab-android --serve [addr] [--checkpoint PATH] [--library DIR] [--token TOKEN]\n\
     Serves the Synthexis KeimKern runner (OpenAI-compatible API) on addr\n\
     (default 127.0.0.1:8765, loopback only; checkpoint default\n\
     keimkern-scaled.ckpt). Bare invocation is the same as --serve with\n\
     defaults. Pushed ephemerally via wired ADB by STANBEYOND AI API OS;\n\
     not an installed Android app."
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1).peekable();
    // Accept the exact desktop form `--serve ...` and a bare
    // invocation (defaults); anything else is an error, never a GUI.
    match args.peek().map(String::as_str) {
        Some("--serve") => {
            args.next();
        }
        Some("--help") | Some("-h") => {
            println!("{}", usage());
            return Ok(());
        }
        Some(other) if !other.starts_with("--") => {
            return Err(format!("Unknown argument {other:?}.\n{}", usage()));
        }
        _ => {}
    }

    let mut config = seedcore_lab::api::ApiConfig::default();
    let rest: Vec<String> = args.collect();
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--checkpoint" => {
                i += 1;
                config.checkpoint = rest
                    .get(i)
                    .cloned()
                    .ok_or("--checkpoint needs a path")?;
            }
            "--library" => {
                i += 1;
                config.library_dir = Some(
                    rest.get(i)
                        .cloned()
                        .ok_or("--library needs a directory")?,
                );
            }
            "--token" => {
                i += 1;
                config.token = Some(rest.get(i).cloned().ok_or("--token needs a value")?);
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(());
            }
            addr if !addr.starts_with("--") => config.addr = addr.to_string(),
            other => return Err(format!("Unknown --serve argument {other:?}.\n{}", usage())),
        }
        i += 1;
    }

    // Wired-only contract: the cluster node is reachable exclusively
    // through the USB cable (`adb forward`), so the bind must be
    // loopback. api::serve already refuses an unauthenticated LAN
    // bind; refuse every non-loopback bind here, token or not.
    let bind_ip: IpAddr = config
        .addr
        .rsplit_once(':')
        .and_then(|(host, _)| host.parse().ok())
        .ok_or_else(|| format!("bind address {:?} is not host:port", config.addr))?;
    if !bind_ip.is_loopback() {
        return Err(format!(
            "refusing non-loopback bind {}: the USB cluster worker serves \
             127.0.0.1 only and is reached through adb forward (wired only, never Wi-Fi)",
            config.addr
        ));
    }

    seedcore_lab::api::serve(&config)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("seedcore-lab-android: {error}");
            ExitCode::FAILURE
        }
    }
}
