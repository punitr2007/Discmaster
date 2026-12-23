//! App state, the background job, and Simple mode.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::Duration;

use discmaster_core::convert::{AudioFormat, VideoPreset};
use discmaster_core::drives::{self, Drive};
use discmaster_core::ffmpeg::Tool;
use discmaster_core::rip::{self, Disc, DiscKind};
use discmaster_core::{Job, ProgressEvent, cdda, launcher};
use eframe::egui::{self, Context, Key, KeyboardShortcut, Modifiers, RichText, Ui};

use crate::advanced::{Advanced, Tab};
use crate::os;

const RESCAN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::R);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
const QUIT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Q);

pub const VIDEO_EXTS: &[&str] = &["dat", "mpg", "mpeg", "vob", "mp4", "avi", "mkv", "mov"];
const RECOVER_EXTS: &[&str] = &["cue", "bin", "toc", "dat", "mpg", "mpeg", "vob", "mp4", "avi", "mkv", "mov"];

pub struct DriveInfo {
    pub drive: Drive,
    pub disc: Option<Disc>,
}

/// A file or disc folder the user opened or dropped.
struct Picked {
    path: PathBuf,
    disc: Option<Disc>,
}

/// What the Rip button will work on.
#[derive(Clone)]
struct Source {
    name: String,
    disc: Option<Disc>,
    mount: Option<PathBuf>,
    device: Option<String>,
    file: Option<PathBuf>,
}

pub struct Running {
    rx: Receiver<ProgressEvent>,
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<()>,
    stage: String,
    step: (usize, usize),
    /// Overall 0..=1; never moves backwards.
    fraction: f32,
    eta: Option<u64>,
    warnings: usize,
    folder: PathBuf,
    /// The folder was made for this job, so remove it again if it stays empty.
    own_folder: bool,
    /// The drive this job read from, offered for ejecting when it finishes.
    device: Option<String>,
}

pub enum Outcome {
    Done { files: usize, warnings: usize, folder: PathBuf, device: Option<String> },
    Cancelled,
    Failed(String),
}

type Then = Box<dyn FnOnce(&mut App, Vec<PathBuf>)>;

pub struct App {
    ctx: Context,
    pub drives: Vec<DriveInfo>,
    scan: Option<(Receiver<Vec<DriveInfo>>, Sender<()>)>,
    busy: Arc<AtomicBool>,
    drive_idx: usize,
    picked: Option<Picked>,
    pub video: VideoPreset,
    pub audio: AudioFormat,
    base: Option<PathBuf>,
    pub missing: Vec<Tool>,
    offer_install: bool,
    pub running: Option<Running>,
    pub outcome: Option<Outcome>,
    pub log: Vec<String>,
    dialog: Option<(Receiver<Vec<PathBuf>>, Then)>,
    pub show_advanced: bool,
    pub adv: Advanced,
}

fn missing_tools() -> Vec<Tool> {
    Tool::ALL.into_iter().filter(|t| t.find().is_none() && !(cfg!(windows) && *t == Tool::Cdparanoia)).collect()
}

/// Watch for disc changes. Listing drives is cheap; discs are only read when something changed.
fn spawn_scanner(ctx: Context, busy: Arc<AtomicBool>) -> (Receiver<Vec<DriveInfo>>, Sender<()>) {
    let (tx, rx) = mpsc::channel();
    let (rescan_tx, rescan_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut last = None;
        let mut force = true;
        loop {
            if !busy.load(Ordering::Relaxed) {
                let now = drives::list();
                if force || last.as_ref() != Some(&now) {
                    last = Some(now.clone());
                    let infos = now
                        .into_iter()
                        .map(|drive| DriveInfo { disc: rip::detect(drive.mount.as_deref(), Some(&drive.device)), drive })
                        .collect();
                    if tx.send(infos).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
            force = match rescan_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(()) => true,
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => return,
            };
        }
    });
    (rx, rescan_tx)
}

fn set_look(ctx: &Context) {
    // Latin and symbols come from egui; other scripts from the OS. Devanagari is bundled so it always renders.
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "devanagari".into(),
        Arc::new(egui::FontData::from_static(include_bytes!("../assets/NotoSansDevanagari-Regular.ttf"))),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("devanagari".into());
    }
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|s| {
        use egui::TextStyle::{Body, Button, Heading, Monospace, Small};
        for (style, size) in [(Small, 12.0), (Body, 15.0), (Button, 15.0), (Heading, 21.0), (Monospace, 13.0)] {
            if let Some(f) = s.text_styles.get_mut(&style) {
                f.size = size;
            }
        }
        s.visuals.weak_text_alpha = 0.85; // the default is too faint to read comfortably
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
    });
}

impl App {
    pub fn new(ctx: &Context) -> Self {
        let mut app = Self::without_scanner(ctx);
        app.scan = Some(spawn_scanner(ctx.clone(), app.busy.clone()));
        app
    }

    pub fn without_scanner(ctx: &Context) -> Self {
        set_look(ctx);
        Self {
            ctx: ctx.clone(),
            drives: Vec::new(),
            scan: None,
            busy: Arc::default(),
            drive_idx: 0,
            picked: None,
            video: VideoPreset::default(),
            audio: AudioFormat::default(),
            base: None,
            missing: missing_tools(),
            offer_install: !launcher::is_installed(),
            running: None,
            outcome: None,
            log: Vec::new(),
            dialog: None,
            show_advanced: false,
            adv: Advanced::default(),
        }
    }

    // ── background work ────────────────────────────────────────────────

    /// Run one job on a worker thread. `folder` is what "Open folder" shows afterwards.
    pub fn start(
        &mut self,
        name: &str,
        folder: PathBuf,
        own_folder: bool,
        op: impl FnOnce(&Job) -> discmaster_core::Result<Vec<PathBuf>> + Send + 'static,
    ) {
        if self.running.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Job::new(tx, cancel.clone());
        let worker = std::thread::spawn(move || job.finish(&op(&job)));
        self.busy.store(true, Ordering::Relaxed);
        self.outcome = None;
        self.log.push(format!("── {name}"));
        self.running = Some(Running {
            rx,
            cancel,
            worker,
            stage: name.into(),
            step: (1, 1),
            fraction: 0.0,
            eta: None,
            warnings: 0,
            folder,
            own_folder,
            device: None,
        });
    }

    fn poll(&mut self) {
        while let Some(infos) = self.scan.as_ref().and_then(|(rx, _)| rx.try_recv().ok()) {
            self.set_drives(infos);
        }

        if let Some((rx, then)) = self.dialog.take() {
            match rx.try_recv() {
                Ok(paths) if !paths.is_empty() => then(self, paths),
                Err(TryRecvError::Empty) => self.dialog = Some((rx, then)),
                _ => {} // cancelled
            }
        }

        while let Some(r) = &mut self.running {
            match r.rx.try_recv() {
                Ok(ProgressEvent::Stage { name, idx, total }) => {
                    self.log.push(format!("[{idx}/{total}] {name}"));
                    (r.stage, r.step, r.eta) = (name, (idx, total.max(1)), None);
                    r.advance(0.0);
                }
                Ok(ProgressEvent::Percent { pct, eta_secs }) => {
                    r.eta = eta_secs;
                    r.advance(pct / 100.0);
                }
                Ok(ProgressEvent::Log { line }) => {
                    r.warnings += usize::from(line.starts_with("[WARNING]"));
                    self.log.push(line);
                }
                Ok(ProgressEvent::Done { outputs }) => self.finish(Ok(outputs)),
                Ok(ProgressEvent::Failed { error }) => self.finish(Err(error)),
                Err(TryRecvError::Disconnected) => self.finish(Err("Internal error: the job stopped unexpectedly.".into())),
                Err(TryRecvError::Empty) => {
                    self.ctx.request_repaint_after(Duration::from_millis(100));
                    return;
                }
            }
        }
    }

    /// Keep the chosen drive while it holds a disc; otherwise move to the first drive that does.
    fn set_drives(&mut self, infos: Vec<DriveInfo>) {
        let chosen = self.drives.get(self.drive_idx).map(|d| &d.drive.device);
        let same = infos.iter().position(|d| Some(&d.drive.device) == chosen);
        let with_disc = infos.iter().position(|d| d.disc.is_some());
        self.drive_idx = same.filter(|i| infos[*i].disc.is_some()).or(with_disc).or(same).unwrap_or(0);
        self.drives = infos;
    }

    fn finish(&mut self, result: Result<Vec<PathBuf>, String>) {
        let Some(r) = self.running.take() else { return };
        let _ = r.worker.join();
        self.busy.store(false, Ordering::Relaxed);
        self.outcome = match result {
            Ok(files) if files.is_empty() => {
                self.rescan(); // a mount, not a conversion
                None
            }
            Ok(files) => Some(Outcome::Done { files: files.len(), warnings: r.warnings, folder: r.folder, device: r.device }),
            Err(e) => {
                if r.own_folder {
                    let _ = std::fs::remove_dir(&r.folder); // only succeeds when empty
                }
                let cancelled = r.cancel.load(Ordering::Relaxed);
                self.log.push(if cancelled { "Cancelled.".into() } else { format!("[ERROR] {e}") });
                Some(if cancelled { Outcome::Cancelled } else { Outcome::Failed(e) })
            }
        };
    }

    /// Stop the job and wait for it, so ffmpeg is gone and partial files are deleted before we exit.
    fn shut_down(&mut self) {
        if let Some(r) = self.running.take() {
            r.cancel.store(true, Ordering::Relaxed);
            let _ = r.worker.join();
        }
    }

    fn rescan(&mut self) {
        self.missing = missing_tools();
        if let Some((_, tx)) = &self.scan {
            let _ = tx.send(());
        }
    }

    // ── file dialogs (on a thread, so the window keeps responding) ─────

    fn ask(
        &mut self,
        show: impl FnOnce() -> Option<Vec<PathBuf>> + Send + 'static,
        then: impl FnOnce(&mut App, Vec<PathBuf>) + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(show().unwrap_or_default());
            ctx.request_repaint();
        });
        self.dialog = Some((rx, Box::new(then)));
    }

    pub fn pick_files(&mut self, exts: &[&str], then: impl FnOnce(&mut App, Vec<PathBuf>) + 'static) {
        // Disc files are often upper case and Linux filters are case-sensitive.
        let exts: Vec<String> = exts.iter().flat_map(|e| [(*e).to_string(), e.to_uppercase()]).collect();
        self.ask(
            move || rfd::FileDialog::new().add_filter("Supported files", &exts).add_filter("All files", &["*"]).pick_files(),
            then,
        );
    }

    pub fn pick_folder(&mut self, then: impl FnOnce(&mut App, PathBuf) + 'static) {
        self.ask(|| rfd::FileDialog::new().pick_folder().map(|p| vec![p]), |app, mut p| then(app, p.remove(0)));
    }

    /// Ask where to save; the system dialog confirms overwriting.
    pub fn pick_save(&mut self, like: &Path, suffix: &str, ext: &'static str, then: impl FnOnce(&mut App, PathBuf) + 'static) {
        let name = format!("{}{suffix}.{ext}", like.file_stem().unwrap_or_default().to_string_lossy());
        let show = move || rfd::FileDialog::new().set_file_name(name).add_filter(ext, &[ext]).save_file().map(|p| vec![p]);
        self.ask(show, move |app, mut p| {
            let p = p.remove(0);
            then(app, if p.extension().is_none() { p.with_extension(ext) } else { p });
        });
    }

    // ── Simple mode ────────────────────────────────────────────────────

    pub fn pick(&mut self, path: PathBuf) {
        let disc = if path.is_dir() { rip::detect(Some(&path), None) } else { None };
        self.picked = Some(Picked { path, disc });
        self.outcome = None;
        self.show_advanced = false;
    }

    /// The drive chosen on the main screen.
    pub fn selected_drive(&self) -> Option<&Drive> {
        self.drives.get(self.drive_idx).map(|d| &d.drive)
    }

    fn source(&self) -> Option<Source> {
        if let Some(p) = &self.picked {
            let dir = p.path.is_dir();
            let name = if dir { p.path.file_name() } else { p.path.file_stem() };
            return Some(Source {
                name: name.unwrap_or_default().to_string_lossy().into_owned(),
                disc: p.disc,
                mount: dir.then(|| p.path.clone()),
                device: None,
                file: (!dir).then(|| p.path.clone()),
            });
        }
        let d = self.drives.get(self.drive_idx)?;
        let label = d.drive.label.clone().filter(|l| !l.is_empty());
        Some(Source {
            name: label.or(d.disc.map(|x| x.kind.label().into())).unwrap_or_default(),
            disc: d.disc,
            mount: d.drive.mount.clone(),
            device: Some(d.drive.device.clone()),
            file: None,
        })
    }

    fn base_folder(&self, kind: Option<DiscKind>) -> PathBuf {
        let home = match kind {
            Some(DiscKind::AudioCd) => "Music",
            Some(DiscKind::Data) => "Documents",
            _ => "Videos",
        };
        self.base.clone().unwrap_or_else(|| os::default_folder(home))
    }

    fn start_simple(&mut self, src: Source) {
        let out = os::fresh_folder(&self.base_folder(src.disc.map(|d| d.kind)), &src.name);
        let (video, audio, dir, device) = (self.video, self.audio, out.clone(), src.device.clone());
        self.start(&format!("Ripping {}", src.name), out, true, move |job| match (&src.file, src.disc) {
            (Some(f), _) => rip::recover_file(f, &dir, video, job),
            (None, Some(d)) => rip::rip_disc(d.kind, src.mount.as_deref(), src.device.as_deref(), &dir, video, audio, job),
            (None, None) => Err(discmaster_core::Error::Parse("No disc recognised.".into())),
        });
        if let Some(r) = &mut self.running {
            r.device = device;
        }
    }

    fn simple_ui(&mut self, ui: &mut Ui) {
        let src = self.source();

        section(ui, "1. Choose a disc or file", |ui| self.source_ui(ui, src.as_ref()));

        let kind = src.as_ref().and_then(|s| s.disc).map(|d| d.kind);
        let file_ext = src.as_ref().and_then(|s| s.file.as_ref()).map(|f| f.extension().unwrap_or_default().to_ascii_lowercase());
        section(ui, "2. Choose a format", |ui| match (kind, file_ext) {
            (Some(DiscKind::AudioCd), _) => {
                audio_choices(ui, &mut self.audio);
                ui.weak(format!("Method: {}", *cdda::METHOD_NOTE));
            }
            (Some(DiscKind::Data), _) => {
                ui.label("An ISO image: an exact copy that PowerISO, Windows, virtual machines and burning tools can open.");
            }
            (Some(DiscKind::Dvd), _) => {
                ui.label("MP4 video of the main movie. Plays on phones, TVs and computers.");
            }
            (None, Some(e)) if e == "cue" || e == "toc" => {
                ui.label("One file per track: audio as WAV, video as MPEG.");
            }
            _ => video_choices(ui, &mut self.video),
        });

        section(ui, "3. Choose where to save", |ui| {
            let folder = self.base_folder(kind);
            ui.horizontal(|ui| {
                if ui.button("Change…").clicked() {
                    self.pick_folder(|app, p| app.base = Some(p));
                }
                ui.add(egui::Label::new(folder.to_string_lossy()).truncate());
            });
            ui.weak("Each rip gets its own new folder in here.");
        });

        ui.add_space(4.0);
        let ready = src.filter(|s| s.file.is_some() || s.disc.is_some());
        let text = match () {
            () if self.picked.as_ref().is_some_and(|p| !p.path.is_dir()) => "Recover file",
            () if kind == Some(DiscKind::Data) => "Save as ISO",
            () => "Rip disc",
        };
        let accent = ui.visuals().selection.bg_fill;
        let button =
            egui::Button::new(RichText::new(text).size(18.0).strong().color(ui.visuals().selection.stroke.color)).fill(accent);
        let enabled = ready.is_some() && self.running.is_none();
        if ui.add_enabled_ui(enabled, |ui| ui.add_sized([180.0, 44.0], button).clicked()).inner
            && let Some(s) = ready
        {
            self.start_simple(s);
        }
    }

    fn source_ui(&mut self, ui: &mut Ui, src: Option<&Source>) {
        ui.horizontal_wrapped(|ui| {
            if self.picked.is_none() {
                let text = self.drives.get(self.drive_idx).map_or("No CD/DVD drive found", |d| &d.drive.name).to_string();
                let label = ui.label("Drive:").id;
                let combo = egui::ComboBox::from_id_salt("drive").width(280.0).selected_text(text).show_ui(ui, |ui| {
                    for (i, d) in self.drives.iter().enumerate() {
                        ui.selectable_value(&mut self.drive_idx, i, format!("{}  ({})", d.drive.name, d.drive.device));
                    }
                });
                combo.response.labelled_by(label);
                if ui.button("Rescan").on_hover_text("Ctrl+R").clicked() {
                    self.rescan();
                }
            } else if ui.button("Use the drive instead").clicked() {
                self.picked = None;
            }
            if ui.button("Open file…").on_hover_text("Ctrl+O").clicked() {
                self.open_file();
            }
        });

        let Some(src) = src else {
            // winit has no drag and drop on Wayland, so do not promise it there.
            let drop = if std::env::var_os("WAYLAND_DISPLAY").is_some() { "" } else { " You can also drop it here." };
            ui.weak(format!("Connect a CD/DVD drive, or open a disc image or video file.{drop}"));
            return;
        };
        match (src.disc, &src.file) {
            (_, Some(f)) => {
                ui.strong(f.file_name().unwrap_or_default().to_string_lossy());
            }
            (Some(d), _) => {
                #[allow(clippy::cast_precision_loss)] // display only
                let unit = match d.kind {
                    DiscKind::Dvd => "main movie".into(),
                    DiscKind::Data => format!("{:.2} GB", d.bytes as f64 / 1e9),
                    _ => count(d.tracks, "track"),
                };
                let name = if src.device.is_none() { format!("{}: ", src.name) } else { String::new() };
                ui.strong(format!("{name}{}, {unit}", d.kind.label()));
            }
            (None, None) if src.mount.is_some() => {
                ui.label("This is not a Video CD, DVD, Audio CD or data disc.");
            }
            (None, None) => {
                let mount = if cfg!(windows) { "." } else { ", or press Mount if it is already in the drive." };
                ui.label(format!("No disc recognised. Insert one{mount}"));
                #[cfg(not(windows))]
                if let Some(dev) = src.device.clone()
                    && ui.button("Mount disc").clicked()
                {
                    self.start("Mounting disc", PathBuf::new(), false, move |_| drives::mount(&dev).map(|()| Vec::new()));
                }
            }
        }
    }

    fn open_file(&mut self) {
        self.pick_files(RECOVER_EXTS, |app, mut p| app.pick(p.remove(0)));
    }

    // ── frame ──────────────────────────────────────────────────────────

    pub fn show(&mut self, ui: &mut Ui) {
        self.poll();
        let idle = self.running.is_none() && self.dialog.is_none();
        if ui.input_mut(|i| i.consume_shortcut(&QUIT)) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if idle {
            if ui.input_mut(|i| i.consume_shortcut(&RESCAN)) {
                self.rescan();
            }
            if ui.input_mut(|i| i.consume_shortcut(&OPEN)) {
                self.open_file();
            }
            if let Some(f) = ui.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
                self.pick(f);
            }
        }

        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("DiscMaster");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.toggle_value(&mut self.show_advanced, "Advanced tools");
                    if self.offer_install && ui.button("Add to app menu").clicked() {
                        match launcher::install() {
                            Ok(_) => self.offer_install = false,
                            Err(e) => self.outcome = Some(Outcome::Failed(e.to_string())),
                        }
                    }
                });
            });
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_ui(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            for t in &self.missing {
                ui.colored_label(ui.visuals().warn_fg_color, format!("{} is missing. {}", t.name(), t.install_hint()));
            }
            ui.add_enabled_ui(self.dialog.is_none(), |ui| {
                if self.show_advanced {
                    self.advanced_ui(ui);
                } else {
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.simple_ui(ui));
                }
            });
        });
    }

    fn status_ui(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        if let Some(r) = &self.running {
            let stopping = r.cancel.load(Ordering::Relaxed);
            ui.horizontal(|ui| {
                if ui.add_enabled(!stopping, egui::Button::new("Cancel")).clicked() {
                    r.cancel.store(true, Ordering::Relaxed);
                }
                ui.add(egui::Label::new(if stopping { "Stopping…" } else { &r.stage }).truncate());
            });
            ui.add(egui::ProgressBar::new(r.fraction).show_percentage());
            let step = if r.step.1 > 1 { format!("Step {} of {}. ", r.step.0, r.step.1) } else { String::new() };
            let eta = r.eta.map(|s| format!("About {}:{:02} left in this step.", s / 60, s % 60)).unwrap_or_default();
            ui.weak(format!("{step}{eta}"));
        } else {
            let (mut open, mut show_log, mut eject) = (None, false, None);
            ui.horizontal_wrapped(|ui| match &self.outcome {
                None => {
                    ui.weak("Ready.");
                }
                Some(Outcome::Cancelled) => {
                    ui.label("Cancelled. Unfinished files were removed.");
                }
                Some(Outcome::Done { files, warnings, folder, device }) => {
                    ui.strong(format!("Finished: {} saved.", count(*files, "file")));
                    if ui.button("Open folder").clicked() {
                        open = Some(folder.clone());
                    }
                    if device.is_some() && ui.button("Eject disc").clicked() {
                        eject.clone_from(device);
                    }
                    if *warnings > 0 {
                        ui.colored_label(ui.visuals().warn_fg_color, format!("{}, see the log.", count(*warnings, "problem")));
                        show_log = ui.button("Show log").clicked();
                    }
                }
                Some(Outcome::Failed(e)) => {
                    ui.colored_label(ui.visuals().error_fg_color, brief(e));
                    show_log = ui.button("Show log").clicked();
                }
            });
            if let Some(Err(e)) = open.map(|f| os::open(&f)) {
                self.outcome = Some(Outcome::Failed(format!("Could not open the folder: {e}")));
            }
            if let Some(dev) = eject {
                self.start("Ejecting disc", PathBuf::new(), false, move |_| drives::eject(&dev).map(|()| Vec::new()));
            }
            if show_log {
                self.show_advanced = true;
                self.adv.tab = Tab::Log;
            }
        }
        ui.add_space(6.0);
    }
}

impl Running {
    #[allow(clippy::cast_precision_loss)]
    fn advance(&mut self, step_fraction: f32) {
        let (idx, total) = self.step;
        let f = (idx.saturating_sub(1) as f32 + step_fraction) / total as f32;
        self.fraction = self.fraction.max(f.clamp(0.0, 1.0));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self) {
        self.shut_down();
    }
}

fn section(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong());
        body(ui);
    });
}

pub fn video_choices(ui: &mut Ui, v: &mut VideoPreset) {
    ui.radio_value(v, VideoPreset::Mp4, "MP4: plays on phones, TVs and computers");
    ui.radio_value(v, VideoPreset::Mpeg1, "MPEG-1: the original Video CD format");
}

pub fn audio_choices(ui: &mut Ui, a: &mut AudioFormat) {
    ui.radio_value(a, AudioFormat::Mp3, "MP3: small files, plays everywhere");
    ui.radio_value(a, AudioFormat::Flac, "FLAC: exact copy, compressed");
    ui.radio_value(a, AudioFormat::Wav, "WAV: exact copy, large files");
    ui.radio_value(a, AudioFormat::Aac, "AAC: small files");
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// First and last line of a long tool error; the log has all of it.
fn brief(e: &str) -> String {
    let mut lines = e.lines().filter(|l| !l.trim().is_empty());
    let first = lines.next().unwrap_or_default();
    lines.next_back().map_or(first.to_string(), |last| format!("{first} {last}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use discmaster_core::fake_drive as fake;
    use egui_kittest::{
        Harness,
        kittest::{NodeT as _, Queryable as _},
    };
    use std::time::Instant;

    type H = Harness<'static, App>;

    fn harness(dir: &Path) -> H {
        let ctx = Context::default();
        let mut app = App::without_scanner(&ctx);
        app.base = Some(dir.join("out"));
        app.missing.clear();
        let mut builder = Harness::builder().with_size([760.0, 680.0]);
        if std::env::var_os("DM_SHOTS").is_some() {
            builder = builder.wgpu(); // only screenshots need a GPU
        }
        let mut h = builder.build_ui_state(|ui, app: &mut App| app.show(ui), app);
        set_look(&h.ctx);
        h.state_mut().ctx = h.ctx.clone();
        h.run_steps(3);
        h
    }

    fn temp(name: &str) -> PathBuf {
        fake::temp_dir(&format!("gui-{name}"))
    }

    /// Set DM_SHOTS=<dir> to save what each test sees.
    fn shot(h: &mut H, name: &str) {
        if let Some(dir) = std::env::var_os("DM_SHOTS") {
            h.render().unwrap().save(Path::new(&dir).join(format!("{name}.png"))).unwrap();
        }
    }

    fn wait(h: &mut H, what: &str, done: impl Fn(&App) -> bool) {
        let t0 = Instant::now();
        while !done(h.state()) {
            assert!(t0.elapsed() < Duration::from_secs(30), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
            h.step();
        }
        h.run_steps(3);
    }

    fn clip(path: &Path, secs: u32) -> bool {
        fake::clip("ntsc-vcd", secs).map(|mpeg| std::fs::write(path, mpeg).unwrap()).is_some()
    }

    /// Put the fake disc in `dir` into the app's drive list, as the scanner does.
    fn insert(h: &mut H, dir: &Path) {
        let drive = fake::drive(dir);
        let disc = rip::detect(drive.mount.as_deref(), Some(&drive.device));
        h.state_mut().drives = vec![DriveInfo { drive, disc }];
        h.run_steps(3);
    }

    #[test]
    fn rips_an_audio_cd_from_the_drive_and_survives_its_removal() {
        let d = temp("drive");
        fake::audio_cd(&d, &[vec![5; 2352 * 80], vec![9; 2352 * 80]]).unwrap();
        let mut h = harness(&d);
        insert(&mut h, &d);
        h.get_by_label("Audio CD, 2 tracks");
        h.get_by_label_contains("WAV").click();
        h.run_steps(2);
        h.get_by_label("Rip disc").click();
        h.run_steps(2);
        wait(&mut h, "rip", |a| a.running.is_none());
        h.get_by_label("Finished: 2 files saved.");
        h.get_by_label("Eject disc").click();
        h.run_steps(2);
        wait(&mut h, "eject", |a| a.running.is_none());
        assert!(d.join("ejected").exists(), "the tray was opened");
        std::fs::remove_file(d.join("ejected")).unwrap(); // put the disc back
        insert(&mut h, &d);
        assert_eq!(std::fs::read(d.join("out/Audio CD/Track_02.wav")).unwrap()[44..], vec![9; 2352 * 80]);

        std::fs::write(d.join("faults"), "removed-at 10").unwrap();
        h.get_by_label("Rip disc").click();
        h.run_steps(2);
        wait(&mut h, "failure", |a| a.running.is_none());
        assert!(matches!(h.state().outcome, Some(Outcome::Failed(_))));
        assert!(!d.join("out/Audio CD (2)").exists(), "no empty folder is left");
    }

    #[test]
    fn disc_files_show_as_a_sunburst() {
        let d = temp("files");
        // DM_SUNBURST_ISO=<file.iso> renders a real image for the screenshot instead.
        let iso = std::env::var("DM_SUNBURST_ISO").unwrap_or_else(|_| {
            let p = d.join("setup.iso");
            std::fs::write(&p, fake::sample_udf_iso()).unwrap();
            p.to_string_lossy().into_owned()
        });
        let mut h = harness(&d);
        h.state_mut().show_advanced = true;
        h.state_mut().adv.tab = Tab::Files;
        h.state_mut().read_files(iso, "setup.iso".into());
        h.run_steps(2);
        wait(&mut h, "file list", |a| a.running.is_none());
        h.run_steps(3);
        h.get_by_label("setup.iso");
        shot(&mut h, "9-disc-files-whole");
        assert!(h.state().adv.files.lock().unwrap().as_ref().is_some_and(|(_, t)| t.count_files() > 0));
        h.state_mut().adv.files_zoom = vec![0]; // open the biggest folder, as a click would
        h.run_steps(3);
        h.get_by_label("Up");
        shot(&mut h, "9-disc-files-sources");
    }

    #[test]
    fn disc_map_shows_layout_and_damage() {
        let d = temp("map");
        let iso: Vec<u8> = (0..50_000 * 2048).map(|i| (i % 251) as u8).collect();
        fake::data_disc(&d, &iso).unwrap();
        // A ring of unreadable sectors and a worn, slow area.
        let mut faults: String = (30_000..30_600).step_by(16).map(|s| format!("bad {s}\n")).collect();
        faults += &(12_000..12_800).step_by(16).map(|s| format!("slow {s} 60\n")).collect::<String>();
        std::fs::write(d.join("faults"), faults).unwrap();
        let mut h = harness(&d);
        insert(&mut h, &d);
        h.state_mut().show_advanced = true;
        h.state_mut().adv.tab = Tab::Map;
        h.run_steps(3);
        h.get_by_label("Read disc layout").click();
        h.run_steps(2);
        wait(&mut h, "layout", |a| a.running.is_none());
        h.get_by_label_contains("Scan health").click();
        h.run_steps(2);
        wait(&mut h, "scan", |a| a.running.is_none());
        let (_, slow, bad) = h.state().adv.disc.lock().unwrap().scan.as_ref().unwrap().counts();
        assert!(slow > 0 && bad > 0, "slow {slow}, unreadable {bad}");
        h.get_by_label_contains("% unreadable");
        shot(&mut h, "8-disc-map");

        // Reading the layout again keeps the results for the same disc...
        h.get_by_label("Read disc layout").click();
        h.run_steps(2);
        wait(&mut h, "layout again", |a| a.running.is_none());
        assert!(h.state().adv.disc.lock().unwrap().scan.is_some(), "the scan of the same disc is kept");
        // ...but not once another disc is in the drive.
        fake::data_disc(&d, &vec![0u8; 60_000 * 2048]).unwrap();
        h.get_by_label("Read disc layout").click();
        h.run_steps(2);
        wait(&mut h, "new disc", |a| a.running.is_none());
        assert!(h.state().adv.disc.lock().unwrap().scan.is_none(), "results of the old disc are dropped");

        // A scan reads the disc now in the drive, even when the picture still shows the last one.
        std::fs::remove_file(d.join("faults")).unwrap();
        fake::data_disc(&d, &vec![0u8; 40_000 * 2048]).unwrap();
        h.get_by_label_contains("Scan health").click();
        h.run_steps(2);
        wait(&mut h, "scan of the swapped disc", |a| a.running.is_none());
        let disc = h.state().adv.disc.clone();
        let disc = disc.lock().unwrap();
        assert_eq!(disc.map.as_ref().unwrap().used, 40_000, "the picture follows the disc");
        let (good, _, bad) = disc.scan.as_ref().unwrap().counts();
        assert!(good > 0 && bad == 0, "good {good}, unreadable {bad}");
    }

    #[cfg(not(windows))]
    #[test]
    fn mount_button_makes_a_video_cd_usable() {
        let d = temp("mount");
        fake::video_cd(&d, &[vec![0; 2324]]).unwrap();
        std::fs::write(d.join("not-mounted"), "").unwrap();
        let mut h = harness(&d);
        insert(&mut h, &d);
        assert!(h.get_by_label("Rip disc").accesskit_node().is_disabled());
        h.get_by_label("Mount disc").click();
        h.run_steps(2);
        wait(&mut h, "mount", |a| a.running.is_none());
        insert(&mut h, &d);
        h.get_by_label("Video CD, 1 track");
    }

    #[test]
    fn rips_a_video_cd_folder_by_clicking() {
        let d = temp("vcd").join("शादी 1998");
        std::fs::create_dir_all(d.join("MPEGAV")).unwrap();
        if !clip(&d.join("MPEGAV/AVSEQ01.DAT"), 2) {
            return;
        }
        std::fs::write(d.join("MPEGAV/AVSEQ02.DAT"), b"unreadable").unwrap();
        let mut h = harness(d.parent().unwrap());
        shot(&mut h, "1-empty");
        assert!(h.get_by_label("Rip disc").accesskit_node().is_disabled());
        h.state_mut().pick(d.clone());
        h.run_steps(3);
        h.get_by_label("शादी 1998: Video CD, 2 tracks");
        shot(&mut h, "2-ready");
        h.get_by_label("Rip disc").click();
        h.run_steps(2);
        wait(&mut h, "rip", |a| a.running.is_none());
        h.get_by_label("Finished: 1 file saved.");
        h.get_by_label("1 problem, see the log.");
        shot(&mut h, "3-done");
        assert!(d.parent().unwrap().join("out/शादी 1998/VCD_Track_01.mp4").exists());
        h.get_by_label("Show log").click();
        h.run_steps(4);
        shot(&mut h, "4-log");
        for tab in ["Convert", "Join videos", "Extract audio", "Inspect file"] {
            h.get_by_label(tab).click();
            h.run_steps(3);
            shot(&mut h, &format!("5-{tab}"));
        }
    }

    #[test]
    fn cancel_and_exit_leave_nothing_behind() {
        let d = temp("cancel");
        if !clip(&d.join("long.mpg"), 120) {
            return;
        }
        let mut h = harness(&d);
        h.state_mut().pick(d.join("long.mpg"));
        h.run_steps(3);
        h.get_by_label("Recover file").click();
        h.run_steps(2);
        wait(&mut h, "progress", |a| a.running.as_ref().is_none_or(|r| r.fraction > 0.0));
        shot(&mut h, "6-running");
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        wait(&mut h, "cancel", |a| a.running.is_none());
        assert!(matches!(h.state().outcome, Some(Outcome::Cancelled)));
        assert!(!d.join("out/long").exists(), "empty output folder must be removed");

        // Closing the window mid-job stops ffmpeg too.
        h.get_by_label("Recover file").click();
        h.run_steps(2);
        wait(&mut h, "progress", |a| a.running.as_ref().is_none_or(|r| r.fraction > 0.0));
        h.state_mut().shut_down();
        assert!(!d.join("out/long/long.mp4").exists());
    }

    #[test]
    fn errors_are_shown_and_audio_cd_offers_audio_formats() {
        let d = temp("err");
        std::fs::write(d.join("x.bin"), b"nope").unwrap();
        let mut h = harness(&d);
        h.state_mut().pick(d.join("x.bin"));
        h.run_steps(3);
        h.get_by_label("Recover file").click();
        h.run_steps(2);
        wait(&mut h, "error", |a| a.running.is_none());
        h.get_by_label_contains("Open its .cue file instead");

        h.state_mut().picked = None;
        h.state_mut().drives = vec![DriveInfo {
            drive: Drive { device: "/dev/sr9".into(), mount: None, name: "Test Drive".into(), label: None, blocks: 1 },
            disc: Some(Disc { kind: DiscKind::AudioCd, tracks: 12, bytes: 0 }),
        }];
        h.run_steps(3);
        h.get_by_label("Audio CD, 12 tracks");
        h.get_by_label_contains("FLAC").click();
        h.run_steps(2);
        assert_eq!(h.state().audio, AudioFormat::Flac);
        shot(&mut h, "7-audio-cd");
    }

    #[test]
    fn empty_drives_do_not_hide_the_one_with_a_disc() {
        let mut app = App::without_scanner(&Context::default());
        let mut scan = |discs: &[(&str, bool)]| {
            app.set_drives(
                discs
                    .iter()
                    .map(|&(device, full)| DriveInfo {
                        drive: Drive { device: device.into(), mount: None, name: device.into(), label: None, blocks: 0 },
                        disc: full.then_some(Disc { kind: DiscKind::AudioCd, tracks: 1, bytes: 0 }),
                    })
                    .collect(),
            );
            app.drives.get(app.drive_idx).map(|d| d.drive.device.clone()).unwrap_or_default()
        };
        assert_eq!(scan(&[]), "");
        assert_eq!(scan(&[("E:", false), ("F:", false)]), "E:");
        assert_eq!(scan(&[("E:", false), ("F:", true)]), "F:");
        assert_eq!(scan(&[("D:", true), ("E:", false), ("F:", true)]), "F:", "the choice is kept when drives appear");
        assert_eq!(scan(&[("D:", false), ("F:", false)]), "F:");
    }

    #[test]
    fn progress_never_goes_backwards_and_errors_are_brief() {
        let (_tx, rx) = mpsc::channel();
        let mut r = Running {
            rx,
            cancel: Arc::default(),
            worker: std::thread::spawn(|| ()),
            stage: String::new(),
            step: (2, 4),
            fraction: 0.0,
            eta: None,
            warnings: 0,
            folder: PathBuf::new(),
            own_folder: false,
            device: None,
        };
        r.advance(1.0); // track ripped
        r.advance(0.1); // now encoding the same track
        assert!((r.fraction - 0.5).abs() < 1e-6);
        assert_eq!(brief("ffmpeg failed:\nnoise\n\nlast\n"), "ffmpeg failed: last");
        assert_eq!(brief("one"), "one");
    }
}
