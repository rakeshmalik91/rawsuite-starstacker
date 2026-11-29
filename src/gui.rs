use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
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
    StackResult, VideoMode, default_output_path,
    image_io::{decode_thumbnail, is_supported_image},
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

enum UiMessage {
    Stack(StackEvent),
    InputPreview(PathBuf, Result<RgbImage, String>),
}

pub struct StarTrailApp {
    sender: Sender<UiMessage>,
    receiver: Receiver<UiMessage>,
    source_path: String,
    output_path: String,
    output_touched: bool,
    files: Vec<PathBuf>,
    selected_file: Option<PathBuf>,
    input_preview: Option<TextureHandle>,
    stack_preview: Option<TextureHandle>,
    active_tab: AppTab,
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
    video_enabled: bool,
    video_mode: usize,
    video_fps: u32,
    video_width: usize,
    running: bool,
    cancellation: Arc<AtomicBool>,
    progress: Option<ProgressEvent>,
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
}

impl StarTrailApp {
    pub fn new(
        context: &eframe::CreationContext<'_>,
        skip_splash: bool,
        initial_folder: Option<PathBuf>,
    ) -> Self {
        context.egui_ctx.set_visuals(egui::Visuals::dark());
        let splash_logo = load_splash_logo(&context.egui_ctx);
        let (sender, receiver) = unbounded();
        let mut app = Self {
            sender,
            receiver,
            source_path: String::new(),
            output_path: String::new(),
            output_touched: false,
            files: Vec::new(),
            selected_file: None,
            input_preview: None,
            stack_preview: None,
            active_tab: AppTab::Preview,
            limit: "0".into(),
            overwrite: false,
            skip: false,
            save_steps: false,
            save_jpg: false,
            ground_stabilize: true,
            ground_shear: false,
            star_stabilize: false,
            max_rotation: 5.0,
            motion_width: 1500,
            smooth_radius: "Auto".into(),
            brightness_boost: 1.0,
            brightness_mode: 0,
            brightness_threshold: 0.9,
            threads: std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(4),
            video_enabled: false,
            video_mode: 0,
            video_fps: 30,
            video_width: 3840,
            running: false,
            cancellation: Arc::new(AtomicBool::new(false)),
            progress: None,
            brightness: None,
            motion: None,
            result: None,
            logs: Vec::new(),
            status: "Choose an image folder or drop one here to get started.".into(),
            status_error: false,
            center_on_startup: true,
            show_splash: !skip_splash,
            show_about: false,
            splash_started_at: Instant::now(),
            splash_logo,
        };
        if let Some(folder) = initial_folder {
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
        self.source_path = directory.display().to_string();
        let read_dir = match std::fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) => {
                self.set_status(format!("Could not read folder: {error}"), true);
                self.files.clear();
                return;
            }
        };
        let mut files: Vec<PathBuf> = read_dir
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.is_file() && is_supported_image(path))
            .collect();
        files.sort();
        self.files = files;
        self.selected_file = self.files.first().cloned();
        self.input_preview = None;
        self.stack_preview = None;
        self.result = None;
        self.brightness = None;
        self.motion = None;
        self.logs.clear();
        if self.files.is_empty() {
            self.set_status("No supported images found in this folder.".into(), true);
        } else {
            self.set_status(format!("Loaded {} images.", self.files.len()), false);
            if !self.output_touched {
                self.update_default_output();
            }
            if let Some(path) = self.selected_file.clone() {
                self.request_preview(path);
            }
        }
    }

    fn update_default_output(&mut self) {
        let source = PathBuf::from(&self.source_path);
        if source.is_dir() {
            self.output_path = default_output_path(&source).display().to_string();
        }
    }

    fn request_preview(&self, path: PathBuf) {
        let sender = self.sender.clone();
        thread::spawn(move || {
            let image = decode_thumbnail(&path, 1600).map_err(|error| format!("{error:#}"));
            let _ = sender.send(UiMessage::InputPreview(path, image));
        });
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
                            Err(error) => self.set_status(format!("Preview failed: {error}"), true),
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
                    if self
                        .progress
                        .as_ref()
                        .map(|previous| previous.stage != progress.stage)
                        .unwrap_or(true)
                    {
                        self.log(format!("--- {:?} ---", progress.stage));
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
                    self.output_path = result.output_path.display().to_string();
                    if !self.output_touched {
                        self.output_touched = true;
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
        self.logs.push(message);
        if self.logs.len() > 1500 {
            self.logs.drain(..500);
        }
    }

    fn draw_controls(&mut self, root_ui: &mut egui::Ui) {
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
                ui.add_space(10.0);

                let action_footer_height = if self.running { 100.0 } else { 52.0 };
                let settings_scroll_height =
                    (ui.available_height() - action_footer_height).max(0.0);
                egui::ScrollArea::vertical()
                    .id_salt("settings-scroll")
                    .max_height(settings_scroll_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.collapsing("Output", |ui| {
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
                            ui.add(
                                egui::TextEdit::singleline(&mut self.limit)
                                    .hint_text("0 = all frames")
                                    .desired_width(120.0),
                            );
                            ui.label("Frame limit (0 processes the full sequence)");
                        });

                        ui.collapsing("Stabilization", |ui| {
                            let ground_changed = ui
                                .checkbox(&mut self.ground_stabilize, "Ground stabilization")
                                .changed();
                            ui.checkbox(&mut self.ground_shear, "Minor shear correction");
                            let star_changed = ui
                                .checkbox(&mut self.star_stabilize, "Star tracking stabilization")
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

                        ui.collapsing("Brightness and filtering", |ui| {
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
                                    ui.selectable_value(&mut self.brightness_mode, 1, "Disabled");
                                    ui.selectable_value(
                                        &mut self.brightness_mode,
                                        2,
                                        "Manual cutoff",
                                    );
                                });
                            if self.brightness_mode == 2 {
                                ui.add(
                                    egui::Slider::new(&mut self.brightness_threshold, 0.1..=1.0)
                                        .text("Mean brightness limit"),
                                );
                            }
                        });

                        ui.collapsing("Video export", |ui| {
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
                                ui.add(egui::Slider::new(&mut self.video_fps, 1..=60).text("FPS"));
                                egui::ComboBox::from_id_salt("video-width")
                                    .selected_text(match self.video_width {
                                        1920 => "1080p",
                                        0 => "Original size",
                                        _ => "4K",
                                    })
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(&mut self.video_width, 3840, "4K");
                                        ui.selectable_value(&mut self.video_width, 1920, "1080p");
                                        ui.selectable_value(
                                            &mut self.video_width,
                                            0,
                                            "Original size",
                                        );
                                    });
                            }
                        });

                        ui.collapsing("Performance", |ui| {
                            ui.add(
                                egui::Slider::new(&mut self.threads, 1..=128)
                                    .text("Worker threads"),
                            );
                            ui.label("Large RAW batches are memory-bounded automatically.");
                        });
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
                    }
                }
            });
    }

    fn draw_main(&mut self, root_ui: &mut egui::Ui) {
        egui::CentralPanel::default().show(root_ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.active_tab, AppTab::Preview, "Preview");
                ui.selectable_value(&mut self.active_tab, AppTab::Brightness, "Brightness");
                ui.selectable_value(&mut self.active_tab, AppTab::Motion, "Motion");
                ui.selectable_value(&mut self.active_tab, AppTab::Output, "Output");
                ui.selectable_value(&mut self.active_tab, AppTab::Logs, "Logs");
            });
            ui.separator();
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
        let preview_height = (available.y - 118.0).max(120.0);
        ui.allocate_ui_with_layout(
            egui::vec2(available.x, preview_height),
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                if let Some(texture) = preview {
                    let size = fit_texture(texture, ui.available_size());
                    ui.add(egui::Image::new((texture.id(), size)).fit_to_exact_size(size));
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
                    for (index, path) in self.files.iter().enumerate() {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        let label = format!("{:04}  {}", index + 1, shorten(&name, 22));
                        let selected = self.selected_file.as_ref() == Some(path);
                        if ui
                            .selectable_label(selected, label)
                            .on_hover_text(name)
                            .clicked()
                        {
                            self.selected_file = Some(path.clone());
                            self.request_preview(path.clone());
                        }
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
        context.request_repaint_after(Duration::from_millis(100));
    }
}

impl Drop for StarTrailApp {
    fn drop(&mut self) {
        self.cancellation.store(true, Ordering::Relaxed);
    }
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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RawSuite - StarStacker")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1050.0, 680.0])
            .with_icon(icon),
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
