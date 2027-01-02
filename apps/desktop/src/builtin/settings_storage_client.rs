//! Settings -> Storage laid out like the official client's: the drive on
//! top, a bar of what fills it, the installed games and the two buttons.

use super::Storage;
use egui::{Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Rect, Sense, Ui, Vec2, pos2, vec2};
use i18n::t;
use model::{AppId, InstalledGame};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use ui::{Theme, icons, widgets as w};

#[derive(Default, Clone, Copy, PartialEq)]
enum Sort {
    #[default]
    Size,
    Name,
    Played,
}

/// What takes a walk through folders, read on its own thread.
#[derive(Default)]
struct Scan {
    workshop: HashMap<AppId, u64>,
    media: u64,
    screenshots: usize,
}

#[derive(Default)]
struct Drive {
    total: u64,
    free: u64,
    label: String,
}

#[derive(Default)]
pub(super) struct Page {
    sort: Sort,
    reversed: bool,
    drives: HashMap<PathBuf, Drive>,
    read: Option<(Instant, PathBuf, usize)>,
    scan: Arc<Mutex<Scan>>,
}

#[cfg(windows)]
fn volume_label(path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    let Some(std::path::Component::Prefix(prefix)) = path.components().next() else { return String::new() };
    let mut root = prefix.as_os_str().to_os_string();
    root.push("\\");
    let wide: Vec<u16> = root.encode_wide().chain([0]).collect();
    let mut name = [0u16; 64];
    // SAFETY: `wide` ends in a zero, `name` is as long as it says, and the
    // results not asked for are null.
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW(wide.as_ptr(), name.as_mut_ptr(), name.len() as u32, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0) };
    let label = if ok == 0 { String::new() } else { String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)]) };
    let label = if label.is_empty() { t!("Local Disk").to_string() } else { label };
    format!("{label} ({})", prefix.as_os_str().to_string_lossy().to_uppercase())
}

#[cfg(not(windows))]
fn volume_label(path: &Path) -> String {
    path.display().to_string()
}

fn folder_files(dir: &Path) -> impl Iterator<Item = std::fs::Metadata> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file())
}

/// Screenshots of every account: (bytes, pictures). Thumbnails count towards
/// the bytes, not the pictures.
fn screenshots(steam_root: &Path) -> (u64, usize) {
    let (mut bytes, mut pictures) = (0, 0);
    let dirs = |p: PathBuf| std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path());
    for account in dirs(steam_root.join("userdata")) {
        for game in dirs(account.join("760").join("remote")) {
            let shots = game.join("screenshots");
            for m in folder_files(&shots) {
                bytes += m.len();
                pictures += 1;
            }
            bytes += folder_files(&shots.join("thumbnails")).map(|m| m.len()).sum::<u64>();
        }
    }
    (bytes, pictures)
}

impl Page {
    /// Drive sizes and the folder walk, again every half minute.
    fn refresh(&mut self, ctx: &egui::Context, local: &local::LocalState, folder: &Path) {
        let fresh = self.read.as_ref().is_some_and(|(at, f, n)| at.elapsed().as_secs() < 30 && f == folder && *n == local.games.len());
        if fresh {
            return;
        }
        self.read = Some((Instant::now(), folder.to_path_buf(), local.games.len()));
        self.drives = local.libraries.iter()
            .map(|p| (p.clone(), Drive { total: fs4::total_space(p).unwrap_or(0), free: fs4::available_space(p).unwrap_or(0), label: volume_label(p) }))
            .collect();
        let games: Vec<InstalledGame> = local.games.iter().filter(|g| g.library == folder).cloned().collect();
        // Screenshots are on the drive Steam is installed on.
        let root = Some(local.steam_root.clone()).filter(|r| !r.as_os_str().is_empty() && same_folder(r, folder));
        let (out, ctx) = (self.scan.clone(), ctx.clone());
        std::thread::spawn(move || {
            let workshop = games.iter().map(|g| (g.app_id, local::manage::workshop_size(g))).collect();
            let (media, screenshots) = root.map(|r| screenshots(&r)).unwrap_or_default();
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Scan { workshop, media, screenshots };
            ctx.request_repaint();
        });
    }
}

/// The same folder, however it is written (Steam writes it in lower case).
fn same_folder(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    plain(a) == plain(b)
}

fn dot_label(ui: &mut Ui, t: &Theme, color: Color32, label: &str, size: u64) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = t.px(4.0);
        let (r, _) = ui.allocate_exact_size(Vec2::splat(t.px(8.0)), Sense::hover());
        ui.painter().circle_filled(r.center(), t.px(4.0), color);
        ui.label(egui::RichText::new(label.to_uppercase()).font(w::font_bold(t.px(11.5))).color(t.text));
        ui.label(w::text(ui::bytes(size), t.px(11.5), t.text_dim));
    });
    ui.add_space(t.px(6.0));
}

impl Storage {
    pub(in super::super) fn show_client(&mut self, ui: &mut Ui, t: &Theme, local: &local::LocalState) {
        let Some(first) = local.libraries.first() else {
            w::empty(ui, t, icons::DRIVES, t!("No library folders found"), t!("Install location detection looks for an existing Steam install."));
            return;
        };
        if self.folder.as_ref().is_none_or(|p| !local.libraries.contains(p)) {
            self.folder = Some(first.clone());
            self.selected.clear();
        }
        let folder = self.folder.clone().unwrap_or_default();
        self.page.refresh(ui.ctx(), local, &folder);

        self.drive_box(ui, t, local, &folder);
        ui.add_space(t.px(16.0));

        let scan = self.page.scan.clone();
        let scan = scan.lock().unwrap_or_else(|e| e.into_inner());
        let mut games: Vec<&InstalledGame> = self.rows(&local.games);
        let workshop_of = |g: &InstalledGame| scan.workshop.get(&g.app_id).copied().unwrap_or(0);
        match self.page.sort {
            Sort::Size => games.sort_by_cached_key(|g| std::cmp::Reverse(g.size_on_disk + workshop_of(g))),
            Sort::Name => games.sort_by_cached_key(|g| g.name.to_lowercase()),
            Sort::Played => games.sort_by_key(|g| std::cmp::Reverse(g.last_played.unwrap_or(0))),
        }
        if self.page.reversed {
            games.reverse();
        }

        // ---------- the bar ----------
        let (workshop_color, media_color, other_color) = (t.play, w::mix(t.play, t.chrome, 0.45), t.away);
        let (total, free) = self.page.drives.get(&folder).map(|d| (d.total, d.free)).unwrap_or_default();
        let game_bytes: u64 = games.iter().map(|g| g.size_on_disk).sum();
        let workshop: u64 = games.iter().map(|g| workshop_of(g)).sum();
        let other = total.saturating_sub(free).saturating_sub(game_bytes).saturating_sub(workshop).saturating_sub(scan.media);
        ui.label(w::text(folder.display().to_string().to_uppercase(), t.px(12.5), t.text_dim));
        ui.add_space(t.px(6.0));
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width() - t.px(42.0), t.px(28.0)), Sense::hover());
            let bar = Rect::from_center_size(r.center(), vec2(r.width(), t.px(8.0)));
            ui.painter().rect_filled(bar, CornerRadius::same(2), t.surface_hover);
            let mut x = bar.left();
            for (bytes, color) in [(game_bytes, t.accent), (workshop, workshop_color), (scan.media, media_color), (other, other_color)] {
                if total == 0 || bytes == 0 {
                    continue;
                }
                // At least a sliver, so that small parts can be seen.
                let width = (bar.width() * (bytes as f64 / total as f64) as f32).max(t.px(2.0)).min(bar.right() - x);
                ui.painter().rect_filled(Rect::from_min_size(pos2(x, bar.top()), vec2(width, bar.height())), CornerRadius::ZERO, color);
                x += width;
            }
            let more = ui.add_sized(vec2(t.px(28.0), t.px(28.0)), egui::Button::new(egui::RichText::new("•••").color(t.text)).fill(t.surface_hover));
            egui::Popup::menu(&more).show(|ui| {
                if w::menu_item(ui, t, icons::FOLDER, t!("Open folder")).clicked() {
                    local::open_folder(&folder);
                }
                if w::menu_item(ui, t, icons::DRIVES, t!("Move games to another folder…")).clicked() {
                    crate::builtin::library::game_move::request_open(Vec::new());
                }
                if w::menu_item(ui, t, icons::TRASH, t!("Clear image cache")).clicked() {
                    crate::image_cache::clear(ui.ctx());
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            dot_label(ui, t, t.accent, t!("Games"), game_bytes);
            dot_label(ui, t, workshop_color, t!("Workshop"), workshop);
            dot_label(ui, t, media_color, t!("Media"), scan.media);
            dot_label(ui, t, other_color, t!("Non-Steam"), other);
            dot_label(ui, t, t.surface_hover, t!("Free space"), free);
        });
        ui.add_space(t.px(14.0));

        // ---------- "Items 3 ---- Size on Disk" ----------
        ui.horizontal(|ui| {
            ui.set_height(t.px(28.0));
            ui.label(egui::RichText::new(t!("Items")).font(w::font_bold(t.px(16.0))).color(t.text));
            ui.label(w::text(games.len().to_string(), t.px(16.0), t.text_dim));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let turn = ui.add(egui::Button::new(egui::RichText::new(if self.page.reversed { icons::ARROW_UP } else { icons::ARROW_DOWN }).color(t.text)).frame(false));
                if turn.clicked() {
                    self.page.reversed = !self.page.reversed;
                }
                let names = [(Sort::Size, t!("Size on Disk")), (Sort::Name, t!("Name")), (Sort::Played, t!("Last Played"))];
                let current = names.iter().find(|(s, _)| *s == self.page.sort).map_or("", |(_, n)| *n);
                let by = ui.add(egui::Button::new(w::text(format!("{}  {current}", icons::CARET_DOWN), t.px(15.0), t.text)).frame(false));
                egui::Popup::menu(&by).show(|ui| {
                    for (sort, name) in names {
                        if w::menu_item(ui, t, if sort == self.page.sort { icons::CHECK } else { "" }, name).clicked() {
                            self.page.sort = sort;
                        }
                    }
                });
                let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(1.0)), Sense::hover());
                ui.painter().rect_filled(line, CornerRadius::ZERO, t.surface_hover);
            });
        });
        ui.add_space(t.px(6.0));

        // ---------- the games ----------
        let row = t.px(58.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let shots = scan.screenshots > 0;
        let count = games.len() + usize::from(shots);
        let room = (ui.clip_rect().bottom() - ui.cursor().top() - t.px(100.0)).max(row * 3.0);
        if count == 0 {
            ui.label(w::body_m(t, t!("No installed games"), t.text_dim));
        }
        egui::ScrollArea::vertical().id_salt(("storage-client", &folder)).max_height(room).min_scrolled_height(room).auto_shrink([false, false]).show_rows(ui, row, count, |ui, range| {
            for i in range {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row), Sense::click());
                let art = Rect::from_min_size(pos2(r.left(), r.center().y - t.px(22.5)), vec2(t.px(98.0), t.px(45.0)));
                let x = art.right() + t.px(16.0);
                let clip = ui.painter().with_clip_rect(Rect::from_min_max(pos2(x, r.top()), pos2(r.right() - t.px(150.0), r.bottom())).intersect(ui.clip_rect()));
                let title = |at_y: f32, text: &str| clip.text(pos2(x, at_y), Align2::LEFT_CENTER, text, w::font_semibold(t.px(14.0)), t.text);
                let sub = |at_y: f32, icon: &str, text: String| {
                    w::icon_centered(&clip, pos2(x + t.px(6.0), at_y), icon, t.px(12.0), t.text_dim);
                    clip.text(pos2(x + t.px(18.0), at_y), Align2::LEFT_CENTER, text.to_uppercase(), w::font_semibold(t.px(11.5)), t.text_dim);
                };
                let size_at = pos2(r.right() - t.px(50.0), r.center().y);
                let Some(g) = games.get(i) else {
                    ui.painter().rect_filled(art, CornerRadius::ZERO, t.surface);
                    w::icon_centered(ui.painter(), art.center(), icons::IMAGE, t.px(26.0), t.text);
                    title(r.center().y - t.px(9.0), t!("Screenshots"));
                    sub(r.center().y + t.px(9.0), icons::IMAGE, format!("{} {}", t!("Total on-disk screenshots"), scan.screenshots));
                    ui.painter().text(size_at, Align2::RIGHT_CENTER, ui::bytes(scan.media), w::font_semibold(t.px(13.0)), t.text);
                    continue;
                };
                if resp.hovered() {
                    ui.painter().rect_filled(r, CornerRadius::ZERO, t.surface);
                }
                if !w::paint_cover(ui, art, &model::art::header(g.app_id), CornerRadius::ZERO) {
                    ui.painter().rect_filled(art, CornerRadius::ZERO, t.surface_hover);
                }
                let mut lines: Vec<(&str, String)> = Vec::new();
                let workshop = workshop_of(g);
                if workshop > 0 {
                    lines.push((icons::WRENCH, format!("{} {}", t!("Workshop"), ui::bytes(workshop))));
                }
                if let Some(when) = g.last_played.filter(|&v| v > 0) {
                    lines.push((icons::CLOCK, t!("Last played {when}", when = ui::date(when))));
                }
                let mut y = r.center().y - t.px(8.0) * lines.len() as f32;
                title(y, &g.name);
                for (icon, text) in lines {
                    y += t.px(16.0);
                    sub(y, icon, text);
                }
                ui.painter().text(size_at, Align2::RIGHT_CENTER, ui::bytes(g.size_on_disk + workshop), w::font_semibold(t.px(13.0)), t.text);
                let mut checked = self.selected.contains(&g.app_id);
                let tick = Rect::from_center_size(pos2(r.right() - t.px(20.0), r.center().y), Vec2::splat(t.px(18.0)));
                let mut over = ui.new_child(egui::UiBuilder::new().max_rect(tick).id_salt(g.app_id));
                let hit = w::checkbox(&mut over, t, &mut checked, t.px(18.0));
                if !hit.clicked() && resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    checked = !checked;
                }
                if checked {
                    self.selected.insert(g.app_id);
                } else {
                    self.selected.remove(&g.app_id);
                }
            }
        });

        // ---------- Uninstall / Move ----------
        let (ids, _) = self.selection(&games);
        ui.add_space(t.px(12.0));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button = |ui: &mut Ui, label: &str| {
                ui.add_enabled(!ids.is_empty(), egui::Button::new(w::text(label, t.px(13.0), t.text)).fill(t.surface_hover).min_size(vec2(t.px(140.0), t.px(34.0)))).clicked()
            };
            let movable = button(ui, t!("Move"));
            ui.add_space(t.px(8.0));
            let removable = button(ui, t!("Uninstall"));
            if movable {
                crate::builtin::library::game_move::request_open(ids.clone());
                self.selected.clear();
            }
            if removable {
                crate::builtin::library::request_uninstall(ids.clone());
                self.selected.clear();
            }
        });
    }

    fn drive_box(&mut self, ui: &mut Ui, t: &Theme, local: &local::LocalState, folder: &Path) {
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(40.0)), Sense::click());
        let fill = if resp.hovered() { t.surface_hover } else { t.surface };
        ui.painter().rect_filled(r, CornerRadius::same(2), fill);
        w::icon_centered(ui.painter(), pos2(r.left() + t.px(25.0), r.center().y), icons::DRIVE, t.px(20.0), t.text);
        let name = |p: &Path| self.page.drives.get(p).map_or_else(|| p.display().to_string(), |d| d.label.clone());
        let room = |p: &Path| self.page.drives.get(p).map(|d| t!("{free} free of {total}", free = ui::bytes(d.free), total = ui::bytes(d.total)).to_uppercase()).unwrap_or_default();
        let at = ui.painter().text(pos2(r.left() + t.px(48.0), r.center().y), Align2::LEFT_CENTER, name(folder), w::font_bold(t.px(14.0)), t.text);
        ui.painter().hline(at.x_range(), at.bottom(), egui::Stroke::new(1.0, t.text));
        ui.painter().text(pos2(r.right() - t.px(42.0), r.center().y), Align2::RIGHT_CENTER, room(folder), w::font_bold(t.px(12.5)), t.text);
        w::icon_centered(ui.painter(), pos2(r.right() - t.px(22.0), r.center().y), icons::CARET_DOWN, t.px(13.0), t.accent);
        let mut picked = None;
        egui::Popup::menu(&resp).width(r.width()).show(|ui| {
            for lib in &local.libraries {
                let line = format!("{}   ·   {}   ·   {}", name(lib), lib.display(), room(lib));
                if w::menu_item(ui, t, if lib == folder { icons::CHECK } else { "" }, &line).clicked() {
                    picked = Some(lib.clone());
                }
            }
        });
        resp.on_hover_cursor(CursorIcon::PointingHand);
        if picked.is_some() {
            self.folder = picked;
            self.selected.clear();
        }
    }
}
