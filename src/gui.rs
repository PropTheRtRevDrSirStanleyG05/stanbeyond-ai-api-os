//! Appliance console GUI.
//!
//! Panels: Synthexis runner status/health, chat through the runner
//! (with per-reply tier + cluster routing attribution), USB cluster
//! status, hardware observations, and the SD-format panel. The console runs no
//! model itself and has no generation controls: inference is the
//! runner's job (`seedcore-lab --serve` on loopback), and when it is
//! down the chat panel says so instead of fabricating a reply. The
//! SD-format panel and its two-step confirm are unchanged from the
//! llama-era console; the eligibility gate in `crate::sd_format`
//! decides what may be formatted.

use crate::chat::{self, ChatTurn};
use crate::cluster::{self, ClusterSnapshot, Routed};
use crate::hardware::{self, HardwareSnapshot, ProbeStatus};
use crate::runner::{
    ChatOptions, ChatReply, RunnerClient, RunnerHealth, DEFAULT_MODEL, PSEUDO_MODEL,
};
use crate::sd_format;
use eframe::egui;
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

/// Model ids the runner documents; used for the picker until a live
/// `/v1/models` fetch replaces them with what the runner actually serves.
const DOCUMENTED_MODELS: &[&str] = &[
    DEFAULT_MODEL,
    PSEUDO_MODEL,
    "keimkern",
    "keimkern-chat",
    "keimkern-code",
    "keimkern-tool",
    "keimkern-text",
];

enum AppEvent {
    RunnerHealth(Result<RunnerHealth, String>),
    RunnerModels(Result<Vec<String>, String>),
    Chat {
        user_message: String,
        result: Result<Routed<ChatReply>, String>,
    },
    Cluster(ClusterSnapshot),
    SdFormat(Result<sd_format::FormatReport, String>),
}

pub struct ApplianceApp {
    snapshot: HardwareSnapshot,
    app_events_sender: Sender<AppEvent>,
    app_events: Receiver<AppEvent>,
    /// Runner base URL, or the configuration error if the env override
    /// is not a loopback URL.
    runner_base_url: Result<String, String>,
    /// `None` until the first health check lands.
    runner_health: Option<Result<RunnerHealth, String>>,
    runner_models: Vec<String>,
    runner_checking: bool,
    chat_history: VecDeque<ChatTurn>,
    chat_input: String,
    chat_model: String,
    chat_running: bool,
    chat_status: String,
    cluster_snapshot: ClusterSnapshot,
    cluster_scanning: bool,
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
    /// Background checks (runner health, device scan) start lazily on
    /// first frame so constructing the app in tests spawns nothing.
    started: bool,
}

impl Default for ApplianceApp {
    fn default() -> Self {
        let (app_events_sender, app_events) = mpsc::channel();
        Self {
            snapshot: hardware::detect(),
            app_events_sender,
            app_events,
            runner_base_url: RunnerClient::from_env()
                .map(|client| client.base_url().to_string())
                .map_err(|error| error.to_string()),
            runner_health: None,
            runner_models: Vec::new(),
            runner_checking: false,
            chat_history: VecDeque::new(),
            chat_input: String::new(),
            chat_model: DEFAULT_MODEL.to_string(),
            chat_running: false,
            chat_status: String::new(),
            cluster_snapshot: ClusterSnapshot::default(),
            cluster_scanning: false,
            sd_devices: sd_format::enumerate_sd_candidates(),
            sd_status: "Select an eligible SD card to format it as raw-block swap.".to_string(),
            sd_selected: None,
            sd_armed: None,
            sd_running: false,
            sd_log: Vec::new(),
            started: false,
        }
    }
}

impl ApplianceApp {
    fn spawn(&self, name: &str, work: impl FnOnce(Sender<AppEvent>) + Send + 'static) -> bool {
        let sender = self.app_events_sender.clone();
        thread::Builder::new()
            .name(name.to_string())
            .spawn(move || work(sender))
            .is_ok()
    }

    fn refresh_runner(&mut self) {
        if self.runner_checking {
            return;
        }
        self.runner_checking = true;
        let spawned = self.spawn("runner-health", |sender| {
            let client = RunnerClient::from_env().map_err(|error| error.to_string());
            let health = client
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|client| client.health().map_err(|error| error.to_string()));
            let _ = sender.send(AppEvent::RunnerHealth(health));
            if let Ok(client) = client {
                let models = client.models().map_err(|error| error.to_string());
                let _ = sender.send(AppEvent::RunnerModels(models));
            }
        });
        if !spawned {
            self.runner_checking = false;
            self.runner_health = Some(Err("Could not start the runner health check.".to_string()));
        }
    }

    fn rescan_devices(&mut self) {
        if self.cluster_scanning {
            return;
        }
        self.cluster_scanning = true;
        let spawned = self.spawn("usb-cluster-poll", |sender| {
            // One manager poll now (serialized with the background
            // thread): may push/start a newly usable device, or mark
            // a vanished one lost.
            let manager = cluster::manager();
            manager.poll_once();
            let _ = sender.send(AppEvent::Cluster(manager.snapshot()));
        });
        if !spawned {
            self.cluster_scanning = false;
        }
    }

    fn send_chat(&mut self) {
        let user_message = self.chat_input.trim().to_string();
        if user_message.is_empty() || self.chat_running {
            return;
        }
        self.chat_input.clear();
        self.chat_running = true;
        self.chat_status = format!("Asking {}…", self.chat_model);
        let messages = chat::messages_for(&self.chat_history, &user_message);
        let model = self.chat_model.clone();
        let spawned = self.spawn("runner-chat", move |sender| {
            // Cluster routing contract: pseudo stays local unless the
            // local runner is down; other models prefer a healthy
            // cluster node with one pre-response fallback to local.
            let manager = cluster::manager();
            let result = cluster::chat_routed(&manager, &messages, &model, &ChatOptions::default())
                .map_err(|error| error.to_string());
            let _ = sender.send(AppEvent::Chat {
                user_message,
                result,
            });
        });
        if !spawned {
            self.chat_running = false;
            self.chat_status = "Could not start the chat task; nothing was sent.".to_string();
        }
    }

    fn poll_app_events(&mut self, context: &egui::Context) {
        loop {
            match self.app_events.try_recv() {
                Ok(AppEvent::RunnerHealth(result)) => {
                    self.runner_checking = false;
                    self.runner_health = Some(result);
                    context.request_repaint();
                }
                Ok(AppEvent::RunnerModels(result)) => {
                    if let Ok(models) = result {
                        if !models.is_empty() {
                            self.runner_models = models;
                        }
                    }
                    context.request_repaint();
                }
                Ok(AppEvent::Chat {
                    user_message,
                    result,
                }) => {
                    self.chat_running = false;
                    match result {
                        Ok(routed) => {
                            let reply = routed.value;
                            let cluster_summary = routed.attribution.summary();
                            let attribution = Some(match reply.attribution.as_ref() {
                                Some(tier) => format!("{} · {cluster_summary}", tier.summary()),
                                None => cluster_summary,
                            });
                            self.chat_status = match &attribution {
                                Some(summary) => format!("Answered — {summary}"),
                                None => "Answered (runner sent no tier attribution).".to_string(),
                            };
                            let turn = ChatTurn {
                                user: user_message,
                                assistant: reply.content,
                                attribution,
                            };
                            if let Err(error) =
                                chat::append_completed_turn(&mut self.chat_history, turn)
                            {
                                self.chat_status = format!(
                                    "Answered, but the turn was not kept in history: {error}"
                                );
                            }
                        }
                        Err(error) => {
                            // Honest failure: no fake turn is recorded
                            // and the message goes back into the box.
                            self.chat_status = error;
                            if self.chat_input.is_empty() {
                                self.chat_input = user_message;
                            }
                        }
                    }
                    context.request_repaint();
                }
                Ok(AppEvent::Cluster(snapshot)) => {
                    self.cluster_scanning = false;
                    self.cluster_snapshot = snapshot;
                    context.request_repaint();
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
                    context.request_repaint();
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.runner_checking = false;
                    self.chat_running = false;
                    self.cluster_scanning = false;
                    self.sd_running = false;
                    break;
                }
            }
        }
        if self.chat_running || self.runner_checking || self.cluster_scanning || self.sd_running {
            context.request_repaint_after(Duration::from_millis(100));
        }
        // Keep the cluster badge/panel truthful as the background
        // manager polls: refresh the snapshot about once a second.
        if self.started {
            if let Some(manager) = cluster::manager_if_started() {
                let snapshot = manager.snapshot();
                if snapshot != self.cluster_snapshot {
                    self.cluster_snapshot = snapshot;
                    context.request_repaint();
                }
            }
            context.request_repaint_after(Duration::from_secs(1));
        }
    }

    fn section_title(ui: &mut egui::Ui, title: &str, subtitle: &str) {
        ui.heading(title);
        ui.label(egui::RichText::new(subtitle).color(egui::Color32::from_gray(165)));
        ui.add_space(8.0);
    }

    fn runner_panel(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            Self::section_title(
                ui,
                "Synthexis runner",
                "The AI runner for this OS — seedcore-lab --serve on loopback; the appliance runs no model itself",
            );
            match &self.runner_base_url {
                Ok(base_url) => kv(ui, "Runner address", base_url),
                Err(error) => {
                    ui.label(
                        egui::RichText::new(error)
                            .color(egui::Color32::from_rgb(243, 120, 120))
                            .strong(),
                    );
                }
            }
            match &self.runner_health {
                None => kv(ui, "Status", "Checking…"),
                Some(Ok(health)) => {
                    kv(ui, "Status", &format!("Up — {}", health.status));
                    if let Some(checkpoint) = &health.checkpoint {
                        kv(ui, "Checkpoint", checkpoint);
                    }
                    if let Some(learned) = health.learned_bytes {
                        kv(ui, "Learned payload", &hardware::format_bytes(Some(learned)));
                    }
                    if let Some(state) = health.state_bytes_per_agent {
                        kv(ui, "State per agent", &hardware::format_bytes(Some(state)));
                    }
                    if let (Some(requests), Some(wakes)) = (health.requests, health.expert_wakes)
                    {
                        kv(
                            ui,
                            "Requests / expert wakes",
                            &format!("{requests} / {wakes}"),
                        );
                    }
                    if let Some(experts) = health.expert_count {
                        kv(ui, "Seeded experts in library", &experts.to_string());
                    }
                }
                Some(Err(error)) => {
                    ui.label(
                        egui::RichText::new("Runner down — chat will not fabricate answers.")
                            .color(egui::Color32::from_rgb(243, 185, 85))
                            .strong(),
                    );
                    ui.label(error);
                }
            }
            if self.runner_models.is_empty() {
                kv(ui, "Models", "Not fetched yet (runner down or still checking).");
            } else {
                kv(ui, "Models", &self.runner_models.join(", "));
            }
            if ui
                .add_enabled(!self.runner_checking, egui::Button::new("Refresh runner status"))
                .clicked()
            {
                self.refresh_runner();
            }
        });
    }

    fn model_options(&self) -> Vec<String> {
        if self.runner_models.is_empty() {
            DOCUMENTED_MODELS
                .iter()
                .map(|model| model.to_string())
                .collect()
        } else {
            self.runner_models.clone()
        }
    }

    fn chat_panel(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            Self::section_title(
                ui,
                "Chat",
                "Through the Synthexis runner — pseudo tiers answer first, generation is an escalation; every reply shows its tier and where it was routed (local vs cluster node)",
            );
            ui.horizontal(|ui| {
                let options = self.model_options();
                egui::ComboBox::from_label("Model")
                    .selected_text(self.chat_model.clone())
                    .show_ui(ui, |ui| {
                        for option in options {
                            ui.selectable_value(&mut self.chat_model, option.clone(), option);
                        }
                    });
                if ui
                    .add_enabled(!self.chat_history.is_empty(), egui::Button::new("Clear history"))
                    .clicked()
                {
                    self.chat_history.clear();
                    self.chat_status.clear();
                }
            });
            if self.chat_model == PSEUDO_MODEL {
                ui.small("Pseudo tiers only: this model declines instead of generating when no deterministic tier can answer exactly.");
            }
            if self.chat_history.is_empty() {
                ui.small("No turns yet. Ask something — exact questions (math, units, dates, spelling…) resolve at the pseudo tier with zero expert wakes.");
            } else {
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for turn in &self.chat_history {
                            ui.label(egui::RichText::new("You:").strong());
                            ui.label(&turn.user);
                            ui.label(egui::RichText::new("Assistant:").strong());
                            ui.label(&turn.assistant);
                            if let Some(attribution) = &turn.attribution {
                                ui.small(
                                    egui::RichText::new(attribution)
                                        .color(egui::Color32::from_gray(150)),
                                );
                            }
                            ui.separator();
                        }
                    });
            }
            ui.add(
                egui::TextEdit::multiline(&mut self.chat_input)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .hint_text("Message the Synthexis runner…"),
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !self.chat_running && !self.chat_input.trim().is_empty(),
                        egui::Button::new(if self.chat_running { "Asking…" } else { "Send" }),
                    )
                    .clicked()
                {
                    self.send_chat();
                }
                if !self.chat_status.is_empty() {
                    ui.label(&self.chat_status);
                }
            });
        });
    }

    fn usb_device_panel(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            Self::section_title(
                ui,
                "USB cluster",
                "Wired ADB only — a usable phone runs the full Synthexis runner ephemerally and serves generation; never Wi-Fi/LAN",
            );
            let snapshot = self.cluster_snapshot.clone();
            kv(ui, "Mode", &cluster::cluster_badge_text(&snapshot));
            kv(
                ui,
                "Inference offload",
                if snapshot.inference_offload() {
                    "yes — a cluster node is healthy/serving"
                } else {
                    "no — inference runs on the local runner"
                },
            );
            ui.label(snapshot.inference_offload_reason());
            if snapshot.generation_active > 0 {
                ui.small(format!(
                    "{} generation(s) in flight; attach/detach switches apply to the next request.",
                    snapshot.generation_active
                ));
            }
            for node in &snapshot.nodes {
                ui.label(format!(
                    "• {} ({}) — {}{}{}",
                    node.serial,
                    node.label,
                    node.state,
                    if node.healthy { ", healthy" } else { "" },
                    if node.mock { ", MOCK (not a real device)" } else { "" }
                ));
                if let Some(url) = &node.runner_url {
                    ui.small(format!("    runner {url}"));
                }
                if let (Some(cores), Some(ram)) = (node.cpu_cores, node.ram_bytes) {
                    ui.small(format!(
                        "    {cores} cores · {} RAM (reported by the device)",
                        hardware::format_bytes(Some(ram))
                    ));
                }
                if let Some(reason) = &node.reason {
                    ui.small(format!("    {reason}"));
                }
            }
            if snapshot.nodes.is_empty() {
                ui.label("No cluster node. Plug in an Android phone with USB debugging authorized to add one; standalone works fully without it.");
            }
            for interface in &snapshot.usb_interfaces {
                ui.label(format!(
                    "• USB network {} — {}, carrier {}",
                    interface.name,
                    if interface.operstate.is_empty() {
                        "unknown state"
                    } else {
                        &interface.operstate
                    },
                    if interface.carrier { "up" } else { "down" }
                ));
            }
            kv(
                ui,
                "adb",
                if snapshot.adb_installed {
                    "installed"
                } else {
                    "not installed — cluster nodes need the android-tools-adb package"
                },
            );
            if ui
                .add_enabled(!self.cluster_scanning, egui::Button::new("Rescan devices"))
                .clicked()
            {
                self.rescan_devices();
            }
            ui.small("Routing: orion-synthexis-pseudo stays local unless the local runner is down; other models prefer a healthy cluster node and fall back to local once if it fails before responding.");
        });
    }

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

    fn dashboard(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.heading(
                    egui::RichText::new("AI Appliance Console")
                        .size(28.0)
                        .strong(),
                );
                ui.label("STANBEYOND AI API OS · Synthexis runner");
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Refresh host probe").clicked() {
                    self.snapshot = hardware::detect();
                }
                ui.label(
                    egui::RichText::new(cluster::cluster_badge_text(&self.cluster_snapshot))
                        .strong()
                        .color(cluster_badge_color(&self.cluster_snapshot)),
                );
                let (badge, color) = runner_badge(&self.runner_health);
                ui.label(
                    egui::RichText::new(format!("● {badge}"))
                        .strong()
                        .color(color),
                );
            });
        });
        ui.add_space(12.0);

        self.runner_panel(ui);
        ui.add_space(12.0);
        self.chat_panel(ui);
        ui.add_space(12.0);
        self.usb_device_panel(ui);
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
            Self::section_title(
                ui,
                "SD card swap format",
                "One-click raw-block swap for the tiered-swap service — destroys all data on the selected card",
            );
            ui.collapsing("Format SD card for swap (destroys all data on the card)", |ui| {
                self.sd_format_panel(ui);
            });
        });
    }
}

impl eframe::App for ApplianceApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.started {
            self.started = true;
            // Start the cluster manager (background adb polling) and
            // show its first snapshot; standalone until a node is healthy.
            self.cluster_snapshot = cluster::manager().snapshot();
            self.refresh_runner();
            self.rescan_devices();
        }
        self.poll_app_events(context);
        egui::CentralPanel::default().show(context, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.dashboard(ui));
        });
    }
}

fn kv(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(format!("{key}: ")).strong());
        ui.label(value);
    });
}

fn display_feature(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "Unknown",
    }
}

/// Header badge colour: green cluster serving, amber pending, grey standalone.
fn cluster_badge_color(snapshot: &ClusterSnapshot) -> egui::Color32 {
    match snapshot.mode() {
        "cluster" => egui::Color32::from_rgb(120, 200, 120),
        "pending" => egui::Color32::from_rgb(243, 185, 85),
        _ => egui::Color32::from_gray(170),
    }
}

fn runner_badge(health: &Option<Result<RunnerHealth, String>>) -> (&'static str, egui::Color32) {
    match health {
        None => ("Runner checking…", egui::Color32::from_gray(170)),
        Some(Ok(_)) => ("Runner up", egui::Color32::from_rgb(120, 200, 120)),
        Some(Err(_)) => ("Runner down", egui::Color32::from_rgb(243, 185, 85)),
    }
}

fn format_temperature(millidegrees_c: Option<i64>) -> String {
    millidegrees_c
        .map(|value| format!("{:.1} °C", value as f64 / 1000.0))
        .unwrap_or_else(|| "Unknown".to_string())
}

fn format_probe_status(status: &ProbeStatus) -> String {
    let state = match status.available {
        Some(true) => "Available",
        Some(false) => "Unavailable",
        None => "Unknown",
    };
    format!("{state} — {}", status.detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_badge_reflects_health_state() {
        assert_eq!(runner_badge(&None).0, "Runner checking…");
        assert_eq!(
            runner_badge(&Some(Err("down".to_string()))).0,
            "Runner down"
        );
        let health = RunnerHealth {
            status: "ok".to_string(),
            service: None,
            checkpoint: None,
            learned_bytes: None,
            state_bytes_per_agent: None,
            requests: None,
            expert_wakes: None,
            expert_count: None,
            raw: serde_json::json!({"status": "ok"}),
        };
        assert_eq!(runner_badge(&Some(Ok(health))).0, "Runner up");
    }

    #[test]
    fn model_picker_defaults_to_documented_then_live_list() {
        let mut app = ApplianceApp::default();
        assert_eq!(app.chat_model, DEFAULT_MODEL);
        assert_eq!(app.model_options()[0], DEFAULT_MODEL);
        assert!(app
            .model_options()
            .iter()
            .any(|model| model == PSEUDO_MODEL));
        app.runner_models = vec!["orion-synthexis".to_string()];
        assert_eq!(app.model_options(), vec!["orion-synthexis".to_string()]);
    }
}
