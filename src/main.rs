#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Sense, Stroke, vec2};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant, SystemTime};
use tidy_core as core;
use tidy_core::Lang;


// Palette: warm paper, black ink, one orange-red accent. Flat, hairlines, almost square corners.
const BG: Color32 = Color32::from_rgb(246, 244, 239);
const FIELD: Color32 = Color32::WHITE;
const LINE: Color32 = Color32::from_rgb(217, 213, 203);
const INK: Color32 = Color32::from_rgb(26, 26, 26);
const DIM: Color32 = Color32::from_rgb(119, 115, 107);
const ACCENT: Color32 = Color32::from_rgb(217, 72, 15);
const OK: Color32 = Color32::from_rgb(38, 110, 58);
const BAD: Color32 = Color32::from_rgb(180, 35, 24);

/// English or Indonesian, side by side where the text is used.
fn tr(l: Lang, en: &'static str, id: &'static str) -> &'static str {
    match l {
        Lang::En => en,
        Lang::Id => id,
    }
}

fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Bold text (the font has real bold weights; egui's `strong()` only changes the colour).
fn b(text: impl Into<String>) -> RichText {
    RichText::new(text).family(bold_family())
}

fn setup_fonts(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    f.font_data.insert("inter".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Inter-Regular.ttf"))));
    f.font_data.insert("inter-bold".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Inter-Bold.ttf"))));
    f.families.entry(FontFamily::Proportional).or_default().insert(0, "inter".into());
    f.families.insert(bold_family(), vec!["inter-bold".into(), "inter".into()]);
    ctx.set_fonts(f);
    ctx.style_mut(|s| {
        use egui::TextStyle::*;
        s.text_styles = [
            (Heading, FontId::new(26.0, bold_family())),
            (Body, FontId::proportional(15.0)),
            (Button, FontId::proportional(15.0)),
            (Small, FontId::proportional(12.5)),
            (Monospace, FontId::monospace(14.0)),
        ]
        .into();
    });
}

enum UpdateMsg {
    /// A newer version is now installed next to the running one.
    Installed(String, PathBuf),
    /// A newer version exists but could not be installed.
    Failed(String),
}

enum UpdateState {
    Idle,
    Ready { version: String, exe: PathBuf, since: Instant },
    Failed(String),
}

/// Checks GitHub for a newer release and installs it. Stays silent when there is nothing new
/// or when there is no connection.
fn spawn_updater(ctx: egui::Context) -> mpsc::Receiver<UpdateMsg> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok(exe) = std::env::current_exe() else { return };
        core::update::cleanup(&exe);
        let Ok(Some(rel)) = core::update::check(&core::update::latest_url(), env!("CARGO_PKG_VERSION")) else { return };
        let staged = core::update::staging_path(&exe);
        let msg = match core::update::download(&rel, &staged).and_then(|_| {
            core::update::swap_in(&exe, &staged).inspect_err(|_| {
                let _ = std::fs::remove_file(&staged);
            })
        }) {
            Ok(()) => UpdateMsg::Installed(rel.version, exe),
            Err(e) => UpdateMsg::Failed(e),
        };
        let _ = tx.send(msg);
        ctx.request_repaint();
    });
    rx
}

struct App {
    lang: Lang,
    upd_rx: Option<mpsc::Receiver<UpdateMsg>>,
    upd: UpdateState,
    auto_update: bool,
    /// The person has done something; do not restart under their hands.
    touched: bool,
    path: String,
    by_month: bool,
    other_folder: bool,
    subtypes: bool,
    group_names: bool,
    group_min: usize,
    folders: bool,
    skip_new: bool,
    plan: Option<core::Plan>,
    /// Which folders of the preview are opened.
    open: HashSet<String>,
    /// What the last action said, and whether it was an error.
    note: Option<(String, bool)>,
    log: PathBuf,
    can_undo: bool,
    /// Bring the preview into view after it is made.
    scroll_preview: bool,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let log = core::default_log();
        let auto_update = core::update::auto_update_enabled();
        let upd_rx = (cfg!(windows) && auto_update).then(|| spawn_updater(ctx.clone()));
        let start = core::user_folder("Downloads").map(|p| p.display().to_string()).unwrap_or_default();
        App {
            lang: core::load_lang(),
            upd_rx,
            upd: UpdateState::Idle,
            auto_update,
            touched: false,
            path: start,
            by_month: false,
            other_folder: false,
            subtypes: true,
            group_names: true,
            group_min: 3,
            folders: false,
            skip_new: true,
            plan: None,
            open: HashSet::new(),
            note: None,
            can_undo: core::has_undo(&log),
            scroll_preview: false,
            log,
        }
    }

    fn options(&self) -> core::Options {
        core::Options {
            by_month: self.by_month,
            other_folder: self.other_folder,
            subtypes: self.subtypes,
            group_names: self.group_names,
            group_min: self.group_min,
            folders: self.folders,
            lang: self.lang,
            min_age: if self.skip_new { Duration::from_secs(10 * 60) } else { Duration::ZERO },
        }
    }

    fn set_folder(&mut self, p: &Path) {
        self.touched = true;
        self.path = p.display().to_string();
        self.plan = None;
        self.note = None;
    }

    fn preview(&mut self) {
        self.touched = true;
        self.note = None;
        self.open.clear();
        let root = PathBuf::from(self.path.trim());
        if let Err(e) = core::check_root(&root, core::home_dir().as_deref()) {
            self.plan = None;
            self.note = Some((e.text(self.lang), true));
            return;
        }
        match core::plan(&root, &self.options(), SystemTime::now()) {
            Ok(p) => {
                if p.moves.is_empty() {
                    self.note = Some((tr(self.lang, "Nothing to tidy in this folder.", "Tidak ada yang perlu dirapikan di folder ini.").into(), false));
                }
                self.scroll_preview = !p.moves.is_empty();
                self.plan = Some(p);
            }
            Err(e) => {
                self.plan = None;
                self.note = Some((e.text(self.lang), true));
            }
        }
    }

    fn tidy(&mut self) {
        self.touched = true;
        let Some(plan) = self.plan.take() else { return };
        let rep = core::apply(&plan);
        let l = self.lang;
        let mut msg = match l {
            Lang::En => format!("Done: {} items tidied.", rep.done.len()),
            Lang::Id => format!("Selesai: {} item dirapikan.", rep.done.len()),
        };
        let mut err = false;
        if !rep.failed.is_empty() {
            msg += &match l {
                Lang::En => format!(" {} skipped (for example, in use by another program).", rep.failed.len()),
                Lang::Id => format!(" {} dilewati (mis. sedang dipakai program lain).", rep.failed.len()),
            };
        }
        if let Err(e) = core::record(&self.log, &plan.root, &rep.done, SystemTime::now()) {
            msg += &match l {
                Lang::En => format!(" The undo record could not be saved: {e}"),
                Lang::Id => format!(" Catatan untuk mengurungkan gagal disimpan: {e}"),
            };
            err = true;
        }
        self.can_undo = core::has_undo(&self.log);
        self.note = Some((msg, err));
    }

    fn undo(&mut self) {
        self.touched = true;
        let l = self.lang;
        match core::undo_last(&self.log) {
            Ok(r) => {
                let mut msg = match l {
                    Lang::En => format!("Restored: {} items.", r.restored),
                    Lang::Id => format!("Dikembalikan: {} item.", r.restored),
                };
                if r.missing > 0 {
                    msg += &match l {
                        Lang::En => format!(" {} were no longer where they were put, skipped.", r.missing),
                        Lang::Id => format!(" {} sudah tidak ada di tempatnya, dilewati.", r.missing),
                    };
                }
                if r.failed > 0 {
                    msg += &match l {
                        Lang::En => format!(" {} could not be restored.", r.failed),
                        Lang::Id => format!(" {} gagal dikembalikan.", r.failed),
                    };
                }
                self.note = Some((msg, r.failed > 0));
            }
            Err(e) => self.note = Some((e.text(l), true)),
        }
        self.plan = None;
        self.can_undo = core::has_undo(&self.log);
    }
}

// ------------------------------------------------------------------------------------------------
// Look

fn apply_theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::light();
    v.panel_fill = BG;
    v.window_fill = BG;
    v.override_text_color = Some(INK);
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.corner_radius = CornerRadius::same(2);
    }
    v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.inactive.bg_fill = FIELD;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, INK);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, INK);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(236, 233, 225);
    v.widgets.hovered.bg_fill = FIELD;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, INK);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(226, 222, 212);
    v.widgets.active.bg_fill = FIELD;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, INK);
    v.extreme_bg_color = FIELD; // text boxes
    v.window_shadow = egui::epaint::Shadow::NONE;
    v.popup_shadow = egui::epaint::Shadow::NONE;
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        s.spacing.item_spacing = vec2(10.0, 8.0);
        s.spacing.button_padding = vec2(18.0, 8.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.icon_width = 18.0;
        s.spacing.icon_width_inner = 10.0;
    });
}

fn hairline(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, LINE);
}

/// Small grey caption above a section.
fn label_caps(ui: &mut egui::Ui, text: &str) {
    ui.label(b(text.to_uppercase()).size(11.5).color(DIM));
}

/// A checkbox with a grey explanation under it. True when changed.
fn setting(ui: &mut egui::Ui, on: &mut bool, title: &str, hint: &str) -> bool {
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        changed = ui.checkbox(on, b(title).size(15.0)).changed();
        ui.horizontal(|ui| {
            ui.add_space(28.0);
            ui.label(RichText::new(hint).size(13.0).color(DIM));
        });
    });
    changed
}

fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(b(text.to_string()).color(Color32::WHITE).size(15.0)).fill(ACCENT).stroke(Stroke::new(1.0_f32, ACCENT)).min_size(vec2(170.0, 38.0))
}

fn secondary(text: &str) -> egui::Button<'static> {
    egui::Button::new(b(text.to_string()).size(15.0)).min_size(vec2(110.0, 38.0))
}

/// Plain text choice; the chosen one is bold with an accent underline.
fn text_choice(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(label.to_string(), FontId::new(15.0, if selected { bold_family() } else { FontFamily::Proportional }), if selected { INK } else { DIM });
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x, 24.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let color = if selected || resp.hovered() { INK } else { DIM };
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, label, FontId::new(15.0, if selected { bold_family() } else { FontFamily::Proportional }), color);
    if selected {
        ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(rect.left(), rect.bottom() - 1.0), vec2(rect.width(), 2.0)), 0.0, ACCENT);
    }
    resp
}

fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon64.png")).unwrap_or_default()
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(rx) = &self.upd_rx {
            match rx.try_recv() {
                Ok(UpdateMsg::Installed(version, exe)) => {
                    self.upd = UpdateState::Ready { version, exe, since: Instant::now() };
                    self.upd_rx = None;
                }
                Ok(UpdateMsg::Failed(e)) => {
                    self.upd = UpdateState::Failed(e);
                    self.upd_rx = None;
                }
                Err(_) => {}
            }
        }
        let mut restart: Option<PathBuf> = None;
        if let UpdateState::Ready { exe, since, .. } = &self.upd {
            // Nothing touched yet: restart by itself, so the new version is simply there.
            if !self.touched && since.elapsed() > Duration::from_secs(3) {
                restart = Some(exe.clone());
            } else if !self.touched {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }

        let l = self.lang;
        let mut new_lang = self.lang;

        // ---- Left column
        egui::SidePanel::left("rail")
            .exact_width(214.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin::symmetric(22, 26)))
            .show(ctx, |ui| {
                ui.label(b("Tidy").size(28.0));
                ui.add_space(26.0);
                label_caps(ui, tr(l, "Language", "Bahasa"));
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    if text_choice(ui, "English", l == Lang::En).clicked() {
                        new_lang = Lang::En;
                    }
                    if text_choice(ui, "Indonesia", l == Lang::Id).clicked() {
                        new_lang = Lang::Id;
                    }
                });
                ui.add_space(30.0);
                for text in [
                    tr(l, "Nothing is deleted.", "Tidak ada yang dihapus."),
                    tr(l, "Nothing is overwritten.", "Tidak ada yang ditimpa."),
                    tr(l, "Every tidy can be undone.", "Semua bisa diurungkan."),
                ] {
                    ui.label(RichText::new(text).size(13.5).color(DIM));
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).size(12.5).color(DIM));
                    if ui.checkbox(&mut self.auto_update, RichText::new(tr(l, "Update automatically", "Perbarui otomatis")).size(13.5)).changed() {
                        core::update::set_auto_update(self.auto_update);
                        self.touched = true;
                    }
                });
            });

        // ---- Bottom bar
        egui::TopBottomPanel::bottom("actions")
            .frame(egui::Frame::new().fill(BG).stroke(Stroke::new(1.0_f32, LINE)).inner_margin(Margin::symmetric(28, 14)))
            .show(ctx, |ui| {
                if let Some((msg, is_err)) = &self.note {
                    ui.label(b(msg.clone()).size(14.0).color(if *is_err { BAD } else { OK }));
                    ui.add_space(6.0);
                }
                ui.horizontal(|ui| {
                    if ui.add(secondary(tr(l, "Preview", "Pratinjau"))).clicked() {
                        self.preview();
                    }
                    let n = self.plan.as_ref().map(|p| p.moves.len()).unwrap_or(0);
                    let label = if n > 0 {
                        match l {
                            Lang::En => format!("Tidy {n} items"),
                            Lang::Id => format!("Rapikan {n} item"),
                        }
                    } else {
                        tr(l, "Tidy now", "Rapikan sekarang").to_string()
                    };
                    if ui.add_enabled(n > 0, primary(&label)).clicked() {
                        self.tidy();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(self.can_undo, secondary(tr(l, "Undo last tidy", "Urungkan"))).clicked() {
                            self.undo();
                        }
                    });
                });
            });

        // ---- Main
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(Margin { left: 30, right: 12, top: 24, bottom: 0 })).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(0.0);
                ui.scope(|ui| {
                    ui.set_max_width(ui.available_width() - 18.0);
                    ui.label(b(tr(l, "Tidy up a folder", "Rapikan sebuah folder")).size(30.0));
                    ui.label(
                        RichText::new(tr(
                            l,
                            "Loose files go into folders by kind. Similar names are kept together.",
                            "File yang berserakan masuk ke folder menurut jenisnya. Nama yang mirip dikumpulkan.",
                        ))
                        .size(14.5)
                        .color(DIM),
                    );
                    ui.add_space(18.0);

                    match &self.upd {
                        UpdateState::Ready { version, exe, .. } => {
                            let text = match (self.touched, l) {
                                (true, Lang::En) => format!("Tidy {version} has been installed."),
                                (true, Lang::Id) => format!("Tidy {version} sudah terpasang."),
                                (false, Lang::En) => format!("Updated to Tidy {version}. Restarting..."),
                                (false, Lang::Id) => format!("Tidy diperbarui ke {version}. Memulai ulang..."),
                            };
                            ui.horizontal(|ui| {
                                ui.label(b(text).color(OK));
                                if ui.button(tr(l, "Restart now", "Mulai ulang sekarang")).clicked() {
                                    restart = Some(exe.clone());
                                }
                            });
                            ui.add_space(10.0);
                        }
                        UpdateState::Failed(e) => {
                            let repo = core::update::REPO;
                            let text = match l {
                                Lang::En => format!("A newer version exists but could not be installed ({e}). Get it at github.com/{repo}/releases"),
                                Lang::Id => format!("Ada versi baru tapi gagal dipasang ({e}). Unduh di github.com/{repo}/releases"),
                            };
                            ui.label(RichText::new(text).color(DIM));
                            ui.add_space(10.0);
                        }
                        UpdateState::Idle => {}
                    }

                    // 1. Folder
                    label_caps(ui, tr(l, "Folder", "Folder"));
                    ui.horizontal(|ui| {
                        let w = ui.available_width() - 130.0;
                        let resp = ui.add_sized(
                            [w.max(100.0), 38.0],
                            egui::TextEdit::singleline(&mut self.path).margin(vec2(12.0, 10.0)).font(FontId::proportional(14.5)),
                        );
                        if resp.changed() {
                            self.plan = None;
                        }
                        if ui.add_sized([118.0, 38.0], egui::Button::new(b(tr(l, "Browse...", "Telusuri...")))).clicked() {
                            if let Some(p) = rfd::FileDialog::new().set_title(tr(l, "Choose the folder to tidy", "Pilih folder yang mau dirapikan")).pick_folder() {
                                self.set_folder(&p);
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        for (label, dir) in [("Downloads", "Downloads"), ("Desktop", "Desktop"), (tr(l, "Documents", "Dokumen"), "Documents")] {
                            if let Some(p) = core::user_folder(dir) {
                                if text_choice(ui, label, false).clicked() {
                                    self.set_folder(&p);
                                }
                            }
                        }
                    });
                    ui.add_space(22.0);

                    // 2. Options
                    label_caps(ui, tr(l, "How to sort", "Cara merapikan"));
                    ui.add_space(2.0);
                    let mut changed = false;
                    changed |= setting(
                        ui,
                        &mut self.subtypes,
                        tr(l, "Split by kind", "Pisahkan per jenis"),
                        tr(l, "Documents into PDF, Word, Spreadsheets...; Images into Photos, Screenshots...", "Dokumen jadi PDF, Word, Spreadsheet...; Gambar jadi Foto, Tangkapan Layar..."),
                    );
                    ui.add_space(4.0);
                    changed |= setting(
                        ui,
                        &mut self.group_names,
                        tr(l, "Group similar names", "Kelompokkan nama yang mirip"),
                        tr(
                            l,
                            "Invoice 01.pdf, Invoice 02.pdf and Invoice 03.pdf go into one folder \"Invoice\".",
                            "Invoice 01.pdf, Invoice 02.pdf, dan Invoice 03.pdf masuk ke satu folder \"Invoice\".",
                        ),
                    );
                    ui.horizontal(|ui| {
                        ui.add_space(28.0);
                        ui.add_enabled_ui(self.group_names, |ui| {
                            ui.label(RichText::new(tr(l, "At least", "Minimal")).size(13.0).color(DIM));
                            if ui.add(egui::Button::new("-").min_size(vec2(26.0, 24.0))).clicked() && self.group_min > 2 {
                                self.group_min -= 1;
                                changed = true;
                            }
                            ui.label(b(self.group_min.to_string()).size(15.0));
                            if ui.add(egui::Button::new("+").min_size(vec2(26.0, 24.0))).clicked() && self.group_min < 10 {
                                self.group_min += 1;
                                changed = true;
                            }
                            ui.label(RichText::new(tr(l, "files with the same name", "file dengan nama yang sama")).size(13.0).color(DIM));
                        });
                    });
                    ui.add_space(4.0);
                    changed |= setting(
                        ui,
                        &mut self.folders,
                        tr(l, "Also gather loose folders", "Rapikan juga folder yang berserakan"),
                        tr(
                            l,
                            "By name or by what is inside, into \"Folders\". Shortcuts that point to them may stop working.",
                            "Menurut nama atau isinya, ke dalam \"Folder\". Pintasan yang menuju folder itu bisa tidak berfungsi.",
                        ),
                    );
                    ui.add_space(4.0);
                    changed |= setting(ui, &mut self.by_month, tr(l, "Split by month", "Pisahkan per bulan"), tr(l, "For example Images / Photos / 2026-12.", "Contoh: Gambar / Foto / 2026-12."));
                    ui.add_space(4.0);
                    changed |= setting(
                        ui,
                        &mut self.other_folder,
                        tr(l, "Collect unknown types in \"Other\"", "Kumpulkan jenis tak dikenal di \"Lainnya\""),
                        tr(l, "If off, those files stay where they are.", "Kalau mati, file itu tetap di tempatnya."),
                    );
                    ui.add_space(4.0);
                    changed |= setting(
                        ui,
                        &mut self.skip_new,
                        tr(l, "Skip files changed in the last 10 minutes", "Lewati file yang diubah dalam 10 menit terakhir"),
                        tr(l, "They may still be downloading.", "Mungkin masih diunduh."),
                    );
                    if changed {
                        self.plan = None;
                        self.touched = true;
                    }
                    ui.add_space(24.0);

                    // 3. Preview
                    let scroll_now = std::mem::take(&mut self.scroll_preview);
                    match &self.plan {
                        Some(plan) if !plan.moves.is_empty() => {
                            let groups = plan.summary();
                            let sk = &plan.skipped;
                            let left = sk.too_new + sk.partial + sk.hidden + sk.folders + sk.unknown;
                            if scroll_now {
                                ui.scroll_to_cursor(Some(egui::Align::TOP));
                            }
                            label_caps(ui, tr(l, "Preview. Nothing has changed yet.", "Pratinjau. Belum ada yang berubah."));
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                for (n, en, id) in [(plan.moves.len(), "to move", "dipindah"), (groups.len(), "folders", "folder"), (left, "left alone", "tidak disentuh")] {
                                    ui.label(b(n.to_string()).size(24.0));
                                    ui.label(RichText::new(tr(l, en, id)).color(DIM));
                                    ui.add_space(26.0);
                                }
                            });
                            if left > 0 {
                                let mut parts = Vec::new();
                                let mut add = |n: usize, en: &str, id: &str| {
                                    if n > 0 {
                                        parts.push(format!("{n} {}", if l == Lang::En { en } else { id }));
                                    }
                                };
                                add(sk.too_new, "changed recently", "baru diubah");
                                add(sk.partial, "unfinished downloads or shortcuts", "unduhan belum selesai atau pintasan");
                                add(sk.hidden, "hidden", "tersembunyi");
                                add(sk.folders, "folders of no clear kind", "folder yang jenisnya tidak jelas");
                                add(sk.unknown, "of an unknown type", "berjenis tak dikenal");
                                ui.label(RichText::new(parts.join(", ")).size(13.0).color(DIM));
                            }
                            ui.add_space(8.0);
                            for (name, n) in groups {
                                hairline(ui);
                                let open = self.open.contains(&name);
                                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
                                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                if resp.hovered() {
                                    ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(238, 235, 227));
                                }
                                ui.painter().text(rect.left_center() + vec2(4.0, 0.0), Align2::LEFT_CENTER, name.replace('/', " / "), FontId::proportional(14.5), INK);
                                ui.painter().text(rect.right_center() - vec2(30.0, 0.0), Align2::RIGHT_CENTER, n.to_string(), FontId::proportional(14.0), DIM);
                                ui.painter().text(rect.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, if open { "-" } else { "+" }, FontId::new(16.0, bold_family()), if open { ACCENT } else { DIM });
                                if resp.clicked() {
                                    if open {
                                        self.open.remove(&name);
                                    } else {
                                        self.open.insert(name.clone());
                                    }
                                }
                                if open {
                                    let mut shown = 0;
                                    for m in plan.moves.iter().filter(|m| m.group == name) {
                                        if shown >= 200 {
                                            break;
                                        }
                                        shown += 1;
                                        let from = m.from.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                                        let to = m.to.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                                        let tag = if m.is_dir { " (folder)" } else { "" };
                                        let line = if from == to { format!("{from}{tag}") } else { format!("{from}{tag}   to   {to}") };
                                        ui.horizontal(|ui| {
                                            ui.add_space(18.0);
                                            ui.label(RichText::new(line).size(13.0).color(DIM));
                                        });
                                    }
                                    if n > shown {
                                        ui.horizontal(|ui| {
                                            ui.add_space(18.0);
                                            ui.label(RichText::new(format!("+ {}", n - shown)).size(13.0).color(DIM));
                                        });
                                    }
                                    ui.add_space(6.0);
                                }
                            }
                            hairline(ui);
                            ui.add_space(24.0);
                        }
                        _ => {
                            label_caps(ui, tr(l, "Preview", "Pratinjau"));
                            ui.label(RichText::new(tr(l, "Press Preview to see where every file would go.", "Tekan Pratinjau untuk melihat ke mana setiap file akan pergi.")).color(DIM));
                            ui.add_space(24.0);
                        }
                    }
                });
            });
        });

        if new_lang != self.lang {
            self.lang = new_lang;
            core::save_lang(self.lang);
            if self.plan.is_some() {
                self.preview(); // the folder names in the preview change with the language
            }
        }

        if let Some(exe) = restart {
            if std::process::Command::new(&exe).spawn().is_ok() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1040.0, 780.0])
            .with_min_inner_size([860.0, 560.0])
            .with_title("Tidy")
            .with_icon(Arc::new(app_icon())),
        ..Default::default()
    };
    eframe::run_native(
        "Tidy",
        options,
        Box::new(|cc| {
            setup_fonts(&cc.egui_ctx);
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(App::new(&cc.egui_ctx)))
        }),
    )
}
