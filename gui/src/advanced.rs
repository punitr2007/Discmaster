//! Advanced tools: convert, stitch, audio, inspector and log.

use std::path::PathBuf;

use std::sync::{Arc, Mutex};

use discmaster_core::files::{self, Node};
use discmaster_core::map::{self, DiscMap, Scan};
use discmaster_core::{convert, cue, data, ffmpeg, toc};

const SPEED_JOB: &str = "Testing reading speed";
use eframe::egui::{self, Ui};
use serde_json::Value;

use crate::app::{App, VIDEO_EXTS, audio_choices, video_choices};
use crate::os;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Convert,
    Stitch,
    Audio,
    Inspector,
    Speed,
    Map,
    Files,
    Log,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Convert {
    #[default]
    Split,
    Toc,
    Xa,
    Fix,
}

/// The disc shown in the Disc map tab, filled in by background jobs.
#[derive(Default)]
pub struct DiscState {
    pub map: Option<DiscMap>,
    pub scan: Option<Arc<Scan>>,
}

#[derive(Default)]
pub struct Advanced {
    pub disc: Arc<Mutex<DiscState>>,
    /// The file tree shown in the Disc files tab, and the folder opened in it.
    pub files: Arc<Mutex<Option<(String, Node)>>>,
    pub files_zoom: Vec<usize>,
    pub tab: Tab,
    convert: Convert,
    clips: Vec<PathBuf>,
    reencode: bool,
    probed: Option<(PathBuf, Result<Value, String>)>,
}

fn parent(p: &std::path::Path) -> PathBuf {
    p.parent().map(PathBuf::from).unwrap_or_default()
}

impl App {
    pub fn advanced_ui(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for (tab, name) in [
                (Tab::Convert, "Convert"),
                (Tab::Stitch, "Join videos"),
                (Tab::Audio, "Extract audio"),
                (Tab::Inspector, "Inspect file"),
                (Tab::Speed, "Drive speed"),
                (Tab::Map, "Disc map"),
                (Tab::Files, "Disc files"),
                (Tab::Log, "Log"),
            ] {
                ui.selectable_value(&mut self.adv.tab, tab, name);
            }
        });
        ui.separator();
        let idle = self.running.is_none();
        match self.adv.tab {
            Tab::Log => self.log_ui(ui),
            Tab::Inspector => self.inspector_ui(ui),
            Tab::Speed => self.speed_ui(ui),
            Tab::Map => self.map_ui(ui),
            Tab::Files => self.files_ui(ui),
            tab => {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    ui.add_enabled_ui(idle, |ui| match tab {
                        Tab::Stitch => self.stitch_ui(ui),
                        Tab::Audio => self.audio_ui(ui),
                        _ => self.convert_ui(ui),
                    });
                });
            }
        }
    }

    fn convert_ui(&mut self, ui: &mut Ui) {
        let op = &mut self.adv.convert;
        ui.radio_value(op, Convert::Split, "Split a BIN/CUE image into tracks");
        ui.radio_value(op, Convert::Toc, "Convert a .toc (cdrdao, Brasero) to .cue");
        ui.radio_value(op, Convert::Xa, "Raw Video CD images to one video (several files are joined in name order)");
        ui.radio_value(op, Convert::Fix, "Repair a stuttering or out-of-sync video");
        let op = *op;
        if matches!(op, Convert::Xa | Convert::Fix) {
            ui.separator();
            video_choices(ui, &mut self.video);
        }
        ui.add_space(8.0);
        if !ui.button("Choose file and convert…").clicked() {
            return;
        }
        let video = self.video;
        match op {
            Convert::Split => self.pick_files(&["cue"], |app, mut p| {
                let cue_path = p.remove(0);
                app.pick_folder(move |app, dir| {
                    app.start("Splitting image", dir.clone(), false, move |j| cue::split(&cue_path, &dir, true, j));
                });
            }),
            Convert::Toc => self.pick_files(&["toc"], |app, mut p| {
                let src = p.remove(0);
                app.pick_save(&src.clone(), "", "cue", move |app, out| {
                    app.start("Converting TOC", parent(&out), false, move |j| Ok(vec![toc::convert(&src, Some(&out), j)?]));
                });
            }),
            Convert::Xa => self.pick_files(&["bin", "img", "dat"], move |app, mut files| {
                files.sort();
                app.pick_save(&files[0].clone(), "", video.ext(), move |app, out| {
                    app.start("Converting Video CD image", parent(&out), false, move |j| {
                        convert::xa_to_video(&files, &out, video, j)?;
                        Ok(vec![out])
                    });
                });
            }),
            Convert::Fix => self.pick_files(VIDEO_EXTS, move |app, mut p| {
                let src = p.remove(0);
                app.pick_save(&src.clone(), "_fixed", video.ext(), move |app, out| {
                    app.start("Repairing video", parent(&out), false, move |j| {
                        convert::fix_video(&src, &out, video, j)?;
                        Ok(vec![out])
                    });
                });
            }),
        }
    }

    fn stitch_ui(&mut self, ui: &mut Ui) {
        ui.label("Videos are joined from top to bottom.");
        let clips = &mut self.adv.clips;
        let (mut swap, mut remove) = (None, None);
        for (i, c) in clips.iter().enumerate() {
            ui.horizontal(|ui| {
                let name = c.file_name().unwrap_or_default().to_string_lossy();
                if ui.add_enabled(i > 0, egui::Button::new("Up")).on_hover_text(format!("Move {name} up")).clicked() {
                    swap = Some((i, i - 1));
                }
                if ui
                    .add_enabled(i + 1 < clips.len(), egui::Button::new("Down"))
                    .on_hover_text(format!("Move {name} down"))
                    .clicked()
                {
                    swap = Some((i, i + 1));
                }
                if ui.button("Remove").on_hover_text(format!("Remove {name}")).clicked() {
                    remove = Some(i);
                }
                ui.add(egui::Label::new(format!("{}. {name}", i + 1)).truncate()).on_hover_text(c.to_string_lossy());
            });
        }
        if let Some((a, b)) = swap {
            clips.swap(a, b);
        }
        if let Some(i) = remove {
            clips.remove(i);
        }
        ui.checkbox(&mut self.adv.reencode, "Re-encode (slower; needed when the clips differ in size or format)");
        ui.horizontal(|ui| {
            if ui.button("Add videos…").clicked() {
                self.pick_files(VIDEO_EXTS, |app, mut p| {
                    p.sort();
                    app.adv.clips.extend(p);
                });
            }
            if ui.add_enabled(self.adv.clips.len() > 1, egui::Button::new("Join…")).clicked() {
                let (clips, reencode) = (self.adv.clips.clone(), self.adv.reencode);
                // Stream copy keeps the codecs, so it must keep the container too.
                let ext = clips[0].extension().unwrap_or_default().to_ascii_lowercase();
                let ext = match ext.to_str() {
                    _ if reencode => "mp4",
                    Some("mp4" | "mov") => "mp4",
                    Some("mkv" | "avi") => "mkv",
                    _ => "mpg",
                };
                self.pick_save(&clips[0].clone(), "_joined", ext, move |app, out| {
                    app.start("Joining videos", parent(&out), false, move |j| {
                        convert::stitch(&clips, &out, reencode, j)?;
                        Ok(vec![out])
                    });
                });
            }
        });
    }

    fn audio_ui(&mut self, ui: &mut Ui) {
        audio_choices(ui, &mut self.audio);
        ui.add_space(8.0);
        let fmt = self.audio;
        ui.horizontal(|ui| {
            if ui.button("Extract from a file…").clicked() {
                self.pick_files(VIDEO_EXTS, move |app, mut p| {
                    let src = p.remove(0);
                    app.pick_save(&src.clone(), "", fmt.ext(), move |app, out| {
                        app.start("Extracting audio", parent(&out), false, move |j| {
                            convert::extract_audio(&src, &out, fmt, j)?;
                            Ok(vec![out])
                        });
                    });
                });
            }
            if ui.button("Extract from a whole folder…").clicked() {
                self.pick_folder(move |app, src| {
                    // A new folder, so existing music files are never overwritten.
                    let out = os::fresh_folder(&src, "Extracted audio");
                    let dir = out.clone();
                    app.start("Extracting audio", out, true, move |j| convert::extract_audio_batch(&src, &dir, fmt, j));
                });
            }
        });
        ui.weak("Folder results go into a new \"Extracted audio\" folder inside it.");
    }

    fn map_ui(&mut self, ui: &mut Ui) {
        let Some(drive) = self.selected_drive() else {
            ui.label("No CD/DVD drive found.");
            return;
        };
        ui.label(format!("Drive: {} ({})", drive.name, drive.device));
        let device = drive.device.clone();
        let idle = self.running.is_none();
        let (map, scan) = self.adv.disc.lock().map(|d| (d.map.clone(), d.scan.clone())).unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(idle, egui::Button::new("Read disc layout")).clicked() {
                let (slot, dev) = (self.adv.disc.clone(), device.clone());
                self.start("Reading disc layout", PathBuf::new(), false, move |_| {
                    let m = map::layout(&dev)?;
                    let mut state = slot.lock().map_err(|_| discmaster_core::Error::Parse("internal error".into()))?;
                    // Same disc: keep its health scan. Another disc: the old results no longer apply.
                    if state.map.as_ref() != Some(&m) {
                        *state = DiscState { map: Some(m), scan: None };
                    }
                    Ok(Vec::new())
                });
            }
            if let Some(m) = &map {
                // Drives read worn or home-burned discs at about 1 MB/s, good ones at 3-4 MB/s.
                let minutes = |mb_s: f64| (f64::from(m.used) * 2048.0 / (mb_s * 1e6) / 60.0).ceil();
                let scan_button =
                    egui::Button::new(format!("Scan health (reads the whole disc: {}-{} min)", minutes(3.5), minutes(1.0)));
                if ui.add_enabled(idle, scan_button).clicked() {
                    let slot = self.adv.disc.clone();
                    self.start("Scanning disc health", PathBuf::new(), false, move |j| {
                        // The disc may have been swapped since its layout was read.
                        let m = map::layout(&device)?;
                        let s = Scan::new(&m);
                        *slot.lock().map_err(|_| discmaster_core::Error::Parse("internal error".into()))? =
                            DiscState { map: Some(m.clone()), scan: Some(s.clone()) };
                        map::scan(&device, &m, &s, j).map(|()| Vec::new())
                    });
                }
            }
        });
        match &map {
            Some(m) => {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let (w, h) = (ui.available_width(), ui.available_height());
                    if w >= 600.0 {
                        // Legend beside the disc, so both fit without scrolling.
                        let side = h.min(w - 280.0).clamp(220.0, 420.0);
                        ui.horizontal_top(|ui| {
                            crate::discmap::paint(ui, m, scan.as_deref(), side);
                            ui.vertical(|ui| crate::discmap::legend(ui, m, scan.as_deref()));
                        });
                    } else {
                        crate::discmap::paint(ui, m, scan.as_deref(), w.clamp(220.0, 420.0));
                        crate::discmap::legend(ui, m, scan.as_deref());
                    }
                });
            }
            None => {
                ui.weak("Shows where the data sits on the disc, and after a health scan, which parts read slowly or not at all.");
            }
        }
    }

    pub(crate) fn read_files(&mut self, source: String, title: String) {
        let slot = self.adv.files.clone();
        self.adv.files_zoom.clear();
        self.start("Reading the file list", PathBuf::new(), false, move |_| {
            let tree = files::tree(&source)?;
            if let Ok(mut s) = slot.lock() {
                *s = Some((title, tree));
            }
            Ok(Vec::new())
        });
    }

    fn files_ui(&mut self, ui: &mut Ui) {
        let idle = self.running.is_none();
        ui.horizontal_wrapped(|ui| {
            if let Some(drive) = self.selected_drive() {
                let (device, name) = (drive.device.clone(), drive.name.clone());
                if ui.add_enabled(idle, egui::Button::new(format!("Read files on {name}"))).clicked() {
                    self.read_files(device, name);
                }
            }
            if ui.add_enabled(idle, egui::Button::new("Open an ISO file…")).clicked() {
                self.pick_files(&["iso"], |app, mut p| {
                    let path = p.remove(0);
                    let title = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    app.read_files(path.to_string_lossy().into_owned(), title);
                });
            }
        });
        let tree = self.adv.files.lock().ok().and_then(|t| t.clone());
        let Some((title, tree)) = tree else {
            ui.weak("Shows what takes up space on a data disc or ISO image: folders in the middle, their contents further out.");
            return;
        };
        // Where we are, with a way back up.
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!self.adv.files_zoom.is_empty(), egui::Button::new("Up")).clicked() {
                self.adv.files_zoom.pop();
            }
            let mut node = &tree;
            let mut path = vec![title.clone()];
            for &i in &self.adv.files_zoom {
                node = &node.children[i];
                path.push(node.name.clone());
            }
            ui.label(path.join(" / "));
            ui.weak(format!("{} files, {}", node.count_files(), crate::sunburst::size_text(node.size)));
        });
        ui.weak("Hover to see a name and size. Click a folder to open it; click the centre to go back.");
        crate::sunburst::show(ui, &tree, &mut self.adv.files_zoom);
    }

    fn speed_ui(&mut self, ui: &mut Ui) {
        ui.label("Times reading about 100 MB at the inner edge, the middle and the outer edge of the disc.");
        ui.weak(
            "Discs spin at a constant speed, so the outer edge reads fastest. Drives also slow down by themselves \
             for worn or home-burned discs. Works with data CDs and DVDs, DVD movies and Video CDs.",
        );
        let Some(drive) = self.selected_drive() else {
            ui.label("No CD/DVD drive found.");
            return;
        };
        ui.label(format!("Drive: {} ({})", drive.name, drive.device));
        let device = drive.device.clone();
        if ui.add_enabled(self.running.is_none(), egui::Button::new("Test reading speed")).clicked() {
            self.start(SPEED_JOB, PathBuf::new(), false, move |j| data::speed_test(&device, j).map(|_| Vec::new()));
        }
        // Results are the lines the last test logged.
        let start = self.log.iter().rposition(|l| l.strip_prefix("── ") == Some(SPEED_JOB));
        for line in start.map_or(&[][..], |i| &self.log[i + 1..]).iter().filter(|l| l.contains("MB/s")) {
            ui.strong(line);
        }
    }

    fn inspector_ui(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.button("Choose a file…").clicked() {
                self.pick_files(
                    &["mp4", "mkv", "mpg", "mpeg", "vob", "dat", "avi", "mov", "mp3", "wav", "flac", "aac"],
                    |app, mut p| {
                        let p = p.remove(0);
                        let info = ffmpeg::probe(&p).map_err(|e| e.to_string());
                        app.adv.probed = Some((p, info));
                    },
                );
            }
            if let Some((p, _)) = &self.adv.probed {
                if ui.button("Play").clicked()
                    && let Err(e) = os::open(p)
                {
                    self.log.push(format!("[ERROR] Could not open {}: {e}", p.display()));
                }
                ui.add(egui::Label::new(p.to_string_lossy()).truncate());
            }
        });
        egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| match &self.adv.probed {
            Some((_, Ok(v))) => json_tree(ui, "File", v, 0),
            Some((_, Err(e))) => {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            None => {
                ui.weak("Shows codecs, size, frame rate, duration and bit rate.");
            }
        });
    }

    fn log_ui(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.button("Copy log").clicked() {
                ui.ctx().copy_text(self.log.join("\n"));
            }
            let last_cmd = self.log.iter().rev().find_map(|l| l.strip_prefix("$ "));
            if ui.add_enabled(last_cmd.is_some(), egui::Button::new("Copy last ffmpeg command")).clicked() {
                ui.ctx().copy_text(last_cmd.unwrap_or_default().to_string());
            }
        });
        egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(self.log.join("\n")).monospace()).selectable(true).wrap());
        });
    }
}

fn json_tree(ui: &mut Ui, key: &str, v: &Value, depth: usize) {
    let children: Vec<(String, &Value)> = match v {
        Value::Object(m) => m.iter().map(|(k, v)| (k.clone(), v)).collect(),
        Value::Array(a) => a.iter().enumerate().map(|(i, v)| (format!("{key} {i}"), v)).collect(),
        _ => {
            ui.label(format!("{key}: {}", v.as_str().map_or(v.to_string(), str::to_string)));
            return;
        }
    };
    egui::CollapsingHeader::new(key).default_open(depth < 3).show(ui, |ui| {
        for (k, child) in children {
            json_tree(ui, &k, child, depth + 1);
        }
    });
}
