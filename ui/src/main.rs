use eframe::egui::{self, Align, Color32, ColorImage, Context, Frame, Layout, RichText, Stroke};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    error::Error,
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const ICON_PNG: &[u8] = include_bytes!("../../resources/icon.png");
const PREVIEW_EDGE: u32 = 960;
const PREVIEW_DELAY: Duration = Duration::from_millis(480);
const MODES: [&str; 4] = ["Showcase", "Studio", "Exploded 3D", "Layer Stack"];
const DESCRIPTIONS: [&str; 4] = [
    "Three angles in one composition, with an optional assembled hero view.",
    "A single raytraced image with art-directed lighting and backdrop.",
    "Lift board components or position external 3D models.",
    "Separate solder mask, silkscreen, and every copper layer.",
];
const BACKDROPS: [&str; 5] = [
    "KiCad theme",
    "Graphite",
    "Warm Ivory",
    "Midnight",
    "Transparent",
];
const LIGHTS: [&str; 3] = ["Softbox", "Cinematic", "Neon Rim"];

#[derive(Deserialize)]
struct Session {
    python: PathBuf,
    worker: PathBuf,
    original: PathBuf,
    name: String,
    references: Vec<String>,
    parent_xid: Option<u64>,
    preferences: Option<PathBuf>,
    board_size: Option<[f64; 2]>,
    copper_layers: Option<usize>,
}

#[derive(Deserialize)]
struct Palette {
    name: String,
    background: [u8; 3],
    grid: [u8; 3],
    accent: [u8; 3],
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            name: "KiCad".into(),
            background: [31, 33, 38],
            grid: [87, 90, 101],
            accent: [110, 188, 241],
        }
    }
}

fn rgb(channels: [u8; 3]) -> Color32 {
    Color32::from_rgb(channels[0], channels[1], channels[2])
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Options {
    mode: String,
    backdrop: String,
    lighting: String,
    rotation: [f64; 3],
    side: String,
    perspective: bool,
    width: u32,
    height: u32,
    title: String,
    subtitle: String,
    labels: bool,
    spacing: f64,
    stackup_colors: bool,
    #[serde(default = "default_quality")]
    quality: String,
}

fn default_quality() -> String {
    "high".into()
}

impl Options {
    fn new(index: usize, name: &str) -> Self {
        let rotation = match index {
            0 => [-24.0, 0.0, 16.0],
            2 => [-49.0, 0.0, 34.0],
            _ => [-32.0, 0.0, 28.0],
        };
        Self {
            mode: MODES[index].into(),
            backdrop: BACKDROPS[0].into(),
            lighting: LIGHTS[0].into(),
            rotation,
            side: "Top".into(),
            perspective: false,
            width: 0,
            height: 0,
            title: if index == 0 || index == 3 {
                name.into()
            } else {
                String::new()
            },
            subtitle: String::new(),
            labels: true,
            spacing: 1.12,
            stackup_colors: true,
            quality: default_quality(),
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Part {
    path: PathBuf,
    x: f64,
    y: f64,
    z: f64,
    assembled_z: f64,
    rotation: f64,
}

#[derive(Clone, PartialEq, Serialize)]
struct Request {
    options: Options,
    lifts: BTreeMap<String, f64>,
    parts: Vec<Part>,
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Setup {
    version: u8,
    options: [Options; 4],
    ratio: [usize; 4],
    resolution: usize,
    parts: Vec<Part>,
    lifts: BTreeMap<String, f64>,
    #[serde(default = "auto_preview_default")]
    auto_preview: bool,
    #[serde(default)]
    scene: usize,
}

fn auto_preview_default() -> bool {
    true
}

struct Preview {
    texture: egui::TextureHandle,
    request: Request,
}

struct ExportTarget {
    path: PathBuf,
    replace: bool,
}

struct Job {
    child: Child,
    log: PathBuf,
    path: PathBuf,
    mode: usize,
    request: Option<Request>,
    destination: Option<ExportTarget>,
    workspace: tempfile::TempDir,
    started: Instant,
}

impl Drop for Job {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            #[cfg(unix)]
            // The child started a dedicated process group shared with kicad-cli.
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
            #[cfg(not(unix))]
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

struct Studio {
    session: Session,
    manifest: PathBuf,
    theme: Palette,
    icon: Option<egui::TextureHandle>,
    mode: usize,
    options: [Options; 4],
    previews: [Option<Preview>; 4],
    lifts: BTreeMap<String, f64>,
    parts: Vec<Part>,
    reference: String,
    ratio: [usize; 4],
    resolution: usize,
    zoom: f32,
    pan: egui::Vec2,
    job: Option<Job>,
    status: String,
    error: bool,
    auto_preview: bool,
    observations: Option<(usize, Request, Instant)>,
    attempts: [Option<Request>; 4],
    export_dir: Option<PathBuf>,
    last_export: Option<PathBuf>,
    saved_setup: Option<Setup>,
    saved_at: Instant,
}

impl Studio {
    fn new(session: Session, manifest: PathBuf, theme: Palette, ctx: &Context) -> Self {
        let background = rgb(theme.background);
        let is_dark = background.r() as u32 + background.g() as u32 + (background.b() as u32) < 375;
        ctx.set_theme(if is_dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let mut style = (*ctx.style()).clone();
        style.visuals = if is_dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let edge = if is_dark {
            Color32::WHITE
        } else {
            Color32::BLACK
        };
        let accent = rgb(theme.accent);
        let grid = rgb(theme.grid);
        let panel = background.lerp_to_gamma(edge, 0.043);
        style.visuals.override_text_color = Some(if is_dark {
            Color32::from_rgb(235, 232, 241)
        } else {
            Color32::from_rgb(37, 32, 42)
        });
        style.visuals.weak_text_color = Some(if is_dark {
            Color32::from_rgb(179, 176, 191)
        } else {
            Color32::from_rgb(83, 78, 91)
        });
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
        style.visuals.panel_fill = panel;
        style.visuals.window_fill = panel;
        style.visuals.faint_bg_color = background.lerp_to_gamma(edge, 0.085);
        style.visuals.extreme_bg_color = background.lerp_to_gamma(edge, 0.026);
        style.visuals.window_stroke = Stroke::new(1.0_f32, grid);
        style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, grid);
        style.visuals.widgets.inactive.bg_fill = background.lerp_to_gamma(edge, 0.12);
        style.visuals.widgets.inactive.weak_bg_fill = style.visuals.widgets.inactive.bg_fill;
        style.visuals.widgets.hovered.weak_bg_fill = background.lerp_to_gamma(accent, 0.24);
        style.visuals.widgets.active.weak_bg_fill = background.lerp_to_gamma(accent, 0.35);
        style.visuals.selection.bg_fill = background.lerp_to_gamma(accent, 0.38);
        style.visuals.selection.stroke = Stroke::new(1.0_f32, accent);
        style.spacing.item_spacing = egui::vec2(9.0, 9.0);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        style.spacing.interact_size.y = 30.0;
        style.visuals.widgets.inactive.corner_radius = 6.into();
        style.visuals.widgets.hovered.corner_radius = 6.into();
        style.visuals.widgets.active.corner_radius = 6.into();
        ctx.set_style(style);
        let options = std::array::from_fn(|index| Options::new(index, &session.name));
        let reference = session.references.first().cloned().unwrap_or_default();
        let icon = eframe::icon_data::from_png_bytes(ICON_PNG)
            .ok()
            .map(|icon| {
                ctx.load_texture(
                    "K-RNDR icon",
                    ColorImage::from_rgba_unmultiplied(
                        [icon.width as usize, icon.height as usize],
                        &icon.rgba,
                    ),
                    egui::TextureOptions::LINEAR,
                )
            });
        let mut studio = Self {
            session,
            manifest,
            theme,
            icon,
            mode: 0,
            options,
            previews: std::array::from_fn(|_| None),
            lifts: BTreeMap::new(),
            parts: Vec::new(),
            reference,
            ratio: [2, 1, 1, 1],
            resolution: 1,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            job: None,
            status: String::new(),
            error: false,
            auto_preview: true,
            observations: None,
            attempts: std::array::from_fn(|_| None),
            export_dir: None,
            last_export: None,
            saved_setup: None,
            saved_at: Instant::now(),
        };
        if let Some(path) = studio.session.preferences.clone().filter(|p| p.is_file())
            && let Err(error) = studio.apply_setup(&path, true)
        {
            studio.fail(format!("Could not restore the last setup: {error}"));
        }
        studio.saved_setup = Some(studio.current_setup());
        studio
    }

    fn request(&self, mode: usize, edge: u32) -> Request {
        let mut options = self.options[mode].clone();
        let (w, h): (f64, f64) =
            [(1.0, 1.0), (4.0, 3.0), (16.0, 9.0), (3.0, 4.0)][self.ratio[mode]];
        let scale: f64 = w.max(h);
        if edge == PREVIEW_EDGE {
            options.quality = "basic".into();
        }
        options.width = (edge as f64 * w / scale).round() as u32;
        options.height = (edge as f64 * h / scale).round() as u32;
        let parts = if mode == 0 || mode == 2 {
            self.parts.clone()
        } else {
            Vec::new()
        };
        let lifts = if mode == 2 {
            self.lifts.clone()
        } else {
            BTreeMap::new()
        };
        Request {
            options,
            lifts,
            parts,
        }
    }

    fn start_job(&mut self, destination: Option<ExportTarget>) {
        if self
            .job
            .as_ref()
            .is_some_and(|job| job.destination.is_some())
        {
            return;
        }
        let preview = destination.is_none();
        let edge = if preview {
            PREVIEW_EDGE
        } else {
            [1920, 2560, 3840][self.resolution]
        };
        let request = self.request(self.mode, edge);
        if preview
            && self
                .job
                .as_ref()
                .is_some_and(|job| job.request.as_ref() == Some(&request))
        {
            return;
        }
        if let Some(job) = self.job.take() {
            self.attempts[job.mode] = None;
        }
        if preview {
            self.attempts[self.mode] = Some(request.clone());
        }
        match self.spawn_job(request, destination) {
            Ok(job) => {
                self.error = false;
                self.status = if preview {
                    "Preparing preview…"
                } else {
                    "Preparing PNG…"
                }
                .into();
                self.job = Some(job);
            }
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn spawn_job(
        &self,
        request: Request,
        destination: Option<ExportTarget>,
    ) -> Result<Job, Box<dyn Error>> {
        let directory = self.manifest.parent().ok_or("Missing session directory")?;
        let workspace = tempfile::Builder::new()
            .prefix("job-")
            .tempdir_in(directory)?;
        let request_path = workspace.path().join("request.json");
        let path = workspace.path().join("image.png");
        let log = workspace.path().join("render.log");
        fs::write(&request_path, serde_json::to_vec(&request)?)?;
        let mut command = Command::new(&self.session.python);
        command
            .arg(&self.session.worker)
            .arg("render")
            .arg(&self.manifest)
            .arg(request_path)
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&log)?);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = command.spawn()?;
        Ok(Job {
            child,
            log,
            path,
            mode: self.mode,
            request: destination.is_none().then_some(request),
            destination,
            workspace,
            started: Instant::now(),
        })
    }

    fn cancel_job(&mut self) {
        if let Some(job) = self.job.take() {
            if job.request.is_some() {
                self.attempts[self.mode] = Some(self.request(self.mode, PREVIEW_EDGE));
            }
            self.status = if job.destination.is_some() {
                "Export canceled"
            } else {
                "Preview canceled"
            }
            .into();
            self.error = false;
        }
    }

    fn schedule_preview(&mut self, ctx: &Context) {
        let request = self.request(self.mode, PREVIEW_EDGE);
        let time = Instant::now();
        if self
            .observations
            .as_ref()
            .is_none_or(|(scene, seen, _)| *scene != self.mode || seen != &request)
        {
            self.observations = Some((self.mode, request.clone(), time + PREVIEW_DELAY));
        }
        if !self.auto_preview
            || self.attempts[self.mode].as_ref() == Some(&request)
            || self.previews[self.mode]
                .as_ref()
                .is_some_and(|image| image.request == request)
            || self
                .job
                .as_ref()
                .is_some_and(|job| job.destination.is_some())
        {
            return;
        }
        let deadline = self.observations.as_ref().unwrap().2;
        if time >= deadline {
            self.start_job(None);
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(deadline - time);
        }
    }

    fn fail(&mut self, message: String) {
        self.status = message;
        self.error = true;
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(job) = self.job.as_mut() else { return };
        let result = match job.child.try_wait() {
            Ok(None) => {
                if let Ok(progress) = fs::read_to_string(job.workspace.path().join("progress.txt"))
                {
                    self.status = progress;
                }
                ctx.request_repaint_after(Duration::from_millis(110));
                return;
            }
            Ok(Some(status)) => Ok(status),
            Err(error) => Err(error),
        };
        let mut job = self.job.take().unwrap();
        match result {
            Ok(status) if status.success() => {
                if let Some(request) = job.request.take() {
                    match image::open(&job.path) {
                        Ok(image) => {
                            let rgba = image.into_rgba8();
                            let color = ColorImage::from_rgba_unmultiplied(
                                [rgba.width() as usize, rgba.height() as usize],
                                rgba.as_raw(),
                            );
                            let texture = ctx.load_texture(
                                MODES[job.mode],
                                color,
                                egui::TextureOptions::LINEAR,
                            );
                            self.previews[job.mode] = Some(Preview { texture, request });
                            self.status = format!(
                                "Preview ready · {:.1} s",
                                job.started.elapsed().as_secs_f32()
                            );
                        }
                        Err(error) => self.fail(format!("Could not open the preview: {error}")),
                    }
                } else if let Some(destination) = job.destination.take() {
                    match persist_file(&job.path, &destination) {
                        Ok(()) => {
                            self.status = format!("Saved {}", destination.path.display());
                            self.last_export = Some(destination.path);
                        }
                        Err(error) => self.fail(format!("Could not save PNG: {error}")),
                    }
                }
            }
            Ok(status) => {
                let log = fs::read_to_string(job.log.as_path()).unwrap_or_default();
                let relevant = log
                    .lines()
                    .rev()
                    .find(|line| !line.is_empty() && !line.contains("Debug:"));
                self.fail(
                    relevant
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Renderer exited with {status}.")),
                );
            }
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn export(&mut self) {
        let mode = MODES[self.mode].to_lowercase().replace(' ', "-");
        let mut dialog = rfd::FileDialog::new()
            .set_title("Export render")
            .set_file_name(format!("{}-{mode}.png", self.session.name))
            .add_filter("PNG image", &["png"]);
        if let Some(parent) = self
            .export_dir
            .as_deref()
            .or_else(|| self.session.original.parent())
        {
            dialog = dialog.set_directory(parent);
        }
        if let Some(selected) = dialog.save_file() {
            let path = png_path(&selected);
            let replace = path.exists();
            if replace
                && path != selected
                && rfd::MessageDialog::new()
                    .set_title("Replace existing PNG?")
                    .set_description(format!("{} already exists.", path.display()))
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show()
                    != rfd::MessageDialogResult::Yes
            {
                return;
            }
            self.export_dir = path.parent().map(Path::to_path_buf);
            self.start_job(Some(ExportTarget { path, replace }));
        }
    }

    fn save_setup(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Save render setup")
            .set_file_name(format!("{}-render-setup.json", self.session.name))
            .add_filter("Render setup", &["json"])
            .save_file()
        else {
            return;
        };
        match write_setup(&path, &self.current_setup()) {
            Ok(()) => {
                self.status = format!("Saved {}", path.display());
                self.error = false;
            }
            Err(error) => self.fail(format!("Could not save setup: {error}")),
        }
    }

    fn current_setup(&self) -> Setup {
        let board_dir = self.session.original.parent().unwrap_or(Path::new("."));
        let project_dir = board_dir
            .ancestors()
            .find(|dir| dir.join(".git").exists())
            .unwrap_or(board_dir);
        let mut parts = self.parts.clone();
        for part in &mut parts {
            let absolute = part
                .path
                .canonicalize()
                .unwrap_or_else(|_| part.path.clone());
            if absolute.starts_with(project_dir) {
                let common = board_dir
                    .ancestors()
                    .find(|dir| absolute.starts_with(dir))
                    .unwrap_or(board_dir);
                if let (Ok(up), Ok(down)) = (
                    board_dir.strip_prefix(common),
                    absolute.strip_prefix(common),
                ) {
                    let mut relative = PathBuf::new();
                    for _ in up.components() {
                        relative.push("..");
                    }
                    relative.push(down);
                    part.path = relative;
                }
            }
        }
        Setup {
            version: 1,
            options: self.options.clone(),
            ratio: self.ratio,
            resolution: self.resolution,
            parts,
            lifts: self.lifts.clone(),
            auto_preview: self.auto_preview,
            scene: self.mode,
        }
    }

    fn remember_setup(&mut self) {
        let Some(path) = self.session.preferences.as_deref() else {
            return;
        };
        let setup = self.current_setup();
        if self.saved_setup.as_ref() == Some(&setup) {
            return;
        }
        if write_setup(path, &setup).is_ok() {
            self.saved_setup = Some(setup);
        }
    }

    fn open_setup(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Open render setup")
            .add_filter("Render setup", &["json"])
            .pick_file()
        else {
            return;
        };
        if let Err(error) = self.apply_setup(&path, false) {
            self.fail(format!("Could not open the setup: {error}"));
        }
    }

    fn apply_setup(&mut self, path: &Path, restore: bool) -> Result<(), Box<dyn Error>> {
        let mut setup: Setup = serde_json::from_slice(&fs::read(path)?)?;
        if setup.version != 1
            || setup.ratio.iter().any(|index| *index >= 4)
            || setup.resolution >= 3
            || setup.scene >= MODES.len()
        {
            return Err("Unsupported render setup format.".into());
        }
        for (index, option) in setup.options.iter().enumerate() {
            if option.mode != MODES[index]
                || !BACKDROPS.contains(&option.backdrop.as_str())
                || !LIGHTS.contains(&option.lighting.as_str())
                || !["basic", "high"].contains(&option.quality.as_str())
                || !(0.6..=2.3).contains(&option.spacing)
                || !["Top", "Bottom", "Front", "Back", "Left", "Right"]
                    .contains(&option.side.as_str())
            {
                return Err("The setup contains invalid render settings.".into());
            }
        }
        let board_dir = self.session.original.parent().unwrap_or(Path::new("."));
        for part in &mut setup.parts {
            if part.path.is_relative() {
                part.path = board_dir.join(&part.path);
            }
        }
        self.options = setup.options;
        self.ratio = setup.ratio;
        self.resolution = setup.resolution;
        self.parts = setup.parts;
        self.lifts = setup
            .lifts
            .into_iter()
            .filter(|(name, _)| self.session.references.contains(name))
            .collect();
        self.attempts = std::array::from_fn(|_| None);
        if restore {
            self.auto_preview = setup.auto_preview;
            self.mode = setup.scene;
        } else {
            self.status = format!("Opened {}", path.display());
            self.error = false;
            if !self.auto_preview {
                self.start_job(None);
            }
        }
        Ok(())
    }

    fn select_scene(&mut self, index: usize) {
        if index == self.mode {
            return;
        }
        if self.job.as_ref().is_some_and(|job| job.request.is_some()) {
            if let Some(job) = self.job.take() {
                self.attempts[job.mode] = None;
            }
            self.status.clear();
        }
        self.mode = index;
        self.zoom = 1.0;
        self.pan = egui::Vec2::ZERO;
    }

    fn titlebar(&mut self, ctx: &Context) {
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            let accent = rgb(self.theme.accent);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                if let Some(icon) = &self.icon {
                    ui.image((icon.id(), egui::Vec2::splat(37.0)));
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new("K-RNDR").size(23.0).strong());
                    let title = &self.session.name;
                    let width = (ui.ctx().content_rect().width() * 0.29).min(325.0);
                    ui.set_max_width(width.max(200.0));
                    ui.add(
                        egui::Label::new(RichText::new(title).color(accent))
                            .truncate()
                            .wrap_mode(egui::TextWrapMode::Truncate),
                    )
                    .on_hover_text(self.session.original.display().to_string());
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(10.0);
                    let exporting = self
                        .job
                        .as_ref()
                        .is_some_and(|job| job.destination.is_some());
                    let text = if luminance(accent) >= 138.0 {
                        Color32::from_rgb(23, 17, 33)
                    } else {
                        Color32::WHITE
                    };
                    let primary = egui::Button::new(
                        RichText::new(if exporting {
                            "Exporting…"
                        } else {
                            "Export PNG"
                        })
                        .strong()
                        .color(text),
                    )
                    .fill(accent)
                    .corner_radius(7)
                    .min_size(egui::vec2(108.0, 34.0));
                    if ui
                        .add_enabled(!exporting, primary)
                        .on_hover_text("Export at full size · Ctrl+S")
                        .clicked()
                    {
                        self.export();
                    }
                    let button = egui::Button::new(if self.job.is_some() {
                        "Cancel"
                    } else {
                        "Render Preview"
                    })
                    .corner_radius(7)
                    .min_size(egui::vec2(118.0, 34.0));
                    if ui
                        .add(button)
                        .on_hover_text("Render Preview · Ctrl+R")
                        .clicked()
                    {
                        if self.job.is_some() {
                            self.cancel_job();
                        } else {
                            self.start_job(None);
                        }
                    }
                    ui.menu_button("Setup", |ui| {
                        if ui.button("Open Setup…").clicked() {
                            ui.close();
                            self.open_setup();
                        }
                        if ui.button("Save Setup…").clicked() {
                            ui.close();
                            self.save_setup();
                        }
                    });
                });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                for (index, name) in MODES.iter().enumerate() {
                    let selected = self.mode == index;
                    let color = if selected {
                        accent
                    } else {
                        ui.visuals().text_color()
                    };
                    let fill = if selected {
                        rgb(self.theme.background).lerp_to_gamma(accent, 0.20)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let tab = egui::Button::new(RichText::new(*name).color(color).strong())
                        .fill(fill)
                        .corner_radius(6)
                        .min_size(egui::vec2(96.0, 30.0));
                    if ui.add(tab).on_hover_text(DESCRIPTIONS[index]).clicked() {
                        self.select_scene(index);
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(11.0);
                    ui.checkbox(&mut self.auto_preview, "Auto preview")
                        .on_hover_text("Refresh after changing a render setting");
                });
            });
            ui.add_space(6.0);
        });
    }

    fn sidebar(&mut self, ctx: &Context) {
        egui::SidePanel::right("controls")
            .resizable(true)
            .default_width(311.0)
            .width_range(286.0..=424.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.label(RichText::new(MODES[self.mode]).size(21.0).strong());
                                ui.label(RichText::new(DESCRIPTIONS[self.mode]).weak());
                                if self.mode == 2 {
                                    self.parts(ui);
                                }
                                self.appearance(ui);
                                if self.mode == 3 {
                                    self.stack(ui);
                                } else {
                                    self.camera(ui);
                                }
                                if self.mode == 0 {
                                    self.parts(ui);
                                }
                                self.output(ui);
                            });
                    });
            });
    }

    fn appearance(&mut self, ui: &mut egui::Ui) {
        let options = &mut self.options[self.mode];
        ui.separator();
        ui.label(RichText::new("Appearance").strong());
        field(ui, "Backdrop", |ui| {
            string_combo(ui, "backdrop", &mut options.backdrop, &BACKDROPS)
        });
        if self.mode != 3 {
            field(ui, "Lighting", |ui| {
                string_combo(ui, "lighting", &mut options.lighting, &LIGHTS)
            });
            ui.checkbox(&mut options.stackup_colors, "Use board stackup colors");
        } else {
            ui.label(RichText::new(format!("Layer colors from {}", self.theme.name)).weak());
        }
        egui::CollapsingHeader::new("Image text")
            .id_salt(self.mode)
            .default_open(!options.title.is_empty() || !options.subtitle.is_empty())
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut options.title)
                        .char_limit(75)
                        .desired_width(f32::INFINITY)
                        .hint_text("Title"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut options.subtitle)
                        .char_limit(110)
                        .desired_width(f32::INFINITY)
                        .hint_text("Subtitle"),
                );
            });
    }

    fn camera(&mut self, ui: &mut egui::Ui) {
        let options = &mut self.options[self.mode];
        ui.separator();
        ui.label(RichText::new("Camera").strong());
        ui.horizontal(|ui| {
            for (name, value) in [
                ("Hero", [-32.0, 0.0, 27.0]),
                ("Low", [-63.0, 0.0, 32.0]),
                ("Top-down", [0.0, 0.0, 0.0]),
            ] {
                if ui.button(name).clicked() {
                    options.rotation = value;
                }
            }
        });
        if self.mode != 0 {
            field(ui, "View", |ui| {
                string_combo(
                    ui,
                    "side",
                    &mut options.side,
                    &["Top", "Bottom", "Front", "Back", "Left", "Right"],
                )
            });
        }
        ui.horizontal(|ui| {
            for (axis, angle) in ["X ", "Y ", "Z "]
                .into_iter()
                .zip(options.rotation.iter_mut())
            {
                ui.add(
                    egui::DragValue::new(angle)
                        .range(-180.0..=180.0)
                        .max_decimals(1)
                        .prefix(axis)
                        .suffix("°")
                        .speed(0.6),
                );
            }
        });
        ui.checkbox(&mut options.perspective, "Perspective projection");
    }

    fn stack(&mut self, ui: &mut egui::Ui) {
        let options = &mut self.options[self.mode];
        ui.separator();
        ui.label(RichText::new("Layer separation").strong());
        ui.add(
            egui::Slider::new(&mut options.spacing, 0.6..=2.3)
                .suffix("×")
                .text("Gap"),
        );
        ui.checkbox(&mut options.labels, "Draw layer names and leader lines");
    }

    fn parts(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        egui::CollapsingHeader::new("Assembly parts")
            .id_salt(self.mode)
            .default_open(self.mode == 2)
            .show(ui, |ui| {
                if self.mode == 2 && !self.session.references.is_empty() {
                    ui.label("Lift a board component");
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("reference")
                            .width(125.0)
                            .selected_text(&self.reference)
                            .show_ui(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(235.0)
                                    .show(ui, |ui| {
                                        for name in &self.session.references {
                                            ui.selectable_value(
                                                &mut self.reference,
                                                name.clone(),
                                                name,
                                            );
                                        }
                                    });
                            });
                        if ui.button("Lift").clicked() {
                            self.lifts.entry(self.reference.clone()).or_insert(8.0);
                        }
                    });
                    let mut remove = None;
                    for (name, lift) in self.lifts.iter_mut() {
                        ui.horizontal(|ui| {
                            ui.strong(name);
                            distance(ui, lift, "Lift ");
                            if ui.small_button("Remove").clicked() {
                                remove = Some(name.clone());
                            }
                        });
                    }
                    if let Some(name) = remove {
                        self.lifts.remove(&name);
                    }
                }
                if ui.button("Add STEP or VRML model…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .set_title("Add 3D model")
                        .set_directory(self.session.original.parent().unwrap_or(Path::new(".")))
                        .add_filter("KiCad 3D models", &["step", "stp", "wrl", "wrz"])
                        .pick_file()
                {
                    self.parts.push(Part {
                        path,
                        x: 0.0,
                        y: 0.0,
                        z: 12.0,
                        assembled_z: 0.0,
                        rotation: 0.0,
                    });
                }
                if !self.parts.is_empty() {
                    ui.label(RichText::new("Offsets are relative to the board center.").weak());
                }
                let mut remove = None;
                for (index, part) in self.parts.iter_mut().enumerate() {
                    let name = part
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let display: String = name.chars().take(29).collect();
                    let display = if display.len() < name.len() {
                        format!("{display}…")
                    } else {
                        display
                    };
                    ui.push_id(index, |ui| {
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(display).strong())
                                    .on_hover_text(name);
                                if ui.small_button("×").on_hover_text("Remove model").clicked() {
                                    remove = Some(index);
                                }
                            });
                            ui.horizontal(|ui| {
                                distance(ui, &mut part.x, "X ");
                                distance(ui, &mut part.y, "Y ");
                            });
                            ui.horizontal(|ui| {
                                let z = if self.mode == 2 {
                                    &mut part.z
                                } else {
                                    &mut part.assembled_z
                                };
                                distance(ui, z, "Z ");
                                ui.add(
                                    egui::DragValue::new(&mut part.rotation)
                                        .range(-180.0..=180.0)
                                        .prefix("Yaw ")
                                        .suffix("°")
                                        .speed(0.8),
                                );
                            });
                        });
                    });
                }
                if let Some(index) = remove {
                    self.parts.remove(index);
                }
            });
    }

    fn output(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label(RichText::new("PNG output").strong());
        field(ui, "Canvas", |ui| {
            index_combo(
                ui,
                "ratio",
                &mut self.ratio[self.mode],
                &[
                    "Square · 1:1",
                    "Landscape · 4:3",
                    "Wide · 16:9",
                    "Portrait · 3:4",
                ],
            )
        });
        field(ui, "Longest edge", |ui| {
            index_combo(
                ui,
                "size",
                &mut self.resolution,
                &["1920 px", "2560 px", "3840 px"],
            )
        });
        if self.mode != 3 {
            field(ui, "Ray tracing", |ui| {
                let quality = &mut self.options[self.mode].quality;
                let mut index = usize::from(quality == "high");
                index_combo(ui, "quality", &mut index, &["Fast", "High"]);
                *quality = ["basic", "high"][index].into();
            });
        }
    }

    fn stage(&mut self, ctx: &Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            let accent = rgb(self.theme.accent);
            let background = rgb(self.theme.background);
            let grid = rgb(self.theme.grid);
            Frame::new()
                .inner_margin(egui::Margin::same(13))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Preview").size(16.0).strong());
                        let using_old = self.previews[self.mode].as_ref().is_some_and(|image| {
                            image.request != self.request(self.mode, PREVIEW_EDGE)
                        });
                        if using_old {
                            let busy = self
                                .job
                                .as_ref()
                                .is_some_and(|job| job.mode == self.mode && job.request.is_some());
                            ui.label(
                                RichText::new(if busy { "Updating" } else { "Out of date" })
                                    .color(accent),
                            );
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("+").on_hover_text("Zoom in").clicked() {
                                self.zoom = (self.zoom * 1.25).min(6.0);
                            }
                            if ui.button("−").on_hover_text("Zoom out").clicked() {
                                self.zoom = (self.zoom / 1.25).max(1.0);
                            }
                            if ui
                                .button("Fit")
                                .on_hover_text("Fit preview to window")
                                .clicked()
                            {
                                self.zoom = 1.0;
                                self.pan = egui::Vec2::ZERO;
                            }
                        });
                    });
                    let (region, response) = ui.allocate_exact_size(
                        egui::vec2(
                            ui.available_width(),
                            (ui.available_height() - 4.0).max(50.0),
                        ),
                        egui::Sense::drag(),
                    );
                    let painter = ui.painter().with_clip_rect(region.shrink(1.0));
                    ui.painter().rect(
                        region,
                        10,
                        background,
                        Stroke::new(1.0_f32, grid),
                        egui::StrokeKind::Inside,
                    );
                    if let Some(preview) = &self.previews[self.mode] {
                        let pane = region.shrink(16.0);
                        let size = preview.texture.size_vec2();
                        let fit =
                            (pane.width().max(2.0) / size.x).min(pane.height().max(2.0) / size.y);
                        if response.hovered() {
                            let scroll = ctx.input(|input| input.smooth_scroll_delta.y);
                            if scroll.abs() > 0.1 {
                                let old = self.zoom;
                                self.zoom = (old * (scroll * 0.004).exp()).clamp(1.0, 6.0);
                                if let Some(cursor) = response.hover_pos() {
                                    let offset = cursor - pane.center();
                                    self.pan = offset + (self.pan - offset) * (self.zoom / old);
                                }
                            }
                        }
                        if response.dragged() && self.zoom > 1.0 {
                            self.pan += response.drag_delta();
                        }
                        let scaled = size * fit * self.zoom;
                        let limit = ((scaled - pane.size()) / 2.0).max(egui::Vec2::ZERO);
                        self.pan.x = self.pan.x.clamp(-limit.x, limit.x);
                        self.pan.y = self.pan.y.clamp(-limit.y, limit.y);
                        let rect = egui::Rect::from_center_size(pane.center() + self.pan, scaled);
                        let visible = rect.intersect(pane);
                        let painter = painter.with_clip_rect(pane);
                        if visible.is_positive()
                            && preview.request.options.backdrop == "Transparent"
                        {
                            let tint = if luminance(background) < 128.0 {
                                Color32::WHITE
                            } else {
                                Color32::BLACK
                            };
                            painter.rect_filled(visible, 0, background.lerp_to_gamma(tint, 0.12));
                            let unit = 12.0;
                            let from = ((visible.min - rect.min) / unit).floor();
                            let to = ((visible.max - rect.min) / unit).ceil();
                            for y in from.y as i32..to.y as i32 {
                                for x in from.x as i32..to.x as i32 {
                                    if (x + y) % 2 == 0 {
                                        let pos =
                                            rect.min + egui::vec2(x as f32 * unit, y as f32 * unit);
                                        painter.rect_filled(
                                            egui::Rect::from_min_size(pos, egui::Vec2::splat(unit))
                                                .intersect(visible),
                                            0,
                                            background.lerp_to_gamma(tint, 0.22),
                                        );
                                    }
                                }
                            }
                        }
                        painter.image(
                            preview.texture.id(),
                            rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        let ink = grid.gamma_multiply(0.50);
                        let mut y = region.top() + 23.0;
                        while y < region.bottom() - 10.0 {
                            let mut x = region.left() + 23.0;
                            while x < region.right() - 10.0 {
                                painter.circle_filled(egui::pos2(x, y), 0.75, ink);
                                x += 24.0;
                            }
                            y += 24.0;
                        }
                        let text = if self.error {
                            "Preview unavailable"
                        } else if self
                            .job
                            .as_ref()
                            .is_some_and(|job| job.mode == self.mode && job.request.is_some())
                        {
                            "Rendering preview…"
                        } else if self.auto_preview
                            && self
                                .job
                                .as_ref()
                                .is_some_and(|job| job.destination.is_some())
                        {
                            "Preview queued after export"
                        } else {
                            "Render a preview to see this scene"
                        };
                        let galley = painter.layout_no_wrap(
                            text.into(),
                            egui::FontId::proportional(15.0),
                            ui.visuals().text_color(),
                        );
                        let card = egui::Rect::from_center_size(
                            region.center(),
                            galley.size() + egui::vec2(30.0, 19.0),
                        );
                        painter.rect(
                            card,
                            7,
                            ui.visuals().panel_fill,
                            Stroke::new(1.0_f32, grid),
                            egui::StrokeKind::Inside,
                        );
                        painter.galley(
                            region.center() - galley.size() / 2.0,
                            galley,
                            Color32::PLACEHOLDER,
                        );
                    }
                });
        });
    }

    fn footer(&mut self, ctx: &Context) {
        if self.error {
            egui::TopBottomPanel::bottom("render-error").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new(&self.status).color(ui.visuals().error_fg_color));
                });
            });
        }
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                let edge = [1920, 2560, 3840][self.resolution];
                let opts = self.request(self.mode, edge).options;
                let mut meta = format!("{} × {} px PNG", opts.width, opts.height);
                if let (Some([w, h]), Some(layers)) =
                    (self.session.board_size, self.session.copper_layers)
                {
                    meta = format!("{w:.1} × {h:.1} mm  ·  {layers} copper layers  ·  {meta}");
                }
                ui.label(RichText::new(meta).weak().small());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(5.0);
                    ui.label(
                        RichText::new(&self.theme.name)
                            .color(rgb(self.theme.accent))
                            .small(),
                    );
                    if self.job.is_some() {
                        ui.spinner();
                    } else if let Some(path) = &self.last_export
                        && ui.small_button("Copy PNG path").clicked()
                    {
                        ctx.copy_text(path.display().to_string());
                    }
                    if !self.error {
                        ui.add(egui::Label::new(RichText::new(&self.status).small()).truncate())
                            .on_hover_text(&self.status);
                    }
                });
            });
            ui.add_space(3.0);
        });
    }
}

impl eframe::App for Studio {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::R)) {
            self.start_job(None);
        }
        if !self
            .job
            .as_ref()
            .is_some_and(|job| job.destination.is_some())
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
        {
            self.export();
        }
        self.titlebar(ctx);
        self.footer(ctx);
        self.sidebar(ctx);
        self.stage(ctx);
        self.schedule_preview(ctx);
        if self.session.preferences.is_some() && self.saved_at.elapsed() >= Duration::from_secs(2) {
            self.remember_setup();
            self.saved_at = Instant::now();
        }
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        self.job.take();
        self.remember_setup();
        if self
            .manifest
            .file_name()
            .is_some_and(|name| name == "session.json")
            && let Some(directory) = self.manifest.parent()
            && directory
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("kicad-render-studio-"))
        {
            let _ = fs::remove_dir_all(directory);
        }
    }
}

fn luminance(color: Color32) -> f32 {
    0.2126 * f32::from(color.r()) + 0.7152 * f32::from(color.g()) + 0.0722 * f32::from(color.b())
}

fn png_path(selected: &Path) -> PathBuf {
    if selected
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        selected.to_path_buf()
    } else {
        selected.with_extension("png")
    }
}

fn persist_file(source: &Path, target: &ExportTarget) -> std::io::Result<()> {
    let directory = target.path.parent().unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    std::io::copy(&mut File::open(source)?, &mut staged)?;
    if target.replace {
        staged.persist(&target.path)?;
    } else {
        staged.persist_noclobber(&target.path)?;
    }
    Ok(())
}

fn write_setup(path: &Path, setup: &Setup) -> Result<(), Box<dyn Error>> {
    use std::io::Write;
    let directory = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(directory)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    staged.write_all(&serde_json::to_vec_pretty(setup)?)?;
    staged.persist(path)?;
    Ok(())
}

fn field(ui: &mut egui::Ui, label: &str, value: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized([92.0, 26.0], egui::Label::new(label));
        value(ui);
    });
}

fn string_combo(ui: &mut egui::Ui, id: &str, selected: &mut String, choices: &[&str]) {
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width())
        .selected_text(selected.as_str())
        .show_ui(ui, |ui| {
            for choice in choices {
                if ui.selectable_label(selected == choice, *choice).clicked() {
                    *selected = (*choice).to_owned();
                }
            }
        });
}

fn index_combo(ui: &mut egui::Ui, id: &str, selected: &mut usize, choices: &[&str]) {
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width())
        .selected_text(choices[*selected])
        .show_ui(ui, |ui| {
            for (index, choice) in choices.iter().enumerate() {
                ui.selectable_value(selected, index, *choice);
            }
        });
}

fn distance(ui: &mut egui::Ui, value: &mut f64, label: &str) {
    ui.add(
        egui::DragValue::new(value)
            .range(-500.0..=500.0)
            .max_decimals(2)
            .speed(0.16)
            .prefix(label)
            .suffix(" mm"),
    );
}

#[cfg(target_os = "linux")]
fn attach_to_editor(cc: &eframe::CreationContext<'_>, parent: Option<u64>) {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    let Some(parent) = parent else { return };
    if let (Ok(display), Ok(window), Ok(xlib)) = (
        cc.display_handle(),
        cc.window_handle(),
        x11_dl::xlib::Xlib::open(),
    ) && let (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(window)) =
        (display.as_raw(), window.as_raw())
        && let Some(display) = display.display
    {
        // Both handles belong to eframe and are valid for the creation callback.
        unsafe {
            (xlib.XSetTransientForHint)(display.as_ptr().cast(), window.window, parent as _);
            (xlib.XFlush)(display.as_ptr().cast());
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("Open K-RNDR from KiCad.")?,
    );
    let session: Session = serde_json::from_slice(&fs::read(&manifest)?)?;
    let theme: Palette = Command::new(&session.python)
        .arg(&session.worker)
        .arg("theme")
        .arg(&manifest)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice(&output.stdout).ok())
        .unwrap_or_default();
    let title = format!("K-RNDR — {}", session.name);
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1200.0, 790.0])
        .with_min_inner_size([790.0, 550.0])
        .with_app_id("kicad-render-studio");
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON_PNG) {
        viewport = viewport.with_icon(icon);
    }
    let native = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        &title,
        native,
        Box::new(move |cc| {
            #[cfg(target_os = "linux")]
            attach_to_editor(cc, session.parent_xid);
            Ok(Box::new(Studio::new(
                session,
                manifest,
                theme,
                &cc.egui_ctx,
            )))
        }),
    )?;
    Ok(())
}
