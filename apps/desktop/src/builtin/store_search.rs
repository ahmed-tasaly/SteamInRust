//! The store's search page laid out like the official client's ("All
//! Products"): every product, found by name or tag, with Steam's filters
//! beside the results. More of them load as you scroll. Reached from the
//! menu bar, the search box and tags in the Steam-like layout.

use super::like_client::{column, star};
use super::{Load, Shared, Store, View, thousands};
use crate::client_look::{boxed, item, line_of_text};
use client::Command;
use egui::{Align2, Color32, CornerRadius, CursorIcon, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2};
use extensions::Ctx;
use i18n::t;
use model::AppId;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use store::offers::OfferKind;
use store::search::{Choice, Filters, Found, Group, PAGE, Product, Results, Search, Verdict};
use ui::{Theme, icons, widgets as w};

/// The filter column's width and the space beside it.
const SIDE: f32 = 310.0;
const GAP: f32 = 13.0;
/// From one result to the next, and how tall one is.
const PITCH: f32 = 77.0;
const ROW: f32 = 71.0;
/// Tags to pick from without searching for one.
const TAGS: usize = 5;
/// Earlier searches kept for Back.
const KEPT: usize = 8;
/// Results looked through before asking whether to go on, when your
/// preferences hide all of them.
const HIDDEN_RUN: usize = 5 * PAGE as usize;

#[derive(Default)]
pub(super) struct Finder {
    shown: Shown,
    /// Earlier searches, the newest last.
    kept: Vec<Shown>,
    filters: Option<(Instant, Shared<Filters>)>,
    defs: Option<Arc<Filters>>,
    /// What's typed in the page's search field and in the tags' one.
    term: String,
    tag: String,
    /// The tags matching what's typed are listed under the search field.
    suggesting: bool,
    /// Filter groups opened or closed by hand.
    open: HashMap<String, bool>,
    /// Where the price slider is while it's dragged.
    price: Option<usize>,
    /// What your preferences leave out (kept between starts).
    pub show_ignored: bool,
    pub hide_library: bool,
    pub hide_wished: bool,
}

/// One search and what came back so far.
#[derive(Default)]
struct Shown {
    query: Option<String>,
    search: Search,
    results: Results,
    loading: Option<Shared<Results>>,
    failed: Option<String>,
    /// Where the next page starts.
    start: u32,
    ended: bool,
    /// How many weren't hidden, and how many results there were when that
    /// last changed.
    visible: usize,
    grown: usize,
}

impl Shown {
    fn new(query: &str) -> Self {
        Self { query: Some(query.to_string()), search: Search::from_query(query), ..Default::default() }
    }

    /// Take in a page of results. Steam's order can shift between two
    /// pages, so some may come twice.
    fn add(&mut self, page: Results) {
        let first = self.start == 0;
        self.start += PAGE;
        if first || page.total > 0 {
            self.results.total = page.total;
        }
        self.ended = page.items.is_empty() || u64::from(self.start) >= self.results.total;
        if first {
            self.results.tags = page.tags;
        }
        let known: HashSet<Product> = self.results.items.iter().map(|i| i.product).collect();
        self.results.items.extend(page.items.into_iter().filter(|i| !known.contains(&i.product)));
    }
}

impl Finder {
    /// Forget everything Steam said (another language or currency).
    pub(super) fn clear(&mut self) {
        self.shown = Shown::default();
        self.kept.clear();
        self.filters = None;
        self.defs = None;
    }

    fn show(&mut self, query: &str) {
        if self.shown.query.as_deref() == Some(query) {
            return;
        }
        let next = match self.kept.iter().position(|s| s.query.as_deref() == Some(query)) {
            Some(i) => self.kept.remove(i),
            None => Shown::new(query),
        };
        self.term = next.search.term.clone();
        self.suggesting = false;
        self.price = None;
        let last = std::mem::replace(&mut self.shown, next);
        if last.query.is_some() {
            self.kept.push(last);
        }
        if self.kept.len() > KEPT {
            self.kept.remove(0);
        }
    }

    /// Take in what arrived.
    fn receive(&mut self) {
        let Some(slot) = &self.shown.loading else { return };
        let got = std::mem::replace(&mut *slot.lock().unwrap(), Load::Loading);
        match got {
            Load::Loading => return,
            Load::Ready(page) => self.shown.add(page),
            Load::Failed(e) => self.shown.failed = Some(e),
        }
        self.shown.loading = None;
    }

    fn choices(&self, group: &str) -> &[Choice] {
        self.defs.as_ref().and_then(|d| d.groups.iter().find(|g| g.id == group)).map(|g| g.choices.as_slice()).unwrap_or_default()
    }
}

/// How a product stands to you.
#[derive(Clone, Copy, Default)]
struct Mine {
    owned: bool,
    wished: bool,
    ignored: bool,
}

/// The quiet blue of dates and small labels.
fn quiet(t: &Theme) -> Color32 {
    w::mix(w::mix(t.tertiary, t.price_old, 0.7), t.accent, 0.1)
}

/// The grey of the filter column's headings and lines.
fn band(t: &Theme) -> Color32 {
    w::mix(t.tertiary, t.text_dim, 0.22)
}

/// The labels of filters.
fn soft(t: &Theme) -> Color32 {
    w::mix(t.price_old, t.text, 0.5)
}

/// The pieces of a wrapped row, `widths` wide: where each goes, and how many lines.
fn wrap(widths: &[f32], gap: f32, room: f32) -> (Vec<(f32, usize)>, usize) {
    let (mut x, mut line) = (0.0, 0);
    let mut out = Vec::new();
    for width in widths {
        if x > 0.0 && x + width > room {
            x = 0.0;
            line += 1;
        }
        out.push((x, line));
        x += width + gap;
    }
    (out, line + 1)
}

impl Store {
    pub(super) fn open_products(&mut self, search: &Search) {
        self.open(View::Products(search.to_query()));
    }

    pub(super) fn products_page(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, query: &str) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        self.finder.show(query);
        self.finder.receive();
        self.finder_filters();
        // Out of the store while it's drawn, so the store's own parts stay in reach.
        let mut f = std::mem::take(&mut self.finder);
        let mut next = f.shown.search.clone();
        self.products_title(ui, t, &f, &mut next);
        ui.add_space(t.px(19.0));

        let page = column(t, ui.available_rect_before_wrap());
        let side = page.with_min_x(page.right() - t.px(SIDE).min(page.width() * 0.4));
        let main = page.with_max_x(side.left() - t.px(GAP));
        let mut column = ui.new_child(UiBuilder::new().max_rect(side));
        self.products_filters(&mut column, t, ctx, &mut f, &mut next);
        let bottom = self.products_list(ui, t, ctx, main, &mut f, &mut next).max(column.min_rect().bottom());
        ui.allocate_space(vec2(ui.available_width(), bottom - page.top() + t.px(60.0)));

        let changed = next != f.shown.search;
        self.finder = f;
        if changed {
            self.open_products(&next);
        }
    }

    /// The filters Steam has, asked for once; again a little later if that failed.
    fn finder_filters(&mut self) {
        const RETRY: Duration = Duration::from_secs(20);
        if self.finder.defs.is_some() {
            return;
        }
        let state = self.finder.filters.as_ref().map(|(asked, slot)| match &*slot.lock().unwrap() {
            Load::Loading => None,
            Load::Ready(f) if !f.groups.is_empty() => Some(Ok(f.clone())),
            _ => Some(Err(asked.elapsed())),
        });
        match state {
            Some(Some(Ok(f))) => self.finder.defs = Some(Arc::new(f)),
            Some(Some(Err(ago))) if ago < RETRY => self.egui.request_repaint_after(RETRY - ago),
            Some(None) => {}
            _ => {
                let api = self.api.clone();
                self.finder.filters = Some((Instant::now(), self.fetch(async move { api.search_filters().await })));
            }
        }
    }

    // ---------- the title ----------

    /// "All Products", or what was searched for as labels to click away.
    fn products_title(&mut self, ui: &mut Ui, t: &Theme, f: &Finder, next: &mut Search) {
        let search = &f.shown.search;
        let mut labels: Vec<(String, Option<(String, String)>)> = Vec::new();
        if !search.term.is_empty() {
            labels.push((format!("\"{}\"", search.term), None));
        }
        for (param, value) in search.picks.iter().filter(|(p, _)| p == "tags" || p == "untags") {
            let known = f.choices("tags").iter().find(|c| c.value == *value).map(|c| c.label.clone());
            let name = known.or_else(|| self.tag_name(value.parse().ok()?)).unwrap_or_else(|| "…".into());
            labels.push((if param == "untags" { format!("−  {name}") } else { name }, Some((param.clone(), value.clone()))));
        }
        let col = column(t, ui.available_rect_before_wrap());
        let texts: Vec<_> = labels.iter().map(|(l, _)| ui.painter().layout_no_wrap(l.clone(), w::font(t.px(14.0)), t.online)).collect();
        let widths: Vec<f32> = texts.iter().map(|g| (g.size().x + t.px(38.0)).min(col.width())).collect();
        let (places, lines) = wrap(&widths, t.px(6.0), col.width());
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(77.0 + 32.0 * (lines as f32 - 1.0))), Sense::hover());
        let col = column(t, rect);
        // A band of light that runs out at both ends.
        let (light, none) = (t.accent.gamma_multiply(0.165), t.accent.gamma_multiply(0.0));
        let at = |k: f32| col.left() + col.width() * k;
        w::gradient(ui.painter(), Rect::from_x_y_ranges(at(0.06)..=at(0.22), rect.y_range()), none, light, true);
        ui.painter().rect_filled(Rect::from_x_y_ranges(at(0.22)..=at(0.78), rect.y_range()), CornerRadius::ZERO, light);
        w::gradient(ui.painter(), Rect::from_x_y_ranges(at(0.78)..=at(0.95), rect.y_range()), light, none, true);
        if labels.is_empty() {
            line_of_text(ui, pos2(col.left(), rect.top() + t.px(45.0)), t!("All Products"), w::font(t.px(18.0)), t.text_dim, col.width());
            return;
        }
        for (i, (g, (x, line))) in texts.into_iter().zip(places).enumerate() {
            let r = Rect::from_min_size(pos2(col.left() + x, rect.top() + t.px(31.0 + 32.0 * line as f32)), vec2(widths[i], t.px(27.0)));
            let resp = ui.interact(r, ui.scope_id().with(("find-label", i)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            ui.painter().rect_filled(r, t.corner_small(), t.online.gamma_multiply(if resp.hovered() { 0.35 } else { 0.2 }));
            let text = ui.painter().with_clip_rect(r.with_max_x(r.right() - t.px(26.0)).intersect(ui.clip_rect()));
            text.galley(pos2(r.left() + t.px(10.0), r.center().y - g.size().y / 2.0), g, t.online);
            w::icon_centered(ui.painter(), pos2(r.right() - t.px(14.0), r.center().y), icons::X, t.px(11.0), t.online);
            if resp.clicked() {
                match &labels[i].1 {
                    None => next.term.clear(),
                    Some((param, value)) => next.toggle(param, value),
                }
            }
        }
    }

    // ---------- the results ----------

    /// The search field, the count and the results under `main`'s top; where they end.
    fn products_list(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, main: Rect, f: &mut Finder, next: &mut Search) -> f32 {
        let dark = t.overlay_dark(1);
        let fill = w::solid_fill(t, &t.components.store_card);
        let bar = main.with_max_y(main.top() + t.px(40.0));
        ui.painter().rect_filled(bar, CornerRadius::ZERO, fill);
        ui.painter().rect_filled(bar, CornerRadius::ZERO, dark);
        let used = self.products_field(ui, t, bar, f, next);
        products_sort(ui, t, bar.with_min_x(used), f, next);

        // While a new search loads, the last one's results stay, faded.
        let waiting = f.shown.start == 0 && f.shown.failed.is_none();
        let old = f.kept.last().filter(|_| waiting).map(|s| &s.results);
        let results = old.unwrap_or(&f.shown.results);
        let wishlist: HashSet<AppId> = ctx.state.wishlist.iter().flatten().map(|(id, _)| *id).collect();
        let mine = |p: Product| match p {
            Product::App(id) => Mine { owned: self.owned.contains(&id), wished: wishlist.contains(&id), ignored: ctx.state.ignored.contains(&id) },
            _ => Mine::default(),
        };
        let hidden = |i: &Found| {
            let m = mine(i.product);
            m.ignored && !f.show_ignored || m.owned && f.hide_library || m.wished && f.hide_wished || i.descriptors.iter().any(|d| self.hidden.contains(d))
        };
        let rows: Vec<(&Found, Mine)> = results.items.iter().filter(|i| !hidden(i)).map(|i| (i, mine(i.product))).collect();
        let left_out = results.items.len() - rows.len();

        // How many there are, and the way to your preferences.
        let mut note = match (waiting && old.is_none(), f.shown.failed.is_some() && f.shown.start == 0) {
            (true, _) => t!("Searching…").to_string(),
            (_, true) => String::new(),
            _ => t!("{n} results match your search.", n = thousands(results.total)),
        };
        if left_out > 0 {
            note = format!("{note} {}", t!("{n} of the titles so far are hidden because of your preferences.", n = thousands(left_out as u64)));
        }
        let gear = t.px(62.0);
        let g = ui.painter().layout(note, w::font_semibold(t.px(12.0)), w::mix(t.away, t.on_accent, 0.75), main.width() - gear - t.px(22.0));
        let top = bar.bottom() + t.px(4.0);
        let line = Rect::from_min_max(pos2(main.left(), top), pos2(main.right() - gear, top + t.px(48.0).max(g.size().y + t.px(20.0))));
        ui.painter().rect_filled(line, CornerRadius::ZERO, fill);
        ui.painter().galley(pos2(line.left() + t.px(10.0), line.center().y - g.size().y / 2.0), g, t.text);
        let button = Rect::from_min_max(pos2(line.right() + t.px(2.0), line.top()), pos2(main.right(), line.bottom()));
        let (r, _) = boxed(ui, t, "find-preferences", button, &t.components.store_card, false);
        w::icon_centered(ui.painter(), button.center(), icons::GEAR, t.px(18.0), t.text);
        if r.on_hover_text(t!("Store preferences")).clicked() {
            ctx.navigate("settings", Some("store".into()));
        }

        let first = line.bottom() + t.px(6.0);
        let mut end = first + t.px(PITCH) * rows.len() as f32;
        let visible = rows.len();
        let mut open = None;
        {
            let mut c = ui.new_child(UiBuilder::new().max_rect(main));
            if waiting {
                c.multiply_opacity(0.45);
            }
            for (i, (it, mine)) in rows.iter().enumerate() {
                let r = Rect::from_min_size(pos2(main.left(), first + t.px(PITCH) * i as f32), vec2(main.width(), t.px(ROW)));
                if !c.is_rect_visible(r) {
                    if w::nearly_visible(&c, r) {
                        w::preload(&c, picture(t, r), &[&it.picture]);
                    }
                    continue;
                }
                if product_row(&mut c, t, ctx, r, it, *mine) {
                    open = Some(it.product);
                }
            }
        }
        let total = results.total;

        // The rest of the list: loading, nothing found, or what went wrong.
        let s = &mut f.shown;
        if !waiting && visible != s.visible {
            (s.visible, s.grown) = (visible, s.results.items.len());
        }
        let below = Rect::from_min_size(pos2(main.left(), end), vec2(main.width(), t.px(90.0)));
        let near = below.top() < ui.clip_rect().bottom() + ui.clip_rect().height();
        let mut load = false;
        let mut c = ui.new_child(UiBuilder::new().max_rect(below));
        if let Some(e) = &s.failed {
            w::empty(&mut c, t, icons::WARNING, t!("Search failed"), e);
            load = c.vertical_centered(|ui| w::button(ui, t, Some(icons::REFRESH), t!("Try again"), w::Kind::Secondary, w::Size::Md).clicked()).inner;
            end = c.min_rect().bottom();
        } else if s.ended {
            if total == 0 {
                w::empty(&mut c, t, icons::SEARCH, t!("No results"), t!("Try a different name."));
                end = c.min_rect().bottom();
            }
        } else if s.loading.is_none() && s.start > 0 && s.results.items.len() - s.grown >= HIDDEN_RUN {
            // All hidden for a while: don't walk through the whole store unasked.
            let b = Rect::from_center_size(below.center(), vec2(t.px(160.0), t.px(32.0)));
            let (r, look) = boxed(ui, t, "find-more", b, &t.components.button_secondary, false);
            ui.painter().text(b.center(), Align2::CENTER_CENTER, t!("Show more"), w::font_medium(t.px(13.0)), look.text);
            if r.clicked() {
                s.grown = s.results.items.len();
                load = true;
            }
            end = below.bottom();
        } else {
            if s.loading.is_some() && (old.is_none() || visible == 0) {
                c.put(Rect::from_center_size(below.center(), Vec2::splat(t.px(28.0))), egui::Spinner::new().size(t.px(28.0)).color(t.online));
            }
            load = near || s.start == 0;
            end = below.bottom();
        }
        if load && s.loading.is_none() {
            s.failed = None;
            let (api, search, start) = (self.api.clone(), s.search.clone(), s.start);
            s.loading = Some(self.fetch(async move { api.search_page(&search, start).await }));
        }
        match open {
            Some(Product::App(id)) => self.open(View::App(id)),
            Some(Product::Package(id)) => self.open(View::Offer(OfferKind::Package, id)),
            Some(Product::Bundle(id)) => self.open(View::Offer(OfferKind::Bundle, id)),
            None => {}
        }
        end
    }

    /// The search field with its button; tags that match are offered under
    /// it. Returns where they end.
    fn products_field(&mut self, ui: &mut Ui, t: &Theme, bar: Rect, f: &mut Finder, next: &mut Search) -> f32 {
        let blue = t.online.gamma_multiply(0.2);
        let button_font = w::font_medium(t.px(13.0));
        let label = ui.painter().layout_no_wrap(t!("Search").to_string(), button_font, t.online);
        let button_w = (label.size().x + t.px(24.0)).max(t.px(70.0));
        let y = bar.center().y;
        let field = Rect::from_min_max(pos2(bar.left() + t.px(7.0), y - t.px(13.5)), pos2(bar.left() + t.px(317.0).min(bar.width() * 0.45), y + t.px(13.5)));
        let r = text_field(ui, t, field, &mut f.term, t!("enter search term or tag"), blue);
        let button = Rect::from_min_size(pos2(field.right() + t.px(9.0), y - t.px(13.0)), vec2(button_w, t.px(26.0)));
        let b = ui.interact(button, ui.scope_id().with("find-go"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let hover = ui.ctx().animate_bool_with_time(b.id, b.hovered(), 0.1);
        ui.painter().rect_filled(button, t.corner_small(), t.online.gamma_multiply(0.2 + 0.7 * hover));
        ui.painter().galley_with_override_text_color(button.center() - label.size() / 2.0, label, w::mix(t.online, t.on_accent, hover));

        if r.changed() {
            f.suggesting = true;
        }
        let entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if entered || b.clicked() {
            next.term = f.term.trim().to_string();
            f.suggesting = false;
        } else if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            f.suggesting = false;
        }
        let typed = f.term.trim().to_lowercase();
        if !f.suggesting || typed.chars().count() < 2 {
            return button.right();
        }
        let found: Vec<(String, String)> = matching(f.choices("tags"), &typed).filter(|c| !next.has("tags", &c.value)).take(8).map(|c| (c.value.clone(), c.label.clone())).collect();
        if found.is_empty() {
            return button.right();
        }
        let area = egui::Area::new(ui.scope_id().with("find-tags")).order(egui::Order::Foreground).fixed_pos(field.left_bottom() + vec2(0.0, t.px(2.0))).show(ui.ctx(), |ui| {
            w::component_frame(t, &t.components.menu).show(ui, |ui| {
                ui.set_width(field.width());
                ui.spacing_mut().item_spacing.y = 0.0;
                for (value, label) in &found {
                    if w::menu_row(ui, t, icons::TAG, label, false).clicked() {
                        next.toggle("tags", value);
                        next.term.clear();
                        f.term.clear();
                        f.suggesting = false;
                    }
                }
            });
        });
        if ui.input(|i| i.pointer.any_click()) && !area.response.contains_pointer() && !r.contains_pointer() {
            f.suggesting = false;
        }
        button.right()
    }

    // ---------- the filters ----------

    fn products_filters(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, f: &mut Finder, next: &mut Search) {
        let Some(defs) = f.defs.clone() else {
            for h in [160.0, 125.0, 222.0] {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(h)), Sense::hover());
                w::skeleton(ui, t, r, CornerRadius::ZERO);
                ui.add_space(t.px(16.0));
            }
            return;
        };
        for g in &defs.groups {
            let picked = g.choices.iter().any(|c| next.has(&c.param, &c.value) || c.param == "tags" && next.has("untags", &c.value));
            let usual = picked || matches!(g.id.as_str(), "price" | "tags");
            group(ui, t, f, &g.id, &g.title, usual, |ui, f| match g.id.as_str() {
                "price" => {
                    price_slider(ui, t, &defs.prices, f, next);
                    for c in &g.choices {
                        // Nothing to hide free games from while only those are asked for.
                        let off = c.param == "hidef2p" && next.max_price == "free";
                        if tick(ui, t, &c.label, None, next.has(&c.param, &c.value), !off, false).0.clicked() {
                            next.toggle(&c.param, &c.value);
                        }
                    }
                }
                "tags" => tag_choices(ui, t, g, f, next),
                _ => {
                    let mut rows = |ui: &mut Ui| {
                        for c in &g.choices {
                            if let Some(h) = &c.heading {
                                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(26.0)), Sense::hover());
                                line_of_text(ui, pos2(r.left() + t.px(14.0), r.center().y), h, w::font_semibold(t.px(12.0)), t.text, r.width() - t.px(20.0));
                            }
                            if tick(ui, t, &c.label, None, next.has(&c.param, &c.value), true, false).0.clicked() {
                                next.toggle(&c.param, &c.value);
                            }
                        }
                    };
                    // A long list scrolls by itself.
                    if g.choices.len() > 12 {
                        let tall = t.px(30.0) * 9.5;
                        egui::ScrollArea::vertical().id_salt(("find-group", &g.id)).max_height(tall).min_scrolled_height(tall).show(ui, rows);
                    } else {
                        rows(ui);
                    }
                }
            });
            if g.id == "price" && ctx.state.steam_id != 0 {
                group(ui, t, f, "preferences", t!("Narrow by preferences"), true, |ui, f| {
                    if tick(ui, t, t!("Hide ignored items"), None, !f.show_ignored, true, false).0.clicked() {
                        f.show_ignored = !f.show_ignored;
                    }
                    if tick(ui, t, t!("Hide items in my library"), None, f.hide_library, true, false).0.clicked() {
                        f.hide_library = !f.hide_library;
                    }
                    if tick(ui, t, t!("Hide items on my wishlist"), None, f.hide_wished, true, false).0.clicked() {
                        f.hide_wished = !f.hide_wished;
                    }
                });
            }
        }
    }
}

/// The choices whose name contains `typed` (lowercase), those starting with it first.
fn matching<'a>(choices: &'a [Choice], typed: &str) -> impl Iterator<Item = &'a Choice> {
    let mut found: Vec<(bool, &Choice)> = choices.iter().map(|c| (c.label.to_lowercase(), c)).filter(|(l, _)| l.contains(typed)).map(|(l, c)| (!l.starts_with(typed), c)).collect();
    found.sort_by_key(|(inside, _)| *inside);
    found.into_iter().map(|(_, c)| c)
}

/// The tags on offer: the ones in use, then those matching `typed`, or the
/// ones most results have.
fn tags_on_offer<'a>(choices: &'a [Choice], search: &Search, facets: &[(u32, u64)], typed: &str) -> Vec<&'a Choice> {
    let used = |c: &Choice| search.has("tags", &c.value) || search.has("untags", &c.value);
    let mut out: Vec<&Choice> = choices.iter().filter(|c| used(c)).collect();
    let room = out.len() + TAGS;
    if !typed.is_empty() {
        out.extend(matching(choices, typed).filter(|c| !used(c)).take(TAGS + 3));
        return out;
    }
    let by_id: HashMap<&str, &Choice> = choices.iter().map(|c| (c.value.as_str(), c)).collect();
    out.extend(facets.iter().filter_map(|(id, _)| by_id.get(id.to_string().as_str()).copied()).filter(|c| !used(c)).take(TAGS));
    if facets.is_empty() {
        out.extend(choices.iter().filter(|c| !used(c)).take(room.saturating_sub(out.len())));
    }
    out
}

fn tag_choices(ui: &mut Ui, t: &Theme, g: &Group, f: &mut Finder, next: &mut Search) {
    let waiting = f.shown.start == 0;
    let facets = match f.kept.last().filter(|_| waiting) {
        Some(last) => &last.results.tags,
        None => &f.shown.results.tags,
    };
    let typed = f.tag.trim().to_lowercase();
    for c in tags_on_offer(&g.choices, next, facets, &typed) {
        let (on, not) = (next.has("tags", &c.value), next.has("untags", &c.value));
        let count = facets.iter().find(|(id, _)| c.value.parse() == Ok(*id)).map(|(_, n)| *n).filter(|_| !on && !not);
        let (r, rect) = tick(ui, t, &c.label, count, on, true, true);
        // The small box at the end leaves out results with the tag.
        let b = Rect::from_center_size(pos2(rect.right() - t.px(14.0), rect.center().y), Vec2::splat(t.px(14.0)));
        let out = ui.interact(b.expand(t.px(4.0)), ui.scope_id().with(("find-not", &c.value)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let color = if not { t.online } else if out.hovered() { t.text_dim } else { band(t) };
        ui.painter().rect_filled(b, t.corner_small(), color);
        ui.painter().hline(b.shrink(t.px(3.5)).x_range(), b.center().y, Stroke::new(t.px(1.5), if not { t.on_accent } else { t.tertiary }));
        if out.on_hover_text(t!("Leave out results with this tag")).clicked() {
            next.toggle("untags", &c.value);
        } else if r.clicked() {
            next.toggle("tags", &c.value);
        }
    }
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(42.0)), Sense::hover());
    let field = Rect::from_min_size(pos2(row.left() + t.px(10.0), row.top() + t.px(6.0)), vec2(t.px(212.0).min(row.width() - t.px(20.0)), t.px(27.0)));
    text_field(ui, t, field, &mut f.tag, t!("search for more tags"), t.overlay_dark(1));
}

/// A text field in the page's own dark look.
fn text_field(ui: &mut Ui, t: &Theme, rect: Rect, text: &mut String, hint: &str, fill: Color32) -> Response {
    ui.painter().rect(rect, t.corner_small(), fill, Stroke::new(1.0, t.overlay_dark(2)), StrokeKind::Inside);
    let hint = egui::RichText::new(hint).font(w::font(t.px(13.0))).color(w::mix(t.price_old, t.online, 0.2)).italics();
    let edit = egui::TextEdit::singleline(text).frame(egui::Frame::NONE).font(w::font(t.px(13.0))).text_color(t.on_accent).hint_text(hint).align(Align2::LEFT_CENTER).margin(egui::Margin::ZERO);
    let mut c = ui.new_child(UiBuilder::new().id_salt(("find-field", rect.left() as i32)).max_rect(rect));
    c.put(rect.shrink2(vec2(t.px(6.0), 1.0)), edit)
}

/// "Sort by" and its dropdown at the right end of what's left of the bar.
fn products_sort(ui: &mut Ui, t: &Theme, bar: Rect, f: &Finder, next: &mut Search) {
    let usual = [(String::new(), t!("Relevance").to_string())];
    let sorts = f.defs.as_ref().map(|d| d.sorts.as_slice()).filter(|s| !s.is_empty()).unwrap_or(&usual);
    let shown = sorts.iter().find(|(id, _)| *id == f.shown.search.sort).unwrap_or(&sorts[0]).1.clone();
    let font = w::font_medium(t.px(13.0));
    let wide = ui.painter().layout_no_wrap(shown.clone(), font.clone(), t.online).size().x;
    let y = bar.center().y;
    let end = bar.right() - t.px(31.0).min(bar.width() * 0.1);
    let width = (wide + t.px(38.0)).min(end - bar.left() - t.px(8.0)).max(t.px(40.0));
    let r = Rect::from_min_size(pos2(end - width, y - t.px(11.5)), vec2(width, t.px(22.0)));
    let resp = ui.interact(r, ui.scope_id().with("find-sort"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().rect_filled(r, t.corner_small(), t.online.gamma_multiply(if resp.hovered() { 0.25 } else { 0.1 }));
    line_of_text(ui, pos2(r.left() + t.px(8.0), y), &shown, font, t.online, width - t.px(34.0));
    let (x, h) = (r.right() - t.px(14.0), t.px(3.0));
    ui.painter().add(Shape::convex_polygon(vec![pos2(x - t.px(5.0), y - h), pos2(x + t.px(5.0), y - h), pos2(x, y + h)], t.on_accent, Stroke::NONE));
    let label = ui.painter().layout_no_wrap(t!("Sort by").to_string(), w::font(t.px(12.0)), quiet(t));
    if r.left() - label.size().x - t.px(16.0) > bar.left() {
        ui.painter().galley(pos2(r.left() - t.px(8.0) - label.size().x, y - label.size().y / 2.0), label, quiet(t));
    }
    egui::Popup::menu(&resp).width(width.max(t.px(160.0))).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (id, label) in sorts {
            if w::option(ui, t, *id == f.shown.search.sort, label) {
                next.sort = id.clone();
                ui.close();
            }
        }
    });
}

/// A result's picture.
fn picture(t: &Theme, r: Rect) -> Rect {
    Rect::from_min_size(r.min + Vec2::splat(t.px(0.5)), vec2(t.px(186.0), t.px(70.0)))
}

/// The four panes of Windows, on whole pixels (the font's outline runs
/// together at this size).
fn windows(ui: &Ui, center: egui::Pos2, size: f32, color: Color32) {
    let k = ui.ctx().pixels_per_point();
    let gap = (size * 0.08 * k).round().max(1.0);
    let pane = ((size * k - gap) / 2.0).round();
    let start = ((center - Vec2::splat(size / 2.0)).to_vec2() * k).round();
    for i in 0..4 {
        let at = start + vec2((i % 2) as f32, (i / 2) as f32) * (pane + gap);
        ui.painter().rect_filled(Rect::from_min_size((at / k).to_pos2(), Vec2::splat(pane / k)), CornerRadius::ZERO, color);
    }
}

/// One result; true when it was clicked.
fn product_row(ui: &mut Ui, t: &Theme, ctx: &mut Ctx, r: Rect, it: &Found, mine: Mine) -> bool {
    let resp = ui.interact(r, ui.scope_id().with(("find", it.product)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let fill = w::solid_fill(t, &t.components.store_card);
    ui.painter().rect_filled(r, CornerRadius::ZERO, fill);
    let app = match it.product {
        Product::App(id) if ctx.state.steam_id != 0 => Some(id),
        _ => None,
    };
    let dots = Rect::from_min_size(r.min + vec2(t.px(6.0), t.px(4.0)), vec2(t.px(32.0), t.px(18.0)));
    let more = app.map(|id| (id, ui.interact(dots, ui.scope_id().with(("find-dots", id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand)));
    let over = resp.contains_pointer() || more.as_ref().is_some_and(|(_, m)| egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(m)));
    if over {
        ui.painter().rect_filled(r, CornerRadius::ZERO, t.overlay_dark(1));
    }
    let img = picture(t, r);
    w::image_or_title(ui, t, img, &it.picture, &it.name, CornerRadius::ZERO);
    // Games you have or don't want step back.
    let faint = mine.owned || mine.ignored;
    if faint {
        ui.painter().rect_filled(img, CornerRadius::ZERO, fill.gamma_multiply(0.6));
    }
    if over {
        ui.painter().rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, band(t)), StrokeKind::Outside);
    }
    if mine.owned || mine.wished || mine.ignored {
        let b = Rect::from_min_size(pos2(r.left(), r.top() + t.px(12.0)), Vec2::splat(t.px(18.0)));
        ui.painter().rect_filled(b, CornerRadius::ZERO, if mine.ignored { t.text_dim } else { w::mix(t.online, t.bg, 0.2) });
        let tip = if mine.ignored {
            w::icon_centered(ui.painter(), b.center(), icons::EYE_SLASH, t.px(12.0), t.bg);
            t!("Not interested")
        } else if mine.owned {
            w::icon_centered(ui.painter(), b.center(), icons::LIST, t.px(12.0), t.bg);
            t!("In library")
        } else {
            star(ui, b.center(), t.px(5.5), t.bg);
            t!("On wishlist")
        };
        ui.interact(b, ui.scope_id().with(("find-mine", it.product)), Sense::hover()).on_hover_text(tip);
    }

    // From the right: the price, the reviews, the date.
    let price_left = product_price(ui, t, pos2(r.right() - t.px(9.0), r.center().y), it);
    let line = r.top() + t.px(53.0);
    let left = r.left() + t.px(197.0);
    let mark = Rect::from_center_size(pos2(r.right() - t.px(193.0), line), Vec2::splat(t.px(16.0)));
    let roomy = r.width() > t.px(620.0);
    let mut end = price_left - t.px(12.0);
    if roomy {
        if let Some((verdict, numbers)) = &it.reviews {
            let (back, front) = match verdict {
                Verdict::Positive => (t.online.gamma_multiply(0.3), t.online),
                Verdict::Mixed => (w::mix(t.away, t.bg, 0.5), w::mix(t.away, t.on_accent, 0.3)),
                Verdict::Negative => (t.danger.gamma_multiply(0.45), w::mix(t.danger, t.on_accent, 0.35)),
            };
            ui.painter().rect_filled(mark, CornerRadius::ZERO, back);
            match verdict {
                Verdict::Positive => w::icon_centered(ui.painter(), mark.center(), icons::THUMBS_UP, t.px(11.0), front),
                Verdict::Mixed => w::icon_centered(ui.painter(), mark.center(), "~", t.px(14.0), front),
                Verdict::Negative => w::icon_centered(ui.painter(), mark.center(), icons::THUMBS_DOWN, t.px(11.0), front),
            }
            if !numbers.is_empty() {
                ui.interact(mark, ui.scope_id().with(("find-reviews", it.product)), Sense::hover()).on_hover_text(numbers);
            }
        }
        let g = ui.painter().layout_no_wrap(it.released.clone(), w::font(t.px(12.5)), quiet(t));
        end = end.min(mark.left() - t.px(8.0) - g.size().x);
        ui.painter().galley(pos2(mark.left() - t.px(8.0) - g.size().x, line - g.size().y / 2.0), g, quiet(t));
    }
    let text = if faint { t.text.gamma_multiply(0.4) } else { t.text };
    line_of_text(ui, pos2(left, r.top() + t.px(23.0)), &it.name, w::font(t.px(16.0)), text, price_left - left - t.px(16.0));
    let dim = t.text_dim.gamma_multiply(if faint { 0.45 } else { 0.7 });
    let mut x = left + t.px(8.0);
    for (has, icon) in [(it.platforms.0, icons::WINDOWS), (it.platforms.1, icons::APPLE), (it.platforms.2, icons::LINUX)] {
        if has {
            if icon == icons::WINDOWS {
                windows(ui, pos2(x, line), t.px(14.0), dim);
            } else {
                w::icon_centered(ui.painter(), pos2(x, line), icon, t.px(16.0), dim);
            }
            x += t.px(20.0);
        }
    }
    if let Some(vr) = &it.vr {
        x -= t.px(3.0);
        ui.painter().vline(x, (line - t.px(8.0))..=(line + t.px(8.0)), Stroke::new(1.0, dim));
        line_of_text(ui, pos2(x + t.px(10.0), line), vr, w::font(t.px(11.0)), dim, end - x - t.px(20.0));
    }

    if let Some((id, m)) = more {
        let menu = |ui: &mut Ui, ctx: &mut Ctx| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if !mine.owned && item(ui, t, if mine.wished { t!("Remove from wishlist") } else { t!("Add to wishlist") }) {
                ctx.send(if mine.wished { Command::WishlistRemove { app_id: id } } else { Command::WishlistAdd { app_id: id } });
            }
            if item(ui, t, if mine.ignored { t!("Interested again") } else { t!("Not interested") }) {
                ctx.send(Command::IgnoreApp { app_id: id, ignore: !mine.ignored });
            }
        };
        if over {
            ui.painter().rect(dots, t.corner_small(), w::mix(t.text, t.bg, if m.hovered() { 0.0 } else { 0.15 }), Stroke::new(1.0, t.overlay_dark(1)), StrokeKind::Inside);
            w::icon_centered(ui.painter(), dots.center(), icons::DOTS, t.px(17.0), t.bg);
        }
        egui::Popup::menu(&m).width(t.px(200.0)).show(|ui| menu(ui, ctx));
        resp.context_menu(|ui| menu(ui, ctx));
    }
    resp.clicked()
}

/// A result's price, ending at `right`: the discount in its green box, the
/// old price struck out over the new one. Returns where it starts.
fn product_price(ui: &Ui, t: &Theme, right: egui::Pos2, it: &Found) -> f32 {
    let p = ui.painter();
    if it.price.is_empty() {
        return right.x;
    }
    let Some(old) = &it.old_price else {
        let g = p.layout_no_wrap(it.price.clone(), w::font(t.px(13.0)), t.text);
        let left = right.x - g.size().x;
        p.galley(pos2(left, right.y - g.size().y / 2.0), g, t.text);
        return left;
    };
    let end = right.x - t.px(6.0);
    let now = p.layout_no_wrap(it.price.clone(), w::font(t.px(14.0)), t.on_accent);
    let old = p.layout_no_wrap(old.clone(), w::font(t.px(11.0)), t.text_dim);
    let left = end - now.size().x.max(old.size().x);
    let y = right.y - t.px(7.0);
    let at = pos2(end - old.size().x, y - old.size().y / 2.0);
    p.galley(at, old.clone(), t.text_dim);
    p.hline(at.x..=end, y, Stroke::new(1.0, t.text_dim));
    p.galley(pos2(end - now.size().x, right.y + t.px(7.0) - now.size().y / 2.0), now, t.on_accent);
    let cut = p.layout_no_wrap(format!("-{}%", it.discount), w::font_semibold(t.px(14.0)), t.discount_text);
    let r = Rect::from_min_max(pos2(left - t.px(6.0) - cut.size().x - t.px(12.0), right.y - t.px(16.0)), pos2(left - t.px(6.0), right.y + t.px(16.0)));
    p.rect_filled(r, CornerRadius::ZERO, t.discount);
    p.galley(r.center() - cut.size() / 2.0, cut, t.discount_text);
    r.left()
}

/// A part of the filter column: its heading, which opens and closes it, and
/// what's in it, in a frame.
fn group(ui: &mut Ui, t: &Theme, f: &mut Finder, id: &str, title: &str, usual: bool, add: impl FnOnce(&mut Ui, &mut Finder)) {
    let open = f.open.get(id).copied().unwrap_or(usual);
    let (head, r) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(26.0)), Sense::click());
    ui.painter().rect_filled(head, CornerRadius::ZERO, band(t));
    line_of_text(ui, pos2(head.left() + t.px(6.0), head.center().y), title, w::font(t.px(13.0)), if r.hovered() { t.on_accent } else { t.text }, head.width() - t.px(12.0));
    if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        f.open.insert(id.to_string(), !open);
    }
    if open {
        ui.add_space(t.px(4.0));
        add(ui, f);
        ui.add_space(t.px(4.0));
        let body = Rect::from_min_max(head.left_bottom(), pos2(head.right(), ui.cursor().top()));
        ui.painter().rect_stroke(body, CornerRadius::ZERO, Stroke::new(1.0, band(t)), StrokeKind::Inside);
        ui.add_space(t.px(17.0));
    } else {
        ui.add_space(t.px(15.0));
    }
}

/// A filter's row: its box, its name and how many results it has. `boxed`:
/// there's another box at its end.
fn tick(ui: &mut Ui, t: &Theme, label: &str, count: Option<u64>, on: bool, enabled: bool, boxed: bool) -> (Response, Rect) {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (row, r) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(30.0)), sense);
    let rect = Rect::from_min_max(row.min + vec2(t.px(5.0), 0.0), row.max - vec2(t.px(3.0), 0.0));
    let hot = r.hovered() && enabled;
    if on {
        w::gradient(ui.painter(), rect, t.online, w::mix(t.online, t.bg, 0.45), true);
    } else if hot {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, t.online.gamma_multiply(0.12));
    }
    let b = Rect::from_center_size(pos2(row.left() + t.px(21.0), row.center().y), Vec2::splat(t.px(14.0)));
    if on {
        ui.painter().rect_filled(b, t.corner_small(), t.on_accent);
        w::icon_centered(ui.painter(), b.center(), icons::CHECK, t.px(11.0), w::mix(t.online, t.bg, 0.25));
    } else {
        ui.painter().rect_stroke(b, t.corner_small(), Stroke::new(1.0, t.text_dim), StrokeKind::Inside);
    }
    let color = if on || hot { t.on_accent } else { soft(t) };
    let at = pos2(row.left() + t.px(41.0), row.center().y);
    let name = line_of_text(ui, at, label, w::font(t.px(13.0)), if enabled { color } else { color.gamma_multiply(0.4) }, rect.right() - at.x - t.px(if boxed { 26.0 } else { 4.0 }));
    if let Some(n) = count {
        let text = egui::text::LayoutJob::single_section(thousands(n), egui::TextFormat { font_id: w::font(t.px(13.0)), color: t.text_dim, italics: true, ..Default::default() });
        let g = ui.painter().layout_job(text);
        if name.right() + g.size().x + t.px(30.0) < rect.right() {
            ui.painter().galley(pos2(name.right() + t.px(4.0), at.y - g.size().y / 2.0), g, t.text_dim);
        }
    }
    (r.on_hover_cursor(if enabled { CursorIcon::PointingHand } else { CursorIcon::Default }), rect)
}

/// The highest price: a slider from free to any price in Steam's steps.
fn price_slider(ui: &mut Ui, t: &Theme, prices: &[(String, String)], f: &mut Finder, next: &mut Search) {
    let Some(last) = prices.len().checked_sub(1).filter(|n| *n > 0) else { return };
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(60.0)), Sense::hover());
    let y = row.top() + t.px(14.0);
    let (a, b) = (row.left() + t.px(17.0), row.right() - t.px(21.0));
    let hit = Rect::from_min_max(pos2(a - t.px(8.0), y - t.px(11.0)), pos2(b + t.px(8.0), y + t.px(11.0)));
    let r = ui.interact(hit, ui.scope_id().with("find-price"), Sense::click_and_drag()).on_hover_cursor(CursorIcon::PointingHand);
    let set = prices.iter().position(|(p, _)| *p == next.max_price).unwrap_or(last);
    if let Some(p) = r.interact_pointer_pos().filter(|_| r.dragged() || r.clicked() || r.is_pointer_button_down_on()) {
        f.price = Some((((p.x - a) / (b - a)).clamp(0.0, 1.0) * last as f32).round() as usize);
    }
    let at = f.price.unwrap_or(set).min(last);
    // Asked for once it's let go.
    if r.drag_stopped() || r.clicked() {
        f.price = None;
        next.max_price = prices[at].0.clone();
        // Only free games without the free ones would leave nothing.
        if next.max_price == "free" {
            next.picks.retain(|(p, _)| p != "hidef2p");
        }
    }
    let x = a + (b - a) * at as f32 / last as f32;
    let track = |from: f32, to: f32| Rect::from_min_max(pos2(from, y - t.px(2.0)), pos2(to, y + t.px(2.0)));
    ui.painter().rect_filled(track(a, b), t.corner_small(), band(t));
    ui.painter().rect_filled(track(a, x), t.corner_small(), t.online);
    ui.painter().circle_filled(pos2(x, y), t.px(6.0), t.on_accent);
    ui.painter().text(pos2(row.center().x, row.top() + t.px(35.0)), Align2::CENTER_CENTER, &prices[at].1, w::font(t.px(13.0)), soft(t));
    ui.painter().hline((row.left() + t.px(13.0))..=(row.right() - t.px(11.0)), row.top() + t.px(56.0), Stroke::new(1.0, band(t)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(id: AppId) -> Found {
        Found { product: Product::App(id), name: id.to_string(), picture: String::new(), platforms: (true, false, false), vr: None, released: String::new(), reviews: None, price: String::new(), old_price: None, discount: 0, descriptors: Vec::new() }
    }

    fn page(ids: std::ops::Range<u32>, total: u64) -> Results {
        Results { items: ids.map(found).collect(), total, tags: vec![(ids_tag(total), total)] }
    }

    fn ids_tag(total: u64) -> u32 {
        total as u32
    }

    #[test]
    fn pages_add_up_without_repeats() {
        let mut s = Shown::new("term=x");
        s.add(page(0..50, 120));
        assert_eq!((s.results.items.len(), s.start, s.ended), (50, 50, false));
        // Two moved onto the next page meanwhile.
        s.add(page(48..98, 121));
        assert_eq!((s.results.items.len(), s.results.total, s.ended), (98, 121, false));
        assert_eq!(s.results.tags, [(120, 120)]);
        // A page that doesn't say how many there are doesn't end the list.
        let mut quiet = Shown::new("term=z");
        quiet.add(page(0..50, 200));
        quiet.add(page(50..100, 0));
        assert_eq!((quiet.results.total, quiet.ended), (200, false));
        s.add(page(98..121, 121));
        assert_eq!((s.results.items.len(), s.ended), (121, true));
        let mut none = Shown::new("term=y");
        none.add(Results::default());
        assert!(none.ended && none.results.total == 0);
    }

    #[test]
    fn back_finds_the_earlier_search_as_it_was() {
        let mut f = Finder::default();
        f.show("term=a");
        f.shown.add(page(0..50, 500));
        f.show("term=b");
        assert_eq!((f.term.as_str(), f.shown.start), ("b", 0));
        f.show("term=a");
        assert_eq!((f.term.as_str(), f.shown.results.items.len(), f.kept.len()), ("a", 50, 1));
        for i in 0..20 {
            f.show(&format!("term={i}"));
        }
        assert_eq!(f.kept.len(), KEPT);
        f.clear();
        assert!(f.shown.query.is_none() && f.kept.is_empty());
    }

    #[test]
    fn a_late_answer_goes_to_its_own_search() {
        let mut f = Finder::default();
        f.show("term=a");
        let slot: Shared<Results> = Arc::new(std::sync::Mutex::new(Load::Loading));
        f.shown.loading = Some(slot.clone());
        f.show("term=b");
        *slot.lock().unwrap() = Load::Ready(page(0..50, 500));
        f.receive();
        assert!(f.shown.results.items.is_empty() && f.shown.start == 0);
        f.show("term=a");
        f.receive();
        assert_eq!((f.shown.results.items.len(), f.shown.start), (50, 50));
        assert!(f.shown.loading.is_none());
    }

    #[test]
    fn offers_the_tags_in_use_then_the_common_ones() {
        let choice = |v: &str, l: &str| Choice { param: "tags".into(), value: v.into(), label: l.into(), heading: None };
        let all: Vec<Choice> = [("1", "Action"), ("2", "Indie"), ("3", "Transaction"), ("4", "Puzzle"), ("5", "RPG"), ("6", "Racing"), ("7", "Sports")].map(|(v, l)| choice(v, l)).into();
        let names = |v: Vec<&Choice>| v.iter().map(|c| c.label.clone()).collect::<Vec<_>>();
        let mut s = Search::default();
        // Before Steam said how common they are: in the page's order.
        assert_eq!(names(tags_on_offer(&all, &s, &[], "")), ["Action", "Indie", "Transaction", "Puzzle", "RPG"]);
        s.toggle("untags", "7");
        assert_eq!(names(tags_on_offer(&all, &s, &[(2, 9), (99, 8), (1, 7), (7, 6)], "")), ["Sports", "Indie", "Action"]);
        assert_eq!(names(tags_on_offer(&all, &s, &[(2, 9)], "action")), ["Sports", "Action", "Transaction"]);
    }

    #[test]
    fn labels_wrap() {
        assert_eq!(wrap(&[50.0, 40.0, 30.0, 200.0], 10.0, 100.0), (vec![(0.0, 0), (60.0, 0), (0.0, 1), (0.0, 2)], 3));
        assert_eq!(wrap(&[], 10.0, 100.0), (vec![], 1));
    }
}
