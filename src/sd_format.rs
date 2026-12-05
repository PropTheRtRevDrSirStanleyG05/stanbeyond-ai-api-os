//! One-click "Format SD card for swap" — eligibility gate and format action.
//!
//! Safety is the whole feature. A device is eligible ONLY if every gate
//! condition holds; any doubt fails closed. The gate itself
//! ([`check_sd_eligibility`]) is a pure function over parsed device data —
//! it performs no system calls — so it can be unit-tested with fake
//! sysfs/lsblk data. The live enumeration ([`enumerate_sd_candidates`])
//! only *collects* that data; it never decides anything on its own.
//!
//! Hard rules (all enforced by the gate, and re-enforced by the privileged
//! helper script, which is the second line of defence):
//! * transport must be `mmc` — a USB disk, NVMe drive, or SATA disk can
//!   never be selected, so an external SSD is impossible to format;
//! * the device must be `/dev/mmcblkN` with `N != 0` — `mmcblk0` is the
//!   internal eMMC on the HP Stream and is never eligible, even if its
//!   removable flag reads oddly;
//! * whole-disk only — partitions (`mmcblk1p1`) and partitioned cards are
//!   rejected;
//! * not mounted, and not currently active as swap (the format action
//!   deactivates swap on ONLY the selected device first, then re-checks
//!   the gate before touching anything);
//! * size must be sane for an SD card (4 GiB–1 TiB); unknown or absurd
//!   sizes are rejected.
//!
//! The destructive work itself runs in the privileged helper
//! `/usr/local/bin/stanbeyond-sd-format`, invoked via `sudo -n` when this
//! process is not root. The GUI runs as the unprivileged kiosk user
//! `appliance`; the image ships a sudoers drop-in granting that user
//! NOPASSWD for exactly that helper, and the helper re-validates the gate
//! itself before running `wipefs`/`mkswap`. Nothing is ever formatted on
//! insert or on boot, and nothing runs without the user pressing confirm
//! twice (select/prepare, then FORMAT).
//!
//! Nothing here is tested on real N4000/eMMC/SD hardware: the gate is
//! unit-tested with fake data, the enumeration and format paths are
//! verified only as far as this host allows.

use serde_json::Value;
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Minimum plausible SD-card size: 4 GiB.
pub const MIN_SD_SIZE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Maximum plausible SD-card size: 1 TiB. Anything larger is not an SD
/// card on this appliance and is rejected rather than trusted.
pub const MAX_SD_SIZE_BYTES: u64 = 1024 * 1024 * 1024 * 1024;

/// Exact confirmation token the format action requires. The GUI only
/// passes it after the second, explicitly labelled confirm click; the
/// API/MCP endpoints require the caller to send it verbatim.
pub const FORMAT_CONFIRM_TOKEN: &str = "FORMAT";

/// Path of the privileged helper that performs the destructive steps.
/// It re-validates the gate itself and logs every step.
pub const SD_FORMAT_HELPER: &str = "/usr/local/bin/stanbeyond-sd-format";

/// Parsed description of one block device, as collected by
/// [`enumerate_sd_candidates`]. All fields are plain data: the gate reads
/// only this struct, never the live system.
#[derive(Debug, Clone, Default)]
pub struct SdDeviceInfo {
    /// Full device path, e.g. `/dev/mmcblk1`.
    pub device_path: String,
    /// Kernel name, e.g. `mmcblk1`.
    pub name: String,
    pub vendor: Option<String>,
    pub model: Option<String>,
    /// Size in bytes, if known. Unknown size fails the gate.
    pub size_bytes: Option<u64>,
    /// lsblk transport (`TRAN`): `mmc`, `usb`, `nvme`, `sata`, ….
    /// `None` means it could not be determined, which fails the gate.
    pub transport: Option<String>,
    /// sysfs `removable` flag. `None` means unreadable, which fails.
    pub removable: Option<bool>,
    /// True for a partition (`mmcblk1p1`, `sda1`, …).
    pub is_partition: bool,
    /// Mount point if the device (or one of its partitions) is mounted.
    pub mountpoint: Option<String>,
    /// True if the device is currently active swap (`/proc/swaps`).
    pub swap_active: bool,
    /// Filesystem type reported by lsblk/blkid, if any.
    pub filesystem_type: Option<String>,
    /// True if the disk carries one or more partitions.
    pub has_partitions: bool,
}

/// One reason a device failed the eligibility gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateFailure {
    /// Name is not a whole-disk `/dev/mmcblkN` device (wrong prefix,
    /// partition suffix, or unparsable number).
    NotWholeDiskMmc(String),
    /// The device is the internal eMMC (`mmcblk0`).
    InternalEmmc,
    /// Transport is not `mmc` (USB, NVMe, SATA, or unknown).
    NotMmcTransport(Option<String>),
    /// sysfs `removable` is not 1 (or is unreadable).
    NotRemovable,
    /// The entry is a partition, not a whole disk.
    IsPartition,
    /// The device (or one of its partitions) is mounted.
    Mounted(String),
    /// The disk carries partitions; whole-disk raw swap requires none.
    HasPartitions,
    /// The device is currently active as swap.
    SwapActive,
    /// Size could not be determined.
    SizeUnknown,
    /// Size is outside the sane SD-card range.
    SizeOutOfRange(u64),
}

impl fmt::Display for GateFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GateFailure::NotWholeDiskMmc(name) => {
                write!(f, "{name} is not a whole-disk /dev/mmcblkN device")
            }
            GateFailure::InternalEmmc => {
                write!(f, "mmcblk0 is the internal eMMC and is never eligible")
            }
            GateFailure::NotMmcTransport(transport) => match transport {
                Some(transport) => write!(
                    f,
                    "transport is {transport:?}, not mmc (USB/NVMe/SATA disks are never eligible)"
                ),
                None => write!(f, "transport could not be determined; failing closed"),
            },
            GateFailure::NotRemovable => {
                write!(f, "device is not marked removable (sysfs removable != 1)")
            }
            GateFailure::IsPartition => write!(f, "device is a partition, not a whole disk"),
            GateFailure::Mounted(mountpoint) => {
                write!(f, "device is mounted at {mountpoint}")
            }
            GateFailure::HasPartitions => write!(
                f,
                "device carries partitions; only a whole, unpartitioned disk is eligible"
            ),
            GateFailure::SwapActive => {
                write!(f, "device is currently active as swap")
            }
            GateFailure::SizeUnknown => {
                write!(f, "device size could not be determined; failing closed")
            }
            GateFailure::SizeOutOfRange(size) => write!(
                f,
                "device size {} is outside the sane SD-card range (4 GiB–1 TiB)",
                crate::hardware::format_bytes(Some(*size))
            ),
        }
    }
}

/// Parse a kernel block-device name as a whole-disk MMC device, returning
/// the disk number. Returns `None` for anything else: a partition
/// (`mmcblk1p1`), a non-MMC name (`sda`, `nvme0n1`), or an unparsable
/// suffix. `mmcblk0` parses to `Some(0)` here; the gate rejects it
/// separately so the eMMC reason is explicit.
pub fn parse_mmcblk_disk(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("mmcblk")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u32>().ok()
}

/// The eligibility gate: pure over parsed device data, no system calls.
/// Returns every failure; an empty list means the device is eligible.
/// All conditions must hold — any single failure rejects the device.
pub fn check_sd_eligibility(device: &SdDeviceInfo) -> Vec<GateFailure> {
    let mut failures = Vec::new();

    match parse_mmcblk_disk(&device.name) {
        None => failures.push(GateFailure::NotWholeDiskMmc(device.name.clone())),
        Some(0) => failures.push(GateFailure::InternalEmmc),
        Some(_) => {}
    }
    match device.transport.as_deref() {
        Some("mmc") => {}
        other => failures.push(GateFailure::NotMmcTransport(other.map(str::to_string))),
    }
    if device.removable != Some(true) {
        failures.push(GateFailure::NotRemovable);
    }
    if device.is_partition {
        failures.push(GateFailure::IsPartition);
    }
    if let Some(mountpoint) = &device.mountpoint {
        failures.push(GateFailure::Mounted(mountpoint.clone()));
    }
    if device.has_partitions {
        failures.push(GateFailure::HasPartitions);
    }
    if device.swap_active {
        failures.push(GateFailure::SwapActive);
    }
    match device.size_bytes {
        None => failures.push(GateFailure::SizeUnknown),
        Some(size) if size < MIN_SD_SIZE_BYTES || size > MAX_SD_SIZE_BYTES => {
            failures.push(GateFailure::SizeOutOfRange(size));
        }
        Some(_) => {}
    }

    failures
}

/// True when the gate passes (no failures).
pub fn is_eligible(device: &SdDeviceInfo) -> bool {
    check_sd_eligibility(device).is_empty()
}

/// Human-readable one-line summary of a gate result, for the GUI/API.
pub fn eligibility_summary(device: &SdDeviceInfo) -> String {
    let failures = check_sd_eligibility(device);
    if failures.is_empty() {
        "Eligible — removable MMC whole disk, not mounted, sane size.".to_string()
    } else {
        let reasons: Vec<String> = failures.iter().map(|failure| failure.to_string()).collect();
        format!("Not eligible: {}", reasons.join("; "))
    }
}

/// JSON view of one enumerated device, including its gate verdict, for
/// the API/MCP list endpoints.
pub fn device_json(device: &SdDeviceInfo) -> Value {
    let failures = check_sd_eligibility(device);
    let reasons: Vec<String> = failures.iter().map(|failure| failure.to_string()).collect();
    serde_json::json!({
        "device": device.device_path,
        "name": device.name,
        "vendor": device.vendor,
        "model": device.model,
        "size_bytes": device.size_bytes,
        "size": device.size_bytes.map(|size| crate::hardware::format_bytes(Some(size))),
        "transport": device.transport,
        "removable": device.removable,
        "is_partition": device.is_partition,
        "mountpoint": device.mountpoint,
        "swap_active": device.swap_active,
        "filesystem_type": device.filesystem_type,
        "has_partitions": device.has_partitions,
        "eligible": failures.is_empty(),
        "ineligibility_reasons": reasons,
    })
}

/// Enumerate whole-disk block devices and collect the parsed data the
/// gate needs. Prefers `lsblk` JSON (authoritative transport, mount
/// point, filesystem, and partition tree); falls back to a sysfs-only
/// scan when `lsblk` is unavailable, in which case transport is unknown
/// and the gate fails closed for every device. Never returns an error:
/// an empty list means "nothing could be enumerated", which the GUI
/// reports as "no eligible device" rather than as a formatable state.
pub fn enumerate_sd_candidates() -> Vec<SdDeviceInfo> {
    let swap_active = read_active_swap_devices();
    let mut devices = enumerate_via_lsblk(&swap_active);
    if devices.is_empty() {
        devices = enumerate_via_sysfs(&swap_active);
    }
    devices.sort_by(|a, b| a.device_path.cmp(&b.device_path));
    devices
}

fn enumerate_via_lsblk(swap_active: &HashSet<String>) -> Vec<SdDeviceInfo> {
    let output = match Command::new("lsblk")
        .args([
            "-J",
            "-b",
            "-o",
            "NAME,PATH,TRAN,RM,SIZE,TYPE,MOUNTPOINT,FSTYPE,MODEL,VENDOR",
        ])
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => return Vec::new(),
    };
    let parsed: Value = match serde_json::from_slice(&output.stdout) {
        Ok(parsed) => parsed,
        Err(_) => return Vec::new(),
    };
    let mut devices = Vec::new();
    if let Some(entries) = parsed.get("blockdevices").and_then(Value::as_array) {
        for entry in entries {
            collect_lsblk_entry(entry, swap_active, &mut devices);
        }
    }
    devices
}

fn collect_lsblk_entry(
    entry: &Value,
    swap_active: &HashSet<String>,
    devices: &mut Vec<SdDeviceInfo>,
) {
    let Some(object) = entry.as_object() else {
        return;
    };
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let device_path = object
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("/dev/{name}"));
    let entry_type = object
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // Only whole disks are candidates; partitions are never listed as
    // formatable, and a partition entry never makes its disk eligible.
    if entry_type != "disk" || name.is_empty() {
        return;
    }
    let children = object
        .get("children")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let has_partitions = children
        .iter()
        .any(|child| child.get("type").and_then(Value::as_str) == Some("part"));
    // A child mount point also counts as the disk being mounted.
    let child_mountpoint = children.iter().find_map(|child| {
        child
            .get("mountpoint")
            .and_then(Value::as_str)
            .filter(|mountpoint| !mountpoint.is_empty())
            .map(str::to_string)
    });
    let mountpoint = object
        .get("mountpoint")
        .and_then(Value::as_str)
        .filter(|mountpoint| !mountpoint.is_empty())
        .map(str::to_string)
        .or(child_mountpoint);
    let opt_string = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    devices.push(SdDeviceInfo {
        device_path: device_path.clone(),
        name,
        vendor: opt_string("vendor"),
        model: opt_string("model"),
        size_bytes: object.get("size").and_then(Value::as_u64),
        transport: opt_string("tran"),
        removable: object.get("rm").and_then(Value::as_bool).or_else(|| {
            object
                .get("rm")
                .and_then(Value::as_u64)
                .map(|value| value != 0)
        }),
        is_partition: false,
        mountpoint,
        swap_active: swap_active.contains(&device_path),
        filesystem_type: opt_string("fstype"),
        has_partitions,
    });
}

fn enumerate_via_sysfs(swap_active: &HashSet<String>) -> Vec<SdDeviceInfo> {
    let Ok(entries) = fs::read_dir("/sys/class/block") else {
        return Vec::new();
    };
    let mut devices = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // Partitions carry a `partition` file; only whole disks are listed.
        if path.join("partition").exists() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let read_text = |file: &str| {
            fs::read_to_string(path.join(file))
                .ok()
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
        };
        let size_sectors: Option<u64> = read_text("size").and_then(|text| text.parse().ok());
        let removable = read_text("removable").map(|text| text == "1");
        // Transport cannot be determined reliably from sysfs alone here,
        // so it stays None and the gate fails closed for every device.
        // (The lsblk path is the normal one on Debian; this fallback only
        // exists so enumeration still reports what it can see.)
        let has_partitions = has_sysfs_partitions(&path);
        let device_path = format!("/dev/{name}");
        devices.push(SdDeviceInfo {
            device_path: device_path.clone(),
            name,
            vendor: read_text("device/vendor"),
            model: read_text("device/model"),
            size_bytes: size_sectors.map(|sectors| sectors.saturating_mul(512)),
            transport: None,
            removable,
            is_partition: false,
            mountpoint: mountpoint_for_device(&device_path),
            swap_active: swap_active.contains(&device_path),
            filesystem_type: None,
            has_partitions,
        });
    }
    devices
}

fn has_sysfs_partitions(device_path: &Path) -> bool {
    let Ok(entries) = fs::read_dir("/sys/class/block") else {
        return false;
    };
    let device_name = device_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    entries.flatten().any(|entry| {
        let path = entry.path();
        if !path.join("partition").exists() {
            return false;
        }
        entry
            .file_name()
            .to_string_lossy()
            .starts_with(&device_name)
    })
}

fn mountpoint_for_device(device_path: &str) -> Option<String> {
    let mounts = fs::read_to_string("/proc/mounts").ok()?;
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() == Some(device_path) {
            return fields.next().map(str::to_string);
        }
    }
    None
}

fn read_active_swap_devices() -> HashSet<String> {
    let mut active = HashSet::new();
    if let Ok(swaps) = fs::read_to_string("/proc/swaps") {
        for line in swaps.lines().skip(1) {
            if let Some(device) = line.split_whitespace().next() {
                active.insert(device.to_string());
            }
        }
    }
    active
}

/// Report of a completed format run: the helper's step log plus the
/// independent post-format verification.
#[derive(Debug, Clone)]
pub struct FormatReport {
    pub device: String,
    /// Step-by-step log lines, in order.
    pub steps: Vec<String>,
    /// Independent `blkid` verification after the helper finished.
    pub swap_signature_verified: bool,
    /// Whether the device is active swap afterwards (tiered-swap pickup).
    pub swap_active_after: bool,
}

/// Format one SD card for raw-block swap. The caller must have passed
/// the two-step GUI confirmation (or the API/MCP `confirm: "FORMAT"`
/// token) before calling this.
///
/// Flow, all fail-closed:
/// 1. Re-enumerate fresh and re-run the gate on the exact device path.
///    The only failure tolerated at this stage is `SwapActive`, which the
///    helper clears on ONLY that device before its own re-check.
/// 2. Run the privileged helper (`sudo -n` when not root). The helper
///    re-validates the gate, deactivates swap on that device if active,
///    runs `wipefs -a` + `mkswap`, verifies with `blkid`, and restarts
///    the tiered-swap service so the card is picked up at priority 10.
/// 3. Independently verify `blkid TYPE=swap` from here. If that fails,
///    the result is a failure — success is never claimed on a failed
///    verification.
pub fn format_sd_card(device_path: &str, confirm: &str) -> Result<FormatReport, String> {
    if confirm != FORMAT_CONFIRM_TOKEN {
        return Err(
            "Refusing to format: the exact confirmation token was not supplied. \
             Formatting requires the second, explicitly labelled confirm step."
                .to_string(),
        );
    }
    let device_path = device_path.trim();
    if device_path.is_empty() {
        return Err("Refusing to format: no device path was supplied.".to_string());
    }

    let candidates = enumerate_sd_candidates();
    let Some(device) = candidates
        .iter()
        .find(|candidate| candidate.device_path == device_path)
    else {
        return Err(format!(
            "Refusing to format: {device_path} was not found among enumerated whole-disk \
             block devices. Only a device the eligibility gate can see may be formatted."
        ));
    };
    let failures = check_sd_eligibility(device);
    let only_swap_active = failures.len() == 1 && failures[0] == GateFailure::SwapActive;
    if !failures.is_empty() && !only_swap_active {
        let reasons: Vec<String> = failures.iter().map(|failure| failure.to_string()).collect();
        return Err(format!(
            "Refusing to format {device_path}: {}",
            reasons.join("; ")
        ));
    }

    let mut steps: Vec<String> = Vec::new();
    steps.push(format!("Selected {device_path} for swap formatting."));
    if only_swap_active {
        steps.push(format!(
            "{device_path} is currently active as swap; the helper will run swapoff \
             on ONLY this device before formatting."
        ));
    }

    let helper = PathBuf::from(SD_FORMAT_HELPER);
    if !helper.is_file() {
        return Err(format!(
            "Refusing to format: privileged helper {SD_FORMAT_HELPER} is not installed. \
             The SD-format feature requires the kiosk image (or a manual install of the helper)."
        ));
    }
    let mut command = if unsafe { libc::geteuid() } == 0 {
        steps.push("Running as root; invoking the format helper directly.".to_string());
        let mut command = Command::new(&helper);
        command.arg(device_path);
        command
    } else {
        steps.push(
            "Running as an unprivileged user; invoking the format helper via sudo -n \
             (the image grants the kiosk user NOPASSWD for exactly this helper)."
                .to_string(),
        );
        let mut command = Command::new("sudo");
        command.args(["-n", SD_FORMAT_HELPER, device_path]);
        command
    };
    let output = command
        .output()
        .map_err(|error| format!("Could not start the format helper: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in stdout.lines().chain(stderr.lines()) {
        if !line.trim().is_empty() {
            steps.push(line.trim().to_string());
        }
    }
    if !output.status.success() {
        return Err(format!(
            "Format helper failed for {device_path} (exit status {}). Steps so far:\n{}",
            output.status,
            steps.join("\n")
        ));
    }

    // Independent verification: blkid must report TYPE=swap afterwards.
    // A helper exit of 0 is not trusted on its own.
    let swap_signature_verified = blkid_reports_swap(device_path);
    if !swap_signature_verified {
        return Err(format!(
            "Format helper reported success for {device_path}, but independent \
             verification failed: blkid does not report TYPE=swap. The card must \
             NOT be treated as a swap device. Steps:\n{}",
            steps.join("\n")
        ));
    }
    steps.push(format!(
        "Verified: blkid reports TYPE=swap on {device_path}."
    ));
    let swap_active_after = read_active_swap_devices().contains(device_path);
    if swap_active_after {
        steps.push(format!(
            "{device_path} is active as swap (tiered-swap tier, priority 10)."
        ));
    } else {
        steps.push(format!(
            "{device_path} carries a verified swap signature but is not active swap yet; \
             the tiered-swap service may still need a restart, or the card may need to be \
             reinserted. Check `swapon --show` / `systemctl status stanbeyond-tiered-swap.service`."
        ));
    }
    Ok(FormatReport {
        device: device_path.to_string(),
        steps,
        swap_signature_verified,
        swap_active_after,
    })
}

/// Run `blkid -o value -s TYPE` on one device and report whether it says
/// `swap`. Any failure (missing binary, unreadable device, other type)
/// is `false` — never an error that could be mistaken for success.
pub fn blkid_reports_swap(device_path: &str) -> bool {
    let Ok(output) = Command::new("blkid")
        .args(["-o", "value", "-s", "TYPE", "--", device_path])
        .output()
    else {
        return false;
    };
    output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "swap"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eligible_sd() -> SdDeviceInfo {
        SdDeviceInfo {
            device_path: "/dev/mmcblk1".to_string(),
            name: "mmcblk1".to_string(),
            vendor: Some("SanDisk".to_string()),
            model: Some("Ultra".to_string()),
            size_bytes: Some(32 * 1024 * 1024 * 1024),
            transport: Some("mmc".to_string()),
            removable: Some(true),
            is_partition: false,
            mountpoint: None,
            swap_active: false,
            filesystem_type: Some("vfat".to_string()),
            has_partitions: false,
        }
    }

    #[test]
    fn valid_removable_sd_is_eligible() {
        assert!(check_sd_eligibility(&eligible_sd()).is_empty());
    }

    #[test]
    fn valid_sd_with_higher_disk_number_is_eligible() {
        let mut device = eligible_sd();
        device.device_path = "/dev/mmcblk2".to_string();
        device.name = "mmcblk2".to_string();
        assert!(check_sd_eligibility(&device).is_empty());
    }

    #[test]
    fn internal_emmc_mmcblk0_is_rejected() {
        let mut device = eligible_sd();
        device.device_path = "/dev/mmcblk0".to_string();
        device.name = "mmcblk0".to_string();
        // Even a removable flag reading "1" must not rescue mmcblk0.
        device.removable = Some(true);
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::InternalEmmc));
        assert!(!failures.is_empty());
    }

    #[test]
    fn internal_emmc_with_removable_zero_is_rejected() {
        let mut device = eligible_sd();
        device.device_path = "/dev/mmcblk0".to_string();
        device.name = "mmcblk0".to_string();
        device.removable = Some(false);
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::InternalEmmc));
    }

    #[test]
    fn usb_ssd_is_rejected() {
        let mut device = eligible_sd();
        device.device_path = "/dev/sda".to_string();
        device.name = "sda".to_string();
        device.transport = Some("usb".to_string());
        device.removable = Some(true);
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::NotMmcTransport(Some("usb".to_string()))));
    }

    #[test]
    fn usb_ssd_with_mmc_like_name_is_still_rejected() {
        // Transport is authoritative, not the name: a USB device must not
        // slip through even if its name looked MMC-like.
        let mut device = eligible_sd();
        device.transport = Some("usb".to_string());
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::NotMmcTransport(Some("usb".to_string()))));
    }

    #[test]
    fn nvme_drive_is_rejected() {
        let mut device = eligible_sd();
        device.device_path = "/dev/nvme0n1".to_string();
        device.name = "nvme0n1".to_string();
        device.transport = Some("nvme".to_string());
        device.removable = Some(false);
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::NotMmcTransport(Some("nvme".to_string()))));
        assert!(failures.contains(&GateFailure::NotWholeDiskMmc("nvme0n1".to_string())));
    }

    #[test]
    fn sata_disk_is_rejected() {
        let mut device = eligible_sd();
        device.device_path = "/dev/sdb".to_string();
        device.name = "sdb".to_string();
        device.transport = Some("sata".to_string());
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::NotMmcTransport(Some("sata".to_string()))));
    }

    #[test]
    fn unknown_transport_fails_closed() {
        let mut device = eligible_sd();
        device.transport = None;
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::NotMmcTransport(None)));
    }

    #[test]
    fn non_removable_mmc_is_rejected() {
        let mut device = eligible_sd();
        device.removable = Some(false);
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::NotRemovable));
    }

    #[test]
    fn unreadable_removable_flag_fails_closed() {
        let mut device = eligible_sd();
        device.removable = None;
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::NotRemovable));
    }

    #[test]
    fn partition_is_rejected() {
        let mut device = eligible_sd();
        device.device_path = "/dev/mmcblk1p1".to_string();
        device.name = "mmcblk1p1".to_string();
        device.is_partition = true;
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::NotWholeDiskMmc("mmcblk1p1".to_string())));
        assert!(failures.contains(&GateFailure::IsPartition));
    }

    #[test]
    fn partitioned_sd_is_rejected() {
        let mut device = eligible_sd();
        device.has_partitions = true;
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::HasPartitions));
    }

    #[test]
    fn mounted_sd_is_rejected() {
        let mut device = eligible_sd();
        device.mountpoint = Some("/media/sdcard".to_string());
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::Mounted("/media/sdcard".to_string())));
    }

    #[test]
    fn swap_active_sd_is_flagged_not_eligible() {
        // Swap-active is the one failure the format action may clear
        // (swapoff on ONLY that device) before re-checking the gate; the
        // gate itself still reports it as not eligible.
        let mut device = eligible_sd();
        device.swap_active = true;
        let failures = check_sd_eligibility(&device);
        assert_eq!(failures, vec![GateFailure::SwapActive]);
    }

    #[test]
    fn unknown_size_fails_closed() {
        let mut device = eligible_sd();
        device.size_bytes = None;
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::SizeUnknown));
    }

    #[test]
    fn tiny_size_is_rejected() {
        let mut device = eligible_sd();
        device.size_bytes = Some(512 * 1024 * 1024);
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::SizeOutOfRange(512 * 1024 * 1024)));
    }

    #[test]
    fn absurd_size_is_rejected() {
        let mut device = eligible_sd();
        device.size_bytes = Some(8 * 1024 * 1024 * 1024 * 1024);
        let failures = check_sd_eligibility(&device);
        assert!(failures.contains(&GateFailure::SizeOutOfRange(8 * 1024 * 1024 * 1024 * 1024)));
    }

    #[test]
    fn size_boundaries_are_accepted() {
        let mut device = eligible_sd();
        device.size_bytes = Some(MIN_SD_SIZE_BYTES);
        assert!(check_sd_eligibility(&device).is_empty());
        device.size_bytes = Some(MAX_SD_SIZE_BYTES);
        assert!(check_sd_eligibility(&device).is_empty());
    }

    #[test]
    fn two_removable_sds_both_eligible_and_neither_auto_picked() {
        // Ambiguity is a UI/API concern, not a gate concern: both cards
        // pass the gate, and the caller must pick by exact device path.
        // The format action refuses a path it cannot match exactly, and
        // the GUI lists both and requires the user to choose one.
        let first = eligible_sd();
        let mut second = eligible_sd();
        second.device_path = "/dev/mmcblk2".to_string();
        second.name = "mmcblk2".to_string();
        assert!(check_sd_eligibility(&first).is_empty());
        assert!(check_sd_eligibility(&second).is_empty());
        assert_ne!(first.device_path, second.device_path);
        // No auto-pick: there is no function that returns "the" SD card.
        let candidates = vec![first, second];
        let eligible: Vec<&SdDeviceInfo> = candidates
            .iter()
            .filter(|device| is_eligible(device))
            .collect();
        assert_eq!(eligible.len(), 2);
    }

    #[test]
    fn parse_mmcblk_disk_rejects_partitions_and_other_names() {
        assert_eq!(parse_mmcblk_disk("mmcblk1"), Some(1));
        assert_eq!(parse_mmcblk_disk("mmcblk0"), Some(0));
        assert_eq!(parse_mmcblk_disk("mmcblk10"), Some(10));
        assert_eq!(parse_mmcblk_disk("mmcblk1p1"), None);
        assert_eq!(parse_mmcblk_disk("mmcblk1p"), None);
        assert_eq!(parse_mmcblk_disk("mmcblk"), None);
        assert_eq!(parse_mmcblk_disk("sda"), None);
        assert_eq!(parse_mmcblk_disk("nvme0n1"), None);
        assert_eq!(parse_mmcblk_disk("loop0"), None);
        assert_eq!(parse_mmcblk_disk(""), None);
    }

    #[test]
    fn format_refuses_without_exact_confirm_token() {
        let result = format_sd_card("/dev/mmcblk1", "yes");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("confirmation token"));
        let result = format_sd_card("/dev/mmcblk1", "");
        assert!(result.is_err());
    }

    #[test]
    fn format_refuses_unknown_device_path() {
        let result = format_sd_card("/dev/mmcblk99", FORMAT_CONFIRM_TOKEN);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not found among enumerated"));
    }

    #[test]
    fn format_refuses_non_mmc_path_outright() {
        // Even with the confirm token, a USB path can never be formatted:
        // it is not an enumerated eligible device.
        let result = format_sd_card("/dev/sda", FORMAT_CONFIRM_TOKEN);
        assert!(result.is_err());
    }

    #[test]
    fn eligibility_summary_reports_reasons() {
        let mut device = eligible_sd();
        device.name = "mmcblk0".to_string();
        device.device_path = "/dev/mmcblk0".to_string();
        let summary = eligibility_summary(&device);
        assert!(summary.contains("internal eMMC"));
        assert!(eligibility_summary(&eligible_sd()).contains("Eligible"));
    }
}
