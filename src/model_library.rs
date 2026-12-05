use std::env;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static STAGING_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub const MOUNTED_MODEL_MAX_VOLUMES: usize = 16;
pub const MOUNTED_MODEL_MAX_DEPTH: usize = 4;
pub const MOUNTED_MODEL_MAX_DIRECTORIES: usize = 256;
pub const MOUNTED_MODEL_MAX_ENTRIES: usize = 4096;
pub const MOUNTED_MODEL_MAX_RESULTS: usize = 32;
pub const MOUNTED_MODEL_MAX_PATH_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub size_bytes: u64,
    /// Latency tier of the storage the file sits on (P03). The library
    /// scan reports `Unknown`: the library directory's device is not
    /// classified here. Mounted-drive discovery reports the tier of the
    /// volume the file was found on.
    pub storage_tier: StorageTier,
}

/// Latency tier of a block device, classified from its `/dev` node name
/// (P03). This is a label for placement decisions, not a measured
/// latency: on the HP Stream the internal eMMC is `mmcblk0`, a
/// microSD card is `mmcblk1` or later, and USB-attached storage
/// appears as `sd*`/`nvme*`. Anything else is `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageTier {
    Internal,
    SdCard,
    Usb,
    Unknown,
}

impl StorageTier {
    pub fn as_str(self) -> &'static str {
        match self {
            StorageTier::Internal => "internal",
            StorageTier::SdCard => "sd_card",
            StorageTier::Usb => "usb",
            StorageTier::Unknown => "unknown",
        }
    }
}

/// Classify a `/dev` source path (or bare device node name) into a
/// latency tier. Names that do not match a known pattern are `Unknown`
/// rather than guessed.
pub fn storage_tier_for_source(source: &str) -> StorageTier {
    let node = source.rsplit('/').next().unwrap_or(source);
    if node == "mmcblk0" || node.starts_with("mmcblk0p") {
        StorageTier::Internal
    } else if node.starts_with("mmcblk") {
        StorageTier::SdCard
    } else if node.starts_with("sd") || node.starts_with("nvme") {
        StorageTier::Usb
    } else {
        StorageTier::Unknown
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedVolume {
    pub source: String,
    pub mount_point: PathBuf,
    pub file_system: String,
    pub storage_tier: StorageTier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub is_directory: bool,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedModelDiscovery {
    pub models: Vec<ModelEntry>,
    pub mount_table_available: bool,
    pub volumes_scanned: usize,
    pub directories_scanned: usize,
    pub entries_examined: usize,
    pub scan_errors: usize,
    pub incomplete: bool,
}

impl MountedModelDiscovery {
    pub(crate) fn empty(mount_table_available: bool) -> Self {
        Self {
            models: Vec::new(),
            mount_table_available,
            volumes_scanned: 0,
            directories_scanned: 0,
            entries_examined: 0,
            scan_errors: 0,
            incomplete: !mount_table_available,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoragePreflight {
    pub model_size_bytes: u64,
    pub available_bytes: u64,
    pub estimated_remaining_bytes: Option<u64>,
    pub has_space: bool,
}

/// App-specific model directory under XDG_DATA_HOME or the user's normal data directory.
pub fn default_library_dir() -> PathBuf {
    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME").map(PathBuf::from).map(|home| {
                if home.is_absolute() {
                    home.join(".local/share")
                } else {
                    env::current_dir()
                        .unwrap_or_else(|_| PathBuf::from("."))
                        .join(home)
                        .join(".local/share")
                }
            })
        })
        .unwrap_or_else(|| {
            env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(".local/share")
        });
    data_home.join("stanbeyond-ai-appliance").join("models")
}

/// Scan only direct children; model weights and tensor contents are never opened.
pub fn scan_library(directory: &Path) -> Result<Vec<ModelEntry>, String> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!(
                "Could not read model library {}: {error}",
                directory.display()
            ));
        }
    };

    let mut models = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| {
            format!(
                "Could not enumerate model library {}: {error}",
                directory.display()
            )
        })?;
        if !entry
            .file_type()
            .map_err(|error| format!("Could not inspect library entry: {error}"))?
            .is_file()
        {
            continue;
        }
        let path = entry.path();
        if !is_gguf_path(&path) {
            continue;
        }
        let metadata = entry
            .metadata()
            .map_err(|error| format!("Could not read model file metadata: {error}"))?;
        models.push(ModelEntry {
            file_name: entry.file_name().to_string_lossy().into_owned(),
            path,
            size_bytes: metadata.len(),
            storage_tier: StorageTier::Unknown,
        });
    }
    models.sort_by(|left, right| {
        left.file_name
            .to_lowercase()
            .cmp(&right.file_name.to_lowercase())
    });
    Ok(models)
}

fn filesystem_available_bytes(directory: &Path) -> Result<u64, String> {
    let path = CString::new(directory.as_os_str().as_bytes())
        .map_err(|_| "The model library path contains an invalid NUL byte.".to_string())?;
    let mut statistics = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` is a NUL-terminated path and `statistics` points to writable storage.
    let result = unsafe { libc::statvfs(path.as_ptr(), statistics.as_mut_ptr()) };
    if result != 0 {
        return Err(format!(
            "Could not check free space for destination folder {}: {}",
            directory.display(),
            io::Error::last_os_error()
        ));
    }
    // SAFETY: statvfs initialized the structure after returning success.
    let statistics = unsafe { statistics.assume_init() };
    let fragment_size = if statistics.f_frsize == 0 {
        statistics.f_bsize
    } else {
        statistics.f_frsize
    } as u128;
    Ok((statistics.f_bavail as u128)
        .saturating_mul(fragment_size)
        .min(u64::MAX as u128) as u64)
}

fn create_staging_file(directory: &Path) -> Result<(PathBuf, File), String> {
    for _ in 0..128 {
        let sequence = STAGING_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(
            ".stanbeyond-download-{}-{sequence}.part",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Could not create download staging file: {error}")),
        }
    }
    Err("Could not find an unused download staging filename.".to_string())
}

fn model_entry(path: &Path) -> Result<ModelEntry, String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("Could not inspect model library file: {error}"))?;
    Ok(ModelEntry {
        file_name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string()),
        path: path.to_path_buf(),
        size_bytes: metadata.len(),
        storage_tier: StorageTier::Unknown,
    })
}

fn is_gguf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.eq_ignore_ascii_case("gguf"))
        .unwrap_or(false)
}

/// Return mounted block-device filesystems under common removable-media roots.
/// This reads mount metadata only; it does not mount, unmount, or write to devices.
pub fn mounted_model_volumes() -> Vec<MountedVolume> {
    fs::read_to_string("/proc/self/mounts")
        .map(|contents| parse_mounts(&contents))
        .unwrap_or_default()
}

pub(crate) fn parse_mounts(contents: &str) -> Vec<MountedVolume> {
    let mut volumes = Vec::new();
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        let (Some(source), Some(mount), Some(file_system)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let mount_point = PathBuf::from(decode_mount_field(mount));
        if !source.starts_with("/dev/") || !is_user_media_mount(&mount_point) {
            continue;
        }
        let source = decode_mount_field(source).to_string_lossy().into_owned();
        volumes.push(MountedVolume {
            storage_tier: storage_tier_for_source(&source),
            source,
            mount_point,
            file_system: file_system.to_string(),
        });
    }
    volumes.sort_by(|left, right| left.mount_point.cmp(&right.mount_point));
    volumes.dedup_by(|left, right| left.mount_point == right.mount_point);
    volumes
}

pub(crate) fn parse_mount_points(contents: &str) -> Vec<PathBuf> {
    contents
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            fields.next()?;
            let mount_point = PathBuf::from(decode_mount_field(fields.next()?));
            (mount_point.is_absolute() && is_user_media_mount(&mount_point)).then_some(mount_point)
        })
        .collect()
}

pub(crate) fn is_user_media_mount(path: &Path) -> bool {
    [
        Path::new("/media"),
        Path::new("/mnt"),
        Path::new("/run/media"),
    ]
    .iter()
    .any(|root| path.starts_with(root))
}

fn decode_mount_field(value: &str) -> std::ffi::OsString {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && index + 3 < bytes.len()
            && bytes[index + 1..index + 4]
                .iter()
                .all(|byte| (b'0'..=b'7').contains(byte))
        {
            let octal = ((bytes[index + 1] - b'0') as u16) * 64
                + ((bytes[index + 2] - b'0') as u16) * 8
                + (bytes[index + 3] - b'0') as u16;
            decoded.push(octal as u8);
            index += 4;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    std::ffi::OsString::from_vec(decoded)
}

/// List only direct child directories and regular `.gguf` files within a mounted root.
/// Symlinks and paths that resolve outside the root are excluded.
pub fn list_mounted_model_entries(
    root: &Path,
    directory: &Path,
) -> Result<Vec<DriveEntry>, String> {
    let root = fs::canonicalize(root)
        .map_err(|error| format!("Could not resolve mounted drive path: {error}"))?;
    let directory = fs::canonicalize(directory)
        .map_err(|error| format!("Could not open selected mounted-drive folder: {error}"))?;
    if !directory.starts_with(&root) {
        return Err("The selected folder resolves outside the mounted drive.".to_string());
    }

    let mut entries = Vec::new();
    for entry in fs::read_dir(&directory)
        .map_err(|error| format!("Could not read mounted-drive folder: {error}"))?
    {
        let entry =
            entry.map_err(|error| format!("Could not enumerate mounted-drive folder: {error}"))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("Could not inspect mounted-drive entry: {error}"))?;
        let is_directory = file_type.is_dir();
        if !is_directory && !(file_type.is_file() && is_gguf_path(&entry.path())) {
            continue;
        }
        let size_bytes = if is_directory {
            None
        } else {
            Some(
                entry
                    .metadata()
                    .map_err(|error| format!("Could not read mounted model metadata: {error}"))?
                    .len(),
            )
        };
        entries.push(DriveEntry {
            path: entry.path(),
            file_name: entry.file_name().to_string_lossy().into_owned(),
            is_directory,
            size_bytes,
        });
    }
    entries.sort_by(|left, right| {
        right.is_directory.cmp(&left.is_directory).then_with(|| {
            left.file_name
                .to_lowercase()
                .cmp(&right.file_name.to_lowercase())
        })
    });
    Ok(entries)
}

/// Delete only a direct, regular `.gguf` child of the configured model library.
/// The GUI must ask for confirmation before calling this function.
pub fn delete_library_model(path: &Path, library_directory: &Path) -> Result<(), String> {
    if !is_gguf_path(path) {
        return Err("Only a GGUF file can be deleted from the model library.".to_string());
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("Could not inspect selected library model: {error}"))?;
    if !metadata.file_type().is_file() {
        return Err("The selected library model is not a regular file.".to_string());
    }
    let expected_directory = fs::canonicalize(library_directory)
        .map_err(|error| format!("Could not resolve model library: {error}"))?;
    let actual_directory = path
        .parent()
        .ok_or_else(|| "The selected model has no parent directory.".to_string())
        .and_then(|parent| {
            fs::canonicalize(parent)
                .map_err(|error| format!("Could not resolve selected model directory: {error}"))
        })?;
    if actual_directory != expected_directory {
        return Err("The selected file is not a direct child of the model library.".to_string());
    }
    fs::remove_file(path).map_err(|error| format!("Could not delete local model: {error}"))
}

/// Check free space in an existing folder chosen by the user for a public GGUF save.
/// Existing files, including dangling symlinks, are never overwritten.
pub fn preflight_public_download(
    file_name: &str,
    expected_size_bytes: u64,
    destination_directory: &Path,
) -> Result<StoragePreflight, String> {
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || !is_gguf_path(Path::new(file_name))
    {
        return Err("The selected Hugging Face file must have a safe .gguf filename.".to_string());
    }
    if expected_size_bytes == 0 {
        return Err(
            "Hugging Face did not provide a non-zero file size; download is disabled.".to_string(),
        );
    }
    let destination_directory = fs::canonicalize(destination_directory)
        .map_err(|error| format!("Choose an existing destination folder: {error}"))?;
    if !fs::metadata(&destination_directory)
        .map_err(|error| format!("Could not inspect destination folder: {error}"))?
        .is_dir()
    {
        return Err("The chosen download destination is not a folder.".to_string());
    }
    let destination = destination_directory.join(file_name);
    match fs::symlink_metadata(&destination) {
        Ok(_) => return Err(format!("A file named {file_name} already exists in the chosen folder; it will not be overwritten.")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not inspect the chosen destination path: {error}")),
    }
    let available_bytes = filesystem_available_bytes(&destination_directory)?;
    Ok(evaluate_preflight(expected_size_bytes, available_bytes))
}

fn evaluate_preflight(model_size_bytes: u64, available_bytes: u64) -> StoragePreflight {
    let estimated_remaining_bytes = available_bytes.checked_sub(model_size_bytes);
    StoragePreflight {
        model_size_bytes,
        available_bytes,
        estimated_remaining_bytes,
        has_space: estimated_remaining_bytes.is_some(),
    }
}

/// Download one public Hugging Face GGUF to a user-chosen existing folder after a fresh space check.
/// This is called only by an explicit GUI action; models are never auto-downloaded.
pub fn download_public_gguf_to(
    model_id: &str,
    repository_file: &str,
    expected_size_bytes: u64,
    destination_directory: &Path,
) -> Result<ModelEntry, String> {
    let (namespace, repository) = validate_hf_model_id(model_id)?;
    validate_hf_file_path(repository_file)?;
    if !is_gguf_path(Path::new(repository_file)) {
        return Err("Only GGUF files can be saved from Hugging Face.".to_string());
    }
    let file_name = repository_file
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "The selected repository file has no filename.".to_string())?;
    let preflight =
        preflight_public_download(file_name, expected_size_bytes, destination_directory)?;
    if !preflight.has_space {
        return Err(format!(
            "Not enough free space in the chosen folder (needs {} bytes; {} available). No download was started.",
            preflight.model_size_bytes, preflight.available_bytes
        ));
    }

    let destination_directory = fs::canonicalize(destination_directory)
        .map_err(|error| format!("Could not resolve chosen destination folder: {error}"))?;
    let destination = destination_directory.join(file_name);
    let (staging_path, staging_file) = create_staging_file(&destination_directory)?;
    drop(staging_file);
    let encoded_path = repository_file
        .split('/')
        .map(encode_hf_url_component)
        .collect::<Vec<_>>()
        .join("/");
    let url = format!(
        "https://huggingface.co/{}/{}/resolve/main/{encoded_path}?download=true",
        encode_hf_url_component(namespace),
        encode_hf_url_component(repository)
    );
    let download_result = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--max-time",
            "86400",
            "--max-filesize",
        ])
        .arg(expected_size_bytes.to_string())
        .args(["--proto", "=https", "--proto-redir", "=https", "--output"])
        .arg(&staging_path)
        .arg(&url)
        .output();
    let output = match download_result {
        Ok(output) => output,
        Err(error) => {
            let _ = fs::remove_file(&staging_path);
            return Err(format!(
                "Could not start curl to download the selected public GGUF: {error}"
            ));
        }
    };
    if !output.status.success() {
        let diagnostic = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let _ = fs::remove_file(&staging_path);
        return Err(if diagnostic.is_empty() {
            format!("Hugging Face GGUF download exited with {}.", output.status)
        } else {
            format!("Hugging Face GGUF download failed: {diagnostic}")
        });
    }

    let downloaded_size = match fs::metadata(&staging_path) {
        Ok(metadata) => metadata.len(),
        Err(error) => {
            let _ = fs::remove_file(&staging_path);
            return Err(format!("Could not inspect downloaded GGUF: {error}"));
        }
    };
    if downloaded_size != expected_size_bytes {
        let _ = fs::remove_file(&staging_path);
        return Err(format!(
            "Downloaded file size was {downloaded_size} bytes; Hugging Face listed {expected_size_bytes}. The partial file was removed."
        ));
    }
    if let Err(error) = crate::gguf::inspect_file(&staging_path) {
        let _ = fs::remove_file(&staging_path);
        return Err(format!(
            "Downloaded file did not pass the bounded GGUF header check: {error}"
        ));
    }
    if let Err(error) = fs::hard_link(&staging_path, &destination) {
        let _ = fs::remove_file(&staging_path);
        return Err(if error.kind() == io::ErrorKind::AlreadyExists {
            format!(
                "A model named {file_name} appeared in the chosen folder; it was not overwritten."
            )
        } else {
            format!("Could not save the downloaded model in the chosen folder: {error}")
        });
    }
    let _ = fs::remove_file(&staging_path);
    model_entry(&destination)
}

fn validate_hf_model_id(model_id: &str) -> Result<(&str, &str), String> {
    let (namespace, repository) = model_id
        .split_once('/')
        .ok_or_else(|| "Hugging Face model ID must be namespace/repository.".to_string())?;
    let valid = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    if !valid(namespace) || !valid(repository) || repository.contains('/') {
        return Err("Hugging Face model ID contains unsupported path characters.".to_string());
    }
    Ok((namespace, repository))
}

fn validate_hf_file_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.starts_with('/')
        || path.split('/').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || part.bytes().any(|byte| byte.is_ascii_control())
        })
    {
        return Err("Hugging Face file path is not a safe repository-relative path.".to_string());
    }
    Ok(())
}

fn encode_hf_url_component(component: &str) -> String {
    let mut encoded = String::with_capacity(component.len());
    for byte in component.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push_str(&format!("{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let sequence = TEST_DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "stanbeyond-model-library-test-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn preflight_blocks_when_model_needs_more_than_available_space() {
        let preflight = evaluate_preflight(101, 100);
        assert!(!preflight.has_space);
        assert_eq!(preflight.model_size_bytes, 101);
        assert_eq!(preflight.available_bytes, 100);
        assert_eq!(preflight.estimated_remaining_bytes, None);
    }

    #[test]
    fn preflight_estimates_remaining_space_and_allows_exact_fit() {
        let preflight = evaluate_preflight(100, 100);
        assert!(preflight.has_space);
        assert_eq!(preflight.estimated_remaining_bytes, Some(0));
    }

    #[test]
    fn preflight_checks_free_space_only_in_an_existing_user_chosen_folder() {
        let temporary = TestDirectory::new();
        let destination = temporary.0.join("chosen-folder");
        fs::create_dir(&destination).unwrap();
        let preflight = preflight_public_download("weights.gguf", 512, &destination).unwrap();
        assert_eq!(preflight.model_size_bytes, 512);
        assert!(preflight.has_space);
        assert!(preflight.available_bytes > 0);
        assert_eq!(
            preflight.estimated_remaining_bytes,
            Some(preflight.available_bytes - preflight.model_size_bytes)
        );
        let missing = temporary.0.join("not-created");
        assert!(preflight_public_download("weights.gguf", 512, &missing).is_err());
        assert!(
            !missing.exists(),
            "preflight must not create the user's destination"
        );
    }

    #[test]
    fn missing_library_is_an_empty_library() {
        let temporary = TestDirectory::new();
        let missing = temporary.0.join("not-created-yet");
        assert!(scan_library(&missing).unwrap().is_empty());
    }

    #[test]
    fn scan_lists_only_direct_gguf_files_and_sorts_them() {
        let temporary = TestDirectory::new();
        let library = &temporary.0;
        fs::write(library.join("zeta.GGUF"), b"z").unwrap();
        fs::write(library.join("alpha.gguf"), b"a").unwrap();
        fs::write(library.join("notes.txt"), b"ignored").unwrap();
        fs::create_dir(library.join("nested.gguf")).unwrap();
        fs::write(library.join("nested.gguf/model.gguf"), b"nested").unwrap();

        let models = scan_library(library).unwrap();
        assert_eq!(
            models
                .iter()
                .map(|model| model.file_name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha.gguf", "zeta.GGUF"]
        );
        assert_eq!(models[0].size_bytes, 1);
    }

    #[test]
    fn mount_parser_includes_user_media_block_devices_and_decodes_escaped_spaces() {
        let mounts = concat!(
            "/dev/sda1 /media/appliance/USB\\040Drive ext4 rw,relatime 0 0\n",
            "/dev/mmcblk0p1 /mnt/models vfat rw,relatime 0 0\n",
            "/dev/nvme0n1p2 /home/appliance ext4 rw,relatime 0 0\n",
            "tmpfs /media/session tmpfs rw,relatime 0 0\n"
        );
        let volumes = parse_mounts(mounts);
        assert_eq!(volumes.len(), 2);
        assert_eq!(
            volumes[0].mount_point,
            PathBuf::from("/media/appliance/USB Drive")
        );
        assert_eq!(volumes[0].source, "/dev/sda1");
        assert_eq!(volumes[1].mount_point, PathBuf::from("/mnt/models"));
    }

    #[test]
    fn storage_tier_classifies_devices_from_their_dev_node_names() {
        assert_eq!(
            storage_tier_for_source("/dev/mmcblk0"),
            StorageTier::Internal
        );
        assert_eq!(
            storage_tier_for_source("/dev/mmcblk0p1"),
            StorageTier::Internal
        );
        assert_eq!(
            storage_tier_for_source("/dev/mmcblk1p1"),
            StorageTier::SdCard
        );
        assert_eq!(storage_tier_for_source("/dev/mmcblk2"), StorageTier::SdCard);
        assert_eq!(storage_tier_for_source("/dev/sda1"), StorageTier::Usb);
        assert_eq!(storage_tier_for_source("/dev/nvme0n1p2"), StorageTier::Usb);
        assert_eq!(storage_tier_for_source("/dev/loop0"), StorageTier::Unknown);
        assert_eq!(storage_tier_for_source(""), StorageTier::Unknown);
    }

    #[test]
    fn mount_parser_labels_each_volume_with_its_storage_tier() {
        let mounts = concat!(
            "/dev/mmcblk0p2 / ext4 rw,relatime 0 0\n",
            "/dev/mmcblk1p1 /media/appliance/sdcard vfat rw,relatime 0 0\n",
            "/dev/sda1 /media/appliance/usb ext4 rw,relatime 0 0\n",
        );
        let volumes = parse_mounts(mounts);
        assert_eq!(volumes.len(), 2);
        assert_eq!(volumes[0].storage_tier, StorageTier::SdCard);
        assert_eq!(volumes[1].storage_tier, StorageTier::Usb);
    }

    #[test]
    fn mountpoint_parser_decodes_paths_for_nested_mount_exclusion() {
        let mounts = concat!(
            "/dev/sda1 /media/appliance/USB\\040Drive ext4 rw,relatime 0 0\n",
            "/dev/sda1 /media/appliance/USB\\040Drive/archive ext4 rw,relatime 0 0\n",
            "tmpfs /run/media/session tmpfs rw,relatime 0 0\n"
        );
        assert_eq!(
            parse_mount_points(mounts),
            vec![
                PathBuf::from("/media/appliance/USB Drive"),
                PathBuf::from("/media/appliance/USB Drive/archive"),
                PathBuf::from("/run/media/session"),
            ]
        );
    }

    #[test]
    fn mounted_drive_browser_lists_directories_and_regular_ggufs_but_skips_symlinks() {
        let temporary = TestDirectory::new();
        let root = temporary.0.join("drive");
        let outside = temporary.0.join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::create_dir(root.join("models")).unwrap();
        fs::write(root.join("model.gguf"), b"gguf fixture").unwrap();
        fs::write(root.join("notes.txt"), b"ignore").unwrap();
        symlink(outside.join("escape.gguf"), root.join("linked.gguf")).unwrap();
        symlink(&outside, root.join("linked-folder")).unwrap();

        let entries = list_mounted_model_entries(&root, &root).unwrap();
        assert_eq!(entries.len(), 2);
        let selected = entries
            .iter()
            .find(|entry| entry.file_name == "model.gguf")
            .unwrap();
        assert_eq!(selected.path, root.join("model.gguf"));
        let library = temporary.0.join("app-managed-library");
        assert!(!library.join("model.gguf").exists());
        assert!(root.join("model.gguf").exists());
        assert!(entries
            .iter()
            .any(|entry| entry.is_directory && entry.file_name == "models"));
        assert!(entries
            .iter()
            .any(|entry| !entry.is_directory && entry.file_name == "model.gguf"));
        assert!(list_mounted_model_entries(&root, &outside).is_err());
    }

    #[test]
    fn deletion_only_removes_a_regular_direct_child_of_the_model_library() {
        let temporary = TestDirectory::new();
        let library = temporary.0.join("library");
        fs::create_dir(&library).unwrap();
        let model = library.join("model.gguf");
        fs::write(&model, b"fixture").unwrap();
        delete_library_model(&model, &library).unwrap();
        assert!(!model.exists());

        let outside = temporary.0.join("outside.gguf");
        fs::write(&outside, b"keep").unwrap();
        assert!(delete_library_model(&outside, &library).is_err());
        assert!(outside.exists());

        let symlinked = library.join("link.gguf");
        symlink(&outside, &symlinked).unwrap();
        assert!(delete_library_model(&symlinked, &library).is_err());
        assert!(outside.exists());
    }

    #[test]
    fn public_download_preflight_requires_safe_filename_known_size_and_no_collision() {
        let temporary = TestDirectory::new();
        let destination = temporary.0.join("chosen-folder");
        fs::create_dir(&destination).unwrap();
        let allowed = preflight_public_download("weights.gguf", 512, &destination).unwrap();
        assert!(allowed.has_space);
        assert_eq!(allowed.model_size_bytes, 512);
        assert!(preflight_public_download("../escape.gguf", 512, &destination).is_err());
        assert!(preflight_public_download("weights.gguf", 0, &destination).is_err());
        let conflict = destination.join("existing.gguf");
        fs::write(&conflict, b"existing").unwrap();
        assert!(preflight_public_download("existing.gguf", 512, &destination).is_err());
        let dangling = destination.join("dangling.gguf");
        symlink(destination.join("missing-target"), &dangling).unwrap();
        assert!(preflight_public_download("dangling.gguf", 512, &destination).is_err());
    }
}
