//! The everyday view: sources → Local SQLite → NotebookLM, joined by arrows.
//!
//! Positions come from [`layout`], a pure function, so the promise that nothing overlaps
//! is tested instead of eyeballed.

use super::Popup;
use crate::{
    app::Action,
    data::{self, Provider, Row, Session, Snapshot},
    icons::{self, Icon},
    theme,
    widgets::{self, primary},
};
use eframe::egui::{
    self, Align2, Color32, FontId, Id, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, epaint,
    pos2, vec2,
};

/// From this width the four source cards sit side by side.
const WIDE: f32 = 760.0;
const GAP: f32 = 16.0;
/// Between the two columns of the narrow layout; the arrows' trunk runs through it.
const GUTTER: f32 = 32.0;
const TOP: f32 = 22.0;

const CHIP_H: f32 = 22.0;
const CHIP_GAP: f32 = 6.0;
const CHIP_ROWS: usize = 4;
/// Room for a "+12" chip.
const MORE_W: f32 = 40.0;
const CHIPS_TOP: f32 = 44.0;
const CARD_MIN: f32 = 112.0;
const PAD: f32 = 12.0;

const SQLITE_H: f32 = 150.0;
const NOTEBOOK_H: f32 = 180.0;

#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub cards: [Rect; 4],
    pub sqlite: Rect,
    pub notebook: Rect,
    pub wide: bool,
    pub height: f32,
}

pub fn card_width(width: f32) -> f32 {
    if width >= WIDE {
        let total = (width - 48.0).min(980.0);
        (total - 3.0 * GAP) / 4.0
    } else {
        ((width - 24.0 - GUTTER) / 2.0).min(280.0)
    }
}

/// Places the three layers in a `width` wide view with its origin at the top left.
pub fn layout(width: f32, heights: [f32; 4]) -> Layout {
    let wide = width >= WIDE;
    let w = card_width(width);
    let mid = width / 2.0;
    let (cards, bottom) = if wide {
        let h = heights.into_iter().fold(CARD_MIN, f32::max);
        let left = mid - (4.0 * w + 3.0 * GAP) / 2.0;
        let cards = std::array::from_fn(|i| {
            let x = left + i as f32 * (w + GAP);
            Rect::from_min_size(pos2(x, TOP), vec2(w, h))
        });
        (cards, TOP + h)
    } else {
        let first = heights[0].max(heights[1]).max(CARD_MIN);
        let second = heights[2].max(heights[3]).max(CARD_MIN);
        let cards = std::array::from_fn(|i| {
            let x = if i % 2 == 0 {
                mid - GUTTER / 2.0 - w
            } else {
                mid + GUTTER / 2.0
            };
            let (y, h) = if i < 2 {
                (TOP, first)
            } else {
                (TOP + first + GAP, second)
            };
            Rect::from_min_size(pos2(x, y), vec2(w, h))
        });
        (cards, TOP + first + GAP + second)
    };
    let centered = |top: f32, w: f32, h: f32| {
        let w = w.min(width - 24.0);
        Rect::from_min_size(pos2(mid - w / 2.0, top), vec2(w, h))
    };
    let sqlite = centered(bottom + if wide { 56.0 } else { 36.0 }, 272.0, SQLITE_H);
    let notebook = centered(sqlite.bottom() + 40.0, 330.0, NOTEBOOK_H);
    Layout {
        cards,
        sqlite,
        notebook,
        wide,
        height: notebook.bottom() + 16.0,
    }
}

/// Where chips of the given widths go inside a card, relative to the chip area. Returns
/// the rectangles of the chips shown; when some do not fit, one more rectangle follows
/// for the "+N" chip.
pub fn flow(widths: &[f32], max: f32) -> (Vec<Rect>, usize) {
    let place = |count: usize, more: bool| {
        let mut out = Vec::with_capacity(count + 1);
        let (mut x, mut row) = (0.0, 0);
        let all = widths[..count]
            .iter()
            .copied()
            .chain(more.then_some(MORE_W));
        for w in all {
            let w = w.min(max);
            if x > 0.0 && x + w > max {
                x = 0.0;
                row += 1;
            }
            let y = row as f32 * (CHIP_H + CHIP_GAP);
            out.push(Rect::from_min_size(pos2(x, y), vec2(w, CHIP_H)));
            x += w + CHIP_GAP;
        }
        (out, row < CHIP_ROWS)
    };
    let (all, fits) = place(widths.len(), false);
    if fits {
        return (all, widths.len());
    }
    let mut count = widths.len() - 1;
    loop {
        let (some, fits) = place(count, true);
        if fits || count == 0 {
            return (some, count);
        }
        count -= 1;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Health {
    Off,
    Synced,
    Pending,
    Error,
}

impl Health {
    fn of(row: &Row, failed: &[&str]) -> Self {
        if row.skipped {
            Self::Off
        } else if row.services.iter().any(|s| failed.contains(s)) {
            Self::Error
        } else if row.pending > 0 {
            Self::Pending
        } else {
            Self::Synced
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::Off => theme::MUTED,
            Self::Synced => theme::GOOD,
            Self::Pending => theme::WARN,
            Self::Error => theme::BAD,
        }
    }
}

struct Chip {
    label: std::sync::Arc<egui::Galley>,
    count: std::sync::Arc<egui::Galley>,
    health: Health,
    tip: String,
}

impl Chip {
    /// Dot, paddings and the gap between name and count.
    const FRAME: f32 = 31.0;

    /// The name is cut with "…" so that the count always stays visible.
    fn new(ui: &Ui, row: &Row, health: Health, max: f32) -> Self {
        let font = FontId::proportional(11.5);
        let color = health.color();
        let count = ui.painter().layout_no_wrap(
            format!("· {}", data::count(row.chats)),
            font.clone(),
            color,
        );
        let mut job = egui::text::LayoutJob::simple_singleline(row.name.clone(), font, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(
            (max - Self::FRAME - count.size().x).max(10.0),
        );
        Self {
            label: ui.painter().layout_job(job),
            count,
            health,
            tip: format!("{}\n{}", row.name, row.status()),
        }
    }

    fn width(&self) -> f32 {
        Self::FRAME + self.label.size().x + self.count.size().x
    }

    fn paint(&self, painter: &Painter, rect: Rect) {
        let color = self.health.color();
        painter.rect(
            rect,
            11,
            color.gamma_multiply(0.12),
            Stroke::new(1.0, color.gamma_multiply(0.25)),
            StrokeKind::Inside,
        );
        let y = rect.center().y;
        painter.circle_filled(pos2(rect.left() + 11.0, y), 3.0, color);
        let mut x = rect.left() + 19.0;
        for galley in [&self.label, &self.count] {
            painter.galley(pos2(x, y - galley.size().y / 2.0), galley.clone(), color);
            x += galley.size().x + 4.0;
        }
    }
}

/// Faint dots, as one mesh: cheap however large the window is.
fn dot_grid(painter: &Painter, rect: Rect, scrolled: f32) {
    const STEP: f32 = 22.0;
    let mut mesh = egui::Mesh::default();
    let mut y = rect.top() + STEP / 2.0 - scrolled.rem_euclid(STEP);
    while y < rect.bottom() {
        let mut x = rect.left() + STEP / 2.0;
        while x < rect.right() {
            mesh.add_colored_rect(
                Rect::from_center_size(pos2(x, y), vec2(1.6, 1.6)),
                theme::DOT,
            );
            x += STEP;
        }
        y += STEP;
    }
    painter.add(mesh);
}

fn curve(painter: &Painter, points: [Pos2; 4], color: Color32) {
    painter.add(epaint::CubicBezierShape::from_points_stroke(
        points,
        false,
        Color32::TRANSPARENT,
        Stroke::new(1.5, color),
    ));
}

/// An arrow head pointing down with its tip at `tip`.
fn head(painter: &Painter, tip: Pos2, color: Color32) {
    painter.add(egui::Shape::convex_polygon(
        vec![tip, tip + vec2(-4.5, -8.0), tip + vec2(4.5, -8.0)],
        color,
        Stroke::NONE,
    ));
}

/// Source cards into SQLite. All geometry stays in the gaps between the cards.
fn arrows(painter: &Painter, l: &Layout, health: [Health; 4]) {
    let target = l.sqlite.center_top();
    let color = |h: Health| h.color().gamma_multiply(0.85);
    let worst = health.into_iter().max().unwrap_or(Health::Off);
    // Worst last, so its color wins where the lines meet.
    let mut order = [0, 1, 2, 3];
    order.sort_by_key(|&i| health[i]);
    let mut trunk_top = target.y;
    for i in order {
        let card = l.cards[i];
        if l.wide {
            let from = card.center_bottom();
            let pull = (target.y - from.y) * 0.75;
            let points = [
                from,
                from + vec2(0.0, pull),
                target - vec2(0.0, pull),
                target,
            ];
            curve(painter, points, color(health[i]));
        } else {
            let x = if i % 2 == 0 {
                card.right()
            } else {
                card.left()
            };
            let from = pos2(x, card.center().y);
            let bend = pos2(target.x, from.y);
            let end = bend + vec2(0.0, 14.0);
            curve(painter, [from, bend, bend, end], color(health[i]));
            trunk_top = trunk_top.min(end.y);
        }
    }
    if !l.wide {
        painter.line_segment(
            [pos2(target.x, trunk_top), target],
            Stroke::new(1.5, color(worst)),
        );
    }
    head(painter, target, color(worst));
}

/// A clickable card surface with its icon and title.
fn card(ui: &mut Ui, rect: Rect, id: &str, icon: Icon, title: &str, border: Color32) -> bool {
    let response = ui.interact(rect, Id::unique(("card", id)), Sense::click());
    let lit = response.hovered() || response.has_focus();
    let stroke = if lit {
        Stroke::new(1.5, theme::ACCENT)
    } else {
        Stroke::new(1.0, border)
    };
    let painter = ui.painter();
    painter.rect(rect, 10, theme::SURFACE, stroke, StrokeKind::Inside);
    let y = rect.top() + 24.0;
    icons::paint(painter, icon, pos2(rect.left() + 20.0, y), theme::TEXT);
    painter.text(
        pos2(rect.left() + 35.0, y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(14.5),
        theme::TEXT,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// A child area inside a card for ordinary widgets; they win clicks over the card.
fn inside(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui)) {
    let builder = egui::UiBuilder::new()
        .max_rect(rect)
        .layout(egui::Layout::top_down(egui::Align::Min));
    add(&mut ui.new_child(builder));
}

fn sqlite_card(ui: &mut Ui, rect: Rect, s: &Snapshot, busy: bool, actions: &mut Vec<Action>) {
    if card(
        ui,
        rect,
        "sqlite",
        Icon::Database,
        "Local SQLite",
        theme::BORDER,
    ) {
        actions.push(Action::Popup(Popup::Sqlite));
    }
    let o = &s.overview;
    let painter = ui.painter();
    let stat = |x: f32, y: f32, value: &str, unit: &str| {
        let at = pos2(rect.left() + x, rect.top() + y);
        let value = painter.text(
            at,
            Align2::LEFT_CENTER,
            value,
            FontId::proportional(13.0),
            theme::TEXT,
        );
        painter.text(
            pos2(value.right() + 4.0, at.y),
            Align2::LEFT_CENTER,
            unit,
            FontId::proportional(12.0),
            theme::MUTED,
        );
    };
    let second = rect.width() / 2.0 + 4.0;
    if o.exists {
        stat(PAD, 50.0, &data::count(o.conversations), "chats");
        stat(second, 50.0, &data::count(o.messages), "msgs");
        stat(PAD, 70.0, &data::count(s.archive.parts), "parts");
        stat(second, 70.0, &data::count(s.archive.files), "files");
        stat(PAD, 91.0, &data::size(s.usage.total), "on disk");
    } else {
        stat(PAD, 58.0, "Архив алга.", "«Setup» дарна.");
    }
    let row = Rect::from_min_max(
        pos2(rect.left() + PAD, rect.bottom() - 40.0),
        rect.max - vec2(PAD, 8.0),
    );
    inside(ui, row, |ui| {
        ui.horizontal(|ui| {
            let mut run = |ui: &mut Ui, button: egui::Button<'_>, title, steps: &[&[&str]]| {
                if ui.add_enabled(!busy, button).clicked() {
                    actions.push(Action::run(title, steps));
                }
            };
            if o.exists {
                run(ui, egui::Button::new("Sync"), "Sync", &[&["sync"]]);
                run(ui, egui::Button::new("Build"), "Build", &[&["build"]]);
            } else {
                run(ui, primary("Setup"), "Setup", &[&["setup"]]);
            }
        });
    });
}

fn notebook_card(ui: &mut Ui, rect: Rect, s: &Snapshot, busy: bool, actions: &mut Vec<Action>) {
    let border = theme::ACCENT;
    if card(
        ui,
        rect,
        "notebooklm",
        Icon::NotebookLm,
        "NotebookLM",
        border,
    ) {
        actions.push(Action::Popup(Popup::NotebookLm));
    }
    let account = s.publish_account();
    let session = account.map(data::AccountView::session);
    let (color, text) = session_pill(session);
    let painter = ui.painter();
    let font = FontId::proportional(11.5);
    let galley = painter.layout_no_wrap(text.to_owned(), font, color);
    let pill = Rect::from_min_size(
        pos2(
            rect.right() - PAD - galley.size().x - 16.0,
            rect.top() + 13.0,
        ),
        vec2(galley.size().x + 16.0, 20.0),
    );
    painter.rect_filled(pill, 10, color.gamma_multiply(0.16));
    painter.galley(pill.center() - galley.size() / 2.0, galley, color);

    let inner = rect.width() - 2.0 * PAD;
    let who = account.map_or_else(|| "Google account алга".to_owned(), data::AccountView::who);
    let mut job =
        egui::text::LayoutJob::simple_singleline(who, FontId::proportional(12.0), theme::MUTED);
    job.wrap = egui::text::TextWrapping::truncate_at_width(inner);
    let who = painter.layout_job(job);
    painter.galley(rect.min + vec2(PAD, 38.0), who, theme::MUTED);

    let summ = format!("Summ {}", s.archive.summaries);
    for (y, title, used, limit) in [
        (66.0, "Notes", s.overview.notes, s.limits.notes),
        (98.0, "Text sources", s.sources_used(), s.limits.sources),
    ] {
        let y = rect.top() + y;
        let font = FontId::proportional(12.0);
        painter.text(
            pos2(rect.left() + PAD, y),
            Align2::LEFT_CENTER,
            title,
            font.clone(),
            theme::MUTED,
        );
        painter.text(
            pos2(rect.right() - PAD, y),
            Align2::RIGHT_CENTER,
            format!("{used} / {limit}"),
            font,
            theme::TEXT,
        );
        let bar = Rect::from_min_size(pos2(rect.left() + PAD, y + 11.0), vec2(inner, 5.0));
        widgets::bar(painter, bar, used, limit);
    }
    let y = rect.bottom() - 42.0;
    painter.hline(
        rect.x_range().shrink(1.0),
        y,
        Stroke::new(1.0, theme::BORDER),
    );
    painter.text(
        pos2(rect.left() + PAD, rect.bottom() - 21.0),
        Align2::LEFT_CENTER,
        summ,
        FontId::proportional(12.0),
        theme::MUTED,
    );
    let button = Rect::from_min_size(pos2(rect.right() - PAD - 70.0, y + 7.0), vec2(70.0, 28.0));
    inside(ui, button, |ui| {
        if ui
            .add_enabled_ui(!busy, |ui| ui.add_sized(button.size(), primary("Sync")))
            .inner
            .on_hover_text("NotebookLM руу publish хийнэ")
            .clicked()
        {
            actions.push(match s.publish_command() {
                Some(command) => Action::Run("Publish".into(), vec![command]),
                // Something is missing; the popup says what.
                None => Action::Popup(Popup::NotebookLm),
            });
        }
    });
}

pub fn session_pill(session: Option<Session>) -> (Color32, &'static str) {
    match session {
        Some(Session::Ok) => (theme::GOOD, "Session OK"),
        Some(Session::Unchecked) => (theme::WARN, "Unchecked"),
        Some(Session::Expired) => (theme::BAD, "Expired"),
        Some(Session::Missing) => (theme::BAD, "No session"),
        None => (theme::MUTED, "No account"),
    }
}

/// `failed` names the local tools whose last sync reported errors.
pub fn overview(ui: &mut Ui, s: &Snapshot, busy: bool, failed: &[&str], actions: &mut Vec<Action>) {
    let view = ui.clip_rect();
    let width = ui.available_width();
    let origin = ui.cursor().min;
    dot_grid(ui.painter(), view, view.top() - origin.y);

    let inner = card_width(width) - 2.0 * PAD;
    // Without an archive nothing is "synced" yet.
    let health_of = |row: &Row| {
        if s.overview.exists {
            Health::of(row, failed)
        } else {
            Health::Off
        }
    };
    let cards = Provider::ALL.map(|provider| {
        let rows = data::rows(provider, &s.config, &s.archive);
        let chips: Vec<Chip> = rows
            .iter()
            .map(|row| Chip::new(ui, row, health_of(row), inner))
            .collect();
        let widths: Vec<f32> = chips.iter().map(Chip::width).collect();
        let (places, shown) = flow(&widths, inner);
        let health = rows.iter().map(health_of).max().unwrap_or(Health::Off);
        (chips, places, shown, health)
    });
    let heights = std::array::from_fn(|i| {
        let bottom = cards[i].1.last().map_or(0.0, |r| r.bottom());
        CHIPS_TOP + bottom + PAD
    });
    let mut l = layout(width, heights);
    let offset = origin.to_vec2();
    l.cards = l.cards.map(|r| r.translate(offset));
    l.sqlite = l.sqlite.translate(offset);
    l.notebook = l.notebook.translate(offset);

    let health = std::array::from_fn(|i| cards[i].3);
    arrows(ui.painter(), &l, health);
    let down = [l.sqlite.center_bottom(), l.notebook.center_top()];
    ui.painter()
        .line_segment(down, Stroke::new(1.5, theme::ACCENT));
    head(ui.painter(), down[1], theme::ACCENT);

    for ((provider, (chips, places, shown, _)), rect) in
        Provider::ALL.into_iter().zip(&cards).zip(l.cards)
    {
        let icon = match provider {
            Provider::OpenAi => Icon::OpenAi,
            Provider::Google => Icon::Google,
            Provider::Anthropic => Icon::Anthropic,
            Provider::Local => Icon::Monitor,
        };
        let mut open = card(
            ui,
            rect,
            provider.name(),
            icon,
            provider.name(),
            theme::BORDER,
        );
        let start = rect.min + vec2(PAD, CHIPS_TOP);
        for (i, place) in places.iter().enumerate() {
            let place = place.translate(start.to_vec2());
            if i < *shown {
                chips[i].paint(ui.painter(), place);
                // Hover shows the full name; a click opens the card like anywhere else.
                let id = Id::unique(("chip", provider.name(), i));
                open |= ui
                    .interact(place, id, Sense::CLICK.difference(Sense::FOCUSABLE))
                    .on_hover_text(&chips[i].tip)
                    .clicked();
            } else {
                ui.painter().text(
                    place.left_center(),
                    Align2::LEFT_CENTER,
                    format!("+{}", chips.len() - shown),
                    FontId::proportional(12.0),
                    theme::MUTED,
                );
            }
        }
        if chips.is_empty() {
            ui.painter().text(
                start + vec2(0.0, 11.0),
                Align2::LEFT_CENTER,
                "Чат алга",
                FontId::proportional(12.0),
                theme::MUTED,
            );
        }
        if open {
            actions.push(Action::Popup(Popup::Provider(provider)));
        }
    }
    sqlite_card(ui, l.sqlite, s, busy, actions);
    notebook_card(ui, l.notebook, s, busy, actions);
    ui.allocate_rect(
        Rect::from_min_size(origin, vec2(width, l.height)),
        Sense::hover(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(l: &Layout) -> Vec<Rect> {
        l.cards.into_iter().chain([l.sqlite, l.notebook]).collect()
    }

    #[test]
    fn nothing_overlaps_or_leaves_the_view() {
        let tallest = CHIPS_TOP + CHIP_ROWS as f32 * (CHIP_H + CHIP_GAP) + PAD;
        for width in [360.0, 520.0, 759.0, 760.0, 1100.0, 1920.0] {
            for heights in [[CARD_MIN; 4], [tallest, 0.0, 130.0, tallest]] {
                let l = layout(width, heights);
                let all = nodes(&l);
                for (i, a) in all.iter().enumerate() {
                    assert!(a.left() >= 0.0 && a.right() <= width, "{width}: {a:?}");
                    for b in &all[i + 1..] {
                        assert!(!a.intersects(*b), "{width}: {a:?} {b:?}");
                    }
                }
                // Room for the arrow heads between the layers.
                let lowest = l.cards.iter().map(|c| c.bottom()).fold(0.0, f32::max);
                assert!(l.sqlite.top() - lowest >= 30.0);
                assert!(l.notebook.top() - l.sqlite.bottom() >= 30.0);
            }
        }
    }

    #[test]
    fn default_window_shows_every_layer_without_scrolling() {
        // 720 high minus the 56 high header.
        let full = CHIPS_TOP + CHIP_ROWS as f32 * (CHIP_H + CHIP_GAP) + PAD;
        let l = layout(1100.0, [full; 4]);
        assert!(l.wide && l.height <= 720.0 - 56.0, "{}", l.height);
        assert!(!layout(520.0, [CARD_MIN; 4]).wide);
    }

    #[test]
    fn chips_wrap_and_overflow_into_a_counter() {
        let (places, shown) = flow(&[90.0, 90.0, 90.0], 200.0);
        assert_eq!(shown, 3);
        assert_eq!(places[2].min, pos2(0.0, CHIP_H + CHIP_GAP));

        let (places, shown) = flow(&[180.0; 13], 200.0);
        assert_eq!(shown, CHIP_ROWS - 1);
        assert_eq!(places.len(), shown + 1);
        assert!(places.iter().all(|r| r.right() <= 200.0));
        assert!(places.last().unwrap().top() < CHIP_ROWS as f32 * (CHIP_H + CHIP_GAP));

        assert_eq!(flow(&[], 200.0), (Vec::new(), 0));
        assert_eq!(flow(&[500.0], 200.0).0[0].width(), 200.0);
    }
}
