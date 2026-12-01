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
    StackResult, VideoMode, default_output_path, default_output_path_with_limit,
    image_io::{decode_thumbnail, is_supported_image},
    profile::{UserProfile, load_user_profile, open_user_debug_log, save_user_profile},
    resolve_output_path_variables,
    stacker::run_stack,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppTab {
    Preview,
    Brightness,
    Motion,
    Output,
    Logs,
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
    stack_preview: Option<TextureHandle>,
    active_tab: AppTab,
    section_open_states: BTreeMap<String, bool>,
    limit: String,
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
            stack_preview: None,
            active_tab: AppTab::Preview,
            section_open_states: profile.section_open_states.clone(),
            limit: profile.limit.clone(),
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
        };
        if let Some(folder) = startup_folder {
            if folder.is_dir() {
                app.load_directory(&folder);
            } else {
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
            let output = match self.limit.trim().parse::<usize>() {
                Ok(limit) => default_output_path_with_limit(&source, limit),
                Err(_) => default_output_path(&source),
            };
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
        profile.video_enabled = self.video_enabled;
        profile.video_mode = self.video_mode;
        profile.video_fps = self.video_fps;
        profile.video_width = self.video_width;
        profile.active_tab = self.active_tab.profile_index();
        profile.section_open_states = self.section_open_states.clone();
        profile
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

    fn request_preview(&self, path: PathBuf) {
        let sender = self.sender.clone();
        thread::spawn(move || {
            let image = decode_thumbnail(&path, 1600).map_err(|error| format!("{error:#}"));
            let _ = sender.send(UiMessage::InputPreview(path, image));
        });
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
        let limit = match self.limit.trim().parse::<usize>() {
            Ok(limit) => limit,
            Err(_) => {
                self.set_status("Frame limit must be a non-negative integer.".into(), true);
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
                        match image {
                            Ok(image) => {
                                self.input_preview =
                                    Some(upload_texture(context, "input-preview", &image))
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
                        match progress.stage {
                            crate::Stage::Brightness if self.brightness_mode != 1 => {
                                self.active_tab = AppTab::Brightness
                            }
                            crate::Stage::Motion
                                if self.ground_stabilize || self.star_stabilize =>
                            {
                                self.active_tab = AppTab::Motion
                            }
                            _ => {}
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
                    ui.label("Frame limit");
                    let limit_changed = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.limit)
                                .hint_text("0 = all")
                                .desired_width(80.0),
                        )
                        .changed();
                    if limit_changed && !self.output_touched {
                        self.update_default_output();
                    }
                    ui.label("0 processes all");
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
                                ui.horizontal(|ui| {
                                    ui.label("Smoothing radius");
                                    let response = ui.add(
                                        egui::TextEdit::singleline(&mut self.smooth_radius)
                                            .desired_width(80.0),
                                    );
                                    if response.changed() {
                                        self.update_default_output();
                                    }
                                });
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
                                    ui.add(
                                        egui::Slider::new(&mut self.brightness_boost, 0.5..=3.0)
                                            .text("Brightness boost"),
                                    );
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
                            });
                        self.sync_section_open_state(
                            &context,
                            performance_header.header_response.id,
                            "performance",
                            performance_open,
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
                        ui.add(egui::ProgressBar::new(fraction.clamp(0.0, 1.0)).show_percentage());
                        ui.label(format!("{:?}: {}", progress.stage, progress.message));
                        if let Some(eta) = self.progress_eta {
                            ui.label(format!("ETA for this stage: {}", format_eta(eta)));
                        }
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
        let preview = self.stack_preview.as_ref().or(self.input_preview.as_ref());
        let available = ui.available_size();
        let preview_height = (available.y - 196.0).max(80.0);
        ui.allocate_ui_with_layout(
            egui::vec2(available.x, preview_height),
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                if let Some(texture) = preview {
                    let size = fit_texture(texture, ui.available_size());
                    ui.add(egui::Image::new((texture.id(), size)).fit_to_exact_size(size));
                } else if self.selected_file.is_some() {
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
        } else {
            empty_panel(
                ui,
                "Motion curves will appear when stabilization analysis completes.",
            );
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
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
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
