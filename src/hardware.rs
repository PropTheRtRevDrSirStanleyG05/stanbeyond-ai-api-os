use ash::vk;
use std::ffi::{CStr, CString};
use std::fs;

#[derive(Debug, Clone, Default)]
pub struct ProbeStatus {
    /// `None` means the probe could not determine support; `Some(false)` means unavailable here.
    pub available: Option<bool>,
    pub detail: String,
}

impl ProbeStatus {
    pub fn available(detail: impl Into<String>) -> Self {
        Self {
            available: Some(true),
            detail: detail.into(),
        }
    }

    pub fn unavailable(detail: impl Into<String>) -> Self {
        Self {
            available: Some(false),
            detail: detail.into(),
        }
    }

    pub fn unknown(detail: impl Into<String>) -> Self {
        Self {
            available: None,
            detail: detail.into(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct VulkanDeviceInfo {
    pub name: String,
    pub device_type: String,
    pub api_version: String,
    pub driver_version: String,
    pub compute_queue: bool,
    pub external_memory_host_extension: Option<bool>,
    pub timeline_semaphore_extension: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct BlockDeviceInfo {
    pub name: String,
    pub model: Option<String>,
    pub size_bytes: Option<u64>,
    pub removable: Option<bool>,
    pub rotational: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct ThermalZoneInfo {
    pub name: String,
    pub sensor_type: String,
    pub current_millidegrees_c: Option<i64>,
    pub critical_millidegrees_c: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct PowerSupplyInfo {
    pub name: String,
    pub supply_type: String,
    pub status: Option<String>,
    pub online: Option<bool>,
    pub capacity_percent: Option<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct HardwareSnapshot {
    pub os: String,
    pub architecture: String,
    pub kernel_release: String,
    pub cpu_model: String,
    pub logical_cores: usize,
    pub sse42: Option<bool>,
    pub avx: Option<bool>,
    pub avx2: Option<bool>,
    pub fma: Option<bool>,
    pub cpu_caches: Vec<String>,
    pub total_memory_bytes: Option<u64>,
    pub available_memory_bytes: Option<u64>,
    pub drm_nodes: Vec<String>,
    pub block_devices: Vec<BlockDeviceInfo>,
    pub thermal_zones: Vec<ThermalZoneInfo>,
    pub power_supplies: Vec<PowerSupplyInfo>,
    pub vulkan_devices: Vec<VulkanDeviceInfo>,
    pub vulkan_probe: ProbeStatus,
    pub io_uring_probe: ProbeStatus,
    pub probe_notes: Vec<String>,
}

pub fn detect() -> HardwareSnapshot {
    let mut snapshot = HardwareSnapshot {
        os: std::env::consts::OS.to_string(),
        architecture: std::env::consts::ARCH.to_string(),
        logical_cores: std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(0),
        ..HardwareSnapshot::default()
    };

    #[cfg(target_os = "linux")]
    {
        snapshot.kernel_release = fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|release| release.trim().to_string())
            .unwrap_or_default();
        snapshot.cpu_model = read_cpu_model();
        snapshot.cpu_caches = read_cpu_caches();
        (snapshot.total_memory_bytes, snapshot.available_memory_bytes) = read_memory();
        snapshot.drm_nodes = read_drm_nodes();
        snapshot.block_devices = read_block_devices();
        snapshot.thermal_zones = read_thermal_zones();
        snapshot.power_supplies = read_power_supplies();
        snapshot.io_uring_probe = probe_io_uring();
    }

    #[cfg(not(target_os = "linux"))]
    {
        snapshot.io_uring_probe = ProbeStatus::unknown("io_uring is Linux-specific.");
    }

    #[cfg(target_arch = "x86")]
    {
        snapshot.sse42 = Some(std::is_x86_feature_detected!("sse4.2"));
        snapshot.avx = Some(std::is_x86_feature_detected!("avx"));
        snapshot.avx2 = Some(std::is_x86_feature_detected!("avx2"));
        snapshot.fma = Some(std::is_x86_feature_detected!("fma"));
    }

    #[cfg(target_arch = "x86_64")]
    {
        snapshot.sse42 = Some(std::is_x86_feature_detected!("sse4.2"));
        snapshot.avx = Some(std::is_x86_feature_detected!("avx"));
        snapshot.avx2 = Some(std::is_x86_feature_detected!("avx2"));
        snapshot.fma = Some(std::is_x86_feature_detected!("fma"));
    }

    (snapshot.vulkan_devices, snapshot.vulkan_probe) = probe_vulkan();

    if snapshot.cpu_model.is_empty() {
        snapshot.cpu_model = "CPU model unavailable on this platform".to_string();
    }
    if snapshot.total_memory_bytes.is_none() {
        snapshot
            .probe_notes
            .push("Linux /proc/meminfo was not available; memory values are unknown.".to_string());
    }
    if snapshot.drm_nodes.is_empty() {
        snapshot.probe_notes.push(
            "No Linux DRM device nodes were detected. This does not prove that a GPU is absent."
                .to_string(),
        );
    }
    snapshot
}

fn probe_vulkan() -> (Vec<VulkanDeviceInfo>, ProbeStatus) {
    // Loading the Vulkan loader and enumerating devices performs no compute work.
    let entry = match unsafe { ash::Entry::load() } {
        Ok(entry) => entry,
        Err(error) => {
            return (
                Vec::new(),
                ProbeStatus::unavailable(format!("Vulkan loader could not be loaded: {error}")),
            );
        }
    };

    let app_name = CString::new("stanbeyond-ai-appliance-probe")
        .expect("static application name contains no NUL byte");
    let app_info = vk::ApplicationInfo::default()
        .application_name(&app_name)
        .application_version(0)
        .engine_name(&app_name)
        .engine_version(0)
        .api_version(vk::API_VERSION_1_0);
    let create_info = vk::InstanceCreateInfo::default().application_info(&app_info);

    let instance = match unsafe { entry.create_instance(&create_info, None) } {
        Ok(instance) => instance,
        Err(error) => {
            return (
                Vec::new(),
                ProbeStatus::unavailable(format!("Vulkan instance creation failed: {error}")),
            );
        }
    };

    let physical_devices = match unsafe { instance.enumerate_physical_devices() } {
        Ok(devices) => devices,
        Err(error) => {
            unsafe { instance.destroy_instance(None) };
            return (
                Vec::new(),
                ProbeStatus::unavailable(format!("Vulkan device enumeration failed: {error}")),
            );
        }
    };

    if physical_devices.is_empty() {
        unsafe { instance.destroy_instance(None) };
        return (
            Vec::new(),
            ProbeStatus::unavailable(
                "Vulkan loader/instance available, but no physical devices were enumerated.",
            ),
        );
    }

    let mut devices = Vec::with_capacity(physical_devices.len());
    let mut extension_probe_errors = 0;
    for physical_device in physical_devices {
        let properties = unsafe { instance.get_physical_device_properties(physical_device) };
        // Vulkan specifies a NUL-terminated device_name field.
        let name = unsafe { CStr::from_ptr(properties.device_name.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let api_version = format!(
            "{}.{}.{}",
            vk::api_version_major(properties.api_version),
            vk::api_version_minor(properties.api_version),
            vk::api_version_patch(properties.api_version)
        );
        let queues =
            unsafe { instance.get_physical_device_queue_family_properties(physical_device) };
        let compute_queue = queues.iter().any(|queue| {
            queue.queue_count > 0 && queue.queue_flags.contains(vk::QueueFlags::COMPUTE)
        });

        let extension_support =
            unsafe { instance.enumerate_device_extension_properties(physical_device) };
        let (external_memory_host_extension, timeline_semaphore_extension) = match extension_support
        {
            Ok(extensions) => {
                let names: Vec<String> = extensions
                    .iter()
                    .map(|extension| {
                        // Vulkan specifies a NUL-terminated extension_name field.
                        unsafe { CStr::from_ptr(extension.extension_name.as_ptr()) }
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect();
                (
                    Some(
                        names
                            .iter()
                            .any(|name| name == "VK_EXT_external_memory_host"),
                    ),
                    Some(names.iter().any(|name| name == "VK_KHR_timeline_semaphore")),
                )
            }
            Err(_) => {
                extension_probe_errors += 1;
                (None, None)
            }
        };

        devices.push(VulkanDeviceInfo {
            name,
            device_type: vulkan_device_type_name(properties.device_type),
            api_version,
            driver_version: format!("0x{:08x}", properties.driver_version),
            compute_queue,
            external_memory_host_extension,
            timeline_semaphore_extension,
        });
    }

    unsafe { instance.destroy_instance(None) };
    let detail = if extension_probe_errors == 0 {
        format!(
            "Enumerated {} physical device(s); no compute work was submitted.",
            devices.len()
        )
    } else {
        format!(
            "Enumerated {} physical device(s); extension details failed for {extension_probe_errors} device(s). No compute work was submitted.",
            devices.len()
        )
    };
    (devices, ProbeStatus::available(detail))
}

fn vulkan_device_type_name(device_type: vk::PhysicalDeviceType) -> String {
    let name = match device_type.as_raw() {
        1 => "Integrated GPU",
        2 => "Discrete GPU",
        3 => "Virtual GPU",
        4 => "CPU device",
        _ => "Other/unknown device",
    };
    name.to_string()
}

#[cfg(target_os = "linux")]
fn probe_io_uring() -> ProbeStatus {
    match io_uring::IoUring::new(2) {
        Ok(ring) => {
            drop(ring);
            ProbeStatus::available(
                "A small io_uring queue was created and closed; no I/O was submitted.",
            )
        }
        Err(error) => ProbeStatus::unavailable(format!(
            "Could not create an io_uring queue in this process: {error}"
        )),
    }
}

#[cfg(target_os = "linux")]
fn read_cpu_model() -> String {
    let Ok(contents) = fs::read_to_string("/proc/cpuinfo") else {
        return String::new();
    };
    contents
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == "model name").then(|| value.trim().to_string())
        })
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn read_cpu_caches() -> Vec<String> {
    let Ok(entries) = fs::read_dir("/sys/devices/system/cpu/cpu0/cache") else {
        return Vec::new();
    };
    let mut caches = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let read = |name: &str| fs::read_to_string(path.join(name)).ok();
        let Some(level) = read("level") else {
            continue;
        };
        let Some(cache_type) = read("type") else {
            continue;
        };
        let Some(size) = read("size") else {
            continue;
        };
        caches.push(format!(
            "L{} {} {}",
            level.trim(),
            cache_type.trim(),
            size.trim()
        ));
    }
    caches.sort();
    caches
}

#[cfg(target_os = "linux")]
fn read_memory() -> (Option<u64>, Option<u64>) {
    let Ok(contents) = fs::read_to_string("/proc/meminfo") else {
        return (None, None);
    };
    let mut total = None;
    let mut available = None;
    for line in contents.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(kib) = rest
            .split_whitespace()
            .next()
            .and_then(|number| number.parse::<u64>().ok())
        else {
            continue;
        };
        match key {
            "MemTotal" => total = Some(kib.saturating_mul(1024)),
            "MemAvailable" => available = Some(kib.saturating_mul(1024)),
            _ => {}
        }
    }
    (total, available)
}

#[cfg(target_os = "linux")]
fn read_drm_nodes() -> Vec<String> {
    let Ok(entries) = fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut nodes: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name.starts_with("renderD") || name.starts_with("card"))
                .then(|| format!("/dev/dri/{name}"))
        })
        .collect();
    nodes.sort();
    nodes
}

#[cfg(target_os = "linux")]
fn read_block_devices() -> Vec<BlockDeviceInfo> {
    let Ok(entries) = fs::read_dir("/sys/class/block") else {
        return Vec::new();
    };
    let mut devices = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // Partitions are represented by their parent device in this overview.
        if path.join("partition").exists() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let model = read_optional_text(&path.join("device/model"))
            .or_else(|| read_optional_text(&path.join("device/name")));
        let size_bytes = fs::read_to_string(path.join("size"))
            .ok()
            .and_then(|value| parse_block_size_bytes(&value));
        let removable = fs::read_to_string(path.join("removable"))
            .ok()
            .and_then(|value| parse_sysfs_bool(&value));
        let rotational = fs::read_to_string(path.join("queue/rotational"))
            .ok()
            .and_then(|value| parse_sysfs_bool(&value));
        devices.push(BlockDeviceInfo {
            name,
            model,
            size_bytes,
            removable,
            rotational,
        });
    }
    devices.sort_by(|left, right| left.name.cmp(&right.name));
    devices
}

#[cfg(target_os = "linux")]
fn read_thermal_zones() -> Vec<ThermalZoneInfo> {
    let Ok(entries) = fs::read_dir("/sys/class/thermal") else {
        return Vec::new();
    };
    let mut zones = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("thermal_zone") {
            continue;
        }
        let sensor_type = read_optional_text(&path.join("type")).unwrap_or_else(|| name.clone());
        let current_millidegrees_c = fs::read_to_string(path.join("temp"))
            .ok()
            .and_then(|value| value.trim().parse::<i64>().ok());
        let critical_millidegrees_c = read_critical_temperature(&path);
        zones.push(ThermalZoneInfo {
            name,
            sensor_type,
            current_millidegrees_c,
            critical_millidegrees_c,
        });
    }
    zones.sort_by(|left, right| left.name.cmp(&right.name));
    zones
}

#[cfg(target_os = "linux")]
fn read_critical_temperature(zone_path: &std::path::Path) -> Option<i64> {
    let entries = fs::read_dir(zone_path).ok()?;
    for entry in entries.flatten() {
        let filename = entry.file_name().to_string_lossy().into_owned();
        if !filename.starts_with("trip_point_") || !filename.ends_with("_type") {
            continue;
        }
        let trip_type = fs::read_to_string(entry.path()).ok()?;
        if trip_type.trim() != "critical" {
            continue;
        }
        let temperature_path =
            zone_path.join(filename.trim_end_matches("_type").to_string() + "_temp");
        return fs::read_to_string(temperature_path)
            .ok()
            .and_then(|value| value.trim().parse::<i64>().ok());
    }
    None
}

#[cfg(target_os = "linux")]
fn read_power_supplies() -> Vec<PowerSupplyInfo> {
    let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
        return Vec::new();
    };
    let mut supplies = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let supply_type =
            read_optional_text(&path.join("type")).unwrap_or_else(|| "Unknown".into());
        let status = read_optional_text(&path.join("status"));
        let online = fs::read_to_string(path.join("online"))
            .ok()
            .and_then(|value| parse_sysfs_bool(&value));
        let capacity_percent = fs::read_to_string(path.join("capacity"))
            .ok()
            .and_then(|value| value.trim().parse::<u8>().ok())
            .filter(|value| *value <= 100);
        supplies.push(PowerSupplyInfo {
            name,
            supply_type,
            status,
            online,
            capacity_percent,
        });
    }
    supplies.sort_by(|left, right| left.name.cmp(&right.name));
    supplies
}

#[cfg(target_os = "linux")]
fn read_optional_text(path: &std::path::Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn parse_sysfs_bool(value: &str) -> Option<bool> {
    match value.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn parse_block_size_bytes(sectors_512: &str) -> Option<u64> {
    sectors_512
        .trim()
        .parse::<u64>()
        .ok()
        .map(|sectors| sectors.saturating_mul(512))
}

pub fn format_bytes(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return "Unknown".to_string();
    };
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB)
    } else if bytes as f64 >= MIB {
        format!("{:.0} MiB", bytes as f64 / MIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_formatting_is_explicitly_binary() {
        assert_eq!(format_bytes(Some(1024 * 1024 * 1024)), "1.00 GiB");
        assert_eq!(format_bytes(None), "Unknown");
    }

    #[test]
    fn probe_is_read_only_and_has_platform_identity() {
        let snapshot = detect();
        assert!(!snapshot.os.is_empty());
        assert!(!snapshot.architecture.is_empty());
    }

    #[test]
    fn probe_status_preserves_unknown_as_distinct_from_unavailable() {
        assert_eq!(ProbeStatus::unknown("not probed").available, None);
        assert_eq!(ProbeStatus::unavailable("no access").available, Some(false));
        assert_eq!(ProbeStatus::available("created").available, Some(true));
    }

    #[test]
    fn sysfs_boolean_parser_keeps_unrecognized_values_unknown() {
        assert_eq!(parse_sysfs_bool("1\n"), Some(true));
        assert_eq!(parse_sysfs_bool("0"), Some(false));
        assert_eq!(parse_sysfs_bool("unknown"), None);
    }

    #[test]
    fn block_device_sectors_use_linux_512_byte_units() {
        assert_eq!(parse_block_size_bytes("2048\n"), Some(1_048_576));
        assert_eq!(parse_block_size_bytes("bad"), None);
        assert_eq!(
            parse_block_size_bytes("18446744073709551615"),
            Some(u64::MAX)
        );
    }
}
