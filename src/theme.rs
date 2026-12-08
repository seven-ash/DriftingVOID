// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Ash (seven-ash). Additional terms (AGPL-3.0 section 7): see NOTICE.

//! Visual system: tokens, egui visuals, UI fonts, hand-drawn tool icons.
//! Direction: a dark "void" canvas with two faint fixed blooms, one warm amber
//! accent used only for state (active tool, selection, focus), floating
//! elevated cards instead of hairline panels, 4-pt spacing.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Painter, Pos2, Rect, Shadow, Stroke, Vec2, pos2, vec2};
use std::sync::atomic::{AtomicU32, Ordering};

// ---------------------------------------------------------------- tokens

static LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Light or dark palette (the look follows this; `apply_visuals` after changing it).
pub fn is_light() -> bool {
    LIGHT.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_light(on: bool) {
    LIGHT.store(on, std::sync::atomic::Ordering::Relaxed);
}

macro_rules! token {
    ($name:ident, $dark:expr, $light:expr) => {
        #[allow(non_snake_case)]
        pub fn $name() -> Color32 {
            if is_light() { $light } else { $dark }
        }
    };
}

// canvas ground, cards, pressed rows, text, translucent fills, blooms
token!(VOID, Color32::from_rgb(13, 12, 19), Color32::from_rgb(236, 234, 229));
token!(PAPER_2, Color32::from_rgb(24, 23, 32), Color32::from_rgb(250, 249, 246));
token!(PAPER_4, Color32::from_rgb(46, 44, 58), Color32::from_rgb(220, 216, 210));
token!(INK, Color32::from_rgb(236, 232, 225), Color32::from_rgb(28, 26, 33));
// labels, info lines and hints: softer than INK, but 3:1 under the dark glass
// over a white photo, the worst case (Ash, 10-27: 3:1 is enough, not too
// much contrast; INK_2 there was 2.6:1)
token!(LABEL, Color32::from_rgb(204, 200, 210), Color32::from_rgb(84, 80, 92));
// fold titles: a faint cool hue of the theme (not the accent), so they part
// from the text they fold (Ash, 10-28); as legible as LABEL
token!(FOLD, Color32::from_rgb(196, 200, 236), Color32::from_rgb(70, 72, 122));
token!(INK_2, Color32::from_rgb(167, 162, 176), Color32::from_rgb(84, 80, 92));
token!(INK_3, Color32::from_rgb(109, 104, 120), Color32::from_rgb(140, 136, 148));
token!(FILL_1, Color32::from_rgba_premultiplied(14, 14, 14, 14), Color32::from_rgba_premultiplied(0, 0, 0, 14));
token!(FILL_2, Color32::from_rgba_premultiplied(24, 24, 24, 24), Color32::from_rgba_premultiplied(0, 0, 0, 24));
token!(FILL_3, Color32::from_rgba_premultiplied(36, 36, 36, 36), Color32::from_rgba_premultiplied(0, 0, 0, 36));
token!(BLOOM_WARM, Color32::from_rgb(242, 140, 50), Color32::from_rgb(242, 170, 90));
token!(BLOOM_COOL, Color32::from_rgb(110, 80, 220), Color32::from_rgb(140, 120, 235));
pub const ACCENT: Color32 = Color32::from_rgb(242, 165, 65);
pub const ACCENT_INK: Color32 = Color32::from_rgb(26, 18, 6);

// spacing on a 4 pt grid (UI overhaul, notes/updates/ui-overhaul.md); 2XS only
// inside packed lists and icon groups (layer rows, the rail, font list)
pub const SPACE_2XS: f32 = 2.0;
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;

/// Height of every control row (dials, boxes, switches, segmented, menu rows).
pub const ROW_H: f32 = 26.0;
/// Width of a property column and of its rows.
pub const COL_W: f32 = 280.0;
// Corner radii (Ash, 10-27/28): every glass surface (cards, menus, tooltips,
// the status pill) has the card radius, 15 by default and set in 보기 with
// the corner smoothing (0.6: a squircle, glass only, egui's own fills stay
// circular arcs); controls are capsules, like the sliders. Shapes nested in a
// card's corner region take the card radius minus the padding between them
// (`inner`): rail buttons and the tool fill, menu rows. A capsule is rounder
// than that, which only widens the gap at a corner. DV_RADIUS=old|a|b shows
// the earlier options (14/8; 20/8; 25 with capsules), DV_RADIUS=n any card
// radius and DV_CORNER_SMOOTH=x any smoothing, for comparison.
pub const RADIUS_DEFAULT: f32 = 15.0;
pub const SMOOTH_DEFAULT: f32 = 0.6;
pub const RADIUS_RANGE: (f32, f32) = (6.0, 24.0);

fn radius_option() -> u8 {
    static O: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *O.get_or_init(|| match std::env::var("DV_RADIUS").as_deref() {
        Ok("old") => 1,
        Ok("a") => 2,
        Ok("b") => 3,
        Ok(v) if v.parse::<u8>().is_ok() => 4,
        _ => 0,
    })
}

static CARD_R: AtomicU32 = AtomicU32::new(15);
static SMOOTH: AtomicU32 = AtomicU32::new(0x3f19999a); // 0.6

/// Takes the settings' corners; true when they changed (then `apply_visuals`).
pub fn set_corners(radius: f32, smoothing: f32) -> bool {
    let r = radius.round().clamp(RADIUS_RANGE.0, RADIUS_RANGE.1) as u32;
    let k = if smoothing.is_finite() { smoothing.clamp(0.0, 1.0) } else { 0.0 }.to_bits();
    let changed = CARD_R.swap(r, Ordering::Relaxed) != r;
    SMOOTH.swap(k, Ordering::Relaxed) != k || changed
}

/// The outer radius of every glass surface.
pub fn radius_card() -> u8 {
    static N: std::sync::OnceLock<Option<u8>> = std::sync::OnceLock::new();
    if let Some(n) = *N.get_or_init(|| std::env::var("DV_RADIUS").ok().and_then(|v| v.parse::<u8>().ok())) {
        return n.clamp(4, 40);
    }
    match radius_option() {
        1 => 14,
        2 => 20,
        3 => 25,
        _ => CARD_R.load(Ordering::Relaxed) as u8,
    }
}

/// Corner smoothing of the glass (0 = circular arcs, 0.6 = a full squircle).
pub fn corner_smoothing() -> f32 {
    static S: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    if let Some(v) = *S.get_or_init(|| std::env::var("DV_CORNER_SMOOTH").ok().and_then(|v| v.parse().ok())) {
        if v.is_finite() {
            return f32::clamp(v, 0.0, 1.0);
        }
    }
    f32::from_bits(SMOOTH.load(Ordering::Relaxed))
}

/// A control's radius: a capsule (half the row).
pub fn radius_ctrl() -> u8 {
    match radius_option() {
        1 | 2 => 8,
        _ => (ROW_H * 0.5) as u8,
    }
}

/// The concentric radius `pad` inside a shape of radius `outer`.
pub fn inner(outer: u8, pad: f32) -> u8 {
    (outer as f32 - pad).max(2.0).round() as u8
}

pub const TEXT_BODY: f32 = 13.5;
pub const TEXT_SMALL: f32 = 11.5;
pub const TEXT_LABEL: f32 = 12.0;

pub fn ui_bold() -> FontFamily {
    FontFamily::Name("ui_bold".into())
}

// ---------------------------------------------------------------- text levels
// UI overhaul phase 2 (Ash, 10-27: legibility over bright content from text
// colour only, the glass stays; 3:1 is the target, not more). Titles and
// values are INK; field labels, info lines and hints are LABEL, which keeps
// 3:1 in the worst case (dark glass over a white photo). INK_2 and INK_3
// stay for strokes, ticks, icons and disabled text.

/// A section title in a card (도구, 선택한 항목, 보정 …).
pub fn section_title(t: impl Into<String>) -> egui::RichText {
    egui::RichText::new(t).font(FontId::new(TEXT_LABEL, ui_bold())).color(INK())
}

/// A group label inside a section (마스크 · room, 영역 …).
pub fn group_label(t: impl Into<String>) -> egui::RichText {
    egui::RichText::new(t).font(FontId::new(TEXT_SMALL + 0.5, ui_bold())).color(INK())
}

/// The font of a field label in the label cell (불투명도, 위치 …).
pub fn field_font() -> FontId {
    FontId::proportional(TEXT_SMALL + 0.5)
}

/// An information line (sizes, counts, short hints): small, LABEL.
pub fn info(t: impl Into<String>) -> egui::RichText {
    egui::RichText::new(t).size(TEXT_SMALL).color(LABEL())
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(PAPER_2())
        .corner_radius(CornerRadius::same(radius_card()))
        .inner_margin(Margin::same(SPACE_MD as i8))
        .shadow(if crate::glass::shadow() {
            Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(110) }
        } else {
            Shadow::NONE
        })
}

/// A floating card: frosted glass when the GL path is available, the flat
/// elevated card otherwise.
pub fn glass<R>(ui: &mut egui::Ui, margin: Margin, radius: u8, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    if !crate::glass::available() {
        return card_frame().inner_margin(margin).corner_radius(radius).show(ui, add);
    }
    let idx = ui.painter().add(egui::Shape::Noop);
    let r = egui::Frame::NONE.inner_margin(margin).corner_radius(radius).show(ui, add);
    ui.painter().set(idx, glass_shape(r.response.rect, radius));
    r
}

pub fn glass_shape(rect: Rect, radius: u8) -> egui::Shape {
    let [tr, tg, tb, _] = PAPER_2().to_array();
    let look = crate::glass::Look {
        radius: radius as f32,
        refract: 7.0,
        tint: [tr as f32 / 255.0, tg as f32 / 255.0, tb as f32 / 255.0, 0.62],
        dispersion: 5.0,
    };
    crate::glass::shape(rect, look)
}

/// Popup style for menus and dropdowns that host their own glass: egui's popup
/// frame is made invisible and `glass_popup` paints the glass behind the content.
pub fn glass_popup_style(menu: bool) -> egui::style::StyleModifier {
    (move |s: &mut egui::Style| {
        if menu {
            egui::containers::menu::menu_style(s);
        }
        if crate::glass::available() {
            s.visuals.window_fill = Color32::TRANSPARENT;
            s.visuals.window_stroke = Stroke::NONE;
            s.visuals.popup_shadow = Shadow::NONE;
        }
        // rows in a popup sit one menu margin inside its corner: concentric
        // with it, not capsules (Ash, 10-28: the drop-down's corners looked odd)
        let r = CornerRadius::same(inner(radius_card(), s.spacing.menu_margin.left as f32));
        let w = &mut s.visuals.widgets;
        for v in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            v.corner_radius = r;
        }
    })
    .into()
}

/// Wraps popup content (menu / dropdown) with the glass, sized to the popup frame.
pub fn glass_popup<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    if !crate::glass::available() {
        return add(ui);
    }
    // unclipped: `Painter::set` gives the slot the clip of the painter that
    // sets it, and a drop-down's rows sit in a scroll area whose clip cut the
    // glass's top and bottom off (Ash, 10-28)
    let mut p = ui.painter().clone();
    p.set_clip_rect(egui::Rect::EVERYTHING);
    let idx = p.add(egui::Shape::Noop);
    let out = add(ui);
    let m = ui.spacing().menu_margin;
    // the popup's whole area as last drawn (a drop-down's rows sit in a scroll
    // area inside its margins); the first frame, from
    // the content: full popup width, used height, what is scrolled into view
    let r = ui.ctx().memory(|mem| mem.area_rect(ui.layer_id().id)).unwrap_or_else(|| {
        let (mr, nr) = (ui.max_rect(), ui.min_rect());
        let r = Rect::from_min_max(mr.min, pos2(mr.max.x.max(nr.max.x), nr.max.y)).intersect(ui.clip_rect());
        Rect::from_min_max(r.min - vec2(m.left as f32, m.top as f32), r.max + vec2(m.right as f32, m.bottom as f32))
    });
    let radius = ui.visuals().menu_corner_radius.nw;
    p.set(idx, glass_shape(r, radius));
    out
}

/// Tooltips on the glass, as menus and dropdowns (`on_hover_text` keeps egui's
/// opaque frame).
pub trait GlassTip {
    fn glass_tip(self, text: impl Into<egui::WidgetText>) -> Self;
}

impl GlassTip for egui::Response {
    fn glass_tip(self, text: impl Into<egui::WidgetText>) -> Self {
        let text = text.into();
        // DV_TIP=<text>: that tooltip stays open (window captures without hovering)
        let shown = std::env::var("DV_TIP").is_ok_and(|t| !t.is_empty() && text.text().contains(t.as_str()));
        let mut tip = if shown { egui::Tooltip::for_widget(&self) } else { egui::Tooltip::for_enabled(&self) };
        tip.popup = tip.popup.style(glass_popup_style(false));
        tip.show(|ui| {
            // see egui's on_hover_text (keeps dynamic tips from shrinking)
            ui.set_max_width(ui.spacing().tooltip_width);
            if !crate::glass::available() {
                ui.add(egui::Label::new(text));
                return;
            }
            let mut p = ui.painter().clone();
            p.set_clip_rect(egui::Rect::EVERYTHING);
            let idx = p.add(egui::Shape::Noop);
            ui.add(egui::Label::new(text));
            // the label's size (the tooltip frame hugs it), plus the frame's margin
            let m = ui.spacing().menu_margin;
            let r = ui.min_rect();
            let r = Rect::from_min_max(r.min - vec2(m.left as f32, m.top as f32), r.max + vec2(m.right as f32, m.bottom as f32));
            let radius = ui.visuals().menu_corner_radius.nw;
            p.set(idx, glass_shape(r, radius));
        });
        self
    }
}

pub fn apply_visuals(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();
    let v = &mut style.visuals;
    *v = if is_light() { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.override_text_color = Some(INK());
    v.panel_fill = VOID();
    // popups without their own glass (egui's built-in ones, or glass off) use
    // the same tint nearly opaque, same radius, and follow the shadow setting
    let [pr, pg, pb, _] = PAPER_2().to_array();
    v.window_fill = Color32::from_rgba_unmultiplied(pr, pg, pb, 245);
    v.window_stroke = Stroke::new(1.0, FILL_1());
    v.window_corner_radius = CornerRadius::same(radius_card());
    let shadow = crate::glass::shadow();
    v.window_shadow = if shadow { Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(130) } } else { Shadow::NONE };
    v.popup_shadow = if shadow { Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(120) } } else { Shadow::NONE };
    // menus and tooltips: free-standing glass, the cards' radius
    v.menu_corner_radius = CornerRadius::same(radius_card());
    v.extreme_bg_color = FILL_1();
    v.faint_bg_color = FILL_1();
    v.code_bg_color = FILL_1();
    v.selection.bg_fill = ACCENT.gamma_multiply(0.45);
    v.selection.stroke = Stroke::new(1.5, ACCENT);
    v.hyperlink_color = ACCENT;
    v.slider_trailing_fill = true;
    let ctrl = CornerRadius::same(radius_ctrl());
    for (w, bg, fg) in [
        (&mut v.widgets.noninteractive, Color32::TRANSPARENT, INK_2()),
        (&mut v.widgets.inactive, FILL_1(), INK()),
        (&mut v.widgets.hovered, FILL_2(), INK()),
        (&mut v.widgets.active, FILL_3(), INK()),
        (&mut v.widgets.open, FILL_2(), INK()),
    ] {
        w.bg_fill = bg;
        w.weak_bg_fill = bg;
        w.bg_stroke = Stroke::NONE;
        w.corner_radius = ctrl;
        w.fg_stroke = Stroke::new(1.2, fg);
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, FILL_2()); // separators
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.hovered.bg_stroke = Stroke::NONE;

    let s = &mut style.spacing;
    // rows 4 apart, items in a row 8 apart (the row grid)
    s.item_spacing = vec2(SPACE_SM, SPACE_XS);
    s.button_padding = vec2(10.0, 5.0);
    s.interact_size = vec2(28.0, ROW_H);
    s.slider_width = 150.0;
    s.menu_margin = Margin::same(SPACE_SM as i8);
    // drop-downs show their whole list before they scroll (blend modes, filters)
    s.combo_height = 420.0;
    s.window_margin = Margin::same(SPACE_LG as i8);
    s.combo_width = 170.0;

    style.text_styles = [
        (egui::TextStyle::Heading, FontId::new(15.0, ui_bold())),
        (egui::TextStyle::Body, FontId::new(TEXT_BODY, FontFamily::Proportional)),
        (egui::TextStyle::Button, FontId::new(TEXT_BODY, FontFamily::Proportional)),
        (egui::TextStyle::Small, FontId::new(TEXT_SMALL, FontFamily::Proportional)),
        (egui::TextStyle::Monospace, FontId::new(12.0, FontFamily::Monospace)),
    ]
    .into();
    ctx.set_global_style(style);
}

/// UI faces, best first. Falls back to the faces of `text::fonts` (Malgun Gothic).
const UI_FACES: &[(&str, &str, &str)] = &[
    ("Pretendard", "Regular", "SemiBold"),
    ("Pretendard Variable", "Regular", "SemiBold"),
    ("SUIT", "Regular", "SemiBold"),
    ("나눔스퀘어 네오 OTF", "Regular", "ExtraBold"),
    ("나눔스퀘어 네오", "Regular", "ExtraBold"),
];

/// Builds egui font definitions; called again once the system font scan lands.
/// A bundled face: `fonts\` beside the exe (the package), else the
/// repository's `assets/fonts` (builds run from the tree).
fn jp_face(file: &str) -> Option<Vec<u8>> {
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("fonts").join(file)));
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("fonts").join(file);
    beside.into_iter().chain(std::iter::once(repo)).find_map(|p| std::fs::read(p).ok())
}

pub fn font_defs() -> egui::FontDefinitions {
    let f = crate::text::fonts();
    let mut defs = egui::FontDefinitions::default();
    defs.font_data.insert("doc".into(), std::sync::Arc::new(egui::FontData::from_owned(f.regular_bytes.clone())));
    defs.font_data.insert("doc_bold".into(), std::sync::Arc::new(egui::FontData::from_owned(f.bold_bytes.clone())));
    let mut ui_regular = "doc".to_string();
    let mut ui_bold_name = "doc_bold".to_string();
    if crate::fontdb::families().is_some() {
        for (fam, reg, bold) in UI_FACES {
            if let (Some(r), Some(b)) = (crate::fontdb::load(fam, reg), crate::fontdb::load(fam, bold)) {
                let mut rd = egui::FontData::from_owned((*r.bytes).clone());
                rd.index = r.index;
                let mut bd = egui::FontData::from_owned((*b.bytes).clone());
                bd.index = b.index;
                defs.font_data.insert("ui".into(), std::sync::Arc::new(rd));
                defs.font_data.insert("ui_bold".into(), std::sync::Arc::new(bd));
                ui_regular = "ui".into();
                ui_bold_name = "ui_bold".into();
                break;
            }
        }
    }
    // Japanese: Pretendard JP, the UI face's own design with kana and kanji
    // (and Hangul and Latin), shipped beside the exe (Ash, 10-29)
    if crate::i18n::lang() == crate::i18n::Lang::Ja {
        if let (Some(r), Some(b)) = (jp_face("PretendardJP-Regular.ttf"), jp_face("PretendardJP-SemiBold.ttf")) {
            defs.font_data.insert("ui".into(), std::sync::Arc::new(egui::FontData::from_owned(r)));
            defs.font_data.insert("ui_bold".into(), std::sync::Arc::new(egui::FontData::from_owned(b)));
            ui_regular = "ui".into();
            ui_bold_name = "ui_bold".into();
        }
    }
    let prop = defs.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, ui_regular.clone());
    prop.push("doc".into());
    defs.families.entry(FontFamily::Monospace).or_default().push("doc".into());
    defs.families.insert(FontFamily::Name("doc".into()), vec!["doc".into()]);
    defs.families.insert(FontFamily::Name("doc_bold".into()), vec!["doc_bold".into(), "doc".into()]);
    defs.families.insert(ui_bold(), vec![ui_bold_name, "doc_bold".into()]);
    defs
}

// ---------------------------------------------------------------- canvas ground

fn radial(painter: &Painter, c: Pos2, r: f32, color: Color32) {
    let mut m = egui::Mesh::default();
    let n = 48;
    m.colored_vertex(c, color);
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        m.colored_vertex(c + vec2(a.cos(), a.sin()) * r, Color32::TRANSPARENT);
    }
    for i in 1..=n as u32 {
        m.add_triangle(0, i, i + 1);
    }
    painter.add(egui::Shape::mesh(m));
}

/// The canvas background without its dot grid (also the 3D workspace's).
pub fn draw_void(painter: &Painter, rect: Rect) {
    painter.rect_filled(rect, 0.0, VOID());
    let d = rect.size().max_elem();
    radial(painter, rect.left_bottom() + vec2(rect.width() * 0.12, -rect.height() * 0.1), d * 0.55, BLOOM_WARM().gamma_multiply(0.07));
    radial(painter, rect.right_top() + vec2(-rect.width() * 0.15, rect.height() * 0.08), d * 0.5, BLOOM_COOL().gamma_multiply(0.08));
}

/// Dot grid spacing (canvas units) for a zoom: kept 28–112 screen points apart.
pub fn dot_step(zoom: f32) -> f32 {
    // a zoom of nothing (or not a number) would double the step for ever
    if !(zoom.is_finite() && zoom > 0.0) {
        return 32.0;
    }
    let mut step = 32.0;
    while step * zoom < 28.0 {
        step *= 2.0;
    }
    while step * zoom > 112.0 && step > 8.0 {
        step *= 0.5;
    }
    step
}

/// `draw_ground` for the GPU canvas: a `w`×`h` px target at `ppp` pixels per
/// point, the dot grid for `zoom`.
pub fn ground_params(w: f32, h: f32, ppp: f32, zoom: f32) -> crate::gpu::Ground {
    let c = |c: Color32| c.to_array().map(|v| v as f32 / 255.0);
    let d = w.max(h);
    crate::gpu::Ground {
        void: c(VOID()),
        warm: c(BLOOM_WARM().gamma_multiply(0.07)),
        cool: c(BLOOM_COOL().gamma_multiply(0.08)),
        warm_at: [w * 0.12, h - h * 0.1, d * 0.55, 0.0],
        cool_at: [w - w * 0.15, h * 0.08, d * 0.5, 0.0],
        dot: c(INK_3().gamma_multiply(0.35)),
        step: dot_step(zoom),
        dot_r: ppp,
    }
}

pub fn draw_ground(painter: &Painter, rect: Rect, xf: &crate::canvas::Xf) {
    draw_void(painter, rect);
    // drifting dot grid in world space, spacing kept >= 28 screen points
    let step = dot_step(xf.zoom);
    let w0 = xf.s2w(rect.min);
    let w1 = xf.s2w(rect.max);
    let dot = INK_3().gamma_multiply(0.35);
    let mut x = (w0.x / step).floor() * step;
    while x <= w1.x {
        let mut y = (w0.y / step).floor() * step;
        while y <= w1.y {
            painter.circle_filled(xf.w2s(pos2(x, y)), 1.0, dot);
            y += step;
        }
        x += step;
    }
}

// ---------------------------------------------------------------- icons

/// Draws the tool glyph for `tool` inside `r` (about 20x20).
pub fn tool_icon(p: &Painter, tool: crate::app::Tool, r: Rect, c: Color32) {
    use crate::app::Tool;
    let s = Stroke::new(1.6, c);
    let at = |x: f32, y: f32| pos2(r.left() + x * r.width(), r.top() + y * r.height());
    match tool {
        Tool::Select => {
            let pts = vec![at(0.25, 0.12), at(0.25, 0.82), at(0.43, 0.64), at(0.56, 0.9), at(0.66, 0.85), at(0.54, 0.6), at(0.78, 0.6)];
            p.add(egui::Shape::closed_line(pts, s));
        }
        Tool::Lasso => {
            let pts: Vec<Pos2> = (0..=20)
                .map(|i| {
                    let a = i as f32 / 20.0 * std::f32::consts::TAU;
                    at(0.52 + 0.34 * a.cos(), 0.40 + 0.24 * a.sin())
                })
                .collect();
            p.add(egui::Shape::line(pts, s));
            p.add(egui::Shape::line(vec![at(0.30, 0.56), at(0.24, 0.74), at(0.34, 0.86)], s));
        }
        Tool::Hand => {
            for (i, h) in [0.42f32, 0.28, 0.3, 0.42].iter().enumerate() {
                let x = 0.3 + i as f32 * 0.13;
                p.line_segment([at(x, *h), at(x, 0.6)], s);
            }
            p.add(egui::Shape::line(vec![at(0.3, 0.55), at(0.3, 0.72), at(0.45, 0.88), at(0.68, 0.88), at(0.73, 0.65), at(0.73, 0.5)], s));
            p.line_segment([at(0.3, 0.6), at(0.18, 0.5)], s);
        }
        Tool::Brush => {
            p.line_segment([at(0.82, 0.12), at(0.48, 0.5)], Stroke::new(2.2, c));
            p.add(egui::Shape::convex_polygon(vec![at(0.44, 0.48), at(0.54, 0.58), at(0.36, 0.84), at(0.16, 0.86), at(0.24, 0.66)], c, Stroke::NONE));
        }
        Tool::Pen => {
            let pts = vec![at(0.62, 0.14), at(0.86, 0.38), at(0.42, 0.8), at(0.16, 0.86), at(0.22, 0.6)];
            p.add(egui::Shape::closed_line(pts, s));
            p.line_segment([at(0.18, 0.84), at(0.4, 0.62)], s);
            p.circle_filled(at(0.43, 0.59), 1.6, c);
        }
        Tool::Eraser => {
            let pts = vec![at(0.56, 0.14), at(0.88, 0.46), at(0.5, 0.84), at(0.3, 0.84), at(0.14, 0.68)];
            p.add(egui::Shape::closed_line(pts, s));
            p.line_segment([at(0.35, 0.35), at(0.67, 0.67)], s);
            p.line_segment([at(0.3, 0.86), at(0.88, 0.86)], Stroke::new(1.2, c.gamma_multiply(0.6)));
        }
        Tool::Text => {
            p.line_segment([at(0.2, 0.2), at(0.8, 0.2)], Stroke::new(2.0, c));
            p.line_segment([at(0.5, 0.2), at(0.5, 0.84)], Stroke::new(2.0, c));
            p.line_segment([at(0.38, 0.84), at(0.62, 0.84)], s);
        }
        Tool::Line => {
            p.line_segment([at(0.18, 0.82), at(0.82, 0.18)], s);
            p.circle_filled(at(0.18, 0.82), 2.2, c);
            p.circle_filled(at(0.82, 0.18), 2.2, c);
        }
        Tool::Arrow => {
            p.line_segment([at(0.18, 0.82), at(0.76, 0.24)], s);
            p.add(egui::Shape::convex_polygon(vec![at(0.86, 0.14), at(0.8, 0.44), at(0.56, 0.2)], c, Stroke::NONE));
        }
        Tool::Rect => {
            p.rect_stroke(Rect::from_min_max(at(0.16, 0.24), at(0.84, 0.76)), 2.0, s, egui::StrokeKind::Middle);
        }
        Tool::Ellipse => {
            p.circle_stroke(r.center(), r.width() * 0.34, s);
        }
        Tool::Crop => {
            p.add(egui::Shape::line(vec![at(0.3, 0.1), at(0.3, 0.7), at(0.9, 0.7)], s));
            p.add(egui::Shape::line(vec![at(0.1, 0.3), at(0.7, 0.3), at(0.7, 0.9)], s));
        }
        Tool::Frame => {
            let k = 0.22;
            for (cx, cy, dx, dy) in [(0.14, 0.14, 1.0, 1.0), (0.86, 0.14, -1.0, 1.0), (0.86, 0.86, -1.0, -1.0), (0.14, 0.86, 1.0, -1.0)] {
                p.add(egui::Shape::line(vec![at(cx + dx * k, cy), at(cx, cy), at(cx, cy + dy * k)], s));
            }
            p.circle_filled(r.center(), 1.8, c);
        }
        Tool::Space => {
            // a wall receding to a vanishing point
            let vp = at(0.9, 0.42);
            p.add(egui::Shape::closed_line(vec![at(0.12, 0.14), at(0.52, 0.3), at(0.52, 0.62), at(0.12, 0.86)], s));
            p.line_segment([at(0.52, 0.3), vp], Stroke::new(1.0, c.gamma_multiply(0.55)));
            p.line_segment([at(0.52, 0.62), vp], Stroke::new(1.0, c.gamma_multiply(0.55)));
            p.circle_filled(vp, 1.8, c);
        }
        Tool::Picker => {
            p.line_segment([at(0.16, 0.84), at(0.56, 0.44)], s);
            p.add(egui::Shape::convex_polygon(vec![at(0.5, 0.38), at(0.62, 0.5), at(0.86, 0.26), at(0.74, 0.14)], c, Stroke::NONE));
            p.circle_filled(at(0.15, 0.85), 1.8, c);
        }
    }
}

/// Small eye / lock glyphs for layer rows.
pub fn eye_icon(p: &Painter, c: Pos2, on: bool, col: Color32) {
    let s = Stroke::new(1.3, col);
    if on {
        let w = 7.0;
        let pts: Vec<Pos2> = (0..=16)
            .map(|i| {
                let t = i as f32 / 16.0 * std::f32::consts::TAU;
                c + vec2(t.cos() * w, t.sin() * w * 0.55)
            })
            .collect();
        p.add(egui::Shape::closed_line(pts, s));
        p.circle_filled(c, 2.4, col);
    } else {
        p.line_segment([c + vec2(-7.0, 0.0), c + vec2(7.0, 0.0)], s);
    }
}

pub fn lock_icon(p: &Painter, c: Pos2, col: Color32) {
    let s = Stroke::new(1.3, col);
    p.rect_filled(Rect::from_center_size(c + vec2(0.0, 2.0), vec2(10.0, 7.0)), 1.5, col);
    p.add(egui::Shape::line(
        (0..=10)
            .map(|i| {
                let t = std::f32::consts::PI + i as f32 / 10.0 * std::f32::consts::PI;
                c + vec2(0.0, -1.5) + vec2(t.cos() * 3.4, t.sin() * 3.6)
            })
            .collect(),
        s,
    ));
}

pub const ICON: Vec2 = vec2(20.0, 20.0);
