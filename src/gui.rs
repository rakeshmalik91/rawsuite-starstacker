use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui::{
    self, Align2, Color32, FontId, RichText, Stroke, TextureHandle, TextureOptions,
};
use image::RgbImage;

use crate::{
    BrightnessAnalytics, BrightnessLimit, MotionAnalytics, ProgressEvent, StackEvent, StackOptions,
    StackResult, VideoMode, default_output_path_with_limit,
    image_io::{apply_brightness_boost, decode_thumbnail, is_supported_image},
    profile::{UserProfile, load_user_profile, open_user_debug_log, save_user_profile},
    resolve_output_path_variables,
    stacker::run_stack,
    updater,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppTab {
    Preview,
    Brightness,
    Motion,
    Output,
    Logs,
}

const SETTINGS_HISTORY_LIMIT: usize = 100;
const SETTINGS_HISTORY_IDLE: Duration = Duration::from_millis(350);

#[derive(Clone, PartialEq)]
struct ProcessingSettings {
    limit: String,
    frame_limit_enabled: bool,
    overwrite: bool,
    skip: bool,
    save_steps: bool,
    save_jpg: bool,
    ground_stabilize: bool,
    ground_shear: bool,
    star_stabilize: bool,
    max_rotation: f32,
    motion_width: u32,
    smooth_radius: String,
    brightness_boost: f32,
    brightness_mode: usize,
    brightness_threshold: f32,
    threads: usize,
    memory_limit_mb: usize,
    disable_live_preview: bool,
    video_enabled: bool,
    video_mode: usize,
    video_fps: u32,
    video_width: usize,
}

struct SettingsHistoryItem {
    before: ProcessingSettings,
    summary: String,
    time: String,
}

struct PendingSettingsHistory {
    before: ProcessingSettings,
    summary: String,
    changed_at: Instant,
}

impl ProcessingSettings {
    fn from_profile(profile: &UserProfile) -> Self {
        Self {
            limit: profile.limit.clone(),
            frame_limit_enabled: profile.frame_limit_enabled,
            overwrite: profile.overwrite,
            skip: profile.skip,
            save_steps: profile.save_steps,
            save_jpg: profile.save_jpg,
            ground_stabilize: profile.ground_stabilize,
            ground_shear: profile.ground_shear,
            star_stabilize: profile.star_stabilize,
            max_rotation: profile.max_rotation,
            motion_width: profile.motion_width,
            smooth_radius: profile.smooth_radius.clone(),
            brightness_boost: profile.brightness_boost,
            brightness_mode: profile.brightness_mode,
            brightness_threshold: profile.brightness_threshold,
            threads: profile.threads,
            memory_limit_mb: profile.memory_limit_mb,
            disable_live_preview: profile.disable_live_preview,
            video_enabled: profile.video_enabled,
            video_mode: profile.video_mode,
            video_fps: profile.video_fps,
            video_width: profile.video_width,
        }
    }
}

impl AppTab {
    fn profile_index(self) -> usize {
        match self {
            Self::Preview => 0,
            Self::Brightness => 1,
            Self::Motion => 2,
            Self::Output => 3,
            Self::Logs => 4,
        }
    }
}

fn tab_for_stage_start(
    stage: crate::Stage,
    brightness_enabled: bool,
    stabilization_enabled: bool,
) -> Option<AppTab> {
    match stage {
        crate::Stage::Brightness if brightness_enabled => Some(AppTab::Brightness),
        crate::Stage::Motion if stabilization_enabled => Some(AppTab::Motion),
        crate::Stage::Stacking => Some(AppTab::Output),
        _ => None,
    }
}

enum UiMessage {
    Stack(StackEvent),
    InputPreview(PathBuf, Result<RgbImage, String>),
    Thumbnail(u64, PathBuf, Result<RgbImage, String>),
    DirectoryScanProgress(u64, usize),
    DirectoryLoaded(u64, PathBuf, Result<Vec<PathBuf>, String>),
}

pub struct StarTrailApp {
    sender: Sender<UiMessage>,
    receiver: Receiver<UiMessage>,
    source_path: String,
    output_path: String,
    output_touched: bool,
    files: Vec<PathBuf>,
    selected_file: Option<PathBuf>,
    loading_directory: Option<PathBuf>,
    loading_selection: Option<PathBuf>,
    loading_entries_examined: usize,
    load_generation: Arc<AtomicU64>,
    thumbnails: HashMap<PathBuf, TextureHandle>,
    thumbnail_errors: HashMap<PathBuf, String>,
    thumbnail_requests: HashSet<PathBuf>,
    thumbnail_sender: Sender<(u64, PathBuf)>,
    thumbnail_generation: Arc<AtomicU64>,
    input_preview: Option<TextureHandle>,
    input_preview_source: Option<RgbImage>,
    preview_pending: bool,
    stack_preview: Option<TextureHandle>,
    active_tab: AppTab,
    section_open_states: BTreeMap<String, bool>,
    limit: String,
    frame_limit_enabled: bool,
    overwrite: bool,
    skip: bool,
    save_steps: bool,
    save_jpg: bool,
    ground_stabilize: bool,
    ground_shear: bool,
    star_stabilize: bool,
    max_rotation: f32,
    motion_width: u32,
    smooth_radius: String,
    brightness_boost: f32,
    brightness_mode: usize,
    brightness_threshold: f32,
    threads: usize,
    memory_limit_mb: usize,
    disable_live_preview: bool,
    video_enabled: bool,
    video_mode: usize,
    video_fps: u32,
    video_width: usize,
    running: bool,
    cancellation: Arc<AtomicBool>,
    progress: Option<ProgressEvent>,
    progress_stage_started_at: Option<Instant>,
    progress_stage_start_current: usize,
    progress_eta: Option<Duration>,
    brightness: Option<BrightnessAnalytics>,
    motion: Option<MotionAnalytics>,
    result: Option<StackResult>,
    logs: Vec<String>,
    status: String,
    status_error: bool,
    center_on_startup: bool,
    show_splash: bool,
    show_about: bool,
    splash_started_at: Instant,
    splash_logo: TextureHandle,
    profile: UserProfile,
    debug_log: Option<std::io::BufWriter<std::fs::File>>,
    profile_dirty: bool,
    last_profile_save: Instant,
    settings_history: Vec<SettingsHistoryItem>,
    pending_settings_history: Option<PendingSettingsHistory>,
    observed_settings: Option<ProcessingSettings>,
    update_check_started: bool,
    update_busy: bool,
    update_rx: Option<Receiver<updater::UpdateEvent>>,
    update_status: String,
    update_available: Option<updater::ReleaseInfo>,
}

impl StarTrailApp {
    pub fn new(
        context: &eframe::CreationContext<'_>,
        skip_splash: bool,
        initial_folder: Option<PathBuf>,
        profile: UserProfile,
        profile_warning: Option<String>,
    ) -> Self {
        context.egui_ctx.set_visuals(egui::Visuals::dark());
        let splash_logo = load_splash_logo(&context.egui_ctx);
        let (sender, receiver) = unbounded();
        let debug_log_result = open_user_debug_log();
        let (debug_log, debug_log_error) = match debug_log_result {
            Ok(log) => (Some(log), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        };
        let (thumbnail_sender, thumbnail_receiver) = unbounded::<(u64, PathBuf)>();
        let thumbnail_generation = Arc::new(AtomicU64::new(0));
        let worker_generation = Arc::clone(&thumbnail_generation);
        let thumbnail_result_sender = sender.clone();
        thread::spawn(move || {
            while let Ok((generation, path)) = thumbnail_receiver.recv() {
                if generation != worker_generation.load(Ordering::Relaxed) {
                    continue;
                }
                let image = decode_thumbnail(&path, 128).map_err(|error| format!("{error:#}"));
                if generation != worker_generation.load(Ordering::Relaxed) {
                    continue;
                }
                if thumbnail_result_sender
                    .send(UiMessage::Thumbnail(generation, path, image))
                    .is_err()
                {
                    break;
                }
            }
        });
        let startup_folder = initial_folder
            .clone()
            .or_else(|| profile.last_folder.clone());
        let same_saved_folder = initial_folder
            .as_ref()
            .map(|folder| profile.last_folder.as_ref() == Some(folder))
            .unwrap_or(true);
        let output_touched = profile.output_touched && same_saved_folder;
        let mut app = Self {
            sender,
            receiver,
            source_path: profile
                .last_folder
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
            output_path: if output_touched {
                profile.output_path.clone()
            } else {
                String::new()
            },
            output_touched,
            files: Vec::new(),
            selected_file: if same_saved_folder {
                profile.last_selected_file.clone()
            } else {
                None
            },
            loading_directory: None,
            loading_selection: None,
            loading_entries_examined: 0,
            load_generation: Arc::new(AtomicU64::new(0)),
            thumbnails: HashMap::new(),
            thumbnail_errors: HashMap::new(),
            thumbnail_requests: HashSet::new(),
            thumbnail_sender,
            thumbnail_generation,
            input_preview: None,
            input_preview_source: None,
            preview_pending: false,
            stack_preview: None,
            active_tab: AppTab::Preview,
            section_open_states: profile.section_open_states.clone(),
            limit: profile.limit.clone(),
            frame_limit_enabled: profile.frame_limit_enabled,
            overwrite: profile.overwrite,
            skip: profile.skip,
            save_steps: profile.save_steps,
            save_jpg: profile.save_jpg,
            ground_stabilize: profile.ground_stabilize,
            ground_shear: profile.ground_shear,
            star_stabilize: profile.star_stabilize,
            max_rotation: profile.max_rotation,
            motion_width: profile.motion_width,
            smooth_radius: profile.smooth_radius.clone(),
            brightness_boost: profile.brightness_boost,
            brightness_mode: profile.brightness_mode,
            brightness_threshold: profile.brightness_threshold,
            threads: profile.threads.max(1),
            memory_limit_mb: profile.memory_limit_mb.max(1),
            disable_live_preview: profile.disable_live_preview,
            video_enabled: profile.video_enabled,
            video_mode: profile.video_mode,
            video_fps: profile.video_fps.max(1),
            video_width: profile.video_width,
            running: false,
            cancellation: Arc::new(AtomicBool::new(false)),
            progress: None,
            progress_stage_started_at: None,
            progress_stage_start_current: 0,
            progress_eta: None,
            brightness: None,
            motion: None,
            result: None,
            logs: Vec::new(),
            status: "Choose an image folder or drop one here to get started.".into(),
            status_error: false,
            center_on_startup: profile.window_pos.is_none(),
            show_splash: !skip_splash,
            show_about: false,
            splash_started_at: Instant::now(),
            splash_logo,
            profile,
            debug_log,
            profile_dirty: false,
            last_profile_save: Instant::now(),
            settings_history: Vec::new(),
            pending_settings_history: None,
            observed_settings: None,
            update_check_started: false,
            update_busy: false,
            update_rx: None,
            update_status: String::new(),
            update_available: None,
        };
        app.observed_settings = Some(app.processing_settings());
        if let Some(folder) = startup_folder {
            if folder.is_dir() {
                app.load_directory(&folder);
            } else {
                app.selected_file = None;
                app.input_preview_source = None;
                app.preview_pending = false;
                app.set_status(
                    format!(
                        "Could not open folder: {} is not a directory.",
                        folder.display()
                    ),
                    true,
                );
            }
        }
        if let Some(warning) = profile_warning {
            app.log(format!("Profile warning: {warning}"));
            if !app.status_error {
                app.set_status(warning, true);
            }
        }
        if let Some(error) = debug_log_error {
            eprintln!("Could not open StarStacker debug log: {error}");
            app.set_status(format!("Could not open debug log: {error}"), true);
        } else {
            app.log("StarStacker started.".into());
        }
        app
    }

    fn render_splash(&mut self, root_ui: &mut egui::Ui) {
        const MIN_DURATION: Duration = Duration::from_millis(1250);
        const ALLOW_DISMISS_AFTER: Duration = Duration::from_millis(350);

        let context = root_ui.ctx().clone();
        let elapsed = self.splash_started_at.elapsed();
        let dismiss_requested = context.input(|input| {
            input.pointer.any_pressed()
                || input.key_pressed(egui::Key::Space)
                || input.key_pressed(egui::Key::Enter)
                || input.key_pressed(egui::Key::Escape)
        });
        if elapsed >= MIN_DURATION || (elapsed >= ALLOW_DISMISS_AFTER && dismiss_requested) {
            self.show_splash = false;
            return;
        }

        context.request_repaint_after(Duration::from_millis(16));
        let progress = (elapsed.as_secs_f32() / MIN_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        let stage = if progress < 0.4 {
            "Preparing the native RAW processing pipeline..."
        } else if progress < 0.8 {
            "Setting up the star-trail stacking workspace..."
        } else {
            "Ready — opening StarStacker"
        };

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::from_rgb(12, 15, 23)))
            .show(root_ui, |ui| {
                let available = ui.available_rect_before_wrap();
                let center = available.center();

                ui.painter().circle_filled(
                    center - egui::vec2(0.0, 42.0),
                    150.0,
                    Color32::from_rgba_unmultiplied(56, 189, 248, 18),
                );

                let card_size =
                    egui::vec2(available.width().min(470.0), available.height().min(350.0));
                let card_rect = egui::Rect::from_center_size(center, card_size);
                ui.painter().rect_filled(
                    card_rect,
                    egui::CornerRadius::same(18),
                    Color32::from_rgb(19, 24, 36),
                );
                ui.painter().rect_stroke(
                    card_rect,
                    egui::CornerRadius::same(18),
                    Stroke::new(1.2, Color32::from_rgb(45, 58, 82)),
                    egui::StrokeKind::Inside,
                );

                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(card_rect.shrink(24.0)),
                    |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(2.0);
                            ui.image((self.splash_logo.id(), egui::Vec2::splat(88.0)));
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("RawSuite - StarStacker")
                                    .size(27.0)
                                    .strong()
                                    .color(Color32::from_rgb(241, 245, 249)),
                            );
                            ui.label(
                                RichText::new("Native RAW star-trail stacking")
                                    .size(13.0)
                                    .color(Color32::from_rgb(148, 163, 184)),
                            );
                            ui.add_space(20.0);
                            ui.label(RichText::new(stage).size(12.0).weak());
                            ui.add_space(8.0);
                            ui.add(
                                egui::ProgressBar::new(progress)
                                    .desired_width(300.0)
                                    .show_percentage(),
                            );
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new("Click or press Space, Enter, or Esc to continue")
                                    .size(11.0)
                                    .color(Color32::from_rgb(130, 142, 160)),
                            );
                        });
                    },
                );
            });
    }

    fn load_directory(&mut self, directory: &Path) {
        let generation = self.load_generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.thumbnail_generation.fetch_add(1, Ordering::Relaxed);
        self.thumbnails.clear();
        self.thumbnail_errors.clear();
        self.thumbnail_requests.clear();
        self.source_path = directory.display().to_string();
        self.loading_directory = Some(directory.to_path_buf());
        self.loading_selection = self.selected_file.take();
        self.loading_entries_examined = 0;
        self.files.clear();
        self.selected_file = None;
        self.input_preview = None;
        self.input_preview_source = None;
        self.preview_pending = false;
        self.stack_preview = None;
        self.result = None;
        self.brightness = None;
        self.motion = None;
        self.logs.clear();
        self.active_tab = AppTab::Preview;
        self.set_status(
            format!("Loading images from {}…", directory.display()),
            false,
        );
        self.log(format!("Loading image folder: {}", directory.display()));

        let directory = directory.to_path_buf();
        let sender = self.sender.clone();
        thread::spawn(move || {
            let progress_sender = sender.clone();
            let result = scan_directory(&directory, |examined| {
                let _ =
                    progress_sender.send(UiMessage::DirectoryScanProgress(generation, examined));
            });
            let _ = sender.send(UiMessage::DirectoryLoaded(generation, directory, result));
        });
    }

    fn update_default_output(&mut self) {
        let source = PathBuf::from(&self.source_path);
        if source.is_dir() {
            let limit = if self.frame_limit_enabled {
                self.limit.trim().parse::<usize>().unwrap_or(0)
            } else {
                0
            };
            let output = default_output_path_with_limit(&source, limit);
            self.output_path = output.display().to_string();
        }
    }

    fn section_is_open(&self, key: &str) -> bool {
        self.section_open_states.get(key).copied().unwrap_or(true)
    }

    fn sync_section_open_state(
        &mut self,
        context: &egui::Context,
        header_id: egui::Id,
        key: &str,
        fallback: bool,
    ) {
        let is_open = egui::collapsing_header::CollapsingState::load(context, header_id)
            .map(|state| state.is_open())
            .unwrap_or(fallback);
        self.section_open_states.insert(key.to_string(), is_open);
    }

    fn profile_snapshot(&self, context: &egui::Context) -> UserProfile {
        let mut profile = self.profile.clone();
        context.input(|input| {
            let viewport = input.viewport();
            if let Some(maximized) = viewport.maximized {
                profile.maximized = maximized;
            }
            if !profile.maximized {
                if let Some(inner) = viewport.inner_rect {
                    if inner.width() >= 300.0 && inner.height() >= 200.0 {
                        profile.window_size = [inner.width(), inner.height()];
                    }
                }
                if let Some(outer) = viewport.outer_rect {
                    profile.window_pos = Some([outer.min.x, outer.min.y]);
                }
            }
        });
        profile.last_folder = if self.source_path.trim().is_empty() {
            None
        } else {
            Some(PathBuf::from(self.source_path.trim()))
        };
        profile.last_selected_file = self.selected_file.clone();
        profile.output_path = self.output_path.clone();
        profile.output_touched = self.output_touched;
        profile.limit = self.limit.clone();
        profile.frame_limit_enabled = self.frame_limit_enabled;
        profile.overwrite = self.overwrite;
        profile.skip = self.skip;
        profile.save_steps = self.save_steps;
        profile.save_jpg = self.save_jpg;
        profile.ground_stabilize = self.ground_stabilize;
        profile.ground_shear = self.ground_shear;
        profile.star_stabilize = self.star_stabilize;
        profile.max_rotation = self.max_rotation;
        profile.motion_width = self.motion_width;
        profile.smooth_radius = self.smooth_radius.clone();
        profile.brightness_boost = self.brightness_boost;
        profile.brightness_mode = self.brightness_mode;
        profile.brightness_threshold = self.brightness_threshold;
        profile.threads = self.threads;
        profile.memory_limit_mb = self.memory_limit_mb;
        profile.disable_live_preview = self.disable_live_preview;
        profile.video_enabled = self.video_enabled;
        profile.video_mode = self.video_mode;
        profile.video_fps = self.video_fps;
        profile.video_width = self.video_width;
        profile.active_tab = self.active_tab.profile_index();
        profile.section_open_states = self.section_open_states.clone();
        profile
    }

    fn processing_settings(&self) -> ProcessingSettings {
        ProcessingSettings {
            limit: self.limit.clone(),
            frame_limit_enabled: self.frame_limit_enabled,
            overwrite: self.overwrite,
            skip: self.skip,
            save_steps: self.save_steps,
            save_jpg: self.save_jpg,
            ground_stabilize: self.ground_stabilize,
            ground_shear: self.ground_shear,
            star_stabilize: self.star_stabilize,
            max_rotation: self.max_rotation,
            motion_width: self.motion_width,
            smooth_radius: self.smooth_radius.clone(),
            brightness_boost: self.brightness_boost,
            brightness_mode: self.brightness_mode,
            brightness_threshold: self.brightness_threshold,
            threads: self.threads,
            memory_limit_mb: self.memory_limit_mb,
            disable_live_preview: self.disable_live_preview,
            video_enabled: self.video_enabled,
            video_mode: self.video_mode,
            video_fps: self.video_fps,
            video_width: self.video_width,
        }
    }

    fn restore_processing_settings(
        &mut self,
        settings: ProcessingSettings,
        context: &egui::Context,
        update_output: bool,
    ) {
        self.limit = settings.limit;
        self.frame_limit_enabled = settings.frame_limit_enabled;
        self.overwrite = settings.overwrite;
        self.skip = settings.skip;
        self.save_steps = settings.save_steps;
        self.save_jpg = settings.save_jpg;
        self.ground_stabilize = settings.ground_stabilize;
        self.ground_shear = settings.ground_shear;
        self.star_stabilize = settings.star_stabilize;
        self.max_rotation = settings.max_rotation;
        self.motion_width = settings.motion_width;
        self.smooth_radius = settings.smooth_radius;
        self.brightness_boost = settings.brightness_boost;
        self.brightness_mode = settings.brightness_mode;
        self.brightness_threshold = settings.brightness_threshold;
        self.threads = settings.threads;
        self.memory_limit_mb = settings.memory_limit_mb;
        self.disable_live_preview = settings.disable_live_preview;
        self.video_enabled = settings.video_enabled;
        self.video_mode = settings.video_mode;
        self.video_fps = settings.video_fps;
        self.video_width = settings.video_width;
        if update_output && !self.output_touched {
            self.update_default_output();
        }
        self.refresh_input_preview(context);
    }

    fn reset_settings(&mut self, context: &egui::Context) {
        self.restore_processing_settings(
            ProcessingSettings::from_profile(&UserProfile::default()),
            context,
            false,
        );
        self.set_status(
            "Settings reset; input/output paths, selected image, and window layout were preserved."
                .into(),
            false,
        );
    }

    fn can_undo_settings(&self) -> bool {
        self.pending_settings_history.is_some() || !self.settings_history.is_empty()
    }

    fn undo_setting_change(&mut self, context: &egui::Context) {
        let previous = self
            .pending_settings_history
            .take()
            .map(|pending| (pending.before, pending.summary))
            .or_else(|| {
                self.settings_history
                    .pop()
                    .map(|item| (item.before, item.summary))
            });
        if let Some((settings, summary)) = previous {
            self.restore_processing_settings(settings, context, true);
            self.observed_settings = Some(self.processing_settings());
            self.set_status(format!("Undid: {summary}"), false);
        } else {
            self.set_status("There are no setting changes to undo.".into(), false);
        }
    }

    fn update_settings_history(&mut self, context: &egui::Context) {
        let current = self.processing_settings();
        if let Some(previous) = &self.observed_settings {
            if previous != &current {
                let before = self
                    .pending_settings_history
                    .as_ref()
                    .map(|pending| pending.before.clone())
                    .unwrap_or_else(|| previous.clone());
                if before == current {
                    self.pending_settings_history = None;
                } else {
                    self.pending_settings_history = Some(PendingSettingsHistory {
                        summary: settings_change_summary(&before, &current),
                        before,
                        changed_at: Instant::now(),
                    });
                }
            }
        }
        self.observed_settings = Some(current);

        if let Some(pending) = &self.pending_settings_history {
            let remaining = SETTINGS_HISTORY_IDLE.saturating_sub(pending.changed_at.elapsed());
            if !remaining.is_zero() {
                context.request_repaint_after(remaining);
            }
        }
        if self
            .pending_settings_history
            .as_ref()
            .is_some_and(|pending| pending.changed_at.elapsed() >= SETTINGS_HISTORY_IDLE)
        {
            if let Some(pending) = self.pending_settings_history.take() {
                if self.settings_history.len() == SETTINGS_HISTORY_LIMIT {
                    self.settings_history.remove(0);
                }
                self.settings_history.push(SettingsHistoryItem {
                    before: pending.before,
                    summary: pending.summary,
                    time: chrono::Local::now().format("%H:%M:%S").to_string(),
                });
            }
        }
    }

    fn sync_user_profile(&mut self, context: &egui::Context, force_save: bool) {
        let next = self.profile_snapshot(context);
        if next != self.profile {
            self.profile = next;
            self.profile_dirty = true;
        }
        if force_save
            || (self.profile_dirty && self.last_profile_save.elapsed() >= Duration::from_secs(2))
        {
            match save_user_profile(&self.profile) {
                Ok(()) => self.profile_dirty = false,
                Err(error) => {
                    self.set_status(format!("Could not save user profile: {error:#}"), true);
                }
            }
            self.last_profile_save = Instant::now();
        }
    }

    fn request_preview(&mut self, path: PathBuf) {
        self.input_preview = None;
        self.input_preview_source = None;
        self.preview_pending = true;
        let sender = self.sender.clone();
        thread::spawn(move || {
            let image = decode_thumbnail(&path, 1600).map_err(|error| format!("{error:#}"));
            let _ = sender.send(UiMessage::InputPreview(path, image));
        });
    }

    fn refresh_input_preview(&mut self, context: &egui::Context) {
        if let Some(source) = &self.input_preview_source {
            let mut image = source.clone();
            apply_brightness_boost(&mut image, self.brightness_boost);
            self.input_preview = Some(upload_texture(context, "input-preview", &image));
        }
    }

    fn request_thumbnail(&mut self, path: &Path) {
        if self.thumbnail_requests.insert(path.to_path_buf()) {
            let generation = self.thumbnail_generation.load(Ordering::Relaxed);
            if self
                .thumbnail_sender
                .send((generation, path.to_path_buf()))
                .is_err()
            {
                self.thumbnail_requests.remove(path);
                self.set_status("Thumbnail worker is unavailable.".into(), true);
            }
        }
    }

    fn choose_source_folder(&mut self) {
        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
            self.output_touched = false;
            self.load_directory(&folder);
        }
    }

    fn choose_output_file(&mut self) {
        let default_name = Path::new(&self.output_path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(default_name)
            .add_filter("JPEG image", &["jpg", "jpeg"])
            .save_file()
        {
            self.output_path = path.display().to_string();
            self.output_touched = true;
        }
    }

    fn start_processing(&mut self) {
        if self.running {
            return;
        }
        let input_dir = PathBuf::from(self.source_path.trim());
        if !input_dir.is_dir() {
            self.set_status("Choose a valid input folder first.".into(), true);
            return;
        }
        let output_template = PathBuf::from(self.output_path.trim());
        if output_template.as_os_str().is_empty() {
            self.set_status("Choose an output image file path.".into(), true);
            return;
        }
        let output_path = resolve_output_path_variables(&input_dir, &output_template);
        if output_path.is_dir() {
            self.set_status("Choose an output image file path.".into(), true);
            return;
        }
        let limit = match parse_frame_limit(self.frame_limit_enabled, &self.limit) {
            Ok(limit) => limit,
            Err(error) => {
                self.set_status(error.into(), true);
                return;
            }
        };
        let smooth_radius = if self.smooth_radius.trim().eq_ignore_ascii_case("auto")
            || self.smooth_radius.trim().is_empty()
        {
            None
        } else {
            match self.smooth_radius.trim().parse::<usize>() {
                Ok(radius) => Some(radius),
                Err(_) => {
                    self.set_status("Smoothing radius must be a number or Auto.".into(), true);
                    return;
                }
            }
        };
        let brightness_limit = match self.brightness_mode {
            0 => BrightnessLimit::Auto,
            1 => BrightnessLimit::Disabled,
            _ => BrightnessLimit::Threshold(self.brightness_threshold),
        };
        let video_mode = self.video_enabled.then_some(if self.video_mode == 0 {
            VideoMode::Trail
        } else {
            VideoMode::NoTrail
        });
        let options = StackOptions {
            input_dir,
            output_path,
            limit,
            live_preview: !self.disable_live_preview,
            overwrite: self.overwrite,
            skip: self.skip,
            save_jpg: self.save_jpg,
            save_steps: self.save_steps,
            brightness_limit,
            brightness_boost: self.brightness_boost,
            threads: self.threads.max(1),
            memory_limit_mb: self.memory_limit_mb.max(1),
            star_stabilize: self.star_stabilize,
            ground_stabilize: self.ground_stabilize,
            ground_shear: self.ground_shear,
            smooth_radius,
            max_rotation_degrees: self.max_rotation,
            motion_width: self.motion_width,
            video_mode,
            video_fps: self.video_fps.max(1),
            video_width: self.video_width as u32,
        };
        self.cancellation.store(false, Ordering::Relaxed);
        self.running = true;
        self.progress = None;
        self.progress_stage_started_at = None;
        self.progress_stage_start_current = 0;
        self.progress_eta = None;
        self.result = None;
        self.stack_preview = None;
        self.logs.clear();
        self.active_tab = AppTab::Preview;
        self.log(format!(
            "Starting stack of {} source images.",
            self.files.len()
        ));

        let cancellation = Arc::clone(&self.cancellation);
        let sender = self.sender.clone();
        thread::spawn(move || {
            let callback = |event| {
                let _ = sender.send(UiMessage::Stack(event));
            };
            match run_stack(&options, &cancellation, &callback) {
                Ok(Some(result)) => {
                    let _ = sender.send(UiMessage::Stack(StackEvent::Finished(result)));
                }
                Ok(None) => {
                    let _ = sender.send(UiMessage::Stack(StackEvent::Cancelled));
                }
                Err(error) => {
                    let _ = sender.send(UiMessage::Stack(StackEvent::Failed(format!("{error:#}"))));
                }
            }
        });
    }

    fn cancel_processing(&mut self) {
        self.cancellation.store(true, Ordering::Relaxed);
        self.set_status(
            "Cancellation requested. Finishing the current frame…".into(),
            false,
        );
    }

    fn poll_messages(&mut self, context: &egui::Context) {
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                UiMessage::InputPreview(path, image) => {
                    if self.selected_file.as_ref() == Some(&path) {
                        self.preview_pending = false;
                        match image {
                            Ok(image) => {
                                self.input_preview_source = Some(image);
                                self.refresh_input_preview(context);
                            }
                            Err(error) => {
                                self.set_status(format!("Preview failed: {error}"), true);
                                self.log(format!("Preview failed for {}: {error}", path.display()));
                            }
                        }
                    }
                }
                UiMessage::Thumbnail(generation, path, image) => {
                    if generation == self.thumbnail_generation.load(Ordering::Relaxed) {
                        match image {
                            Ok(image) => {
                                self.thumbnails.insert(
                                    path,
                                    upload_texture(context, "sequence-thumbnail", &image),
                                );
                            }
                            Err(error) => {
                                self.log(format!(
                                    "Thumbnail failed for {}: {error}",
                                    path.display()
                                ));
                                self.thumbnail_errors.insert(path, error);
                            }
                        }
                    }
                }
                UiMessage::DirectoryScanProgress(generation, examined) => {
                    if generation == self.load_generation.load(Ordering::Relaxed) {
                        self.loading_entries_examined = examined;
                        self.set_status(
                            format!("Scanning folder… {examined} entries checked."),
                            false,
                        );
                    }
                }
                UiMessage::DirectoryLoaded(generation, directory, result) => {
                    if generation == self.load_generation.load(Ordering::Relaxed) {
                        self.loading_directory = None;
                        match result {
                            Ok(files) => {
                                self.files = files;
                                self.selected_file = self
                                    .loading_selection
                                    .take()
                                    .filter(|path| self.files.contains(path))
                                    .or_else(|| self.files.first().cloned());
                                if self.files.is_empty() {
                                    self.set_status(
                                        "No supported images found in this folder.".into(),
                                        true,
                                    );
                                    self.log(format!(
                                        "No supported images found in {}",
                                        directory.display()
                                    ));
                                } else {
                                    self.set_status(
                                        format!("Loaded {} images.", self.files.len()),
                                        false,
                                    );
                                    self.log(format!(
                                        "Loaded {} images from {}",
                                        self.files.len(),
                                        directory.display()
                                    ));
                                    if !self.output_touched {
                                        self.update_default_output();
                                    }
                                    if let Some(path) = self.selected_file.clone() {
                                        self.request_preview(path);
                                    }
                                }
                            }
                            Err(error) => {
                                self.loading_selection = None;
                                self.files.clear();
                                self.selected_file = None;
                                self.set_status(format!("Could not load folder: {error}"), true);
                                self.log(format!(
                                    "Could not load folder {}: {error}",
                                    directory.display()
                                ));
                            }
                        }
                    }
                }
                UiMessage::Stack(StackEvent::Progress(progress)) => {
                    self.status = progress.message.clone();
                    self.status_error = false;
                    if let Some(analytics) = progress.brightness.clone() {
                        self.brightness = Some(analytics);
                    }
                    if let Some(analytics) = progress.motion.clone() {
                        self.motion = Some(analytics);
                    }
                    let stage_changed = self
                        .progress
                        .as_ref()
                        .map(|previous| previous.stage != progress.stage)
                        .unwrap_or(true);
                    if stage_changed {
                        self.log(format!("--- {:?} ---", progress.stage));
                        self.progress_stage_started_at = Some(Instant::now());
                        self.progress_stage_start_current = progress.current;
                        self.progress_eta = None;
                        if let Some(tab) = tab_for_stage_start(
                            progress.stage,
                            self.brightness_mode != 1,
                            self.ground_stabilize || self.star_stabilize,
                        ) {
                            self.active_tab = tab;
                        }
                    } else if let Some(started_at) = self.progress_stage_started_at {
                        self.progress_eta = estimate_stage_remaining(
                            started_at.elapsed(),
                            progress
                                .current
                                .saturating_sub(self.progress_stage_start_current),
                            progress.total.saturating_sub(progress.current),
                        );
                    }
                    self.log(progress.message.clone());
                    self.progress = Some(progress);
                }
                UiMessage::Stack(StackEvent::Preview(image)) => {
                    self.stack_preview = Some(upload_texture(context, "stack-preview", &image));
                }
                UiMessage::Stack(StackEvent::Finished(result)) => {
                    self.running = false;
                    self.log(format!(
                        "Finished: {} ({} × {})",
                        result.output_path.display(),
                        result.width,
                        result.height
                    ));
                    for warning in &result.warnings {
                        self.log(format!("Warning: {warning}"));
                    }
                    self.status = if result.skipped {
                        format!("Skipped existing output: {}", result.output_path.display())
                    } else {
                        format!("Saved output: {}", result.output_path.display())
                    };
                    self.status_error = false;
                    if self.output_touched {
                        self.output_path = result.output_path.display().to_string();
                    }
                    self.result = Some(result);
                    self.active_tab = AppTab::Output;
                }
                UiMessage::Stack(StackEvent::Failed(error)) => {
                    self.running = false;
                    self.set_status(format!("Processing failed: {error}"), true);
                    self.log(format!("Error: {error}"));
                }
                UiMessage::Stack(StackEvent::Cancelled) => {
                    self.running = false;
                    self.set_status("Processing cancelled.".into(), false);
                    self.log("Processing cancelled.".into());
                }
            }
        }
    }

    fn set_status(&mut self, status: String, is_error: bool) {
        self.status = status;
        self.status_error = is_error;
    }

    fn log(&mut self, message: String) {
        self.logs.push(message.clone());
        if self.logs.len() > 1500 {
            self.logs.drain(..500);
        }
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let write_error = self.debug_log.as_mut().and_then(|log| {
            writeln!(log, "[{timestamp}] {message}")
                .and_then(|()| log.flush())
                .err()
        });
        if let Some(error) = write_error {
            self.debug_log = None;
            eprintln!("Could not write StarStacker debug log: {error}");
            self.set_status(format!("Could not write debug log: {error}"), true);
        }
    }

    fn draw_controls(&mut self, root_ui: &mut egui::Ui) {
        let context = root_ui.ctx().clone();
        egui::Panel::left("controls")
            .resizable(true)
            .default_size(345.0)
            .min_size(290.0)
            .max_size(500.0)
            .show(root_ui, |ui| {
                ui.heading(RichText::new("Sequence").color(Color32::from_rgb(90, 210, 220)));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.source_path)
                            .hint_text("Image folder")
                            .desired_width(190.0),
                    );
                    if ui.button("Browse").clicked() {
                        self.choose_source_folder();
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Load folder").clicked() {
                        let directory = PathBuf::from(self.source_path.trim());
                        self.output_touched = false;
                        self.load_directory(&directory);
                    }
                    ui.label(format!("{} images", self.files.len()));
                });
                ui.horizontal(|ui| {
                    let enabled_changed =
                        ui.checkbox(&mut self.frame_limit_enabled, "Limit frames")
                            .changed();
                    let limit_changed = if self.frame_limit_enabled {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.limit)
                                .hint_text("Frame count")
                                .desired_width(85.0),
                        )
                        .changed()
                    } else {
                        ui.label("All frames");
                        false
                    };
                    if (enabled_changed || limit_changed) && !self.output_touched {
                        self.update_default_output();
                    }
                });
                ui.add_space(10.0);

                let action_footer_height = if self.running { 100.0 } else { 52.0 };
                let settings_scroll_height =
                    (ui.available_height() - action_footer_height).max(0.0);
                egui::ScrollArea::vertical()
                    .id_salt("settings-scroll")
                    .max_height(settings_scroll_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("Reset settings").clicked() {
                                self.reset_settings(&context);
                            }
                            if ui
                                .add_enabled(
                                    self.can_undo_settings(),
                                    egui::Button::new("Undo (Ctrl+Z)"),
                                )
                                .clicked()
                            {
                                self.undo_setting_change(&context);
                            }
                        });
                        ui.label(
                            "Reset keeps paths, the selected image, and window layout.",
                        );

                        let integration_open = self.section_is_open("integration");
                        let integration_header = egui::CollapsingHeader::new(
                            "Software Updates",
                        )
                        .id_salt(("starstacker-section", "integration"))
                        .default_open(integration_open)
                        .show(ui, |ui| {
                            if ui
                                .checkbox(
                                    &mut self.profile.auto_check_updates,
                                    "Automatically check for updates at startup",
                                )
                                .on_hover_text(
                                    "Checks GitHub Releases at most once a day and notifies you when a newer version is available. Downloads only happen when you click below.",
                                )
                                .changed()
                            {
                                self.profile_dirty = true;
                            }
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(
                                        !self.update_busy,
                                        egui::Button::new("Check for updates now"),
                                    )
                                    .clicked()
                                {
                                    self.start_update_check(Some(ui.ctx().clone()));
                                }
                                if self.update_available.is_some()
                                    && ui
                                        .add_enabled(
                                            !self.update_busy,
                                            egui::Button::new("Download & install update"),
                                        )
                                        .clicked()
                                {
                                    self.start_update_download(Some(ui.ctx().clone()));
                                }
                            });
                            if !self.update_status.is_empty() {
                                ui.label(RichText::new(&self.update_status).weak());
                            }
                        });
                        self.sync_section_open_state(
                            &context,
                            integration_header.header_response.id,
                            "integration",
                            integration_open,
                        );

                        let output_open = self.section_is_open("output");
                        let output_header = egui::CollapsingHeader::new("Output")
                            .id_salt(("starstacker-section", "output"))
                            .default_open(output_open)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.output_path)
                                            .hint_text("Output .jpg ({source}, {parent}, {folder})")
                                            .desired_width(195.0),
                                    )
                                    .changed()
                                    .then(|| self.output_touched = true);
                                    if ui.button("Save as…").clicked() {
                                        self.choose_output_file();
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut self.overwrite, "Overwrite");
                                    ui.checkbox(&mut self.skip, "Skip if exists");
                                });
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut self.save_steps, "Save steps");
                                    ui.checkbox(&mut self.save_jpg, "Export frames");
                                });
                            });
                        self.sync_section_open_state(
                            &context,
                            output_header.header_response.id,
                            "output",
                            output_open,
                        );

                        let stabilization_open = self.section_is_open("stabilization");
                        let stabilization_header = egui::CollapsingHeader::new("Stabilization")
                            .id_salt(("starstacker-section", "stabilization"))
                            .default_open(stabilization_open)
                            .show(ui, |ui| {
                                let ground_changed = ui
                                    .checkbox(&mut self.ground_stabilize, "Ground stabilization")
                                    .changed();
                                ui.checkbox(&mut self.ground_shear, "Minor shear correction");
                                let star_changed = ui
                                    .checkbox(
                                        &mut self.star_stabilize,
                                        "Star tracking stabilization",
                                    )
                                    .changed();
                                if ground_changed || star_changed {
                                    self.update_default_output();
                                }
                                ui.add(
                                    egui::Slider::new(&mut self.max_rotation, 0.0..=10.0)
                                        .text("Max rotation °"),
                                );
                                ui.add(
                                    egui::Slider::new(&mut self.motion_width, 256..=3000)
                                        .text("Motion width"),
                                );
                                let mut automatic_smoothing =
                                    self.smooth_radius.trim().eq_ignore_ascii_case("auto")
                                        || self.smooth_radius.trim().is_empty();
                                if ui
                                    .checkbox(
                                        &mut automatic_smoothing,
                                        "Automatic stabilization smoothness",
                                    )
                                    .changed()
                                {
                                    self.smooth_radius = if automatic_smoothing {
                                        "Auto".into()
                                    } else {
                                        "20".into()
                                    };
                                }
                                if automatic_smoothing {
                                    ui.label(format!(
                                        "Automatic radius: {} frames",
                                        self.files.len().max(20)
                                    ));
                                } else {
                                    let parsed_radius = self.smooth_radius.trim().parse::<usize>();
                                    let mut radius = parsed_radius.as_ref().copied().unwrap_or(20);
                                    if parsed_radius.is_err() {
                                        self.smooth_radius = radius.to_string();
                                    }
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut radius)
                                                .range(0..=usize::MAX)
                                                .prefix("Radius: ")
                                                .suffix(" frames"),
                                        )
                                        .changed()
                                    {
                                        self.smooth_radius = radius.to_string();
                                    }
                                }
                                ui.label(
                                    "Higher radii smooth across more frames; 0 disables smoothing.",
                                );
                            });
                        self.sync_section_open_state(
                            &context,
                            stabilization_header.header_response.id,
                            "stabilization",
                            stabilization_open,
                        );

                        let brightness_open = self.section_is_open("brightness");
                        let brightness_header =
                            egui::CollapsingHeader::new("Brightness and filtering")
                                .id_salt(("starstacker-section", "brightness"))
                                .default_open(brightness_open)
                                .show(ui, |ui| {
                                    if ui
                                        .add(
                                            egui::Slider::new(
                                                &mut self.brightness_boost,
                                                0.5..=3.0,
                                            )
                                            .text("Brightness boost"),
                                        )
                                        .changed()
                                    {
                                        self.refresh_input_preview(&context);
                                    }
                                    ui.label("The selected image preview updates with this boost.");
                                    egui::ComboBox::from_id_salt("brightness-mode")
                                        .selected_text(match self.brightness_mode {
                                            0 => "Automatic cutoff",
                                            1 => "Disabled",
                                            _ => "Manual cutoff",
                                        })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut self.brightness_mode,
                                                0,
                                                "Automatic cutoff",
                                            );
                                            ui.selectable_value(
                                                &mut self.brightness_mode,
                                                1,
                                                "Disabled",
                                            );
                                            ui.selectable_value(
                                                &mut self.brightness_mode,
                                                2,
                                                "Manual cutoff",
                                            );
                                        });
                                    if self.brightness_mode == 2 {
                                        ui.add(
                                            egui::Slider::new(
                                                &mut self.brightness_threshold,
                                                0.1..=1.0,
                                            )
                                            .text("Mean brightness limit"),
                                        );
                                    }
                                });
                        self.sync_section_open_state(
                            &context,
                            brightness_header.header_response.id,
                            "brightness",
                            brightness_open,
                        );

                        let video_open = self.section_is_open("video");
                        let video_header = egui::CollapsingHeader::new("Video export")
                            .id_salt(("starstacker-section", "video"))
                            .default_open(video_open)
                            .show(ui, |ui| {
                                ui.checkbox(&mut self.video_enabled, "Create MP4");
                                if self.video_enabled {
                                    egui::ComboBox::from_id_salt("video-mode")
                                        .selected_text(if self.video_mode == 0 {
                                            "Growing trail"
                                        } else {
                                            "Stabilized sequence"
                                        })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut self.video_mode,
                                                0,
                                                "Growing trail",
                                            );
                                            ui.selectable_value(
                                                &mut self.video_mode,
                                                1,
                                                "Stabilized sequence",
                                            );
                                        });
                                    ui.add(
                                        egui::Slider::new(&mut self.video_fps, 1..=60).text("FPS"),
                                    );
                                    egui::ComboBox::from_id_salt("video-width")
                                        .selected_text(match self.video_width {
                                            1920 => "1080p",
                                            0 => "Original size",
                                            _ => "4K",
                                        })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut self.video_width, 3840, "4K");
                                            ui.selectable_value(
                                                &mut self.video_width,
                                                1920,
                                                "1080p",
                                            );
                                            ui.selectable_value(
                                                &mut self.video_width,
                                                0,
                                                "Original size",
                                            );
                                        });
                                }
                            });
                        self.sync_section_open_state(
                            &context,
                            video_header.header_response.id,
                            "video",
                            video_open,
                        );

                        let performance_open = self.section_is_open("performance");
                        let performance_header = egui::CollapsingHeader::new("Performance")
                            .id_salt(("starstacker-section", "performance"))
                            .default_open(performance_open)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Slider::new(&mut self.threads, 1..=128)
                                        .text("Worker threads"),
                                );
                                ui.label("Large RAW batches are memory-bounded automatically.");
                                ui.add(
                                    egui::Slider::new(&mut self.memory_limit_mb, 64..=16384)
                                        .text("Estimated memory limit")
                                        .suffix(" MiB"),
                                );
                                ui.checkbox(
                                    &mut self.disable_live_preview,
                                    "Disable live previews",
                                )
                                .on_hover_text(
                                    "Skip live stack preview updates to reduce processing overhead.",
                                );
                            });
                        self.sync_section_open_state(
                            &context,
                            performance_header.header_response.id,
                            "performance",
                            performance_open,
                        );

                        let history_open = self.section_is_open("history");
                        let history_header = egui::CollapsingHeader::new(format!(
                            "Settings history ({}/{})",
                            self.settings_history.len()
                                + usize::from(self.pending_settings_history.is_some()),
                            SETTINGS_HISTORY_LIMIT
                        ))
                        .id_salt(("starstacker-section", "history"))
                        .default_open(history_open)
                        .show(ui, |ui| {
                            if let Some(pending) = &self.pending_settings_history {
                                ui.label(
                                    RichText::new(format!("Pending · {}", pending.summary))
                                        .weak(),
                                );
                            }
                            if self.settings_history.is_empty()
                                && self.pending_settings_history.is_none()
                            {
                                ui.label("Setting changes will appear here.");
                            }
                            for item in self.settings_history.iter().rev() {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(&item.time).weak().monospace());
                                    ui.label(&item.summary);
                                });
                            }
                        });
                        self.sync_section_open_state(
                            &context,
                            history_header.header_response.id,
                            "history",
                            history_open,
                        );
                    });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if self.running {
                        if ui
                            .add_sized(
                                [ui.available_width(), 42.0],
                                egui::Button::new("Cancel processing"),
                            )
                            .clicked()
                        {
                            self.cancel_processing();
                        }
                    } else if ui
                        .add_sized(
                            [ui.available_width(), 42.0],
                            egui::Button::new(RichText::new("Start stacking").strong()),
                        )
                        .clicked()
                    {
                        self.start_processing();
                    }
                });
                if self.running {
                    if let Some(progress) = &self.progress {
                        ui.add_space(4.0);
                        let fraction = if progress.total > 0 {
                            progress.current as f32 / progress.total as f32
                        } else {
                            0.0
                        };
                        ui.horizontal(|ui| {
                            let bar_width = (ui.available_width() - 78.0).max(80.0);
                            ui.add(
                                egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
                                    .desired_width(bar_width)
                                    .show_percentage(),
                            );
                            let eta = self
                                .progress_eta
                                .map(format_eta)
                                .unwrap_or_else(|| "--:--".into());
                            ui.label(format!("ETA {eta}"));
                        });
                        ui.label(format!("{:?}: {}", progress.stage, progress.message));
                    }
                }
            });
    }

    fn draw_main(&mut self, root_ui: &mut egui::Ui) {
        egui::CentralPanel::default().show(root_ui, |ui| {
            if let Some(directory) = &self.loading_directory {
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    ui.spinner();
                    ui.heading("Loading image data");
                    ui.label(directory.display().to_string());
                    ui.label(format!(
                        "{} directory entries checked",
                        self.loading_entries_examined
                    ));
                    ui.add(
                        egui::ProgressBar::new(0.0)
                            .desired_width(280.0)
                            .animate(true),
                    );
                });
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.active_tab, AppTab::Preview, "Preview");
                if self.brightness_mode != 1 {
                    ui.selectable_value(&mut self.active_tab, AppTab::Brightness, "Brightness");
                }
                if self.ground_stabilize || self.star_stabilize {
                    ui.selectable_value(&mut self.active_tab, AppTab::Motion, "Motion");
                }
                ui.selectable_value(&mut self.active_tab, AppTab::Output, "Output");
                ui.selectable_value(&mut self.active_tab, AppTab::Logs, "Logs");
            });
            ui.separator();
            if (self.active_tab == AppTab::Brightness && self.brightness_mode == 1)
                || (self.active_tab == AppTab::Motion
                    && !self.ground_stabilize
                    && !self.star_stabilize)
            {
                self.active_tab = AppTab::Preview;
            }
            match self.active_tab {
                AppTab::Preview => self.draw_preview(ui),
                AppTab::Brightness => self.draw_brightness(ui),
                AppTab::Motion => self.draw_motion(ui),
                AppTab::Output => self.draw_output(ui),
                AppTab::Logs => self.draw_logs(ui),
            }
        });
    }

    fn draw_preview(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Sequence preview");
            if let Some(selected) = &self.selected_file {
                ui.label(
                    RichText::new(selected.file_name().unwrap_or_default().to_string_lossy())
                        .weak(),
                );
            }
        });
        ui.separator();
        let preview = self.input_preview.as_ref();
        let available = ui.available_size();
        let preview_height = (available.y - 196.0).max(80.0);
        ui.allocate_ui_with_layout(
            egui::vec2(available.x, preview_height),
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                if let Some(texture) = preview {
                    let size = fit_texture(texture, ui.available_size());
                    ui.add(egui::Image::new((texture.id(), size)).fit_to_exact_size(size));
                } else if self.preview_pending {
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.label("Loading frame preview…");
                    });
                } else {
                    ui.label(
                        RichText::new("Select a frame to preview it")
                            .weak()
                            .size(18.0),
                    );
                }
            },
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Image sequence").strong());
            ui.label(format!("{} frames", self.files.len()));
        });
        egui::ScrollArea::horizontal()
            .id_salt("filmstrip")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for index in 0..self.files.len() {
                        let path = self.files[index].clone();
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        let selected = self.selected_file.as_ref() == Some(&path);
                        ui.vertical(|ui| {
                            let (_, image_rect) = ui.allocate_space(egui::vec2(148.0, 84.0));
                            if ui.is_rect_visible(image_rect)
                                && !self.thumbnails.contains_key(&path)
                                && !self.thumbnail_errors.contains_key(&path)
                            {
                                self.request_thumbnail(&path);
                            }
                            let image_clicked = if let Some(texture) = self.thumbnails.get(&path) {
                                let image_size = fit_texture(texture, image_rect.size());
                                let fitted_rect =
                                    egui::Rect::from_center_size(image_rect.center(), image_size);
                                ui.put(
                                    fitted_rect,
                                    egui::Image::new((texture.id(), image_size))
                                        .fit_to_exact_size(image_size)
                                        .sense(egui::Sense::click()),
                                )
                                .clicked()
                            } else {
                                ui.painter().rect_filled(
                                    image_rect,
                                    3.0,
                                    Color32::from_rgb(35, 40, 50),
                                );
                                let placeholder = if self.thumbnail_errors.contains_key(&path) {
                                    "Unavailable"
                                } else {
                                    "Loading..."
                                };
                                ui.painter().text(
                                    image_rect.center(),
                                    Align2::CENTER_CENTER,
                                    placeholder,
                                    FontId::proportional(11.0),
                                    Color32::GRAY,
                                );
                                false
                            };
                            let response = ui
                                .add_sized(
                                    [148.0, 38.0],
                                    egui::Button::selectable(
                                        selected,
                                        format!("{:04} {}", index + 1, shorten(&name, 24)),
                                    )
                                    .wrap(),
                                )
                                .on_hover_text(name);
                            if image_clicked || response.clicked() {
                                self.selected_file = Some(path.clone());
                                self.request_preview(path.clone());
                            }
                        });
                        ui.add_space(4.0);
                    }
                });
            });
    }

    fn draw_brightness(&self, ui: &mut egui::Ui) {
        ui.heading("Frame brightness");
        if let Some(analytics) = &self.brightness {
            let kept = analytics
                .files
                .len()
                .saturating_sub(analytics.ignored.len());
            ui.label(format!(
                "{} measured · {} kept · {} discarded · cutoff {:.3}",
                analytics.files.len(),
                kept,
                analytics.ignored.len(),
                analytics.threshold
            ));
            draw_chart(
                ui,
                &analytics.values,
                analytics.threshold,
                Color32::from_rgb(42, 140, 240),
                Some(&analytics.ignored),
                &analytics.files,
                1.0,
            );
        } else {
            empty_panel(
                ui,
                "Brightness measurements will appear when processing starts.",
            );
        }
    }

    fn draw_motion(&self, ui: &mut egui::Ui) {
        ui.heading("Motion and stabilization");
        if let Some(analytics) = &self.motion {
            let in_progress = self.running
                && self.progress.as_ref().is_some_and(|progress| {
                    progress.stage == crate::Stage::Motion && progress.current < progress.total
                });
            if in_progress {
                ui.label("Live motion estimates · samples update as frames are analyzed.");
                draw_two_series(
                    ui,
                    "Estimated cumulative motion (pixels)",
                    &analytics.raw_x,
                    &analytics.raw_y,
                );
                if !analytics.raw_rotation.is_empty() {
                    draw_chart(
                        ui,
                        &analytics.raw_rotation,
                        0.0,
                        Color32::from_rgb(6, 182, 212),
                        None,
                        &[],
                        max_abs(&analytics.raw_rotation).max(0.01),
                    );
                }
                ui.label(format!(
                    "Captured {} of {} motion samples.",
                    analytics.raw_x.len(),
                    self.progress.as_ref().map_or(0, |progress| progress.total)
                ));
            } else {
                ui.label(if analytics.use_rotation {
                    "Rotation validation selected translation + rotation."
                } else {
                    "Translation-only stabilization selected."
                });
                let x_jitter = residuals(&analytics.raw_x, &analytics.smooth_x);
                let y_jitter = residuals(&analytics.raw_y, &analytics.smooth_y);
                draw_two_series(ui, "Residual translation (pixels)", &x_jitter, &y_jitter);
                let rotation = residuals(&analytics.raw_rotation, &analytics.smooth_rotation);
                draw_chart(
                    ui,
                    &rotation,
                    0.0,
                    Color32::from_rgb(6, 182, 212),
                    None,
                    &[],
                    max_abs(&rotation).max(0.01),
                );
                ui.label(format!(
                    "Captured {} motion samples.",
                    analytics.raw_x.len()
                ));
            }
        } else {
            let message = if self.running
                && self
                    .progress
                    .as_ref()
                    .is_some_and(|progress| progress.stage == crate::Stage::Motion)
            {
                "Motion curves will appear as frames are analyzed."
            } else {
                "Motion curves will appear when stabilization analysis starts."
            };
            empty_panel(ui, message);
        }
    }

    fn draw_output(&mut self, ui: &mut egui::Ui) {
        ui.heading("Stack output");
        if let Some(result) = self.result.clone() {
            if result.skipped {
                ui.label(format!(
                    "Existing output kept: {}",
                    result.output_path.display()
                ));
            } else {
                ui.label(format!(
                    "{} × {} · {} processed frames",
                    result.width, result.height, result.processed_frames
                ));
                ui.label(result.output_path.display().to_string());
                ui.horizontal(|ui| {
                    if ui.button("Open image").clicked() {
                        if let Err(error) = open::that(&result.output_path) {
                            self.set_status(format!("Could not open image: {error}"), true);
                        }
                    }
                    if ui.button("Open output folder").clicked() {
                        if let Some(parent) = result.output_path.parent() {
                            if let Err(error) = open::that(parent) {
                                self.set_status(
                                    format!("Could not open output folder: {error}"),
                                    true,
                                );
                            }
                        }
                    }
                    if let Some(video) = &result.video_path {
                        if ui.button("Open video").clicked() {
                            if let Err(error) = open::that(video) {
                                self.set_status(format!("Could not open video: {error}"), true);
                            }
                        }
                    }
                });
                for warning in &result.warnings {
                    ui.colored_label(Color32::YELLOW, warning);
                }
            }
        }
        if let Some(texture) = &self.stack_preview {
            let size = fit_texture(texture, ui.available_size());
            ui.centered_and_justified(|ui| {
                ui.add(egui::Image::new((texture.id(), size)).fit_to_exact_size(size));
            });
        } else if self.disable_live_preview {
            empty_panel(
                ui,
                "Live stack previews are disabled in Performance settings.",
            );
        } else if self.running
            && self
                .progress
                .as_ref()
                .is_some_and(|progress| progress.stage == crate::Stage::Stacking)
        {
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.label("Building live stack preview…");
            });
        } else {
            empty_panel(
                ui,
                "The full-resolution stack will appear here after processing.",
            );
        }
    }

    fn draw_logs(&self, ui: &mut egui::Ui) {
        ui.heading("Processing log");
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.logs {
                    ui.monospace(line);
                }
            });
    }
}

impl StarTrailApp {
    fn start_update_check(&mut self, repaint: Option<egui::Context>) {
        let (tx, rx) = unbounded();
        self.update_rx = Some(rx);
        self.update_busy = true;
        self.update_available = None;
        self.update_status = "Checking for updates...".to_string();
        self.profile.last_update_check_unix = updater::now_unix();
        self.profile_dirty = true;
        updater::spawn_check(tx, repaint);
    }

    fn start_update_download(&mut self, repaint: Option<egui::Context>) {
        let Some(release) = self.update_available.clone() else {
            return;
        };
        let url = release.msi_url.clone().or_else(|| release.zip_url.clone());
        let Some(url) = url else {
            let _ = open::that(&release.page_url);
            return;
        };
        let file_name = url
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("rawsuite-starstacker-update.msi")
            .to_string();
        let (tx, rx) = unbounded();
        self.update_rx = Some(rx);
        self.update_busy = true;
        self.update_status = format!("Downloading {file_name}...");
        updater::spawn_download_with_progress(tx, url, file_name, repaint);
    }

    fn poll_update_events(&mut self, context: &egui::Context) {
        if !self.update_check_started {
            self.update_check_started = true;
            let now = updater::now_unix();
            if self.profile.auto_check_updates
                && now.saturating_sub(self.profile.last_update_check_unix) >= 86_400
            {
                self.start_update_check(Some(context.clone()));
            }
        }
        let events: Vec<updater::UpdateEvent> = match &self.update_rx {
            Some(rx) => {
                let mut drained = Vec::new();
                while let Ok(event) = rx.try_recv() {
                    drained.push(event);
                }
                drained
            }
            None => Vec::new(),
        };
        let received = !events.is_empty();
        for event in events {
            match event {
                updater::UpdateEvent::Checking => {
                    self.update_status = "Checking for updates...".to_string();
                }
                updater::UpdateEvent::Available(release) => {
                    self.update_busy = false;
                    self.update_status =
                        format!("Update available: {} ({})", release.name, release.version);
                    let message = self.update_status.clone();
                    self.update_available = Some(release);
                    self.set_status(message, false);
                }
                updater::UpdateEvent::UpToDate => {
                    self.update_busy = false;
                    self.update_status = format!(
                        "You're up to date (version {}).",
                        updater::current_version()
                    );
                }
                updater::UpdateEvent::DownloadProgress(downloaded, total) => {
                    self.update_status = if total > 0 {
                        format!(
                            "Downloading update... {:.1} / {:.1} MB",
                            downloaded as f64 / 1_000_000.0,
                            total as f64 / 1_000_000.0
                        )
                    } else {
                        format!(
                            "Downloading update... {:.1} MB",
                            downloaded as f64 / 1_000_000.0
                        )
                    };
                }
                updater::UpdateEvent::Downloaded(path) => {
                    self.update_busy = false;
                    let is_msi = path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"));
                    if is_msi {
                        match updater::launch_msi(&path) {
                            Ok(()) => {
                                self.update_status =
                                    "Installer launched. Close RawSuite - StarStacker to complete the update."
                                        .to_string();
                                let message = self.update_status.clone();
                                self.set_status(message, false);
                            }
                            Err(error) => {
                                self.update_status = error.clone();
                                self.set_status(error, true);
                            }
                        }
                    } else {
                        self.update_status =
                            "Downloaded the portable zip; opening the release page...".to_string();
                        if let Some(release) = &self.update_available {
                            let _ = open::that(&release.page_url);
                        }
                    }
                }
                updater::UpdateEvent::Failed(error) => {
                    self.update_busy = false;
                    self.update_status = error.clone();
                    self.set_status(error, true);
                }
            }
        }
        if received {
            context.request_repaint();
        }
    }
}

impl eframe::App for StarTrailApp {
    fn ui(&mut self, root_ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let context = root_ui.ctx().clone();
        if self.center_on_startup {
            if let Some(command) = egui::ViewportCommand::center_on_screen(&context) {
                context.send_viewport_cmd(command);
                self.center_on_startup = false;
            }
        }
        self.poll_messages(&context);
        self.poll_update_events(&context);
        if let Some(path) = context.input(|input| {
            input.raw.dropped_files.iter().find_map(|file| {
                let path = file.path();
                (!path.as_os_str().is_empty()).then(|| path.to_path_buf())
            })
        }) {
            let directory = if path.is_dir() {
                path
            } else {
                path.parent().unwrap_or(Path::new(".")).to_path_buf()
            };
            self.output_touched = false;
            self.load_directory(&directory);
        }
        if self.show_splash {
            self.render_splash(root_ui);
            let closing = context.input(|input| input.viewport().close_requested());
            self.sync_user_profile(&context, closing);
            return;
        }
        if context.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::Z)) {
            self.undo_setting_change(&context);
        }
        egui::Panel::top("app-header").show(root_ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(RichText::new("RawSuite - StarStacker").strong());
                ui.label(RichText::new("Native Rust · RAW-aware · memory-bounded").weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("About").clicked() {
                        self.show_about = true;
                    }
                    if ui.button("Clear logs").clicked() {
                        self.logs.clear();
                    }
                });
            });
        });
        self.draw_controls(root_ui);
        egui::Panel::bottom("status").show(root_ui, |ui| {
            ui.horizontal(|ui| {
                let color = if self.status_error {
                    Color32::LIGHT_RED
                } else {
                    Color32::GRAY
                };
                ui.label(RichText::new(&self.status).color(color));
                if self.running {
                    ui.spinner();
                }
            });
        });
        self.draw_main(root_ui);
        self.update_settings_history(&context);
        if self.show_about {
            let mut open = self.show_about;
            let about_size = egui::vec2(380.0, 230.0);
            egui::Window::new("About RawSuite - StarStacker")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .movable(true)
                .default_pos(context.content_rect().center() - about_size * 0.5)
                .default_size(about_size)
                .show(&context, |ui| {
                    ui.set_min_size(egui::vec2(350.0, 190.0));
                    ui.vertical_centered(|ui| {
                        ui.add(
                            egui::Image::new(&self.splash_logo)
                                .fit_to_exact_size(egui::Vec2::splat(64.0)),
                        );
                        ui.add_space(8.0);
                        ui.label(RichText::new("RawSuite - StarStacker").strong().size(18.0));
                        ui.label(
                            RichText::new("Native RAW star-trail stacking")
                                .size(12.0)
                                .color(Color32::from_rgb(160, 170, 185)),
                        );
                        ui.add_space(10.0);
                        ui.label(RichText::new("Rakesh Malik © 2026").strong().size(13.0));
                        ui.label(
                            RichText::new(
                                "Co-authored by Gemini 4 Hydrogen, Meta Muse Ember 1.1 & GitHub Copilot Fusion",
                            )
                            .size(12.0)
                            .color(Color32::from_rgb(148, 163, 184)),
                        );
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(format!("Version {}", updater::current_version()))
                                .size(11.0)
                                .weak(),
                        );
                    });
                });
            self.show_about = open;
        }
        let closing = context.input(|input| input.viewport().close_requested());
        self.sync_user_profile(&context, closing);
        context.request_repaint_after(Duration::from_millis(100));
    }

    fn on_exit(&mut self) {
        if let Err(error) = save_user_profile(&self.profile) {
            eprintln!("Could not save StarStacker user profile: {error:#}");
        }
    }
}

impl Drop for StarTrailApp {
    fn drop(&mut self) {
        self.cancellation.store(true, Ordering::Relaxed);
    }
}

fn scan_directory(
    directory: &Path,
    mut report_progress: impl FnMut(usize),
) -> Result<Vec<PathBuf>, String> {
    let entries = std::fs::read_dir(directory)
        .map_err(|error| format!("Could not read {}: {error}", directory.display()))?;
    let mut files = Vec::new();
    let mut examined = 0;
    for entry in entries {
        let entry = entry.map_err(|error| {
            format!(
                "Could not read an entry in {}: {error}",
                directory.display()
            )
        })?;
        examined += 1;
        if examined % 16 == 0 {
            report_progress(examined);
        }
        let path = entry.path();
        if is_supported_image(&path) {
            let metadata = std::fs::metadata(&path)
                .map_err(|error| format!("Could not inspect {}: {error}", path.display()))?;
            if metadata.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    report_progress(examined);
    Ok(files)
}

fn upload_texture(context: &egui::Context, name: &str, image: &RgbImage) -> TextureHandle {
    let color_image = egui::ColorImage::from_rgb(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    );
    context.load_texture(name, color_image, TextureOptions::LINEAR)
}

fn load_splash_logo(context: &egui::Context) -> TextureHandle {
    let image = image::load_from_memory(include_bytes!("../assets/icons/rawsuite-starstacker.png"))
        .expect("embedded StarStacker logo must be a valid image")
        .into_rgba8();
    let (width, height) = image.dimensions();
    let color_image =
        egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], image.as_raw());
    context.load_texture(
        "rawsuite-starstacker-logo",
        color_image,
        TextureOptions::LINEAR,
    )
}

pub fn run(skip_splash: bool, initial_folder: Option<PathBuf>) -> eframe::Result<()> {
    let (profile, profile_warning) = load_user_profile();
    let icon_image =
        image::load_from_memory(include_bytes!("../assets/icons/rawsuite-starstacker.png"))
            .expect("embedded StarStacker icon must be a valid image")
            .into_rgba8();
    let (width, height) = icon_image.dimensions();
    let icon = Arc::new(egui::IconData {
        rgba: icon_image.into_raw(),
        width,
        height,
    });
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("RawSuite - StarStacker")
        .with_inner_size(profile.window_size)
        .with_min_inner_size([1050.0, 680.0])
        .with_maximized(profile.maximized)
        .with_icon(icon);
    if !profile.maximized {
        if let Some([x, y]) = profile.window_pos {
            viewport = viewport.with_position(egui::pos2(x, y));
        }
    }
    let options = eframe::NativeOptions {
        viewport,
        centered: profile.window_pos.is_none(),
        ..Default::default()
    };

    eframe::run_native(
        "RawSuite - StarStacker",
        options,
        Box::new(move |context| {
            Ok(Box::new(StarTrailApp::new(
                context,
                skip_splash,
                initial_folder,
                profile,
                profile_warning,
            )))
        }),
    )
}

fn fit_texture(texture: &TextureHandle, available: egui::Vec2) -> egui::Vec2 {
    let image = texture.size_vec2();
    let available = egui::vec2(available.x.max(1.0), available.y.max(1.0));
    let scale = (available.x / image.x.max(1.0))
        .min(available.y / image.y.max(1.0))
        .max(0.01);
    image * scale
}

fn empty_panel(ui: &mut egui::Ui, message: &str) {
    ui.allocate_ui_with_layout(
        ui.available_size(),
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            ui.label(RichText::new(message).weak().size(16.0));
        },
    );
}

fn draw_chart(
    ui: &mut egui::Ui,
    values: &[f32],
    threshold: f32,
    color: Color32,
    ignored: Option<&[String]>,
    files: &[String],
    y_bound: f32,
) {
    let width = ui.available_width().max(240.0);
    let height = (ui.available_height() - 70.0).clamp(180.0, 480.0);
    let (response, painter) = ui.allocate_painter(egui::vec2(width, height), egui::Sense::hover());
    painter.rect_filled(response.rect, 6.0, Color32::from_rgb(19, 23, 33));
    let plot = response.rect.shrink2(egui::vec2(42.0, 22.0));
    for step in 0..=4 {
        let y = plot.top() + plot.height() * step as f32 / 4.0;
        painter.line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            Stroke::new(1.0, Color32::from_gray(52)),
        );
    }
    let bound = y_bound.abs().max(threshold.abs()).max(0.01);
    let minimum = if threshold == 0.0 && values.iter().any(|value| *value < 0.0) {
        -bound
    } else {
        0.0
    };
    let maximum = if threshold == 0.0 && minimum < 0.0 {
        bound
    } else {
        bound.max(1.0)
    };
    let map_y = |value: f32| {
        plot.bottom() - (value - minimum) / (maximum - minimum).max(f32::EPSILON) * plot.height()
    };
    if threshold >= minimum && threshold <= maximum {
        let y = map_y(threshold);
        painter.line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            Stroke::new(1.5, Color32::from_rgb(245, 158, 11)),
        );
    }
    if values.len() >= 2 {
        let is_ignored = |index: usize| {
            ignored
                .zip(files.get(index))
                .map(|(ignored, filename)| ignored.contains(filename))
                .unwrap_or(false)
        };
        for index in 1..values.len() {
            let x0 = plot.left() + plot.width() * (index - 1) as f32 / (values.len() - 1) as f32;
            let x1 = plot.left() + plot.width() * index as f32 / (values.len() - 1) as f32;
            painter.line_segment(
                [
                    egui::pos2(x0, map_y(values[index - 1].clamp(minimum, maximum))),
                    egui::pos2(x1, map_y(values[index].clamp(minimum, maximum))),
                ],
                Stroke::new(1.6, color),
            );
            if is_ignored(index) {
                painter.circle_filled(
                    egui::pos2(x1, map_y(values[index].clamp(minimum, maximum))),
                    3.2,
                    Color32::LIGHT_RED,
                );
            }
        }
    }
    painter.text(
        egui::pos2(plot.left(), plot.top() - 6.0),
        Align2::LEFT_BOTTOM,
        format!("cutoff {threshold:.3}"),
        FontId::proportional(11.0),
        Color32::from_rgb(245, 158, 11),
    );
}

fn draw_two_series(ui: &mut egui::Ui, title: &str, first: &[f32], second: &[f32]) {
    let values = first.iter().chain(second).copied().collect::<Vec<_>>();
    if values.is_empty() {
        empty_panel(ui, "No translation motion samples were produced.");
        return;
    }
    ui.label(title);
    let bound = max_abs(&values).max(0.01);
    let width = ui.available_width().max(240.0);
    let height = 220.0;
    let (response, painter) = ui.allocate_painter(egui::vec2(width, height), egui::Sense::hover());
    painter.rect_filled(response.rect, 6.0, Color32::from_rgb(19, 23, 33));
    let plot = response.rect.shrink(20.0);
    let zero = plot.center().y;
    painter.line_segment(
        [
            egui::pos2(plot.left(), zero),
            egui::pos2(plot.right(), zero),
        ],
        Stroke::new(1.0, Color32::from_gray(65)),
    );
    for (series, color) in [
        (first, Color32::from_rgb(59, 130, 246)),
        (second, Color32::from_rgb(168, 85, 247)),
    ] {
        for index in 1..series.len() {
            let x0 =
                plot.left() + plot.width() * (index - 1) as f32 / (series.len() - 1).max(1) as f32;
            let x1 = plot.left() + plot.width() * index as f32 / (series.len() - 1).max(1) as f32;
            let y0 = zero - (series[index - 1] / bound) * plot.height() * 0.45;
            let y1 = zero - (series[index] / bound) * plot.height() * 0.45;
            painter.line_segment(
                [egui::pos2(x0, y0), egui::pos2(x1, y1)],
                Stroke::new(1.4, color),
            );
        }
    }
    painter.text(
        egui::pos2(plot.left(), plot.top()),
        Align2::LEFT_TOP,
        "X",
        FontId::proportional(11.0),
        Color32::from_rgb(59, 130, 246),
    );
    painter.text(
        egui::pos2(plot.left() + 22.0, plot.top()),
        Align2::LEFT_TOP,
        "Y",
        FontId::proportional(11.0),
        Color32::from_rgb(168, 85, 247),
    );
}

fn residuals(raw: &[f32], smooth: &[f32]) -> Vec<f32> {
    raw.iter()
        .zip(smooth)
        .map(|(raw, smooth)| raw - smooth)
        .collect()
}

fn max_abs(values: &[f32]) -> f32 {
    values
        .iter()
        .map(|value| value.abs())
        .fold(0.0_f32, f32::max)
}

fn shorten(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars();
    let prefix = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn parse_frame_limit(enabled: bool, value: &str) -> Result<usize, &'static str> {
    if !enabled {
        return Ok(0);
    }
    let limit = value
        .trim()
        .parse::<usize>()
        .map_err(|_| "Frame limit must be a positive integer when enabled.")?;
    if limit == 0 {
        return Err("Frame limit must be greater than zero when enabled.");
    }
    Ok(limit)
}

fn settings_change_summary(before: &ProcessingSettings, after: &ProcessingSettings) -> String {
    let mut changed = Vec::new();
    if before.limit != after.limit || before.frame_limit_enabled != after.frame_limit_enabled {
        changed.push("Frame limit");
    }
    if before.overwrite != after.overwrite {
        changed.push("Overwrite");
    }
    if before.skip != after.skip {
        changed.push("Skip existing output");
    }
    if before.save_steps != after.save_steps {
        changed.push("Save stack steps");
    }
    if before.save_jpg != after.save_jpg {
        changed.push("Export frames");
    }
    if before.ground_stabilize != after.ground_stabilize {
        changed.push("Ground stabilization");
    }
    if before.ground_shear != after.ground_shear {
        changed.push("Ground shear");
    }
    if before.star_stabilize != after.star_stabilize {
        changed.push("Star stabilization");
    }
    if before.max_rotation != after.max_rotation {
        changed.push("Maximum rotation");
    }
    if before.motion_width != after.motion_width {
        changed.push("Motion width");
    }
    if before.smooth_radius != after.smooth_radius {
        changed.push("Stabilization smoothness");
    }
    if before.brightness_boost != after.brightness_boost {
        changed.push("Brightness boost");
    }
    if before.brightness_mode != after.brightness_mode {
        changed.push("Brightness filter mode");
    }
    if before.brightness_threshold != after.brightness_threshold {
        changed.push("Brightness threshold");
    }
    if before.threads != after.threads {
        changed.push("Worker threads");
    }
    if before.memory_limit_mb != after.memory_limit_mb {
        changed.push("Memory limit");
    }
    if before.disable_live_preview != after.disable_live_preview {
        changed.push("Live preview");
    }
    if before.video_enabled != after.video_enabled {
        changed.push("Video export");
    }
    if before.video_mode != after.video_mode {
        changed.push("Video mode");
    }
    if before.video_fps != after.video_fps {
        changed.push("Video frame rate");
    }
    if before.video_width != after.video_width {
        changed.push("Video width");
    }
    if changed.is_empty() {
        "Settings changed".into()
    } else {
        changed.join(", ")
    }
}

fn estimate_stage_remaining(
    elapsed: Duration,
    completed_since_start: usize,
    remaining: usize,
) -> Option<Duration> {
    if elapsed < Duration::from_secs(2) || completed_since_start == 0 || remaining == 0 {
        return None;
    }

    let seconds_per_unit = elapsed.as_secs_f64() / completed_since_start as f64;
    let remaining_seconds = seconds_per_unit * remaining as f64;
    remaining_seconds
        .is_finite()
        .then(|| Duration::from_secs_f64(remaining_seconds.min(u64::MAX as f64)))
}

fn format_eta(eta: Duration) -> String {
    let total_seconds = eta.as_secs();
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_limit_is_optional_and_validated_when_enabled() {
        assert_eq!(parse_frame_limit(false, "not a number"), Ok(0));
        assert_eq!(parse_frame_limit(true, "12"), Ok(12));
        assert!(parse_frame_limit(true, "0").is_err());
        assert!(parse_frame_limit(true, "invalid").is_err());
    }

    #[test]
    fn settings_history_summary_names_changed_controls() {
        let before = ProcessingSettings::from_profile(&UserProfile::default());
        let mut after = before.clone();
        after.frame_limit_enabled = true;
        after.limit = "12".into();
        after.disable_live_preview = true;

        assert_eq!(
            settings_change_summary(&before, &after),
            "Frame limit, Live preview"
        );
    }

    #[test]
    fn stacking_stage_selects_the_output_tab() {
        assert!(matches!(
            tab_for_stage_start(crate::Stage::Stacking, false, false),
            Some(AppTab::Output)
        ));
    }

    #[test]
    fn directory_scan_filters_supported_files_and_reports_progress() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("frame-b.jpg"), b"").unwrap();
        std::fs::write(directory.path().join("frame-a.png"), b"").unwrap();
        std::fs::write(directory.path().join("notes.txt"), b"").unwrap();
        let mut progress = Vec::new();

        let files = scan_directory(directory.path(), |examined| progress.push(examined)).unwrap();

        assert_eq!(
            files,
            vec![
                directory.path().join("frame-a.png"),
                directory.path().join("frame-b.jpg")
            ]
        );
        assert_eq!(progress.last(), Some(&3));
    }

    #[test]
    fn eta_requires_a_progress_sample_and_estimates_remaining_stage_time() {
        assert_eq!(estimate_stage_remaining(Duration::from_secs(1), 2, 8), None);
        assert_eq!(
            estimate_stage_remaining(Duration::from_secs(10), 0, 8),
            None
        );
        assert_eq!(
            estimate_stage_remaining(Duration::from_secs(10), 2, 8),
            Some(Duration::from_secs(40))
        );
    }

    #[test]
    fn eta_formats_with_optional_hours() {
        assert_eq!(format_eta(Duration::from_secs(65)), "01:05");
        assert_eq!(format_eta(Duration::from_secs(3661)), "1:01:01");
    }
}
