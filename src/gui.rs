use crate::chat::{self, ChatTurn};
use crate::cluster::{self, ClusterSnapshot};
use crate::context;
use crate::gguf::{self, GgufHeader, GgufMetadata};
use crate::hardware::{self, HardwareSnapshot, ProbeStatus};
use crate::huggingface::{self, HubFileRole, HubModel, HubModelDetails, QuantPreference};
use crate::inference::{self, GenerationEvent, GenerationResult};
use crate::memory_estimate;
use crate::model_library::{self, DriveEntry, ModelEntry, MountedVolume};
use crate::model_profiles::{self, ModelProfile, RuntimeGate, TARGET_MODEL_PROFILES};
use crate::sd_format;
use eframe::egui;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub struct ApplianceApp {
    snapshot: HardwareSnapshot,
    model_path: String,
    model_library_dir: PathBuf,
    library_models: Vec<ModelEntry>,
    library_status: String,
    model_status: String,
    pending_delete: Option<ModelEntry>,
    mounted_volumes: Vec<MountedVolume>,
    selected_drive_root: Option<PathBuf>,
    drive_current_dir: Option<PathBuf>,
    drive_entries: Vec<DriveEntry>,
    drive_status: String,
    drive_loading: bool,
    hf_query: String,
    hf_results: Vec<HubModel>,
    hf_details: Option<HubModelDetails>,
    hf_selected_file: Option<String>,
    hf_status: String,
    hf_running: bool,
    download_directory: String,
    download_preflight: Option<model_library::StoragePreflight>,
    download_preflight_key: Option<String>,
    app_events_sender: Sender<AppEvent>,
    app_events: Receiver<AppEvent>,
    inspection: Option<Result<ModelInspection, String>>,
    prompt: String,
    token_limit: u32,
    context_size: u32,
    threads: u32,
    /// GPU layers requested from llama.cpp (0 = CPU only). A request, not
    /// a guarantee; the pinned CPU build may ignore it.
    gpu_layers: u32,
    /// Physical micro-batch requested (`--ub`), 64 or 128.
    micro_batch: u32,
    /// Flash attention requested (`-fa on` / `-fa off`).
    flash_attention: bool,
    cache_type_k: String,
    cache_type_v: String,
    /// When true, use the safe q4_0 / q4_0 KV pair instead of the
    /// requested asymmetric pair.
    safe_cache_types: bool,
    /// Prompt-cache reuse chunk size. llama-server-only; held for a future
    /// server mode and for context-backend plumbing, never passed to
    /// llama-cli.
    cache_reuse: u32,
    /// Context-state directory (KV slot files / `.clm` state). Empty means
    /// the default under the app data directory.
    slot_save_path: String,
    /// Experimental pillars (all opt-in, off by default). Paths are
    /// empty when unset; numeric MoE values of 0 mean unset (the
    /// upstream default is 0 for each of them).
    speculative: inference::SpeculativeMode,
    draft_model: String,
    draft_n_max: u32,
    grammar_file: String,
    direct_io: bool,
    control_vector: String,
    control_vector_scale: String,
    override_tensor: String,
    cpu_moe: bool,
    n_cpu_moe: u32,
    moe_cache_mib: u32,
    moe_cache_cpu_share: f32,
    lora: String,
    lora_scale: String,
    rpc_servers: String,
    generation_context_backend_label: String,
    generation_output: String,
    generation_output_bytes: Vec<u8>,
    generation_output_truncated: bool,
    generation_backend_label: String,
    generation_model_path: Option<PathBuf>,
    generation_status: String,
    generation_running: bool,
    generation_events: Option<Receiver<GenerationEvent>>,
    generation_stop: Option<Sender<()>>,
    chat_history: VecDeque<ChatTurn>,
    chat_model_path: Option<PathBuf>,
    pending_user_message: Option<String>,
    chat_note: String,
    /// Latest USB-cluster snapshot from the background supervisor.
    cluster_snapshot: ClusterSnapshot,
    /// Whether the cluster supervisor thread has been started (once,
    /// lazily, from `update` so unit tests that build the app do not
    /// spawn it).
    cluster_poll_started: bool,
    /// Shared with the supervisor thread: true while a generation
    /// runs, so a mode switch is deferred instead of applied.
    cluster_generation_running: Arc<AtomicBool>,
    /// Counter bumped by "Rescan now" (and when a generation ends);
    /// the supervisor thread rescans immediately when it changes.
    cluster_rescan_requested: Arc<AtomicU64>,
    /// Whole-disk block devices enumerated for the SD-format panel.
    sd_devices: Vec<sd_format::SdDeviceInfo>,
    /// Status line for the SD-format panel.
    sd_status: String,
    /// Exact device path selected in the SD-format panel, if any.
    sd_selected: Option<String>,
    /// Device path armed by the first confirm click; the second click
    /// (the FORMAT button) is the only path that starts a format.
    sd_armed: Option<String>,
    /// True while a format worker thread is running.
    sd_running: bool,
    /// Step log of the most recent format run.
    sd_log: Vec<String>,
}

struct ModelInspection {
    path: PathBuf,
    size_bytes: u64,
    header: GgufHeader,
    metadata: GgufMetadata,
    tensor_type_counts: Vec<(u32, u64)>,
    tensor_type_scan_error: Option<String>,
    profile: Option<&'static ModelProfile>,
    direct_io: ProbeStatus,
    /// Import-time topology report (P07); `None` when the descriptor
    /// scan failed, in which case the header/metadata above still show.
    topology: Option<gguf::ModelTopology>,
}

enum AppEvent {
    HubSearch(Result<Vec<HubModel>, String>),
    HubDetails(Result<HubModelDetails, String>),
    PublicDownload(Result<ModelEntry, String>),
    Cluster(ClusterSnapshot),
    SdFormat(Result<sd_format::FormatReport, String>),
    DriveListing {
        root: PathBuf,
        directory: PathBuf,
        entries: Result<Vec<DriveEntry>, String>,
    },
}

impl Default for ApplianceApp {
    fn default() -> Self {
        let (app_events_sender, app_events) = mpsc::channel();
        let model_library_dir = model_library::default_library_dir();
        let (library_models, library_status) = match model_library::scan_library(&model_library_dir)
        {
            Ok(models) => {
                let status = if models.is_empty() {
                    "No local GGUF files found yet.".to_string()
                } else {
                    format!("{} local GGUF model(s) found.", models.len())
                };
                (models, status)
            }
            Err(error) => (Vec::new(), format!("Could not scan model library: {error}")),
        };
        Self {
            snapshot: hardware::detect(),
            model_path: String::new(),
            model_library_dir,
            library_models,
            library_status,
            model_status: String::new(),
            pending_delete: None,
            mounted_volumes: model_library::mounted_model_volumes(),
            selected_drive_root: None,
            drive_current_dir: None,
            drive_entries: Vec::new(),
            drive_status: "Refresh mounted drives to browse for local GGUF files.".to_string(),
            drive_loading: false,
            hf_query: String::new(),
            hf_results: Vec::new(),
            hf_details: None,
            hf_selected_file: None,
            hf_status: "Public metadata only. Downloads require a user-chosen existing save folder, a successful free-space check, and an explicit download action.".to_string(),
            hf_running: false,
            download_directory: String::new(),
            download_preflight: None,
            download_preflight_key: None,
            app_events_sender,
            app_events,
            inspection: None,
            prompt: "Write one short sentence about a quiet morning.".to_string(),
            token_limit: 128,
            context_size: 2_048,
            threads: std::thread::available_parallelism()
                .map(|count| count.get().min(inference::MAX_THREADS as usize) as u32)
                .unwrap_or(1),
            gpu_layers: inference::DEFAULT_GPU_LAYERS,
            micro_batch: inference::DEFAULT_MICRO_BATCH,
            flash_attention: inference::DEFAULT_FLASH_ATTENTION,
            cache_type_k: inference::DEFAULT_CACHE_TYPE_K.to_string(),
            cache_type_v: inference::DEFAULT_CACHE_TYPE_V.to_string(),
            safe_cache_types: false,
            cache_reuse: inference::DEFAULT_CACHE_REUSE,
            slot_save_path: String::new(),
            speculative: inference::SpeculativeMode::None,
            draft_model: String::new(),
            draft_n_max: inference::DEFAULT_DRAFT_N_MAX,
            grammar_file: String::new(),
            direct_io: false,
            control_vector: String::new(),
            control_vector_scale: String::new(),
            override_tensor: String::new(),
            cpu_moe: false,
            n_cpu_moe: 0,
            moe_cache_mib: 0,
            moe_cache_cpu_share: 0.0,
            lora: String::new(),
            lora_scale: String::new(),
            rpc_servers: String::new(),
            generation_context_backend_label: "Not selected yet".to_string(),
            generation_output: String::new(),
            generation_output_bytes: Vec::new(),
            generation_output_truncated: false,
            generation_backend_label: "Not selected yet".to_string(),
            generation_model_path: None,
            generation_status: if inference::cera_backend_feature_enabled() {
                "Ready. Optional Cera routing is enabled for a metadata-gated subset; other or uninspected files use llama.cpp fallback.".to_string()
            } else {
                "Ready. Generation uses llama.cpp CPU; build with the optional cera-backend feature to enable Cera routing.".to_string()
            },
            generation_running: false,
            generation_events: None,
            generation_stop: None,
            chat_history: VecDeque::new(),
            chat_model_path: None,
            pending_user_message: None,
            chat_note: "Chat history is kept in memory only and cleared when the app closes.".to_string(),
            cluster_snapshot: ClusterSnapshot::default(),
            cluster_poll_started: false,
            cluster_generation_running: Arc::new(AtomicBool::new(false)),
            cluster_rescan_requested: Arc::new(AtomicU64::new(0)),
            sd_devices: sd_format::enumerate_sd_candidates(),
            sd_status: "Enumerated whole-disk block devices; only a removable MMC whole disk can be selected for formatting.".to_string(),
            sd_selected: None,
            sd_armed: None,
            sd_running: false,
            sd_log: Vec::new(),
        }
    }
}

/// Parse an optional scale text field (control-vector / LoRA scale).
/// Blank means "no scale"; a present value must parse as a finite
/// number, and the range check happens in request validation.
fn parse_optional_scale(text: &str) -> Result<Option<f32>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<f32>()
        .map_err(|_| {
            format!(
                "Scale {trimmed:?} is not a number; leave it blank or enter a number such as 1.0."
            )
        })
        .and_then(|scale| {
            if scale.is_finite() {
                Ok(Some(scale))
            } else {
                Err(format!("Scale {trimmed:?} must be a finite number."))
            }
        })
}

impl ApplianceApp {
    fn refresh_model_library(&mut self) {
        match model_library::scan_library(&self.model_library_dir) {
            Ok(models) => {
                self.library_status = if models.is_empty() {
                    "No local GGUF files found yet.".to_string()
                } else {
                    format!("{} local GGUF model(s) found.", models.len())
                };
                self.library_models = models;
            }
            Err(error) => {
                self.library_models.clear();
                self.library_status = format!("Could not scan model library: {error}");
            }
        }
    }

    fn start_hub_search(&mut self, query: String) {
        if self.hf_running {
            return;
        }
        self.hf_results.clear();
        self.hf_details = None;
        self.hf_selected_file = None;
        self.download_preflight = None;
        self.download_preflight_key = None;
        self.hf_running = true;
        self.hf_status = format!("Searching public Hugging Face metadata for {query:?}…");
        let sender = self.app_events_sender.clone();
        if let Err(error) = thread::Builder::new()
            .name("huggingface-model-search".to_string())
            .spawn(move || {
                let result = huggingface::search_public_gguf_models(&query);
                let _ = sender.send(AppEvent::HubSearch(result));
            })
        {
            self.hf_running = false;
            self.hf_status = format!("Could not start Hugging Face search: {error}");
        }
    }

    fn start_hub_details(&mut self, model_id: String) {
        if self.hf_running {
            return;
        }
        self.hf_details = None;
        self.hf_selected_file = None;
        self.download_preflight = None;
        self.download_preflight_key = None;
        self.hf_running = true;
        self.hf_status = format!("Loading public file metadata for {model_id}…");
        let sender = self.app_events_sender.clone();
        if let Err(error) = thread::Builder::new()
            .name("huggingface-model-details".to_string())
            .spawn(move || {
                let result = huggingface::fetch_public_gguf_files(&model_id);
                let _ = sender.send(AppEvent::HubDetails(result));
            })
        {
            self.hf_running = false;
            self.hf_status = format!("Could not start Hugging Face metadata request: {error}");
        }
    }

    fn selected_hub_file(&self) -> Option<(&HubModelDetails, &huggingface::HubFile)> {
        let details = self.hf_details.as_ref()?;
        let path = self.hf_selected_file.as_ref()?;
        let file = details.files.iter().find(|file| &file.path == path)?;
        Some((details, file))
    }

    fn hub_download_preflight_key(
        model_id: &str,
        file: &huggingface::HubFile,
        destination_directory: &str,
    ) -> Option<String> {
        Some(format!(
            "{model_id}::{}::{}::{destination_directory}",
            file.path, file.size_bytes?
        ))
    }

    fn check_public_download_space(&mut self) {
        self.download_preflight = None;
        self.download_preflight_key = None;
        let Some((details, file)) = self.selected_hub_file() else {
            self.hf_status =
                "Select a GGUF model-weight file with a listed size first.".to_string();
            return;
        };
        if details.gated {
            self.hf_status =
                "This repository is gated; unauthenticated public download is disabled."
                    .to_string();
            return;
        }
        if file.role != HubFileRole::ModelWeights {
            self.hf_status = "This GGUF is an auxiliary file, not a standalone model; downloading it as a model is disabled.".to_string();
            return;
        }
        let destination_directory = self.download_directory.trim();
        if destination_directory.is_empty() {
            self.hf_status =
                "Enter an existing destination folder that you choose before checking free space."
                    .to_string();
            return;
        }
        let (Some(size), Some(key)) = (
            file.size_bytes,
            Self::hub_download_preflight_key(&details.id, file, destination_directory),
        ) else {
            self.hf_status =
                "Hugging Face did not list a known file size; download is disabled.".to_string();
            return;
        };
        let file_name = file.path.rsplit('/').next().unwrap_or(&file.path);
        match model_library::preflight_public_download(
            file_name,
            size,
            Path::new(destination_directory),
        ) {
            Ok(preflight) => {
                self.download_preflight_key = Some(key);
                self.download_preflight = Some(preflight.clone());
                self.hf_status = if preflight.has_space {
                    format!(
                        "Free-space check passed in {}: needs {}; {} available; about {} estimated to remain. Download is enabled for this exact file and destination.",
                        destination_directory,
                        hardware::format_bytes(Some(preflight.model_size_bytes)),
                        hardware::format_bytes(Some(preflight.available_bytes)),
                        hardware::format_bytes(preflight.estimated_remaining_bytes)
                    )
                } else {
                    format!(
                        "Free-space check blocked: needs {}, but only {} is available. Download remains disabled.",
                        hardware::format_bytes(Some(preflight.model_size_bytes)),
                        hardware::format_bytes(Some(preflight.available_bytes))
                    )
                };
            }
            Err(error) => self.hf_status = format!("Could not preflight this download: {error}"),
        }
    }

    fn start_public_download(&mut self) {
        if self.hf_running {
            return;
        }
        let Some((details, file)) = self.selected_hub_file() else {
            self.hf_status = "Select a GGUF model-weight file first.".to_string();
            return;
        };
        let Some(size) = file.size_bytes else {
            self.hf_status =
                "Hugging Face did not list a file size; download is disabled.".to_string();
            return;
        };
        let destination_directory = self.download_directory.trim();
        if destination_directory.is_empty() {
            self.hf_status =
                "Enter the destination folder you choose before downloading.".to_string();
            return;
        }
        let Some(key) = Self::hub_download_preflight_key(&details.id, file, destination_directory)
        else {
            self.hf_status =
                "Hugging Face did not list a file size; download is disabled.".to_string();
            return;
        };
        let preflight_passed = self.download_preflight_key.as_deref() == Some(key.as_str())
            && self
                .download_preflight
                .as_ref()
                .map(|preflight| preflight.has_space)
                .unwrap_or(false);
        if details.gated || file.role != HubFileRole::ModelWeights || !preflight_passed {
            self.hf_status = "Download is disabled until a public model-weight file passes the free-space preflight.".to_string();
            return;
        }
        let model_id = details.id.clone();
        let repository_file = file.path.clone();
        let destination_directory = PathBuf::from(destination_directory);
        self.hf_running = true;
        self.hf_status = format!(
            "Saving {repository_file} to your chosen folder after its successful free-space check…"
        );
        let sender = self.app_events_sender.clone();
        if let Err(error) = thread::Builder::new()
            .name("huggingface-gguf-download".to_string())
            .spawn(move || {
                let result = model_library::download_public_gguf_to(
                    &model_id,
                    &repository_file,
                    size,
                    &destination_directory,
                );
                let _ = sender.send(AppEvent::PublicDownload(result));
            })
        {
            self.hf_running = false;
            self.hf_status = format!("Could not start model download: {error}");
        }
    }

    fn refresh_mounted_volumes(&mut self) {
        self.mounted_volumes = model_library::mounted_model_volumes();
        if let Some(root) = &self.selected_drive_root {
            if !self
                .mounted_volumes
                .iter()
                .any(|volume| &volume.mount_point == root)
            {
                self.selected_drive_root = None;
                self.drive_current_dir = None;
                self.drive_entries.clear();
            }
        }
        self.drive_status = if self.mounted_volumes.is_empty() {
            "No mounted block-device volumes were found under /media, /mnt, or /run/media."
                .to_string()
        } else {
            format!("{} mounted drive(s) available. Choose one to browse; nothing is mounted or modified by the browser.", self.mounted_volumes.len())
        };
    }

    fn browse_mounted_directory(&mut self, root: PathBuf, directory: PathBuf) {
        if self.drive_loading {
            return;
        }
        self.drive_loading = true;
        self.drive_status = format!("Reading {}…", directory.display());
        let sender = self.app_events_sender.clone();
        let worker_root = root.clone();
        let worker_directory = directory.clone();
        if let Err(error) = thread::Builder::new()
            .name("mounted-drive-gguf-listing".to_string())
            .spawn(move || {
                let entries =
                    model_library::list_mounted_model_entries(&worker_root, &worker_directory);
                let _ = sender.send(AppEvent::DriveListing {
                    root: worker_root,
                    directory: worker_directory,
                    entries,
                });
            })
        {
            self.drive_loading = false;
            self.drive_status = format!("Could not start mounted-drive listing: {error}");
        }
    }

    /// Start the USB-cluster supervisor thread once. It polls
    /// discovery every few seconds (and immediately when the udev
    /// rescan flag or the "Rescan now" button asks), pushes the
    /// worker to new eligible ADB devices, and reports snapshots
    /// through the app-event channel. It never touches the UI
    /// thread and never fails the app: with no adb, no worker
    /// binary, or no device it just keeps reporting Standalone.
    fn start_cluster_supervisor(&mut self) {
        if self.cluster_poll_started {
            return;
        }
        self.cluster_poll_started = true;
        let sender = self.app_events_sender.clone();
        let generation_running = Arc::clone(&self.cluster_generation_running);
        let rescan_requested = Arc::clone(&self.cluster_rescan_requested);
        thread::Builder::new()
            .name("stanbeyond-cluster-supervisor".to_string())
            .spawn(move || {
                let mut supervisor = cluster::ClusterSupervisor::default();
                let mut last_snapshot = cluster::ClusterSnapshot::default();
                let mut last_rescan = rescan_requested.load(Ordering::Acquire);
                loop {
                    let mut scan_now = supervisor.rescan_requested();
                    let requested = rescan_requested.load(Ordering::Acquire);
                    if requested != last_rescan {
                        last_rescan = requested;
                        scan_now = true;
                    }
                    let _ = scan_now;
                    let snapshot = supervisor.poll(generation_running.load(Ordering::Acquire));
                    if snapshot.mode != last_snapshot.mode
                        || snapshot.pending_mode != last_snapshot.pending_mode
                        || snapshot.nodes.len() != last_snapshot.nodes.len()
                        || snapshot
                            .nodes
                            .iter()
                            .zip(last_snapshot.nodes.iter())
                            .any(|(a, b)| a.state != b.state || a.id != b.id)
                        || snapshot.note != last_snapshot.note
                    {
                        last_snapshot = snapshot.clone();
                        if sender.send(AppEvent::Cluster(snapshot)).is_err() {
                            break;
                        }
                    }
                    thread::sleep(cluster::DISCOVERY_INTERVAL);
                }
            })
            .ok();
    }

    fn poll_app_events(&mut self, context: &egui::Context) {
        loop {
            match self.app_events.try_recv() {
                Ok(AppEvent::Cluster(snapshot)) => {
                    self.cluster_snapshot = snapshot;
                    context.request_repaint();
                }
                Ok(AppEvent::HubSearch(result)) => {
                    self.hf_running = false;
                    match result {
                        Ok(models) => {
                            self.hf_status = format!("Found {} public GGUF repository result(s). Search results are metadata only.", models.len());
                            self.hf_results = models;
                        }
                        Err(error) => {
                            self.hf_status = format!("Hugging Face search failed: {error}")
                        }
                    }
                }
                Ok(AppEvent::HubDetails(result)) => {
                    self.hf_running = false;
                    match result {
                        Ok(details) => {
                            self.hf_selected_file = details
                                .files
                                .iter()
                                .find(|file| file.role == HubFileRole::ModelWeights)
                                .map(|file| file.path.clone());
                            self.hf_status = format!("Loaded {} GGUF file record(s) from {}. Model weights have not been fetched.", details.files.len(), details.id);
                            self.hf_details = Some(details);
                        }
                        Err(error) => {
                            self.hf_details = None;
                            self.hf_status =
                                format!("Could not load Hugging Face repository: {error}");
                        }
                    }
                }
                Ok(AppEvent::PublicDownload(result)) => {
                    self.hf_running = false;
                    match result {
                        Ok(entry) => {
                            self.hf_status = format!("Download saved to your chosen folder: {}. No second library copy was created.", entry.path.display());
                            self.select_model_in_place(&entry.path, "Downloaded file");
                        }
                        Err(error) => self.hf_status = format!("Model download failed: {error}"),
                    }
                }
                Ok(AppEvent::SdFormat(result)) => {
                    self.sd_running = false;
                    self.sd_armed = None;
                    match result {
                        Ok(report) => {
                            self.sd_log = report.steps.clone();
                            self.sd_status = if report.swap_active_after {
                                format!("Formatted {} as raw-block swap and verified (blkid TYPE=swap); active as swap at tiered-swap priority 10.", report.device)
                            } else {
                                format!("Formatted {} as raw-block swap and verified (blkid TYPE=swap), but it is not active swap yet — the tiered-swap service may need a restart, or the card may need to be reinserted.", report.device)
                            };
                        }
                        Err(error) => {
                            self.sd_status = format!("Format failed: {error}");
                        }
                    }
                    self.refresh_sd_devices();
                }
                Ok(AppEvent::DriveListing {
                    root,
                    directory,
                    entries,
                }) => {
                    self.drive_loading = false;
                    match entries {
                        Ok(entries) => {
                            self.selected_drive_root = Some(root);
                            self.drive_current_dir = Some(directory.clone());
                            self.drive_status = format!("{} GGUF file(s) and folder(s) listed in {}. No files were copied yet.", entries.len(), directory.display());
                            self.drive_entries = entries;
                        }
                        Err(error) => {
                            self.drive_entries.clear();
                            self.drive_status = format!("Could not browse mounted drive: {error}");
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.hf_running = false;
                    self.drive_loading = false;
                    self.sd_running = false;
                    self.hf_status =
                        "A background metadata task disconnected unexpectedly.".to_string();
                    break;
                }
            }
        }
        if self.hf_running || self.drive_loading || self.sd_running {
            context.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Re-enumerate block devices for the SD-format panel. A selection
    /// that is no longer present (or no longer eligible) is dropped, and
    /// a pending arm is cleared, so a stale selection can never be
    /// formatted.
    fn refresh_sd_devices(&mut self) {
        self.sd_devices = sd_format::enumerate_sd_candidates();
        let selected_still_eligible = self.sd_selected.as_ref().is_some_and(|selected| {
            self.sd_devices
                .iter()
                .any(|device| &device.device_path == selected && sd_format::is_eligible(device))
        });
        if !selected_still_eligible {
            self.sd_selected = None;
            self.sd_armed = None;
        }
    }

    /// Start the format worker for one already-armed device. The worker
    /// re-runs the eligibility gate and requires the exact confirm token;
    /// this method only launches it after the GUI's second confirm click.
    fn start_sd_format(&mut self, device_path: String) {
        if self.sd_running {
            return;
        }
        self.sd_running = true;
        self.sd_log.clear();
        self.sd_status =
            format!("Formatting {device_path} as raw-block swap… do not remove the card.");
        let sender = self.app_events_sender.clone();
        if let Err(error) = thread::Builder::new()
            .name("sd-format".to_string())
            .spawn(move || {
                let result =
                    sd_format::format_sd_card(&device_path, sd_format::FORMAT_CONFIRM_TOKEN);
                let _ = sender.send(AppEvent::SdFormat(result));
            })
        {
            self.sd_running = false;
            self.sd_status = format!("Could not start the SD-format task: {error}");
        }
    }

    /// One-click "Format SD card for swap" panel. Lists eligible devices
    /// only as selectable; ineligible devices are shown with their
    /// rejection reasons. Formatting needs two explicit clicks (prepare,
    /// then FORMAT) and never runs on insert, on boot, or on selection.
    fn sd_format_panel(&mut self, ui: &mut egui::Ui) {
        ui.small("Formats ONE removable microSD card as raw-block swap for the tiered-swap service (priority 10). The internal eMMC (/dev/mmcblk0), USB disks, NVMe drives, partitions, mounted devices, and partitioned cards can never be selected. ALL data on the formatted card is destroyed.");
        if ui
            .add_enabled(!self.sd_running, egui::Button::new("Refresh SD devices"))
            .clicked()
        {
            self.refresh_sd_devices();
            self.sd_status = "Refreshed the block-device list.".to_string();
        }
        ui.label(&self.sd_status);

        let devices = self.sd_devices.clone();
        let eligible: Vec<&sd_format::SdDeviceInfo> = devices
            .iter()
            .filter(|device| sd_format::is_eligible(device))
            .collect();
        if eligible.is_empty() {
            ui.label(
                egui::RichText::new(
                    "No eligible SD card found — the format button is disabled. \
                     Insert a removable microSD card and press Refresh SD devices.",
                )
                .strong(),
            );
        } else {
            ui.label("Eligible SD card(s) — select one:");
            let mut newly_selected = None;
            for device in &eligible {
                let selected = self.sd_selected.as_deref() == Some(device.device_path.as_str());
                let label = format!(
                    "{} · {} · {}",
                    device.device_path,
                    device
                        .model
                        .as_deref()
                        .or(device.vendor.as_deref())
                        .unwrap_or("Unknown model"),
                    hardware::format_bytes(device.size_bytes)
                );
                if ui.selectable_label(selected, label).clicked() {
                    newly_selected = Some(device.device_path.clone());
                }
            }
            if let Some(selected) = newly_selected {
                // A new selection disarms any earlier prepare step.
                if self.sd_selected.as_deref() != Some(selected.as_str()) {
                    self.sd_armed = None;
                }
                self.sd_selected = Some(selected);
            }
        }

        // Ineligible devices are shown, with reasons, so an absent card
        // is distinguishable from a rejected eMMC/USB/NVMe disk.
        let ineligible: Vec<&sd_format::SdDeviceInfo> = devices
            .iter()
            .filter(|device| !sd_format::is_eligible(device))
            .collect();
        if !ineligible.is_empty() {
            ui.add_space(6.0);
            ui.small(
                "Not eligible (shown so a rejected disk is never mistaken for an absent card):",
            );
            for device in ineligible {
                ui.small(format!(
                    "{} — {}",
                    device.device_path,
                    sd_format::eligibility_summary(device)
                ));
            }
        }

        if let Some(selected_path) = self.sd_selected.clone() {
            let Some(device) = devices
                .iter()
                .find(|device| device.device_path == selected_path)
            else {
                return;
            };
            ui.add_space(6.0);
            ui.separator();
            kv(ui, "Selected device", &device.device_path);
            kv(
                ui,
                "Vendor / model",
                &match (&device.vendor, &device.model) {
                    (Some(vendor), Some(model)) => format!("{vendor} {model}"),
                    (Some(vendor), None) => vendor.clone(),
                    (None, Some(model)) => model.clone(),
                    (None, None) => "Unknown".to_string(),
                },
            );
            kv(ui, "Size", &hardware::format_bytes(device.size_bytes));
            kv(
                ui,
                "Current filesystem",
                device
                    .filesystem_type
                    .as_deref()
                    .unwrap_or("None detected (whole device)"),
            );
            kv(
                ui,
                "Partitions",
                if device.has_partitions {
                    "Present — this card would have been rejected"
                } else {
                    "None"
                },
            );
            ui.label(
                egui::RichText::new(
                    "WARNING: formatting destroys ALL data on this card. \
                     The card becomes raw swap only — it will no longer hold files. \
                     Check the device path above against the card you inserted before confirming.",
                )
                .color(egui::Color32::from_rgb(243, 185, 85))
                .strong(),
            );

            let armed = self.sd_armed.as_deref() == Some(selected_path.as_str());
            if self.sd_running {
                ui.label("Formatting… do not remove the card.");
            } else if armed {
                ui.horizontal(|ui| {
                    if ui
                        .button(format!("FORMAT {} — destroy all data", device.device_path))
                        .clicked()
                    {
                        self.start_sd_format(device.device_path.clone());
                    }
                    if ui.button("Cancel").clicked() {
                        self.sd_armed = None;
                    }
                });
            } else if ui.button("Prepare format…").clicked() {
                // First click only arms the confirm button; nothing is
                // formatted until the FORMAT button is pressed.
                self.sd_armed = Some(selected_path);
            }
        }

        if !self.sd_log.is_empty() {
            ui.add_space(6.0);
            ui.small("Most recent format run:");
            egui::ScrollArea::vertical()
                .max_height(112.0)
                .show(ui, |ui| {
                    for line in &self.sd_log {
                        ui.small(line);
                    }
                });
        }
    }

    fn mounted_drive_browser(&mut self, ui: &mut egui::Ui) {
        ui.small("Mounted block-device volumes only. Select a GGUF in place for inspection and inference; the browser does not copy or modify mounted files.");
        let mut refresh = false;
        ui.horizontal(|ui| {
            refresh = ui
                .add_enabled(
                    !self.drive_loading,
                    egui::Button::new("Refresh mounted drives"),
                )
                .clicked();
            ui.label(&self.drive_status);
        });
        if refresh {
            self.refresh_mounted_volumes();
        }

        let mut browse_root = None;
        ui.horizontal_wrapped(|ui| {
            for volume in self.mounted_volumes.clone() {
                let selected = self.selected_drive_root.as_ref() == Some(&volume.mount_point);
                let label = format!(
                    "{} · {} · {} · storage tier: {}",
                    volume.mount_point.display(),
                    volume.source,
                    volume.file_system,
                    volume.storage_tier.as_str()
                );
                if ui
                    .selectable_label(selected, label)
                    .on_hover_text("Browse this already-mounted filesystem; no mount/unmount or writes are performed here.")
                    .clicked()
                {
                    browse_root = Some(volume.mount_point.clone());
                }
            }
        });
        if let Some(root) = browse_root {
            self.browse_mounted_directory(root.clone(), root);
        }

        let mut browse_directory = None;
        let mut direct_use_path = None;
        if let (Some(root), Some(directory)) = (
            self.selected_drive_root.clone(),
            self.drive_current_dir.clone(),
        ) {
            ui.horizontal(|ui| {
                if directory != root && ui.button("Up one folder").clicked() {
                    if let Some(parent) = directory
                        .parent()
                        .filter(|parent| parent.starts_with(&root))
                    {
                        browse_directory = Some((root.clone(), parent.to_path_buf()));
                    }
                }
                ui.label(format!("Folder: {}", directory.display()));
            });
            if self.drive_loading {
                ui.spinner();
            }
            if self.drive_entries.is_empty() && !self.drive_loading {
                ui.small("No GGUF files or subfolders are listed in this folder.");
            }
            egui::ScrollArea::vertical()
                .max_height(150.0)
                .show(ui, |ui| {
                    for entry in self.drive_entries.clone() {
                        ui.horizontal(|ui| {
                            if entry.is_directory {
                                ui.label(format!("Folder: {}", entry.file_name));
                                if ui
                                    .add_enabled(!self.drive_loading, egui::Button::new("Open"))
                                    .clicked()
                                {
                                    browse_directory = Some((root.clone(), entry.path.clone()));
                                }
                            } else {
                                ui.label(format!(
                                    "{} · {}",
                                    entry.file_name,
                                    hardware::format_bytes(entry.size_bytes)
                                ));
                                let can_select = !self.generation_running;
                                if ui
                                    .add_enabled(can_select, egui::Button::new("Use directly"))
                                    .on_hover_text("Use the existing file path directly; keep the drive mounted while using it.")
                                    .clicked()
                                {
                                    direct_use_path = Some(entry.path.clone());
                                }
                            }
                        });
                    }
                });
        }
        if let Some((root, directory)) = browse_directory {
            self.browse_mounted_directory(root, directory);
        }
        if let Some(path) = direct_use_path {
            self.select_model_in_place(&path, "Mounted GGUF");
        }
    }

    fn hugging_face_browser(&mut self, ui: &mut egui::Ui) {
        ui.small("Quant preference: first-party Unsloth UD first, then explicit i1/IQ importance-matrix builds; other GGUFs remain labeled alternatives. UD and i1 are distinct tags, not an assumed combined format. Listings are public metadata only.");
        let mut repository_to_open = None;
        let mut query_to_search = None;
        egui::ScrollArea::vertical()
            .max_height(215.0)
            .show(ui, |ui| {
                for target in TARGET_MODEL_PROFILES {
                    ui.group(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(target.display_name).strong());
                            ui.label(runtime_gate_label(target.runtime_gate));
                            if let Some(repository) = target.preferred_gguf_repository {
                                if ui
                                    .add_enabled(
                                        !self.hf_running,
                                        egui::Button::new("Open preferred repo"),
                                    )
                                    .clicked()
                                {
                                    repository_to_open = Some(repository.to_string());
                                }
                            }
                            if ui
                                .add_enabled(
                                    !self.hf_running,
                                    egui::Button::new("Search alternatives"),
                                )
                                .clicked()
                            {
                                query_to_search = Some(target.hub_search_query.to_string());
                            }
                        });
                        ui.small(format!(
                            "Checkpoint: {} · License: {}",
                            target.canonical_checkpoint, target.license
                        ));
                        ui.small(format!("Profile ID: {}", target.id));
                        ui.small(target.gate_note);
                        ui.small(target.quantization_preference);
                    });
                }
            });
        if let Some(repository) = repository_to_open {
            self.start_hub_details(repository);
        }
        if let Some(query) = query_to_search {
            self.hf_query = query.clone();
            self.start_hub_search(query);
        }

        let mut search_clicked = false;
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.hf_query)
                    .hint_text("Search public GGUF repos, e.g. Gemma 4 12B")
                    .desired_width(360.0),
            );
            search_clicked = ui
                .add_enabled(!self.hf_running, egui::Button::new("Search Hugging Face"))
                .clicked();
        });
        if search_clicked {
            self.start_hub_search(self.hf_query.clone());
        }
        ui.label(&self.hf_status);
        if self.hf_running {
            ui.spinner();
        }

        let mut model_to_open = None;
        if !self.hf_results.is_empty() {
            ui.label("Public GGUF repository search results:");
            egui::ScrollArea::vertical()
                .max_height(145.0)
                .show(ui, |ui| {
                    for model in self.hf_results.clone() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!("{} · {} downloads", model.id, model.downloads));
                            if model.gated {
                                ui.colored_label(egui::Color32::from_rgb(255, 190, 120), "gated");
                            }
                            if ui
                                .add_enabled(!self.hf_running, egui::Button::new("List GGUF files"))
                                .clicked()
                            {
                                model_to_open = Some(model.id.clone());
                            }
                        });
                    }
                });
        }
        if let Some(model_id) = model_to_open {
            self.start_hub_details(model_id);
        }

        if let Some(details) = self.hf_details.clone() {
            ui.separator();
            ui.label(egui::RichText::new(format!("{} · GGUF file list", details.id)).strong());
            kv(
                ui,
                "License",
                details.license.as_deref().unwrap_or("Unknown / not listed"),
            );
            kv(
                ui,
                "Repository gated",
                if details.gated {
                    "Yes — public download disabled"
                } else {
                    "No"
                },
            );
            if details.files.is_empty() {
                ui.small("No public GGUF files were listed in this repository.");
            }
            egui::ScrollArea::vertical()
                .max_height(175.0)
                .show(ui, |ui| {
                    for file in &details.files {
                        let size_label = file
                            .size_bytes
                            .map(|size| {
                                format!(
                                    "{} ({size} bytes listed)",
                                    hardware::format_bytes(Some(size))
                                )
                            })
                            .unwrap_or_else(|| "Unknown size".to_string());
                        let preference_label = match file.preference {
                            QuantPreference::UnslothUd => "Preferred: Unsloth UD",
                            QuantPreference::I1ImportanceMatrix => {
                                "Preferred alternative: i1/IQ imatrix"
                            }
                            QuantPreference::Other => "Other quant alternative",
                        };
                        let role_label = match file.role {
                            HubFileRole::ModelWeights => "model weights",
                            HubFileRole::Auxiliary => "auxiliary; not a standalone model",
                        };
                        let label = format!(
                            "{} · quant {} · {} · {} · {}",
                            file.path,
                            file.quantization.as_deref().unwrap_or("Unknown"),
                            size_label,
                            preference_label,
                            role_label
                        );
                        let selected = self.hf_selected_file.as_deref() == Some(file.path.as_str());
                        if ui.selectable_label(selected, label).clicked() && !selected {
                            self.hf_selected_file = Some(file.path.clone());
                            self.download_preflight = None;
                            self.download_preflight_key = None;
                        }
                    }
                });

            ui.horizontal_wrapped(|ui| {
                ui.label("Save to existing folder you choose:");
                let changed = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.download_directory)
                            .hint_text("/path/to/chosen/folder")
                            .desired_width(330.0),
                    )
                    .changed();
                if changed {
                    self.download_preflight = None;
                    self.download_preflight_key = None;
                }
            });
            ui.small("Downloads save directly into this folder; they are not copied into the app library. The destination folder must already exist.");
            let selected_file = details
                .files
                .iter()
                .find(|file| self.hf_selected_file.as_deref() == Some(file.path.as_str()));
            let selected_key = selected_file.and_then(|file| {
                Self::hub_download_preflight_key(&details.id, file, self.download_directory.trim())
            });
            let preflight_matches = selected_key.as_deref()
                == self.download_preflight_key.as_deref()
                && self
                    .download_preflight
                    .as_ref()
                    .map(|preflight| preflight.has_space)
                    .unwrap_or(false);
            let file_is_downloadable = !details.gated
                && !self.download_directory.trim().is_empty()
                && selected_file
                    .map(|file| file.role == HubFileRole::ModelWeights && file.size_bytes.is_some())
                    .unwrap_or(false);
            let mut check_download_space = false;
            let mut download_selected = false;
            ui.horizontal(|ui| {
                check_download_space = ui
                    .add_enabled(
                        file_is_downloadable && !self.hf_running,
                        egui::Button::new("Check chosen-folder space"),
                    )
                    .clicked();
                download_selected = ui
                    .add_enabled(
                        file_is_downloadable && preflight_matches && !self.hf_running,
                        egui::Button::new("Download selected GGUF"),
                    )
                    .clicked();
            });
            if let Some(file) = selected_file {
                if file.role == HubFileRole::Auxiliary {
                    ui.small("Auxiliary GGUF selected; direct download as a model is disabled. Choose a model-weight file instead.");
                } else if file.size_bytes.is_none() {
                    ui.small("No listed size means a free-space preflight cannot pass; download remains disabled.");
                }
            }
            if details.gated {
                ui.small("This repository requires access approval/authentication; this public-only browser does not sign in or download gated files.");
            }
            if let Some(preflight) = &self.download_preflight {
                ui.small(format!(
                    "Chosen-folder preflight: {} required; {} currently available; about {} estimated to remain.",
                    hardware::format_bytes(Some(preflight.model_size_bytes)),
                    hardware::format_bytes(Some(preflight.available_bytes)),
                    hardware::format_bytes(preflight.estimated_remaining_bytes)
                ));
            }
            if check_download_space {
                self.check_public_download_space();
            }
            if download_selected {
                self.start_public_download();
            }
        }
    }

    fn select_model_in_place(&mut self, path: &Path, source: &str) {
        self.model_status = format!(
            "{source} selected in place: {}. No library duplicate was created.",
            path.display()
        );
        self.inspect_model(path);
    }

    fn inspect_model(&mut self, path: &Path) {
        self.model_path = path.display().to_string();
        let topology = gguf::profile_topology(path).ok();
        let inspection = match gguf::inspect_file_with_tensor_type_counts(path) {
            Ok((size_bytes, header, metadata, tensor_type_counts)) => Ok(ModelInspection {
                path: path.to_path_buf(),
                size_bytes,
                profile: model_profiles::identify(path, &metadata),
                metadata,
                header,
                tensor_type_counts,
                tensor_type_scan_error: None,
                direct_io: gguf::probe_direct_io(path),
                topology,
            }),
            Err(tensor_error) => gguf::inspect_file(path)
                .map(|(size_bytes, header, metadata)| ModelInspection {
                    path: path.to_path_buf(),
                    size_bytes,
                    profile: model_profiles::identify(path, &metadata),
                    metadata,
                    header,
                    tensor_type_counts: Vec::new(),
                    tensor_type_scan_error: Some(tensor_error.to_string()),
                    direct_io: gguf::probe_direct_io(path),
                    topology,
                })
                .map_err(|header_error| {
                    format!("{header_error}; tensor descriptor scan also failed: {tensor_error}")
                }),
        };
        if let Some(profile) = inspection.as_ref().ok().and_then(|model| model.profile) {
            self.context_size = profile.default_context_length;
            self.token_limit = profile.default_output_tokens;
            self.threads = profile.default_cpu_threads;
        }
        self.inspection = Some(inspection);
    }

    fn selected_profile(&self) -> Option<&'static ModelProfile> {
        let selected_path = Path::new(self.model_path.trim());
        self.inspection
            .as_ref()
            .and_then(|inspection| inspection.as_ref().ok())
            .filter(|inspection| inspection.path == selected_path)
            .and_then(|inspection| inspection.profile)
    }

    fn start_generation(&mut self) {
        if self.generation_running {
            return;
        }
        let path = self.model_path.trim();
        if path.is_empty() {
            self.generation_status = "Choose a local GGUF file before generating.".to_string();
            return;
        }
        let path = PathBuf::from(path);
        let mut previous_chat_cleared = false;
        if self.chat_model_path.as_ref() != Some(&path) {
            let had_history = !self.chat_history.is_empty();
            self.chat_history.clear();
            self.chat_model_path = Some(path.clone());
            if had_history {
                previous_chat_cleared = true;
                self.chat_note = "The selected model path changed; the previous in-memory chat was cleared to avoid mixing model conversations.".to_string();
            }
        }
        let formatted_prompt = match chat::format_prompt(
            &self.chat_history,
            &self.prompt,
            inference::MAX_PROMPT_BYTES,
        ) {
            Ok(prompt) => prompt,
            Err(error) => {
                self.generation_status = format!("Could not prepare chat prompt: {error}");
                return;
            }
        };
        let prompt_note = if formatted_prompt.omitted_turns > 0 {
            let summary_note = match formatted_prompt.summary_turns {
                0 => "No summary of the omitted turns fit.".to_string(),
                count => format!(
                    "A short extractive summary of {count} omitted turn(s) is pinned after the context header."
                ),
            };
            format!(
                "Using {} recent completed turn(s); {} older turn(s) are omitted to fit the {}-byte prompt limit ({} byte(s) trimmed from older turns by compression). {}. Session history stays in memory only.",
                formatted_prompt.included_turns,
                formatted_prompt.omitted_turns,
                inference::MAX_PROMPT_BYTES,
                formatted_prompt.compressed_bytes,
                summary_note
            )
        } else {
            format!(
                "{} completed turn(s) in this in-memory session; each turn starts a fresh backend run.",
                formatted_prompt.included_turns
            )
        };
        self.chat_note = if previous_chat_cleared {
            format!("Previous chat cleared for the selected model. {prompt_note}")
        } else {
            prompt_note
        };
        let profile = self.selected_profile();
        let (architecture, tensor_type_counts) = self
            .inspection
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .filter(|model| model.path == path)
            .map(|model| {
                (
                    model.metadata.architecture.clone(),
                    model.tensor_type_counts.clone(),
                )
            })
            .unwrap_or((None, Vec::new()));
        let request = inference::GenerationRequest {
            model_path: path,
            architecture,
            tensor_type_counts,
            prompt: formatted_prompt.text,
            json_schema: None,
            token_limit: self.token_limit,
            threads: self.threads,
            context_size: profile.map(|_| self.context_size),
            temperature: profile
                .map(|profile| profile.sampling.temperature)
                .unwrap_or(inference::DEFAULT_TEMPERATURE),
            top_p: profile
                .map(|profile| profile.sampling.top_p)
                .unwrap_or(inference::DEFAULT_TOP_P),
            top_k: profile
                .map(|profile| profile.sampling.top_k)
                .unwrap_or(inference::DEFAULT_TOP_K),
            profile,
            gpu_layers: self.gpu_layers,
            micro_batch: self.micro_batch,
            flash_attention: self.flash_attention,
            cache_type_k: self.cache_type_k.clone(),
            cache_type_v: self.cache_type_v.clone(),
            safe_cache_types: self.safe_cache_types,
            cache_reuse: self.cache_reuse,
            slot_save_path: if self.slot_save_path.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(self.slot_save_path.trim()))
            },
            speculative: self.speculative,
            draft_model: if self.draft_model.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(self.draft_model.trim()))
            },
            draft_n_max: self.draft_n_max,
            grammar_file: if self.grammar_file.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(self.grammar_file.trim()))
            },
            direct_io: self.direct_io,
            control_vector: if self.control_vector.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(self.control_vector.trim()))
            },
            control_vector_scale: match parse_optional_scale(&self.control_vector_scale) {
                Ok(scale) => scale,
                Err(error) => {
                    self.generation_status = error;
                    return;
                }
            },
            override_tensor: if self.override_tensor.trim().is_empty() {
                None
            } else {
                Some(self.override_tensor.trim().to_string())
            },
            cpu_moe: self.cpu_moe,
            n_cpu_moe: if self.n_cpu_moe == 0 {
                None
            } else {
                Some(self.n_cpu_moe)
            },
            moe_cache_mib: if self.moe_cache_mib == 0 {
                None
            } else {
                Some(self.moe_cache_mib)
            },
            moe_cache_cpu_share: if self.moe_cache_cpu_share == 0.0 {
                None
            } else {
                Some(self.moe_cache_cpu_share)
            },
            lora: if self.lora.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(self.lora.trim()))
            },
            lora_scale: match parse_optional_scale(&self.lora_scale) {
                Ok(scale) => scale,
                Err(error) => {
                    self.generation_status = error;
                    return;
                }
            },
            rpc_servers: if self.rpc_servers.trim().is_empty() {
                None
            } else {
                Some(self.rpc_servers.trim().to_string())
            },
        };
        let run_model_path = request.model_path.clone();
        self.generation_model_path = None;
        self.generation_backend_label = "No backend started for this selection".to_string();
        self.generation_context_backend_label = "Not selected yet".to_string();
        match inference::start(request) {
            Ok(handle) => {
                self.generation_output.clear();
                self.generation_output_bytes.clear();
                self.generation_output_truncated = false;
                self.generation_backend_label = handle.backend_label;
                self.generation_context_backend_label = handle.context_backend.description();
                self.generation_model_path = Some(run_model_path);
                self.generation_status =
                    "Loading the model; assistant text will stream here as it is generated..."
                        .to_string();
                self.generation_events = Some(handle.events);
                self.generation_stop = Some(handle.stop);
                self.generation_running = true;
                self.cluster_generation_running
                    .store(true, Ordering::Release);
                self.pending_user_message = Some(self.prompt.clone());
            }
            Err(error) => {
                self.generation_status = format!("Could not start generation: {error}");
            }
        }
    }

    fn stop_generation(&mut self) {
        if let Some(stop) = &self.generation_stop {
            let _ = stop.send(());
        }
        self.generation_status = "Stopping generation...".to_string();
    }

    fn poll_generation(&mut self, context: &egui::Context) {
        const MAX_DISPLAY_OUTPUT_BYTES: usize = 1024 * 1024;
        let mut finished = false;
        while let Some(events) = self.generation_events.as_ref() {
            let next = events.try_recv();
            match next {
                Ok(GenerationEvent::Output(bytes)) => {
                    if self.generation_output_truncated {
                        continue;
                    }
                    let remaining =
                        MAX_DISPLAY_OUTPUT_BYTES.saturating_sub(self.generation_output_bytes.len());
                    let count = bytes.len().min(remaining);
                    self.generation_output_bytes
                        .extend_from_slice(&bytes[..count]);
                    self.generation_output =
                        String::from_utf8_lossy(&self.generation_output_bytes).into_owned();
                    if count < bytes.len() {
                        self.generation_output_truncated = true;
                        self.generation_status =
                            "Output display limit reached; stopping generation.".to_string();
                        if let Some(stop) = &self.generation_stop {
                            let _ = stop.send(());
                        }
                    }
                    context.request_repaint();
                }
                Ok(GenerationEvent::OutputLimitReached) => {
                    self.generation_output_truncated = true;
                    self.generation_status =
                        "Generation reached its 1 MiB output safety limit; stopping the backend."
                            .to_string();
                    context.request_repaint();
                }
                Ok(GenerationEvent::Status(status)) => {
                    self.generation_status = status;
                    context.request_repaint();
                }
                Ok(GenerationEvent::BackendChanged { kind: _, label }) => {
                    self.generation_backend_label = label;
                    context.request_repaint();
                }
                Ok(GenerationEvent::Finished(result)) => {
                    let commit_completed_turn = matches!(&result, GenerationResult::Completed)
                        && !self.generation_output_truncated;
                    self.generation_status = match result {
                        GenerationResult::Completed if self.generation_output_truncated => {
                            "Generation finished at the output safety limit.".to_string()
                        }
                        GenerationResult::Completed => "Generation finished.".to_string(),
                        GenerationResult::Stopped if self.generation_output_truncated => {
                            "Generation stopped at the output display limit.".to_string()
                        }
                        GenerationResult::Stopped => "Generation stopped.".to_string(),
                        GenerationResult::Failed(error) => {
                            format!("Generation failed: {error}")
                        }
                    };
                    if commit_completed_turn {
                        if let Some(user_message) = self.pending_user_message.take() {
                            if !self.generation_output.trim().is_empty() {
                                let turn = ChatTurn {
                                    user: user_message.clone(),
                                    assistant: self.generation_output.clone(),
                                };
                                match chat::append_completed_turn(&mut self.chat_history, turn) {
                                    Ok(removed) => {
                                        self.chat_note = if removed > 0 {
                                            format!(
                                                "Chat updated; {removed} oldest turn(s) were removed to keep stored message text under {} KiB. Each turn starts a fresh backend run.",
                                                chat::MAX_SESSION_HISTORY_BYTES / 1024
                                            )
                                        } else {
                                            format!(
                                                "Chat updated with {} completed turn(s). History is memory-only and each turn starts a fresh backend run.",
                                                self.chat_history.len()
                                            )
                                        };
                                        if self.prompt == user_message {
                                            self.prompt.clear();
                                        }
                                        self.generation_output.clear();
                                        self.generation_output_bytes.clear();
                                    }
                                    Err(error) => {
                                        self.chat_note = format!(
                                            "The response was not added to chat history: {error}"
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        self.pending_user_message = None;
                    }
                    finished = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.generation_status =
                        "Generation worker disconnected unexpectedly.".to_string();
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            self.generation_running = false;
            self.generation_events = None;
            self.generation_stop = None;
            // Let the cluster supervisor apply any switch that was
            // deferred while this generation ran.
            self.cluster_generation_running
                .store(false, Ordering::Release);
            self.cluster_rescan_requested.fetch_add(1, Ordering::AcqRel);
        }
        if self.generation_running {
            context.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn cluster_section(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            Self::section_title(
                ui,
                "USB cluster",
                "Wired ADB worker nodes; automatic standalone/cluster switching",
            );
            // Clone: the section mutates self below (stop button,
            // rescan button) while reading the snapshot.
            let snapshot = self.cluster_snapshot.clone();
            kv(ui, "Mode", &cluster::cluster_badge_text(&snapshot));
            ui.label(&snapshot.note);
            if snapshot.pending_mode.is_some() && self.generation_running {
                ui.label("A mode switch is waiting for the running generation to finish. It will apply automatically; stopping the generation applies it sooner.");
                if ui.button("Stop generation & switch now").clicked() {
                    self.stop_generation();
                }
            }
            if snapshot.nodes.is_empty() {
                ui.label("No USB network interface or ADB device is visible. Plug in an Android/ChromeOS device with USB debugging on, or connect a USB tether.");
            } else {
                for node in &snapshot.nodes {
                    let mut line = format!(
                        "• {} ({}): {} — {}",
                        node.label,
                        node.kind.label(),
                        node.state.label(),
                        node.detail
                    );
                    if let Some(worker) = &node.worker {
                        line.push_str(&format!(
                            " Worker reports {} · {} cores · {} MiB RAM.",
                            worker.model,
                            worker.cores,
                            worker.mem_total_kib / 1024
                        ));
                    }
                    ui.label(line);
                }
            }
            kv(
                ui,
                "adb",
                if snapshot.adb_installed {
                    "installed"
                } else {
                    "not installed — USB clustering needs the android-tools-adb package"
                },
            );
            kv(
                ui,
                "Worker binary",
                &match cluster::find_worker_binary() {
                    Some(path) => format!("installed at {}", path.display()),
                    None => "not installed — devices are detected but no worker is pushed (see docs/USB_CLUSTERING.md)".to_string(),
                },
            );
            if ui.button("Rescan now").clicked() {
                self.cluster_rescan_requested
                    .fetch_add(1, Ordering::AcqRel);
            }
            ui.small("Generation still runs locally in both modes. The worker protocol (v1) is ping/info/shutdown only; inference offload is not built yet. Unplugging a device stops its worker and removes the pushed binary; a running generation is never killed by a plug/unplug event.");
        });
    }

    fn delete_confirmation_dialog(&mut self, context: &egui::Context) {
        let Some(model) = self.pending_delete.clone() else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        egui::Window::new("Confirm local model deletion")
            .id(egui::Id::new("confirm-local-model-deletion"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(context, |ui| {
                ui.label(format!("Delete {} from the app-managed model library?", model.file_name));
                ui.label(format!("{} · {}", model.path.display(), hardware::format_bytes(Some(model.size_bytes))));
                ui.small("This removes only this regular .gguf file directly inside the app library. It cannot delete files from mounted drives or other folders.");
                ui.horizontal(|ui| {
                    confirm = ui
                        .add_enabled(!self.generation_running, egui::Button::new("Delete model"))
                        .clicked();
                    cancel = ui.button("Keep model").clicked();
                });
            });
        if cancel {
            self.pending_delete = None;
        }
        if confirm {
            self.pending_delete = None;
            match model_library::delete_library_model(&model.path, &self.model_library_dir) {
                Ok(()) => {
                    self.model_status =
                        format!("Deleted {} from the app-managed library.", model.file_name);
                    if self.model_path == model.path.display().to_string() {
                        self.model_path.clear();
                        self.inspection = None;
                    }
                    self.refresh_model_library();
                }
                Err(error) => self.model_status = format!("Model deletion failed: {error}"),
            }
        }
    }

    fn section_title(ui: &mut egui::Ui, title: &str, subtitle: &str) {
        ui.heading(title);
        ui.label(egui::RichText::new(subtitle).color(egui::Color32::from_gray(165)));
        ui.add_space(8.0);
    }

    fn dashboard(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.heading(
                    egui::RichText::new("AI Appliance Console")
                        .size(28.0)
                        .strong(),
                );
                ui.label("Rust-first local AI appliance prototype");
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Refresh host probe").clicked() {
                    self.snapshot = hardware::detect();
                }
                ui.label(
                    egui::RichText::new(format!(
                        "● {}",
                        cluster::cluster_badge_text(&self.cluster_snapshot)
                    ))
                    .strong()
                    .color(cluster_badge_color(&self.cluster_snapshot)),
                );
                ui.label(
                    egui::RichText::new("PROTOTYPE • HOST ONLY")
                        .color(egui::Color32::from_rgb(243, 185, 85)),
                );
            });
        });
        ui.add_space(12.0);

        ui.columns(2, |columns| {
            columns[0].group(|ui| {
                Self::section_title(ui, "Compute", "Capabilities detected on this machine");
                kv(ui, "CPU", &self.snapshot.cpu_model);
                kv(ui, "Architecture", &self.snapshot.architecture);
                kv(ui, "Logical CPUs", &self.snapshot.logical_cores.to_string());
                kv(ui, "SSE4.2", display_feature(self.snapshot.sse42));
                kv(ui, "AVX", display_feature(self.snapshot.avx));
                kv(ui, "AVX2", display_feature(self.snapshot.avx2));
                kv(ui, "FMA", display_feature(self.snapshot.fma));
                kv(
                    ui,
                    "CPU caches (sysfs)",
                    &if self.snapshot.cpu_caches.is_empty() {
                        "Unknown".to_string()
                    } else {
                        self.snapshot.cpu_caches.join(", ")
                    },
                );
            });
            columns[1].group(|ui| {
                Self::section_title(
                    ui,
                    "Memory & graphics",
                    "Read-only host observations; not an inference benchmark",
                );
                kv(ui, "OS", &self.snapshot.os);
                kv(
                    ui,
                    "Kernel",
                    if self.snapshot.kernel_release.is_empty() {
                        "Unknown"
                    } else {
                        &self.snapshot.kernel_release
                    },
                );
                kv(
                    ui,
                    "System RAM",
                    &hardware::format_bytes(self.snapshot.total_memory_bytes),
                );
                kv(
                    ui,
                    "Currently available",
                    &hardware::format_bytes(self.snapshot.available_memory_bytes),
                );
                if self.snapshot.drm_nodes.is_empty() {
                    kv(ui, "DRM nodes", "None detected");
                } else {
                    kv(ui, "DRM nodes", &self.snapshot.drm_nodes.join(", "));
                }
            });
        });

        self.cluster_section(ui);

        ui.add_space(12.0);
        ui.group(|ui| {
            Self::section_title(
                ui,
                "Accelerator & kernel probes",
                "Enumeration only: no GPU kernels or storage I/O workload are submitted",
            );
            kv(
                ui,
                "Vulkan",
                &format_probe_status(&self.snapshot.vulkan_probe),
            );
            if self.snapshot.vulkan_devices.is_empty() {
                kv(ui, "Vulkan devices", "None enumerated");
            } else {
                for (index, device) in self.snapshot.vulkan_devices.iter().enumerate() {
                    ui.separator();
                    kv(ui, &format!("Device {}", index + 1), &device.name);
                    kv(
                        ui,
                        "Type / API",
                        &format!("{} / {}", device.device_type, device.api_version),
                    );
                    kv(ui, "Driver version (raw)", &device.driver_version);
                    kv(
                        ui,
                        "Compute queue",
                        display_feature(Some(device.compute_queue)),
                    );
                    kv(
                        ui,
                        "External-memory-host extension",
                        display_feature(device.external_memory_host_extension),
                    );
                    kv(
                        ui,
                        "Timeline-semaphore extension",
                        display_feature(device.timeline_semaphore_extension),
                    );
                }
            }
            kv(
                ui,
                "io_uring",
                &format_probe_status(&self.snapshot.io_uring_probe),
            );
        });

        ui.add_space(12.0);
        ui.group(|ui| {
            Self::section_title(
                ui,
                "Storage, thermals & power",
                "Read-only kernel inventory; no workload or device writes are performed",
            );
            if self.snapshot.block_devices.is_empty() {
                ui.label("No block devices enumerated, or sysfs is unavailable.");
            } else {
                ui.label("Block devices (partition entries omitted):");
                for device in &self.snapshot.block_devices {
                    ui.separator();
                    kv(ui, "Device", &device.name);
                    kv(
                        ui,
                        "Model",
                        device.model.as_deref().unwrap_or("Unknown"),
                    );
                    kv(
                        ui,
                        "Reported capacity",
                        &hardware::format_bytes(device.size_bytes),
                    );
                    kv(ui, "Removable", display_feature(device.removable));
                    kv(
                        ui,
                        "Rotational",
                        match device.rotational {
                            Some(true) => "Yes",
                            Some(false) => "No",
                            None => "Unknown",
                        },
                    );
                }
            }

            ui.separator();
            if self.snapshot.thermal_zones.is_empty() {
                ui.label("No thermal zones enumerated; temperatures are unknown.");
            } else {
                ui.label("Thermal zones:");
                for zone in &self.snapshot.thermal_zones {
                    kv(
                        ui,
                        &format!("{} ({})", zone.name, zone.sensor_type),
                        &format!(
                            "{} current / {} critical",
                            format_temperature(zone.current_millidegrees_c),
                            format_temperature(zone.critical_millidegrees_c)
                        ),
                    );
                }
            }

            ui.separator();
            if self.snapshot.power_supplies.is_empty() {
                ui.label("No power supplies enumerated; power state is unknown.");
            } else {
                ui.label("Power supplies:");
                for supply in &self.snapshot.power_supplies {
                    let mut details = Vec::new();
                    if let Some(status) = &supply.status {
                        details.push(status.clone());
                    }
                    if let Some(online) = supply.online {
                        details.push(if online { "online" } else { "offline" }.to_string());
                    }
                    if let Some(capacity) = supply.capacity_percent {
                        details.push(format!("{capacity}%"));
                    }
                    kv(
                        ui,
                        &format!("{} ({})", supply.name, supply.supply_type),
                        if details.is_empty() {
                            "Status unknown".to_string()
                        } else {
                            details.join(" · ")
                        }
                        .as_str(),
                    );
                }
            }
            ui.add_space(4.0);
            ui.small("Kernel-exposed capacity and sensors are not benchmarks. Missing fields remain unknown; no tuning or power-state changes are applied.");
        });

        ui.add_space(12.0);
        ui.group(|ui| {
            Self::section_title(ui, "Model file check", "Inspect GGUF header and selected metadata without loading tensor weights");
            ui.label(format!("Local library: {}", self.model_library_dir.display()));
            let mut refresh_library = false;
            ui.horizontal(|ui| {
                if ui.button("Refresh library").clicked() {
                    refresh_library = true;
                }
                ui.label(&self.library_status);
            });
            ui.small("Choose a library entry, drop any local .gguf file, or enter its existing path. Selection and inference use that path directly; no local file is copied into the app library.");
            ui.small("The default live boot is ephemeral; files survive reboot only when this data path is covered by the selected persistent-home setup.");
            if !self.model_status.is_empty() {
                ui.label(&self.model_status);
            }
            let mut selected_library_model = None;
            let mut delete_requested = None;
            if self.library_models.is_empty() {
                ui.small("No library models to select. Files must be direct children of the library directory.");
            } else {
                egui::ScrollArea::vertical()
                    .max_height(112.0)
                    .show(ui, |ui| {
                        for model in &self.library_models {
                            let selected = self.model_path == model.path.display().to_string();
                            let label = format!(
                                "{}  ·  {}",
                                model.file_name,
                                hardware::format_bytes(Some(model.size_bytes))
                            );
                            ui.horizontal(|ui| {
                                if ui.selectable_label(selected, label).clicked() {
                                    selected_library_model = Some(model.path.clone());
                                }
                                if ui.small_button("Delete…").clicked() {
                                    delete_requested = Some(model.clone());
                                }
                            });
                        }
                    });
            }
            if let Some(path) = selected_library_model {
                self.inspect_model(&path);
            }
            if let Some(model) = delete_requested {
                self.pending_delete = Some(model);
            }
            let mut inspect_clicked = false;
            let mut model_path_changed = false;
            ui.label("Drop a .gguf model file onto this window, or enter a local file path:");
            ui.horizontal(|ui| {
                model_path_changed = ui
                    .add(egui::TextEdit::singleline(&mut self.model_path).hint_text("/path/to/model.gguf").desired_width(430.0))
                    .changed();
                inspect_clicked = ui.button("Inspect").clicked();
            });
            if model_path_changed {
                self.model_status.clear();
            }
            if refresh_library {
                self.refresh_model_library();
            }
            if inspect_clicked {
                let path = PathBuf::from(self.model_path.trim());
                if !self.model_path.trim().is_empty() {
                    self.inspect_model(&path);
                }
            }
            ui.collapsing("Browse mounted drives (select in place)", |ui| {
                self.mounted_drive_browser(ui);
            });
            ui.collapsing("Hugging Face GGUF browser (public metadata)", |ui| {
                self.hugging_face_browser(ui);
            });
            ui.collapsing("Format SD card for swap (destroys all data on the card)", |ui| {
                self.sd_format_panel(ui);
            });
            if let Some(result) = &self.inspection {
                match result {
                    Ok(model) => {
                        ui.add_space(6.0);
                        kv(ui, "File", &model.path.display().to_string());
                        kv(ui, "File size", &hardware::format_bytes(Some(model.size_bytes)));
                        kv(ui, "GGUF version", &model.header.version.to_string());
                        kv(ui, "Tensor count", &model.header.tensor_count.to_string());
                        kv(ui, "Metadata entries", &model.header.metadata_count.to_string());
                        kv(
                            ui,
                            "Model name (metadata)",
                            model.metadata.name.as_deref().unwrap_or("Unknown"),
                        );
                        kv(
                            ui,
                            "Architecture (metadata)",
                            model.metadata.architecture.as_deref().unwrap_or("Unknown"),
                        );
                        let tensor_types = if model.tensor_type_counts.is_empty() {
                            "Unavailable".to_string()
                        } else {
                            model
                                .tensor_type_counts
                                .iter()
                                .map(|(type_id, count)| format!("{type_id}: {count}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        };
                        kv(ui, "GGML tensor types (ID: count)", &tensor_types);
                        show_model_capability_panel(
                            ui,
                            model,
                            self.snapshot.total_memory_bytes,
                            self.snapshot.available_memory_bytes,
                            model.profile.map(|_| self.context_size as u64),
                        );
                        kv(
                            ui,
                            "Training context length (metadata)",
                            &model
                                .metadata
                                .context_length
                                .map(|value| value.to_string())
                                .unwrap_or_else(|| "Unknown".to_string()),
                        );
                        kv(
                            ui,
                            "Embedding length (metadata)",
                            &model
                                .metadata
                                .embedding_length
                                .map(|value| value.to_string())
                                .unwrap_or_else(|| "Unknown".to_string()),
                        );
                        kv(
                            ui,
                            "Block count (metadata)",
                            &model
                                .metadata
                                .block_count
                                .map(|value| value.to_string())
                                .unwrap_or_else(|| "Unknown".to_string()),
                        );
                        kv(
                            ui,
                            "Attention heads / KV heads (metadata)",
                            &match (
                                model.metadata.attention_head_count,
                                model.metadata.attention_head_count_kv,
                            ) {
                                (Some(heads), Some(kv_heads)) => {
                                    format!("{heads} / {kv_heads}")
                                }
                                (Some(heads), None) => format!("{heads} / Unknown"),
                                (None, Some(kv_heads)) => format!("Unknown / {kv_heads}"),
                                (None, None) => "Unknown".to_string(),
                            },
                        );
                        if let Some(file_type) = model.metadata.declared_file_type {
                            kv(ui, "Declared GGUF file_type code", &file_type.to_string());
                        }
                        if let Some(version) = model.metadata.quantization_version {
                            kv(ui, "GGUF quantization format version", &version.to_string());
                        }
                        if let Some(topology) = &model.topology {
                            kv(
                                ui,
                                "Mixture of Experts (topology report)",
                                &if topology.is_moe {
                                    match topology.expert_count {
                                        Some(count) => format!(
                                            "Yes — about {count} experts (estimate from *_exps* tensor names/dimensions; {} expert tensor(s))",
                                            topology.expert_tensor_count
                                        ),
                                        None => format!(
                                            "Yes — expert count unknown ({} expert tensor(s))",
                                            topology.expert_tensor_count
                                        ),
                                    }
                                } else {
                                    "No".to_string()
                                },
                            );
                            kv(
                                ui,
                                "Tensor data starts 4 KiB-aligned",
                                &format!(
                                    "{} (data section starts at byte {})",
                                    if topology.data_start_aligned_4096 {
                                        "Yes"
                                    } else {
                                        "No"
                                    },
                                    topology.data_start_offset
                                ),
                            );
                        }
                        ui.small("These are file-declared metadata values, not runtime settings or proof of backend support. Missing or unrecognized fields remain unknown.");
                        if let Some(profile) = model.profile {
                            ui.separator();
                            ui.label(
                                egui::RichText::new(format!(
                                    "Matched model-specific profile: {}",
                                    profile.display_name
                                ))
                                .strong(),
                            );
                            kv(ui, "Profile ID", profile.id);
                            kv(ui, "Expected upstream file", profile.expected_filename);
                            kv(ui, "Upstream size listing", profile.upstream_file_size);
                            kv(ui, "Upstream model card", profile.upstream_repository);
                            kv(ui, "Parameter count", profile.parameter_count);
                            kv(ui, "License", profile.license);
                            ui.small(profile.purpose);
                            ui.small("Match uses the exact filename plus selected GGUF architecture/shape metadata; it does not prove file provenance or quantization.");
                            ui.small("A profile match does not establish fit, quality, runtime compatibility, or speed on the N4000.");
                        }
                        kv(
                            ui,
                            "O_DIRECT read-only probe",
                            &format_probe_status(&model.direct_io),
                        );
                    }
                    Err(error) => {
                        ui.add_space(6.0);
                        ui.colored_label(egui::Color32::from_rgb(255, 150, 140), error);
                    }
                }
            }
        });

        ui.add_space(12.0);
        let selected_profile = self.selected_profile();
        ui.group(|ui| {
            Self::section_title(
                ui,
                "Local CPU chat",
                "Multi-turn text continuity; each message uses a fresh backend run",
            );
            kv(ui, "Selected backend", &self.generation_backend_label);
            kv(ui, "Context backend", &self.generation_context_backend_label);
            let selected_path = Path::new(self.model_path.trim());
            let selected_inspection = self
                .inspection
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .filter(|inspection| {
                    !self.model_path.trim().is_empty() && inspection.path == selected_path
                });
            let context_tokens = selected_inspection
                .and_then(|model| model.profile.map(|_| self.context_size as u64));
            let last_backend_for_selection = if !self.model_path.trim().is_empty()
                && self.generation_model_path.as_deref() == Some(selected_path)
            {
                Some(self.generation_backend_label.as_str())
            } else {
                None
            };
            show_cache_context_status(
                ui,
                self.model_path.trim(),
                selected_inspection,
                context_tokens,
                last_backend_for_selection,
            );
            let mut clear_chat = false;
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{} completed turn(s) in this session",
                    self.chat_history.len()
                ));
                clear_chat = ui
                    .add_enabled(!self.generation_running, egui::Button::new("Clear chat"))
                    .clicked();
            });
            if clear_chat {
                self.chat_history.clear();
                self.chat_model_path = (!self.model_path.trim().is_empty())
                    .then(|| PathBuf::from(self.model_path.trim()));
                self.pending_user_message = None;
                self.generation_output.clear();
                self.generation_output_bytes.clear();
                self.chat_note =
                    "Chat cleared. New completed turns will stay in memory only.".to_string();
            }
            ui.small(&self.chat_note);
            ui.label("Your message");
            ui.add(
                egui::TextEdit::multiline(&mut self.prompt)
                    .desired_rows(3)
                    .hint_text("Ask a question or continue the conversation"),
            );
            ui.horizontal(|ui| {
                ui.add(
                    egui::Slider::new(&mut self.token_limit, 1..=inference::MAX_GENERATION_TOKENS)
                        .text("Maximum new tokens"),
                );
                if let Some(profile) = selected_profile {
                    ui.add(
                        egui::Slider::new(
                            &mut self.context_size,
                            512..=profile.upstream_context_length,
                        )
                        .step_by(512.0)
                        .text("Context tokens"),
                    );
                }
                ui.add(
                    egui::Slider::new(&mut self.threads, 1..=inference::MAX_THREADS)
                        .text("CPU threads"),
                );
                if self.generation_running {
                    if ui.button("Stop").clicked() {
                        self.stop_generation();
                    }
                } else if ui.button("Send on CPU").clicked() {
                    self.start_generation();
                }
            });
            ui.group(|ui| {
                ui.label(egui::RichText::new("Generation requests (not guarantees)").strong());
                ui.small("These are requests passed to llama.cpp; the runtime or model may ignore them. Nothing here is a measured speed or quality claim.");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Slider::new(&mut self.gpu_layers, 0..=inference::MAX_GPU_LAYERS)
                            .text("GPU layers requested (0 = CPU only)"),
                    );
                    ui.add(
                        egui::Slider::new(&mut self.micro_batch, 64..=128)
                            .step_by(64.0)
                            .text("Micro-batch (64 or 128)"),
                    );
                    ui.checkbox(&mut self.flash_attention, "Flash attention requested");
                });
                ui.horizontal(|ui| {
                    egui::ComboBox::from_label("K cache type")
                        .selected_text(&self.cache_type_k)
                        .show_ui(ui, |ui| {
                            for cache_type in inference::ALLOWED_CACHE_TYPES {
                                ui.selectable_value(
                                    &mut self.cache_type_k,
                                    (*cache_type).to_string(),
                                    *cache_type,
                                );
                            }
                        });
                    egui::ComboBox::from_label("V cache type")
                        .selected_text(&self.cache_type_v)
                        .show_ui(ui, |ui| {
                            for cache_type in inference::ALLOWED_CACHE_TYPES {
                                ui.selectable_value(
                                    &mut self.cache_type_v,
                                    (*cache_type).to_string(),
                                    *cache_type,
                                );
                            }
                        });
                    ui.checkbox(
                        &mut self.safe_cache_types,
                        "Use safe q4_0 cache for K and V (try this if iq4_nl fails)",
                    );
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Slider::new(&mut self.cache_reuse, 0..=4096)
                            .text("Prompt-cache reuse (llama-server only; held, not sent to llama-cli)"),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Context state folder (under your home folder; blank = default)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.slot_save_path)
                            .hint_text("e.g. /home/appliance/context-state")
                            .desired_width(320.0),
                    );
                });
                let backend_preview = context::select_context_backend(
                    self.inspection
                        .as_ref()
                        .and_then(|result| result.as_ref().ok())
                        .and_then(|model| model.metadata.architecture.as_deref()),
                    if self.slot_save_path.trim().is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(self.slot_save_path.trim()))
                    },
                    &self.cache_type_k,
                    &self.cache_type_v,
                    self.cache_reuse,
                );
                ui.small(format!(
                    "Context backend for the selected model: {}.",
                    backend_preview.description()
                ));
            });
            ui.group(|ui| {
                ui.label(egui::RichText::new("Experimental pillars (opt-in)").strong());
                ui.small("Each option is off by default and maps to a flag verified against the pinned llama.cpp v1.1.0 CLI. A wrong option cannot wedge generation: if the backend rejects a pillar flag, the run is retried once without any pillar option. Nothing here is a measured speed or quality claim.");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_label("Speculative decoding")
                        .selected_text(match self.speculative {
                            inference::SpeculativeMode::None => "Off",
                            inference::SpeculativeMode::NgramSimple => "N-gram (no draft model)",
                            inference::SpeculativeMode::DraftSimple => "Draft model",
                            inference::SpeculativeMode::DraftMtp => "Draft model (MTP head)",
                            inference::SpeculativeMode::DraftEagle3 => "Draft model (EAGLE3 head)",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.speculative,
                                inference::SpeculativeMode::None,
                                "Off",
                            );
                            ui.selectable_value(
                                &mut self.speculative,
                                inference::SpeculativeMode::NgramSimple,
                                "N-gram (no draft model)",
                            );
                            ui.selectable_value(
                                &mut self.speculative,
                                inference::SpeculativeMode::DraftSimple,
                                "Draft model",
                            );
                            ui.selectable_value(
                                &mut self.speculative,
                                inference::SpeculativeMode::DraftMtp,
                                "Draft model (MTP head)",
                            );
                            ui.selectable_value(
                                &mut self.speculative,
                                inference::SpeculativeMode::DraftEagle3,
                                "Draft model (EAGLE3 head)",
                            );
                        });
                    ui.add(
                        egui::Slider::new(&mut self.draft_n_max, 1..=inference::MAX_DRAFT_N_MAX)
                            .text("Draft tokens per step"),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Draft model GGUF (smaller, same vocabulary)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft_model)
                            .hint_text("e.g. /media/models/Qwen3-0.6B-Q8_0.gguf")
                            .desired_width(320.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Grammar file (BNF, at most 64 KiB)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.grammar_file)
                            .hint_text("e.g. /home/appliance/grammar.gbnf")
                            .desired_width(320.0),
                    );
                    ui.checkbox(
                        &mut self.direct_io,
                        "Direct I/O load (only sent when the O_DIRECT probe passes for the model file)",
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Control-vector file (GGUF)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.control_vector)
                            .hint_text("optional steering-vector file")
                            .desired_width(260.0),
                    );
                    ui.label("Scale (blank = unscaled)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.control_vector_scale)
                            .hint_text("e.g. 1.0")
                            .desired_width(80.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Tensor override (<pattern>=<buffer type>,...)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.override_tensor)
                            .hint_text("e.g. blk.0.ffn_.*_exps.=CPU")
                            .desired_width(320.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.cpu_moe, "Keep all MoE experts on CPU");
                    ui.add(
                        egui::Slider::new(&mut self.n_cpu_moe, 0..=128)
                            .text("MoE layers on CPU (0 = unset)"),
                    );
                    ui.add(
                        egui::Slider::new(&mut self.moe_cache_mib, 0..=4096)
                            .step_by(64.0)
                            .text("MoE cache MiB (0 = unset)"),
                    );
                    ui.add(
                        egui::Slider::new(&mut self.moe_cache_cpu_share, 0.0..=1.0)
                            .text("MoE cache CPU share (0 = unset)"),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("LoRA adapter (GGUF, same-base only)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.lora)
                            .hint_text("optional adapter file")
                            .desired_width(260.0),
                    );
                    ui.label("Scale (blank = unscaled)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.lora_scale)
                            .hint_text("e.g. 1.0")
                            .desired_width(80.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("RPC workers (explicitly paired wired workers only)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.rpc_servers)
                            .hint_text("e.g. 192.168.1.2:50052")
                            .desired_width(320.0),
                    );
                });
                ui.small("Speculative decoding, grammar files, steering vectors, LoRA adapters and RPC workers all need matching files or a paired worker; the app checks the files exist before starting, but it cannot check that a draft model matches the target's vocabulary or that an adapter matches its base.");
            });
            ui.label(
                egui::RichText::new(&self.generation_status).color(
                    if self.generation_status.to_lowercase().contains("failed")
                        || self.generation_status.starts_with("Could not")
                    {
                        egui::Color32::from_rgb(255, 150, 140)
                    } else {
                        egui::Color32::from_gray(175)
                    },
                ),
            );
            ui.small("Cera configures its CPU thread pool automatically; the CPU threads slider directly controls llama.cpp only. A Cera metadata preflight is not proof that a checkpoint loads, fits, or runs correctly.");
            if !self.chat_history.is_empty() {
                ui.separator();
                ui.label(egui::RichText::new("Completed conversation").strong());
                egui::ScrollArea::vertical()
                    .id_salt("completed-chat-history")
                    .max_height(230.0)
                    .show(ui, |ui| {
                        for (index, turn) in self.chat_history.iter().enumerate() {
                            ui.group(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("You · turn {}", index + 1))
                                        .strong(),
                                );
                                ui.label(&turn.user);
                                ui.add_space(4.0);
                                ui.label(egui::RichText::new("Assistant").strong());
                                ui.label(&turn.assistant);
                            });
                        }
                    });
            }
            if self.generation_output.is_empty() {
                if self.generation_running {
                    ui.small("Assistant text will stream here while this turn is generating.");
                }
            } else {
                ui.separator();
                ui.label(if self.generation_running {
                    egui::RichText::new("Live assistant response").strong()
                } else {
                    egui::RichText::new("Unfinished response · not added to chat history").strong()
                });
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.generation_output)
                                .desired_rows(8)
                                .code_editor()
                                .interactive(false),
                        );
                    });
            }
            ui.small("Prior turns are supplied as a bounded plain-text transcript in the current user prompt; this is not a persistent runtime KV session. Chat history is memory-only, cleared on app exit or when the model path changes, and is never saved to disk.");
            if let Some(profile) = selected_profile {
                ui.small(format!(
                    "{} profile defaults: {} context tokens, {} CPU threads, {} output tokens. These settings do not establish model fit, quality, or speed. The context slider can be raised to the published model limit; higher settings may exceed available memory.",
                    profile.display_name,
                    profile.default_context_length,
                    profile.default_cpu_threads,
                    profile.default_output_tokens
                ));
            }
        });

        ui.add_space(12.0);
        ui.group(|ui| {
            Self::section_title(
                ui,
                "Roadmap experiments",
                "Proposal ideas are retained; each path is gated by real device probes and benchmarks",
            );
            ui.horizontal_wrapped(|ui| {
                for feature in ["CPU inference (llama.cpp)", "Vulkan execution", "Storage/KV streaming", "Worker nodes", "Bootable appliance image"] {
                    ui.label(egui::RichText::new(format!("  {feature}  ")).background_color(egui::Color32::from_rgb(38, 50, 62)));
                }
            });
            ui.add_space(4.0);
            ui.label("No privileged tuning is performed. CPU generation uses an external llama.cpp process; Vulkan is enumerated only. This window reports the current host, not the N4000 target device.");
        });

        ui.add_space(12.0);
        ui.group(|ui| {
            Self::section_title(
                ui,
                "Public benchmark context (not this host)",
                "Workload-specific references; none is an N4000 LLM tokens-per-second result",
            );
            kv(ui, "Geekbench 6 N4000 aggregate", "322 single-core / 528 multi-core (current user-submitted page snapshot)");
            kv(ui, "Geekbench 5 HP Stream result", "471 / 868; ML subtest 7.42 / 13.0 images/s");
            kv(ui, "Nero AI Photo Tagger", "About 2 photos/s on one Lenovo N4000 system; not LLM generation");
            ui.small("See docs/PUBLIC_BENCHMARKS.md for sources and the Geekbench aggregate discrepancy noted in the report.");
        });

        if !self.snapshot.probe_notes.is_empty() {
            ui.add_space(8.0);
            for note in &self.snapshot.probe_notes {
                ui.small(egui::RichText::new(note).color(egui::Color32::from_gray(155)));
            }
        }
    }
}

impl eframe::App for ApplianceApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.start_cluster_supervisor();
        self.poll_app_events(context);
        self.poll_generation(context);
        let dropped_path = context.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .find_map(|file| file.path.clone())
        });
        if let Some(path) = dropped_path {
            self.inspect_model(&path);
        }

        egui::CentralPanel::default().show(context, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.dashboard(ui));
        });
        self.delete_confirmation_dialog(context);
    }
}

fn kv(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(format!("{key}: ")).strong());
        ui.label(value);
    });
}

fn cache_context_uses_cera(
    feature_enabled: bool,
    architecture: Option<&str>,
    tensor_type_counts: &[(u32, u64)],
    tensor_scan_complete: bool,
) -> bool {
    feature_enabled
        && tensor_scan_complete
        && inference::cera_compatibility(architecture, tensor_type_counts).is_ok()
}

fn show_cache_context_status(
    ui: &mut egui::Ui,
    selected_model_path: &str,
    model: Option<&ModelInspection>,
    gui_context_tokens: Option<u64>,
    last_backend_for_selection: Option<&str>,
) {
    ui.group(|ui| {
        ui.label(egui::RichText::new("Cache & context policy").strong());
        if selected_model_path.is_empty() {
            kv(ui, "Selected model", "None — select and inspect a local GGUF to resolve backend routing and per-model settings.");
            kv(ui, "Effective runtime support", "Unknown — no generation request has been made for a selected model.");
            return;
        }
        let cera_enabled = inference::cera_backend_feature_enabled();
        let cera_selected = model
            .map(|model| {
                cache_context_uses_cera(
                    cera_enabled,
                    model.metadata.architecture.as_deref(),
                    &model.tensor_type_counts,
                    model.tensor_type_scan_error.is_none(),
                )
            })
            .unwrap_or(false);

        let route_summary = if cera_selected {
            "Cera CPU is selected by the automatic metadata gate; startup/runtime failures can fall back to llama.cpp.".to_string()
        } else if !cera_enabled {
            "llama.cpp CPU; the optional Cera backend is disabled in this build.".to_string()
        } else if model.is_none() {
            "llama.cpp CPU fallback; no complete inspection matching the selected path is available for the Cera metadata gate.".to_string()
        } else if let Some(error) = model.and_then(|model| model.tensor_type_scan_error.as_deref()) {
            format!("llama.cpp CPU fallback; Cera tensor inspection is incomplete: {error}")
        } else {
            let model = model.expect("checked selected model");
            match inference::cera_compatibility(
                model.metadata.architecture.as_deref(),
                &model.tensor_type_counts,
            ) {
                Ok(()) => "Cera CPU is selected by the automatic metadata gate; startup/runtime failures can fall back to llama.cpp.".to_string(),
                Err(reason) => format!("llama.cpp CPU fallback; Cera metadata gate blocked: {reason}"),
            }
        };
        kv(ui, "Automatic route for this model", &route_summary);

        if cera_selected {
            kv(
                ui,
                "Q4 K/V cache",
                "Not available in Cera 0.7.5; this app configures F16 K/V compression. A runtime fallback to llama.cpp would instead request Q4_0.",
            );
            kv(
                ui,
                "Context size requested",
                &gui_context_tokens
                    .map(|tokens| format!("max_seq_len = {tokens} tokens for the recognized profile"))
                    .unwrap_or_else(|| "No app override; Cera SessionConfig default applies.".to_string()),
            );
            kv(
                ui,
                "Rolling context",
                "Cera is configured with n_keep = 1 and F16 cache mode; model-specific shifting remains unverified. A fallback uses llama.cpp's context-shift request.",
            );
        } else {
            kv(
                ui,
                "Q4 K/V cache requested",
                "Q4_0 for both K and V via --cache-type-k/--cache-type-v. These are CLI requests, not confirmation of effective cache types.",
            );
            kv(
                ui,
                "Context size requested",
                &gui_context_tokens
                    .map(|tokens| format!("--ctx-size {tokens} for the recognized profile"))
                    .unwrap_or_else(|| "No app-level --ctx-size override; the llama.cpp default applies.".to_string()),
            );
            kv(
                ui,
                "Rolling context requested",
                "--context-shift with --keep 1; the pinned runtime may disable shifting for model contexts that do not support it.",
            );
        }

        kv(
            ui,
            "Latest backend selected at request start",
            last_backend_for_selection.unwrap_or("No generation run recorded for this selected model."),
        );
        kv(
            ui,
            "Cross-turn / cross-model KV reuse",
            "Not implemented: each turn starts a fresh backend run/session. Chat continuity is bounded transcript text; no KV state is shared across turns or models.",
        );
        kv(
            ui,
            "Effective runtime support",
            "Unknown — the GUI cannot observe effective cache allocation or confirm model-specific context shifting. Cera may also fall back to llama.cpp after startup.",
        );
        ui.small("Cache and context settings are best-effort per backend/model. A metadata gate or requested CLI/session setting does not prove that the selected GGUF loads, fits, or honors it.");
    });
}

fn show_model_capability_panel(
    ui: &mut egui::Ui,
    model: &ModelInspection,
    host_total_memory_bytes: Option<u64>,
    host_available_memory_bytes: Option<u64>,
    gui_context_tokens: Option<u64>,
) {
    ui.group(|ui| {
        ui.label(egui::RichText::new("Selected GGUF capability").strong());
        let scan_status = match &model.tensor_type_scan_error {
            Some(error) => format!("Header/metadata read succeeded; tensor descriptor scan incomplete: {error}"),
            None => "Bounded header, selected metadata, and tensor descriptor scan complete; tensor weights were not read.".to_string(),
        };
        kv(ui, "Inspection", &scan_status);
        kv(
            ui,
            "Runtime compatibility",
            "Unverified — metadata and descriptor inspection do not prove that this exact GGUF loads or runs on the current backend/host.",
        );

        let cera_status = if !inference::cera_backend_feature_enabled() {
            "Not evaluated — the optional Cera backend is disabled in this build; routing uses llama.cpp.".to_string()
        } else if let Some(error) = &model.tensor_type_scan_error {
            format!("Not evaluated — tensor descriptors are incomplete; automatic routing uses llama.cpp. {error}")
        } else {
            match inference::cera_compatibility(
                model.metadata.architecture.as_deref(),
                &model.tensor_type_counts,
            ) {
                Ok(()) => "Metadata gate passed — eligible for automatic Cera routing only; exact checkpoint load, fit, and runtime compatibility remain unverified.".to_string(),
                Err(reason) => format!("Metadata gate blocked — automatic routing falls back to llama.cpp. {reason}"),
            }
        };
        kv(ui, "Cera metadata-gated eligibility", &cera_status);
        kv(
            ui,
            "Backend cache/context status",
            "See the separate Cache & context policy card for selected-backend requests, limitations, and runtime support marked unknown where unobservable.",
        );
        ui.small("The capability card is metadata-only and does not prove that this exact GGUF loads or supports the requested settings.");

        ui.separator();
        ui.label(egui::RichText::new("Memory/context estimate (not a fit test)").strong());
        kv(
            ui,
            "GGUF file size on disk",
            &hardware::format_bytes(Some(model.size_bytes)),
        );
        kv(
            ui,
            "Current host RAM (total / available)",
            &format!(
                "{} / {}",
                hardware::format_bytes(host_total_memory_bytes),
                hardware::format_bytes(host_available_memory_bytes)
            ),
        );
        kv(
            ui,
            "Resident weights / total runtime memory",
            "Unknown — this app does not measure model residency or backend allocations.",
        );
        kv(
            ui,
            "GUI-specified inference context",
            &gui_context_tokens
                .map(|tokens| format!("{tokens} tokens (only set for a recognized profile)"))
                .unwrap_or_else(|| "Unknown — no per-file context override is set here".to_string()),
        );
        kv(
            ui,
            "File-declared context length",
            &model
                .metadata
                .context_length
                .map(|tokens| format!("{tokens} tokens"))
                .unwrap_or_else(|| "Unknown".to_string()),
        );
        if let Some(declared_context) = model.metadata.context_length {
            kv(
                ui,
                "Nominal K/V payload at declared context",
                &format_kv_cache_estimate(&model.metadata, declared_context),
            );
        } else {
            kv(
                ui,
                "Nominal K/V payload at declared context",
                "Unknown — the GGUF context length is missing.",
            );
        }
        if let Some(context_tokens) = gui_context_tokens {
            kv(
                ui,
                "Nominal K/V payload at GUI context",
                &format_kv_cache_estimate(&model.metadata, context_tokens),
            );
        }
        ui.small("K/V figures are shape-based payload estimates: one K and V scalar per layer, KV head, head dimension, and token; Q4 assumes packed 4-bit values and FP16 assumes 2 bytes per value. Estimates exclude quantization scales, padding/alignment, runtime/allocator/workspace, and model weights. Architecture-specific sliding-window or recurrent cache layouts and actual backend cache formats are unknown.");
        ui.small("The file size is an exact on-disk observation, not a RAM requirement. Host RAM reflects the last host probe, not the N4000. No value here establishes that the model fits, loads, or runs.");
    });
}

fn format_kv_cache_estimate(metadata: &gguf::GgufMetadata, context_tokens: u64) -> String {
    let Some(estimate) = memory_estimate::estimate_kv_cache(metadata, context_tokens) else {
        return "Unknown — required shape metadata is missing, inconsistent, or too large to calculate safely.".to_string();
    };
    format!(
        "≈ {} Q4 / ≈ {} FP16 nominal payload at {} tokens",
        hardware::format_bytes(Some(estimate.q4_payload_bytes)),
        hardware::format_bytes(Some(estimate.fp16_payload_bytes)),
        estimate.context_tokens
    )
}

fn display_feature(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "Unknown",
    }
}

/// Header badge colour: green in cluster mode, amber while a switch
/// is pending, grey standalone.
fn cluster_badge_color(snapshot: &ClusterSnapshot) -> egui::Color32 {
    use crate::cluster::ClusterMode;
    if snapshot.pending_mode.is_some() {
        egui::Color32::from_rgb(243, 185, 85)
    } else if snapshot.mode == ClusterMode::Cluster {
        egui::Color32::from_rgb(120, 200, 120)
    } else {
        egui::Color32::from_rgb(170, 170, 170)
    }
}

fn runtime_gate_label(gate: RuntimeGate) -> &'static str {
    match gate {
        RuntimeGate::RuntimeCodePresentUnverified => "Runtime code present · unverified",
        RuntimeGate::MetadataOnly => "Metadata only · runtime gated",
        RuntimeGate::AmbiguousTarget => "Ambiguous target · compatibility gated",
        RuntimeGate::RollingDiscovery => "Rolling discovery · recheck releases",
    }
}

fn format_temperature(millidegrees_c: Option<i64>) -> String {
    millidegrees_c
        .map(|value| format!("{:.1} °C", value as f64 / 1000.0))
        .unwrap_or_else(|| "Unknown".to_string())
}

#[cfg(test)]
mod cache_context_route_tests {
    use super::*;

    #[test]
    fn cera_route_requires_enabled_feature_and_complete_supported_metadata() {
        let supported_types = [(0, 1)];
        assert!(cache_context_uses_cera(
            true,
            Some("gemma4"),
            &supported_types,
            true
        ));
        assert!(!cache_context_uses_cera(
            false,
            Some("gemma4"),
            &supported_types,
            true
        ));
        assert!(!cache_context_uses_cera(
            true,
            Some("gemma4"),
            &supported_types,
            false
        ));
        assert!(!cache_context_uses_cera(
            true,
            Some("llama"),
            &supported_types,
            true
        ));
    }
}

#[cfg(test)]
mod direct_selection_tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "stanbeyond-direct-selection-{}-{sequence}",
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
    fn sandbox_mounted_gguf_is_selected_at_its_existing_path_without_a_library_duplicate() {
        let Ok(root) = std::env::var("STANBEYOND_DISPOSABLE_MOUNT_ROOT") else {
            eprintln!(
                "Skipping mounted-volume integration check; disposable mount root is not set."
            );
            return;
        };
        let root = PathBuf::from(root);
        assert!(model_library::mounted_model_volumes()
            .iter()
            .any(|volume| volume.mount_point == root));

        let entries = model_library::list_mounted_model_entries(&root, &root).unwrap();
        let fixture = entries
            .iter()
            .find(|entry| entry.file_name == "selection-fixture.gguf")
            .expect("disposable mounted GGUF fixture should be listed");
        let source = fixture.path.clone();
        let source_contents = fs::read(&source).unwrap();

        let temporary = TestDirectory::new();
        let library = temporary.0.join("app-managed-library");
        fs::create_dir(&library).unwrap();
        let mut app = ApplianceApp {
            model_library_dir: library.clone(),
            ..ApplianceApp::default()
        };
        app.select_model_in_place(&source, "Sandbox mounted GGUF");

        assert_eq!(app.model_path, source.display().to_string());
        assert!(app.inspection.as_ref().unwrap().is_ok());
        assert!(app
            .model_status
            .contains("No library duplicate was created"));
        assert_eq!(fs::read(&source).unwrap(), source_contents);
        assert!(model_library::scan_library(&library).unwrap().is_empty());
        assert!(!library.join("selection-fixture.gguf").exists());
    }
}

#[cfg(test)]
mod inference_smoke_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn generation_smoke_updates_gui_output_state_when_configured() {
        let Some(model_path) = std::env::var_os("STANBEYOND_SMOKE_MODEL") else {
            eprintln!("Skipping model smoke test; STANBEYOND_SMOKE_MODEL is not set.");
            return;
        };
        let mut app = ApplianceApp {
            model_path: PathBuf::from(model_path).display().to_string(),
            prompt: "The capital of France is".to_string(),
            token_limit: 24,
            threads: 2,
            ..ApplianceApp::default()
        };
        app.start_generation();
        assert!(app.generation_running, "{}", app.generation_status);

        let context = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(90);
        while app.generation_running && Instant::now() < deadline {
            app.poll_generation(&context);
            std::thread::sleep(Duration::from_millis(25));
        }
        if app.generation_running {
            app.stop_generation();
            panic!("GUI smoke generation timed out: {}", app.generation_status);
        }
        assert_eq!(app.generation_status, "Generation finished.");
        assert!(
            !app.generation_output.trim().is_empty(),
            "backend completed without text in GUI state"
        );
        eprintln!("GUI smoke generated text: {}", app.generation_output);
    }
}

#[allow(clippy::items_after_test_module)]
fn format_probe_status(status: &ProbeStatus) -> String {
    let state = match status.available {
        Some(true) => "Available",
        Some(false) => "Unavailable",
        None => "Unknown",
    };
    format!("{state} — {}", status.detail)
}
