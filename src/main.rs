#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};
use tidy_core as core;
use tidy_core::Lang;

// Palette: cool slate and teal. A tidy desk, not a themed product.
const BG: Color32 = Color32::from_rgb(241, 245, 249);
const CARD: Color32 = Color32::WHITE;
const LINE: Color32 = Color32::from_rgb(220, 227, 234);
const INK: Color32 = Color32::from_rgb(27, 39, 51);
const DIM: Color32 = Color32::from_rgb(105, 120, 135);
const TEAL: Color32 = Color32::from_rgb(14, 159, 142);
const TEAL_SOFT: Color32 = Color32::from_rgb(222, 245, 241);
const SIDE: Color32 = Color32::from_rgb(19, 32, 44);
const SIDE_DIM: Color32 = Color32::from_rgb(139, 158, 176);
const GREEN: Color32 = Color32::from_rgb(28, 140, 80);
const RED: Color32 = Color32::from_rgb(205, 62, 52);

/// English or Indonesian, side by side where the text is used.
fn tr(l: Lang, en: &'static str, id: &'static str) -> &'static str {
    match l {
        Lang::En => en,
        Lang::Id => id,
    }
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
    /// What the last action said, and whether it was an error.
    note: Option<(String, bool)>,
    log: PathBuf,
    can_undo: bool,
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
            note: None,
            can_undo: core::has_undo(&log),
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

fn apply_theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::light();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.override_text_color = Some(INK);
    v.selection.bg_fill = TEAL;
    v.selection.stroke = egui::Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, LINE);
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.corner_radius = egui::CornerRadius::same(7);
    }
    let soft = Color32::from_rgb(232, 238, 244);
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(170, 184, 198));
    v.widgets.inactive.weak_bg_fill = soft;
    v.widgets.inactive.bg_fill = soft;
    v.widgets.hovered.weak_bg_fill = TEAL_SOFT;
    v.widgets.hovered.bg_fill = TEAL_SOFT;
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, TEAL);
    v.widgets.active.weak_bg_fill = TEAL;
    v.widgets.active.bg_fill = TEAL;
    v.extreme_bg_color = Color32::WHITE; // text boxes
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 7.0);
        s.spacing.interact_size.y = 26.0;
    });
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(CARD).stroke(egui::Stroke::new(1.0_f32, LINE)).corner_radius(10).inner_margin(18).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
    ui.add_space(12.0);
}

/// Section heading: small teal tag with the step number, then the title.
fn step_title(ui: &mut egui::Ui, n: &str, text: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(26.0, 22.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 5.0, TEAL_SOFT);
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, n, egui::FontId::proportional(13.0), TEAL);
        ui.label(RichText::new(text).size(17.0).strong());
    });
    ui.add_space(4.0);
}

/// A checkbox with a short grey explanation under it. True when changed.
fn option(ui: &mut egui::Ui, value: &mut bool, label: &str, hint: &str) -> bool {
    let changed = ui.checkbox(value, RichText::new(label).strong()).changed();
    ui.spacing_mut().item_spacing.y = 1.0;
    ui.horizontal_wrapped(|ui| {
        ui.add_space(26.0);
        ui.label(RichText::new(hint).size(12.5).color(DIM));
    });
    ui.add_space(2.0);
    changed
}

fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).strong().color(Color32::WHITE)).fill(TEAL).corner_radius(7).min_size(egui::vec2(160.0, 34.0))
}

fn secondary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).strong()).min_size(egui::vec2(160.0, 34.0))
}

/// Language button for the dark sidebar.
fn lang_button(ui: &mut egui::Ui, label: &str, selected: bool) -> bool {
    let (fill, text) = if selected { (TEAL, Color32::WHITE) } else { (Color32::from_rgb(33, 51, 68), SIDE_DIM) };
    ui.add(egui::Button::new(RichText::new(label).strong().color(text)).fill(fill).stroke(egui::Stroke::NONE).corner_radius(7).min_size(egui::vec2(ui.available_width(), 32.0))).clicked()
}

/// The little mark in the sidebar: three sorted lines of different length.
fn logo(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 8.0, TEAL);
    for (i, w) in [20.0, 14.0, 8.0].iter().enumerate() {
        let y = rect.top() + 10.0 + i as f32 * 7.0;
        let r = egui::Rect::from_min_size(egui::pos2(rect.left() + 7.0, y), egui::vec2(*w, 3.5));
        ui.painter().rect_filled(r, 1.5, Color32::WHITE);
    }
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

        // Left rail: name, language, update switch, version.
        egui::SidePanel::left("rail")
            .exact_width(210.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(SIDE).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.visuals_mut().override_text_color = Some(Color32::WHITE);
                ui.horizontal(|ui| {
                    logo(ui);
                    ui.label(RichText::new("Tidy").size(26.0).strong());
                });
                ui.add_space(6.0);
                ui.label(RichText::new(tr(l, "Keep your folders in order.", "Jaga folder tetap rapi.")).color(SIDE_DIM));
                ui.add_space(26.0);
                ui.label(RichText::new(tr(l, "LANGUAGE", "BAHASA")).size(11.0).color(SIDE_DIM));
                if lang_button(ui, "English", l == Lang::En) {
                    new_lang = Lang::En;
                }
                if lang_button(ui, "Bahasa Indonesia", l == Lang::Id) {
                    new_lang = Lang::Id;
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).size(12.0).color(SIDE_DIM));
                    if ui.checkbox(&mut self.auto_update, RichText::new(tr(l, "Update automatically", "Perbarui otomatis")).size(13.0).color(Color32::WHITE)).changed() {
                        core::update::set_auto_update(self.auto_update);
                        self.touched = true;
                    }
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(tr(
                            l,
                            "Nothing is deleted or overwritten. Everything can be undone.",
                            "Tidak ada yang dihapus atau ditimpa. Semuanya bisa diurungkan.",
                        ))
                        .size(12.5)
                        .color(SIDE_DIM),
                    );
                });
            });

        // Always-visible action bar: preview, tidy, undo, and what the last action said.
        egui::TopBottomPanel::bottom("actions")
            .frame(egui::Frame::new().fill(CARD).stroke(egui::Stroke::new(1.0_f32, LINE)).inner_margin(egui::Margin::symmetric(22, 12)))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.add(secondary(tr(l, "Preview first", "Lihat pratinjau dulu"))).clicked() {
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
                    if ui.add_enabled(self.can_undo, secondary(tr(l, "Undo last tidy", "Urungkan rapi terakhir"))).clicked() {
                        self.undo();
                    }
                });
                if let Some((msg, is_err)) = &self.note {
                    ui.add_space(2.0);
                    ui.label(RichText::new(msg).color(if *is_err { RED } else { GREEN }).strong());
                }
            });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(22, 18))).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.label(RichText::new(tr(l, "Tidy up a folder", "Rapikan sebuah folder")).size(26.0).strong());
                ui.label(
                    RichText::new(tr(
                        l,
                        "Loose files go into folders by kind, and files with similar names are kept together.",
                        "File yang berserakan masuk ke folder menurut jenisnya, dan file bernama mirip dikumpulkan.",
                    ))
                    .color(DIM),
                );
                ui.add_space(14.0);

                match &self.upd {
                    UpdateState::Ready { version, exe, .. } => {
                        card(ui, |ui| {
                            ui.horizontal(|ui| {
                                let text = match (self.touched, l) {
                                    (true, Lang::En) => format!("Tidy {version} has been installed."),
                                    (true, Lang::Id) => format!("Tidy {version} sudah terpasang."),
                                    (false, Lang::En) => format!("Updated to Tidy {version}. Restarting..."),
                                    (false, Lang::Id) => format!("Tidy diperbarui ke {version}. Memulai ulang..."),
                                };
                                ui.label(RichText::new(text).color(GREEN).strong());
                                if ui.button(tr(l, "Restart now", "Mulai ulang sekarang")).clicked() {
                                    restart = Some(exe.clone());
                                }
                            });
                        });
                    }
                    UpdateState::Failed(e) => {
                        let repo = core::update::REPO;
                        let text = match l {
                            Lang::En => format!("A newer version exists but could not be installed ({e}). Get it at github.com/{repo}/releases"),
                            Lang::Id => format!("Ada versi baru tapi gagal dipasang ({e}). Unduh di github.com/{repo}/releases"),
                        };
                        card(ui, |ui| {
                            ui.label(RichText::new(text).color(DIM));
                        });
                    }
                    UpdateState::Idle => {}
                }

                // 1. Folder
                card(ui, |ui| {
                    step_title(ui, "1", tr(l, "Choose a folder", "Pilih folder"));
                    ui.horizontal(|ui| {
                        let w = ui.available_width() - 150.0;
                        let r = ui.add_sized([w.max(100.0), 32.0], egui::TextEdit::singleline(&mut self.path).margin(egui::vec2(8.0, 7.0)));
                        if r.changed() {
                            self.plan = None;
                        }
                        if ui.add_sized([140.0, 32.0], egui::Button::new(RichText::new(tr(l, "Browse...", "Telusuri...")).strong())).clicked() {
                            if let Some(p) = rfd::FileDialog::new().set_title(tr(l, "Choose the folder to tidy", "Pilih folder yang mau dirapikan")).pick_folder() {
                                self.set_folder(&p);
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr(l, "Quick pick:", "Pilih cepat:")).color(DIM));
                        for (label, dir) in [("Downloads", "Downloads"), ("Desktop", "Desktop"), (tr(l, "Documents", "Dokumen"), "Documents")] {
                            if let Some(p) = core::user_folder(dir) {
                                if ui.button(label).clicked() {
                                    self.set_folder(&p);
                                }
                            }
                        }
                    });
                });

                // 2. Options
                card(ui, |ui| {
                    step_title(ui, "2", tr(l, "How to sort", "Cara merapikan"));
                    let mut changed = false;
                    changed |= option(
                        ui,
                        &mut self.subtypes,
                        tr(l, "Split by kind", "Pisahkan per jenis"),
                        tr(
                            l,
                            "Documents into PDF, Word, Spreadsheets...; Images into Photos, Screenshots...",
                            "Dokumen jadi PDF, Word, Spreadsheet...; Gambar jadi Foto, Tangkapan Layar...",
                        ),
                    );
                    changed |= option(
                        ui,
                        &mut self.group_names,
                        tr(l, "Group similar names", "Kelompokkan nama yang mirip"),
                        tr(
                            l,
                            "Invoice 01.pdf, Invoice 02.pdf, Invoice 03.pdf go into one folder \"Invoice\".",
                            "Invoice 01.pdf, Invoice 02.pdf, Invoice 03.pdf masuk ke satu folder \"Invoice\".",
                        ),
                    );
                    ui.horizontal(|ui| {
                        ui.add_space(26.0);
                        ui.label(RichText::new(tr(l, "Only when there are at least", "Hanya jika ada minimal")).size(12.5).color(DIM));
                        changed |= ui.add_enabled(self.group_names, egui::DragValue::new(&mut self.group_min).range(2..=10)).changed();
                        ui.label(RichText::new(tr(l, "with that name", "dengan nama itu")).size(12.5).color(DIM));
                    });
                    ui.add_space(4.0);
                    changed |= option(
                        ui,
                        &mut self.folders,
                        tr(l, "Also gather loose folders", "Rapikan juga folder yang berserakan"),
                        tr(
                            l,
                            "By name or by what is inside, into \"Folders\". Shortcuts that point to them may stop working.",
                            "Menurut nama atau isinya, ke dalam \"Folder\". Pintasan yang menuju folder itu bisa tidak berfungsi.",
                        ),
                    );
                    changed |= option(
                        ui,
                        &mut self.by_month,
                        tr(l, "Split by month", "Pisahkan per bulan"),
                        tr(l, "For example Images / Photos / 2026-12.", "Contoh: Gambar / Foto / 2026-12."),
                    );
                    changed |= option(
                        ui,
                        &mut self.other_folder,
                        tr(l, "Collect unknown types in \"Other\"", "Kumpulkan jenis tak dikenal di \"Lainnya\""),
                        tr(l, "If off, those files stay where they are.", "Kalau mati, file itu tetap di tempatnya."),
                    );
                    changed |= option(
                        ui,
                        &mut self.skip_new,
                        tr(l, "Skip files changed in the last 10 minutes", "Lewati file yang diubah dalam 10 menit terakhir"),
                        tr(l, "They may still be downloading.", "Mungkin masih diunduh."),
                    );
                    if changed {
                        self.plan = None;
                        self.touched = true;
                    }
                });

                // Preview: what would move where (the buttons live in the bar at the bottom).
                if self.plan.as_ref().is_some_and(|p| !p.moves.is_empty()) {
                    card(ui, |ui| {
                    if let Some(plan) = &self.plan {
                        if !plan.moves.is_empty() {
                            let groups = plan.summary();
                            let head = match l {
                                Lang::En => format!("{} items will move into {} folders. Nothing has changed yet.", plan.moves.len(), groups.len()),
                                Lang::Id => format!("{} item akan dipindah ke {} folder. Belum ada yang berubah.", plan.moves.len(), groups.len()),
                            };
                            ui.label(RichText::new(head).strong());
                            let sk = &plan.skipped;
                            let mut left = Vec::new();
                            if sk.too_new > 0 {
                                left.push(match l {
                                    Lang::En => format!("{} changed recently", sk.too_new),
                                    Lang::Id => format!("{} baru diubah", sk.too_new),
                                });
                            }
                            if sk.partial > 0 {
                                left.push(match l {
                                    Lang::En => format!("{} unfinished downloads or shortcuts", sk.partial),
                                    Lang::Id => format!("{} unduhan belum selesai atau pintasan", sk.partial),
                                });
                            }
                            if sk.hidden > 0 {
                                left.push(match l {
                                    Lang::En => format!("{} hidden", sk.hidden),
                                    Lang::Id => format!("{} tersembunyi", sk.hidden),
                                });
                            }
                            if sk.folders > 0 {
                                left.push(match l {
                                    Lang::En => format!("{} folders of no clear kind", sk.folders),
                                    Lang::Id => format!("{} folder yang jenisnya tidak jelas", sk.folders),
                                });
                            }
                            if sk.unknown > 0 {
                                left.push(match l {
                                    Lang::En => format!("{} of an unknown type", sk.unknown),
                                    Lang::Id => format!("{} berjenis tak dikenal", sk.unknown),
                                });
                            }
                            if !left.is_empty() {
                                let prefix = tr(l, "Left alone: ", "Tidak disentuh: ");
                                ui.label(RichText::new(format!("{prefix}{}.", left.join(", "))).size(12.5).color(DIM));
                            }
                            ui.add_space(6.0);
                            for (name, n) in groups {
                                egui::CollapsingHeader::new(RichText::new(format!("{name}    {n}")).strong()).id_salt(&name).show(ui, |ui| {
                                    for m in plan.moves.iter().filter(|m| m.group == name) {
                                        let mut from = m.from.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                                        if m.is_dir {
                                            from.push_str("  [folder]");
                                        }
                                        let to = m.to.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                                        let line = if from.trim_end_matches("  [folder]") == to { from } else { format!("{from}  ->  {to}") };
                                        ui.label(RichText::new(line).size(13.0).color(DIM));
                                    }
                                });
                            }
                        }
                    }
                    });
                }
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
        viewport: egui::ViewportBuilder::default().with_inner_size([960.0, 760.0]).with_min_inner_size([780.0, 520.0]).with_title("Tidy"),
        ..Default::default()
    };
    eframe::run_native(
        "Tidy",
        options,
        Box::new(|cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(App::new(&cc.egui_ctx)))
        }),
    )
}
