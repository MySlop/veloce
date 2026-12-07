//! In-game Cheat / Trainer / Free-Cam / Live FOV / Vehicle Speedometer / Live
//! PostFX egui UI (`F4` / `Insert`, `Esc` closes).
//!
//! Coexists cleanly with the native `F1` Settings Menu, `F2` Perf Advisor, and
//! `F3` Stats Panel. Pure in-game trainer, tunables, Free-Cam, live FOV,
//! live PostFX, and circular vehicle speedometer HUD.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use egui::epaint::{CornerRadius, Mesh, Shadow};
use egui::{Align, Align2, Color32, FontId, Key, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};

use super::MenuLayout;

/// egui has a text field's keyboard focus (Esc is then its, not the menu's).
static WANTS_KEYBOARD: AtomicBool = AtomicBool::new(false);

pub(crate) fn wants_keyboard() -> bool {
    WANTS_KEYBOARD.load(Relaxed)
}

pub(crate) fn set_wants_keyboard(wants: bool) {
    WANTS_KEYBOARD.store(wants, Relaxed);
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    let a16 = a as u16;
    Color32::from_rgba_premultiplied(
        ((r as u16 * a16 + 127) / 255) as u8,
        ((g as u16 * a16 + 127) / 255) as u8,
        ((b as u16 * a16 + 127) / 255) as u8,
        a,
    )
}

fn rgba_f(r: u8, g: u8, b: u8, alpha: f32) -> Color32 {
    rgba(r, g, b, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

const fn white_alpha(alpha: u8) -> Color32 {
    rgba(255, 255, 255, alpha)
}

// Tactical Slate Palette (matte obsidian + architectural hairlines + Vice Amber)
const GLASS_PANEL: Color32 = rgba(18, 21, 29, 236);
const GLASS_PANEL_HOVER: Color32 = rgba(25, 29, 40, 245);
const GLASS_WELL: Color32 = rgba(9, 10, 13, 244);
const GLASS_POPUP: Color32 = rgba(13, 15, 20, 252);

const BORDER_GLASS: Color32 = Color32::from_rgb(38, 44, 56);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(28, 32, 42);
const BORDER_HOVER: Color32 = Color32::from_rgb(56, 64, 82);

const INK_DARK: Color32 = Color32::from_rgb(11, 12, 15);
const TEXT: Color32 = Color32::from_rgb(238, 241, 246);
const SUBTEXT: Color32 = Color32::from_rgb(196, 203, 216);
const DIM: Color32 = Color32::from_rgb(138, 147, 166);
const FAINT: Color32 = Color32::from_rgb(92, 100, 117);

const ROSE: Color32 = Color32::from_rgb(240, 178, 58);
const ROSE_TEXT: Color32 = Color32::from_rgb(247, 195, 92);
const ROSE_BORDER: Color32 = rgba(240, 178, 58, 135);
const TEAL: Color32 = Color32::from_rgb(75, 194, 123);
const TEAL_SOFT: Color32 = rgba(75, 194, 123, 32);
const AMBER: Color32 = Color32::from_rgb(240, 178, 58);
const BAD: Color32 = Color32::from_rgb(217, 76, 87);

const MENU_MARGIN: f32 = 16.0;
const MENU_MIN_W: f32 = 420.0;
const MENU_MAX_W: f32 = 820.0;
const MENU_MIN_H: f32 = 420.0;
const MENU_MAX_H: f32 = 960.0;

pub(crate) fn apply_style(ctx: &egui::Context) {
    use egui::TextStyle;
    ctx.set_visuals(egui::Visuals::dark());
    ctx.style_mut(|s| {
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(17.0));
        s.text_styles.insert(TextStyle::Body, FontId::proportional(12.5));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(12.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(10.5));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(11.0));
        let sp = &mut s.spacing;
        sp.item_spacing = vec2(8.0, 6.0);
        sp.button_padding = vec2(10.0, 5.0);
        sp.window_margin = Margin::same(0);
        sp.interact_size = vec2(32.0, 24.0);
        sp.slider_width = 148.0;
        sp.combo_width = 210.0;
        sp.icon_width = 14.0;
        sp.scroll.bar_width = 4.0;
        sp.scroll.floating = false;
        sp.scroll.foreground_color = false;

        let v = &mut s.visuals;
        v.window_fill = GLASS_POPUP;
        v.panel_fill = Color32::TRANSPARENT;
        v.window_stroke = Stroke::new(1.0f32, BORDER_GLASS);
        v.window_corner_radius = CornerRadius::same(2);
        v.menu_corner_radius = CornerRadius::same(2);
        v.window_shadow = Shadow { offset: [0, 8], blur: 20, spread: 0, color: Color32::from_black_alpha(190) };
        v.popup_shadow = Shadow { offset: [0, 8], blur: 18, spread: 0, color: Color32::from_black_alpha(200) };
        v.extreme_bg_color = GLASS_WELL;
        v.faint_bg_color = white_alpha(8);
        v.code_bg_color = white_alpha(12);
        v.hyperlink_color = ROSE_TEXT;
        v.selection.bg_fill = ROSE;
        v.selection.stroke = Stroke::new(1.0f32, INK_DARK);
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.45 };

        let radius = CornerRadius::same(2);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = GLASS_PANEL;
        w.noninteractive.weak_bg_fill = GLASS_PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0f32, BORDER_SUBTLE);
        w.noninteractive.fg_stroke = Stroke::new(1.0f32, TEXT);
        w.noninteractive.corner_radius = radius;

        w.inactive.bg_fill = GLASS_WELL;
        w.inactive.weak_bg_fill = GLASS_PANEL;
        w.inactive.bg_stroke = Stroke::new(1.0f32, BORDER_GLASS);
        w.inactive.fg_stroke = Stroke::new(1.0f32, TEXT);
        w.inactive.corner_radius = radius;

        w.hovered.bg_fill = GLASS_PANEL_HOVER;
        w.hovered.weak_bg_fill = GLASS_PANEL_HOVER;
        w.hovered.bg_stroke = Stroke::new(1.0f32, BORDER_HOVER);
        w.hovered.fg_stroke = Stroke::new(1.25f32, Color32::WHITE);
        w.hovered.corner_radius = radius;
        w.hovered.expansion = 0.0;

        w.active.bg_fill = ROSE;
        w.active.weak_bg_fill = ROSE;
        w.active.bg_stroke = Stroke::new(1.0f32, ROSE);
        w.active.fg_stroke = Stroke::new(1.5f32, INK_DARK);
        w.active.corner_radius = radius;
        w.active.expansion = 0.0;

        w.open = w.hovered;
        w.open.bg_fill = GLASS_WELL;
        w.open.bg_stroke = Stroke::new(1.0f32, ROSE_BORDER);
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Tab {
    #[default]
    Cheats,
    Tunables,
    HudFx,
}

const TABS: [(Tab, &str); 3] = [
    (Tab::Cheats, "Trainer"),
    (Tab::Tunables, "Tunables"),
    (Tab::HudFx, "HUD & FX"),
];

#[derive(Clone, Default)]
struct InspectorInfo {
    title: String,
    body: String,
}

pub(crate) struct MenuState {
    pub(crate) tab: Tab,
    pub(crate) selected_key: String,
    pub(crate) selected_tab: Tab,
    last_inspector: InspectorInfo,
    // Cheats tab state
    veh_search: String,
    veh_class: String,
    veh_selected_hash: u64,
    veh_spawn_inside: bool,
    weap_search: String,
    weap_category: String,
    weap_selected_hash: u32,
    weap_equip_in_hand: bool,
    weather_lock: bool,
    clock_hour: u8,
    clock_minute: u8,
    time_scale_slider: f32,
    fov_slider: f32,
    wardrobe_mode_items: bool,
    wardrobe_category: String,
    wardrobe_search: String,
    wardrobe_selected_outfit: u32,
    wardrobe_selected_item: u32,
    cheats_catalog_requested: bool,
    // Tunables tab state
    tunable_search: String,
    tunable_selected_group: String,
    tunable_modified_only: bool,
    tunable_named_only: bool,
    tunable_auto_requested: bool,
    tunable_renaming_hash: Option<u32>,
    tunable_rename_buf: String,
}

impl Default for MenuState {
    fn default() -> Self {
        Self {
            tab: Tab::default(),
            selected_key: String::new(),
            selected_tab: Tab::default(),
            last_inspector: InspectorInfo::default(),
            veh_search: String::new(),
            veh_class: String::new(),
            veh_selected_hash: 0,
            veh_spawn_inside: true,
            weap_search: String::new(),
            weap_category: String::new(),
            weap_selected_hash: 0,
            weap_equip_in_hand: true,
            weather_lock: false,
            clock_hour: 12,
            clock_minute: 0,
            time_scale_slider: 1.0,
            fov_slider: 65.0,
            wardrobe_mode_items: false,
            wardrobe_category: String::new(),
            wardrobe_search: String::new(),
            wardrobe_selected_outfit: 0,
            wardrobe_selected_item: 0,
            cheats_catalog_requested: false,
            tunable_search: String::new(),
            tunable_selected_group: String::new(),
            tunable_modified_only: false,
            tunable_named_only: false,
            tunable_auto_requested: false,
            tunable_renaming_hash: None,
            tunable_rename_buf: String::new(),
        }
    }
}

fn rose_rule(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, BORDER_GLASS);
}

fn section_label(ui: &mut egui::Ui, title: &str) {
    ui.add_space(7.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (bar_r, _) = ui.allocate_exact_size(vec2(2.0, 11.0), Sense::hover());
        ui.painter().rect_filled(bar_r, 0.0, ROSE);
        ui.label(RichText::new(title.to_ascii_uppercase()).size(10.0).strong().color(DIM));
    });
    ui.add_space(2.0);
}

fn pill_badge(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0f32, fg.gamma_multiply(0.35)))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(9.0).strong().monospace().color(fg));
        });
}

fn chip_button(ui: &mut egui::Ui, text: &str, active: bool, enabled: bool) -> egui::Response {
    let (fill, stroke, fg) = if !enabled {
        (GLASS_WELL, Stroke::new(1.0f32, BORDER_SUBTLE), FAINT)
    } else if active {
        (ROSE, Stroke::new(1.0f32, ROSE), INK_DARK)
    } else {
        (GLASS_PANEL, Stroke::new(1.0f32, BORDER_GLASS), TEXT)
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).size(11.0).strong().color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(2.0)
            .min_size(vec2(0.0, 24.0)),
    )
}

fn note(ui: &mut egui::Ui, text: &str, color: Color32) {
    let resp = egui::Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0f32, color.gamma_multiply(0.35)))
        .corner_radius(2.0)
        .inner_margin(Margin { left: 11, right: 10, top: 6, bottom: 6 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).size(11.0).color(TEXT));
        })
        .response;
    ui.painter().rect_filled(Rect::from_min_size(resp.rect.min, vec2(2.0, resp.rect.height())), 0.0, color);
}

fn vice_toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = vec2(74.0, 22.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let border = if response.hovered() { BORDER_HOVER } else { BORDER_GLASS };
        p.rect(rect, 2.0, GLASS_WELL, Stroke::new(1.0f32, border), StrokeKind::Inside);
        let mid_x = rect.center().x;
        let off_rect = Rect::from_min_max(pos2(rect.left() + 1.0, rect.top() + 1.0), pos2(mid_x, rect.bottom() - 1.0));
        let on_rect = Rect::from_min_max(pos2(mid_x, rect.top() + 1.0), pos2(rect.right() - 1.0, rect.bottom() - 1.0));
        if *on {
            p.rect_filled(on_rect, 1.0, ROSE);
        } else {
            p.rect_filled(off_rect, 1.0, Color32::from_rgb(34, 39, 51));
        }
        p.line_segment([pos2(mid_x, rect.top() + 1.0), pos2(mid_x, rect.bottom() - 1.0)], Stroke::new(1.0f32, BORDER_SUBTLE));
        let font = FontId::monospace(10.0);
        p.text(off_rect.center(), Align2::CENTER_CENTER, "OFF", font.clone(), if *on { FAINT } else { TEXT });
        p.text(on_rect.center(), Align2::CENTER_CENTER, "ON", font, if *on { INK_DARK } else { FAINT });
    }
    response
}

fn vice_slider(ui: &mut egui::Ui, value: &mut f32, min: f32, max: f32) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(114.0, 20.0), Sense::click_and_drag());
    let span = (max - min).max(f32::EPSILON);
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let t = ((pos.x - (rect.left() + 5.0)) / (rect.width() - 10.0)).clamp(0.0, 1.0);
        let next = min + t * span;
        if (next - *value).abs() > f32::EPSILON {
            *value = next;
            response.mark_changed();
        }
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let t = ((*value - min) / span).clamp(0.0, 1.0);
        let rail = Rect::from_min_max(pos2(rect.left() + 5.0, rect.center().y - 1.5), pos2(rect.right() - 5.0, rect.center().y + 1.5));
        p.rect_filled(rail, 0.0, BORDER_GLASS);
        let fill_x = rail.left() + rail.width() * t;
        if fill_x > rail.left() + 1.0 {
            p.rect_filled(Rect::from_min_max(rail.min, pos2(fill_x, rail.bottom())), 0.0, ROSE);
        }
        let thumb_w = if response.hovered() || response.dragged() { 7.0 } else { 6.0 };
        let thumb_h = if response.hovered() || response.dragged() { 14.0 } else { 12.0 };
        let thumb = Rect::from_center_size(pos2(fill_x, rect.center().y), vec2(thumb_w, thumb_h));
        p.rect(thumb, 1.0, TEXT, Stroke::new(1.0f32, ROSE), StrokeKind::Outside);
    }
    response
}

#[allow(clippy::too_many_arguments)]
fn glass_row(
    ui: &mut egui::Ui,
    state: &mut MenuState,
    key: &str,
    label: &str,
    subtitle: Option<(&str, Color32)>,
    badge: Option<(&str, Color32, Color32)>,
    modified: bool,
    control: impl FnOnce(&mut egui::Ui),
) -> bool {
    let selected = state.selected_key == key;
    let fill = if selected { GLASS_PANEL_HOVER } else { GLASS_PANEL };
    let border = if selected { BORDER_HOVER } else { BORDER_SUBTLE };
    let resp = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0f32, border))
        .corner_radius(2.0)
        .inner_margin(Margin { left: 10, right: 10, top: 6, bottom: 6 })
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            egui::Sides::new().spacing(8.0).shrink_left().show(
                ui,
                |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(RichText::new(label).size(12.0).strong().color(TEXT));
                            if modified {
                                let (dot, _) = ui.allocate_exact_size(vec2(4.0, 4.0), Sense::hover());
                                ui.painter().rect_filled(dot, 0.0, ROSE);
                            }
                            if let Some((b_text, b_bg, b_fg)) = badge {
                                pill_badge(ui, b_text, b_bg, b_fg);
                            }
                        });
                        if let Some((sub, col)) = subtitle {
                            ui.add(egui::Label::new(RichText::new(sub).size(10.5).color(col)).wrap());
                        }
                    });
                },
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    control(ui);
                },
            );
        })
        .response;
    if selected {
        ui.painter().rect_filled(Rect::from_min_size(resp.rect.min, vec2(2.0, resp.rect.height())), 0.0, ROSE);
    }
    let hovered = ui.rect_contains_pointer(resp.rect);
    if hovered {
        state.selected_key = key.to_owned();
    }
    hovered || selected
}

// ============================================================================
// Bottom-Right Frameless Circular Vehicle Speedometer HUD (default OFF)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn draw_outlined_text(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    outline: Color32,
    offset: f32,
) {
    for (dx, dy) in [
        (-offset, 0.0),
        (offset, 0.0),
        (0.0, -offset),
        (0.0, offset),
        (-offset * 0.72, -offset * 0.72),
        (offset * 0.72, -offset * 0.72),
        (-offset * 0.72, offset * 0.72),
        (offset * 0.72, offset * 0.72),
        (0.0, offset * 1.45),
    ] {
        painter.text(pos + vec2(dx, dy), align, text, font.clone(), outline);
    }
    painter.text(pos, align, text, font, color);
}

#[allow(clippy::too_many_arguments)]
fn paint_arc_band(
    painter: &egui::Painter,
    center: Pos2,
    r_inner: f32,
    r_outer: f32,
    a0: f32,
    a1: f32,
    steps: usize,
    color: Color32,
) {
    if steps == 0 || (a1 - a0).abs() < 1e-4 {
        return;
    }
    let mut mesh = Mesh::default();
    for i in 0..=steps {
        let f = i as f32 / steps as f32;
        let a = a0 + (a1 - a0) * f;
        let (sin, cos) = a.sin_cos();
        let p_in = pos2(center.x + cos * r_inner, center.y + sin * r_inner);
        let p_out = pos2(center.x + cos * r_outer, center.y + sin * r_outer);
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(p_in, color);
        mesh.colored_vertex(p_out, color);
        if i > 0 {
            mesh.add_triangle(base - 2, base - 1, base);
            mesh.add_triangle(base - 1, base + 1, base);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn paint_arc_stroke(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    a0: f32,
    a1: f32,
    steps: usize,
    stroke: Stroke,
) {
    if steps == 0 || (a1 - a0).abs() < 1e-4 {
        return;
    }
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let f = i as f32 / steps as f32;
            let a = a0 + (a1 - a0) * f;
            let (sin, cos) = a.sin_cos();
            pos2(center.x + cos * radius, center.y + sin * radius)
        })
        .collect();
    painter.add(egui::Shape::line(pts, stroke));
}

/// Renders the bottom-right frameless circular open-arc Vehicle Speedometer HUD.
/// Only shown when toggled ON and the player is currently inside a vehicle.
pub(crate) fn vehicle_speedo(ctx: &egui::Context, t: &super::feed::VehicleTelemetry, metric: bool) {
    let opacity = super::speedo_opacity().clamp(0.30, 1.0);
    let alpha = |a: f32| (a * opacity).clamp(0.0, 1.0);

    let hud_outline = rgba_f(16, 18, 24, alpha(0.95));
    let hud_medallion = rgba_f(34, 36, 44, alpha(0.92));
    let hud_mint = rgba_f(104, 240, 212, alpha(1.0));
    let hud_mint_soft = rgba_f(104, 240, 212, alpha(0.32));
    let hud_pastel_pink = rgba_f(245, 162, 194, alpha(1.0));
    let hud_hot_pink = rgba_f(240, 68, 128, alpha(1.0));
    let hud_white = rgba_f(250, 251, 253, alpha(1.0));
    let hud_white_dim = rgba_f(220, 224, 234, alpha(0.34));
    let hud_muted = rgba_f(198, 204, 216, alpha(0.76));

    let speed = if metric { t.speed_mps * 3.6 } else { t.speed_mps * 2.236_936_3 };
    let speed_disp = speed.round().clamp(0.0, 999.0) as u32;
    let unit = if metric { "KM/H" } else { "MPH" };

    let max_k = if t.has_rpm && t.redline_rpm > 1000.0 {
        ((t.redline_rpm / 1000.0).ceil() as u32).clamp(4, 12)
    } else {
        8
    };
    let scale_max_rpm = max_k as f32 * 1000.0;
    let redline_start_frac = if t.has_rpm && scale_max_rpm > 0.0 {
        ((t.redline_rpm * 0.86) / scale_max_rpm).clamp(0.72, 0.90)
    } else {
        0.84
    };
    let dial_frac = if t.has_rpm && scale_max_rpm > 0.0 {
        (t.rpm / scale_max_rpm).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let redlining = t.has_rpm && t.rpm_frac >= 0.88;
    let shift_warn = t.has_rpm && t.rpm_frac >= 0.82;
    let reversing = t.gear == -1 || t.forward_speed_mps < -0.5;

    let a_start = 130.0_f32.to_radians();
    let a_end = 356.0_f32.to_radians();
    let a_span = a_end - a_start;
    let angle_for = |frac: f32| a_start + a_span * frac.clamp(0.0, 1.0);

    egui::Area::new(egui::Id::new("larp vehicle speedo"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-28.0, -24.0))
        .interactable(false)
        .order(egui::Order::Background)
        .show(ctx, |ui| {
            let canvas_size = vec2(226.0, 206.0);
            let (rect, _) = ui.allocate_exact_size(canvas_size, Sense::hover());
            let p = ui.painter();

            let center = pos2(rect.min.x + 102.0, rect.min.y + 102.0);
            let r_outer = 84.0;
            let r_band_in = 73.0;
            let r_ticks_in = 69.0;
            let r_nums = 57.5;
            let r_hub = 23.0;

            p.circle_filled(center, r_outer + 8.0, rgba_f(14, 16, 22, alpha(0.28)));
            p.circle_filled(center, r_outer - 2.0, rgba_f(14, 16, 22, alpha(0.38)));

            let a_red = angle_for(redline_start_frac);
            let a_cur = angle_for(dial_frac);

            paint_arc_band(p, center, r_band_in, r_outer, a_start, a_red, 44, rgba_f(32, 34, 42, alpha(0.76)));
            paint_arc_band(
                p,
                center,
                r_band_in,
                r_outer,
                a_red,
                a_end,
                16,
                if redlining { hud_hot_pink } else { rgba_f(240, 68, 128, alpha(0.58)) },
            );

            if t.has_rpm && dial_frac > 0.005 {
                let sweep_normal_end = a_cur.min(a_red);
                if sweep_normal_end > a_start {
                    let a_mid = a_start + (a_red - a_start) * 0.65;
                    let seg1 = sweep_normal_end.min(a_mid);
                    paint_arc_band(p, center, r_band_in + 1.0, r_outer - 1.0, a_start, seg1, 28, rgba_f(232, 238, 244, alpha(0.88)));
                    if sweep_normal_end > a_mid {
                        paint_arc_band(p, center, r_band_in + 1.0, r_outer - 1.0, a_mid, sweep_normal_end, 18, hud_mint);
                    }
                }
                if a_cur > a_red {
                    paint_arc_band(p, center, r_band_in + 0.5, r_outer - 0.5, a_red, a_cur, 14, hud_hot_pink);
                }
            }

            paint_arc_stroke(p, center, r_outer + 0.8, a_start, a_end, 64, Stroke::new(2.0_f32, hud_outline));
            paint_arc_stroke(p, center, r_band_in, a_start, a_end, 56, Stroke::new(1.0_f32, rgba_f(16, 18, 24, alpha(0.80))));

            let total_half_steps = max_k * 2;
            for step in 0..=total_half_steps {
                let f = step as f32 / total_half_steps as f32;
                let a = angle_for(f);
                let (sin, cos) = a.sin_cos();
                let is_major = step % 2 == 0;
                let in_red = f >= redline_start_frac - 0.005;
                let lit = t.has_rpm && f <= dial_frac + 0.01;

                let tick_inner = if is_major { r_ticks_in } else { r_band_in + 2.0 };
                let tick_outer = r_outer - 0.5;
                let tick_w = if is_major { 1.8_f32 } else { 1.1_f32 };
                let tick_col = if in_red {
                    if lit || redlining { hud_white } else { hud_hot_pink }
                } else if lit {
                    hud_outline
                } else if is_major {
                    rgba_f(235, 239, 246, alpha(0.82))
                } else {
                    rgba_f(180, 188, 202, alpha(0.45))
                };
                p.line_segment(
                    [
                        pos2(center.x + cos * tick_inner, center.y + sin * tick_inner),
                        pos2(center.x + cos * tick_outer, center.y + sin * tick_outer),
                    ],
                    Stroke::new(tick_w, tick_col),
                );

                if is_major {
                    let k = step / 2;
                    let num_pos = pos2(center.x + cos * r_nums, center.y + sin * r_nums);
                    let num_col = if in_red {
                        hud_hot_pink
                    } else if lit {
                        hud_white
                    } else {
                        hud_muted
                    };
                    draw_outlined_text(
                        p,
                        num_pos,
                        Align2::CENTER_CENTER,
                        &k.to_string(),
                        FontId::proportional(11.0),
                        num_col,
                        rgba_f(12, 14, 18, alpha(0.85)),
                        0.9,
                    );
                }
            }

            if t.has_rpm {
                let (sin, cos) = a_cur.sin_cos();
                let (nx, ny) = (-sin, cos);
                let r_base = r_hub + 2.0;
                let r_tip = r_outer + 2.5;
                let w_base = 2.4;
                let w_tip = 0.7;

                let needle_quad = |dx: f32, dy: f32, inflate: f32| {
                    let wb = w_base + inflate;
                    let wt = w_tip + inflate * 0.5;
                    vec![
                        pos2(center.x + cos * r_base + nx * wb + dx, center.y + sin * r_base + ny * wb + dy),
                        pos2(center.x + cos * r_tip + nx * wt + dx, center.y + sin * r_tip + ny * wt + dy),
                        pos2(center.x + cos * r_tip - nx * wt + dx, center.y + sin * r_tip - ny * wt + dy),
                        pos2(center.x + cos * r_base - nx * wb + dx, center.y + sin * r_base - ny * wb + dy),
                    ]
                };
                p.add(egui::Shape::convex_polygon(needle_quad(0.0, 1.5, 0.9), rgba_f(10, 12, 16, alpha(0.85)), Stroke::NONE));
                let needle_col = if redlining { hud_pastel_pink } else { hud_white };
                p.add(egui::Shape::convex_polygon(needle_quad(0.0, 0.0, 0.0), needle_col, Stroke::NONE));
            }

            let r_pedal_arc = r_hub + 5.5;
            let thr_a0 = 58.0_f32.to_radians();
            let thr_a1 = -58.0_f32.to_radians();
            paint_arc_stroke(p, center, r_pedal_arc, thr_a1, thr_a0, 18, Stroke::new(2.5_f32, rgba_f(34, 36, 44, alpha(0.55))));
            if t.throttle > 0.01 {
                let a_fill = thr_a0 + (thr_a1 - thr_a0) * t.throttle.clamp(0.0, 1.0);
                paint_arc_stroke(p, center, r_pedal_arc, a_fill, thr_a0, 18, Stroke::new(2.8_f32, hud_mint));
            }
            let brk_a0 = 122.0_f32.to_radians();
            let brk_a1 = 238.0_f32.to_radians();
            paint_arc_stroke(p, center, r_pedal_arc, brk_a0, brk_a1, 18, Stroke::new(2.5_f32, rgba_f(34, 36, 44, alpha(0.55))));
            if t.brake > 0.01 {
                let a_fill = brk_a0 + (brk_a1 - brk_a0) * t.brake.clamp(0.0, 1.0);
                paint_arc_stroke(p, center, r_pedal_arc, brk_a0, a_fill, 18, Stroke::new(2.8_f32, hud_hot_pink));
            }

            let gear_ring_col = if reversing || redlining {
                hud_hot_pink
            } else if shift_warn {
                hud_pastel_pink
            } else {
                hud_mint
            };
            p.circle_filled(center, r_hub + 2.5, rgba_f(14, 16, 22, alpha(0.85)));
            p.circle_filled(center, r_hub, hud_medallion);
            p.circle_stroke(center, r_hub, Stroke::new(2.0_f32, hud_outline));
            p.circle_stroke(center, r_hub - 4.0, Stroke::new(2.0_f32, gear_ring_col));

            let gear_text = if t.has_gear {
                match t.gear {
                    -1 => "R".to_owned(),
                    0 => "N".to_owned(),
                    g => g.to_string(),
                }
            } else if reversing {
                "R".to_owned()
            } else {
                "D".to_owned()
            };
            let gear_text_col = if t.has_gear && t.gear == 0 { hud_muted } else { gear_ring_col };
            draw_outlined_text(
                p,
                center + vec2(0.0, 0.5),
                Align2::CENTER_CENTER,
                &gear_text,
                FontId::proportional(21.0),
                gear_text_col,
                hud_outline,
                1.2,
            );

            let draw_badge = |pos: Pos2, label: &str, active: bool, active_col: Color32| {
                let b_rect = Rect::from_center_size(pos, vec2(24.0, 12.5));
                let fill = if active {
                    active_col.gamma_multiply(0.28)
                } else {
                    rgba_f(22, 24, 30, alpha(0.52))
                };
                let stroke_col = if active { active_col } else { rgba_f(160, 168, 182, alpha(0.32)) };
                let text_col = if active { active_col } else { rgba_f(168, 176, 190, alpha(0.42)) };
                p.rect_filled(b_rect, 3.0, fill);
                p.rect_stroke(b_rect, 3.0, Stroke::new(1.0_f32, stroke_col), StrokeKind::Inside);
                p.text(b_rect.center(), Align2::CENTER_CENTER, label, FontId::monospace(8.0), text_col);
            };
            draw_badge(center + vec2(-42.5, -7.5), "HB", t.handbrake, hud_hot_pink);
            draw_badge(center + vec2(-42.5, 8.5), "BRK", t.brake > 0.05, hud_pastel_pink);

            let unit_pos = pos2(rect.max.x - 10.0, center.y + 12.0);
            let unit_label = if reversing { format!("REV · {unit}") } else { unit.to_owned() };
            draw_outlined_text(
                p,
                unit_pos,
                Align2::RIGHT_CENTER,
                &unit_label,
                FontId::proportional(11.5),
                if reversing { hud_hot_pink } else { hud_muted },
                hud_outline,
                1.0,
            );

            let d0 = (speed_disp / 100) % 10;
            let d1 = (speed_disp / 10) % 10;
            let d2 = speed_disp % 10;
            let digits = [(d0, speed_disp >= 100), (d1, speed_disp >= 10), (d2, true)];
            let digit_font = FontId::monospace(44.0);
            let digit_step = 28.0;
            let base_x = rect.max.x - 22.0;
            let speed_y = center.y + 49.0;
            for (i, (val, active)) in digits.into_iter().enumerate() {
                let x = base_x - (2 - i) as f32 * digit_step;
                let col = if active { hud_white } else { hud_white_dim };
                let out = if active { hud_outline } else { rgba_f(14, 16, 22, alpha(0.42)) };
                draw_outlined_text(
                    p,
                    pos2(x, speed_y),
                    Align2::CENTER_CENTER,
                    &val.to_string(),
                    digit_font.clone(),
                    col,
                    out,
                    1.8,
                );
            }

            let hp_rect = Rect::from_min_size(pos2(rect.min.x + 16.0, rect.max.y - 16.0), vec2(74.0, 7.5));
            let hp_frac = t.health_frac.clamp(0.0, 1.0);
            let hp_fill_col = if hp_frac >= 0.35 { hud_pastel_pink } else { hud_hot_pink };
            p.rect_filled(hp_rect, 1.0, rgba_f(92, 72, 84, alpha(0.72)));
            let fill_w = hp_rect.width() * hp_frac;
            if fill_w > 1.0 {
                p.rect_filled(Rect::from_min_size(hp_rect.min, vec2(fill_w, hp_rect.height())), 1.0, hp_fill_col);
                if hp_frac < 0.995 {
                    let pip_x = hp_rect.min.x + fill_w;
                    p.line_segment(
                        [pos2(pip_x, hp_rect.min.y), pos2(pip_x, hp_rect.max.y)],
                        Stroke::new(1.5_f32, hud_white),
                    );
                }
            }
            p.rect_stroke(hp_rect, 1.0, Stroke::new(1.6_f32, hud_outline), StrokeKind::Outside);

            if t.has_rpm {
                let rpm_label = format!("{} RPM", t.rpm.round() as u32);
                let rpm_col = if redlining { hud_hot_pink } else { hud_muted };
                draw_outlined_text(
                    p,
                    pos2(hp_rect.min.x, hp_rect.min.y - 4.0),
                    Align2::LEFT_BOTTOM,
                    &rpm_label,
                    FontId::monospace(9.5),
                    rpm_col,
                    hud_outline,
                    0.9,
                );
            }

            if t.has_rpm && !t.engine_on {
                draw_outlined_text(
                    p,
                    center + vec2(0.0, -r_hub - 12.0),
                    Align2::CENTER_CENTER,
                    "ENGINE OFF",
                    FontId::monospace(8.5),
                    hud_mint_soft,
                    hud_outline,
                    0.8,
                );
            }
        });
}

// ============================================================================
// Tab 1: Trainer (Player, Vehicles, Weapons, Wardrobe, World, Camera/Free-Cam)
// ============================================================================

fn cheat_description(cheat: super::feed::Cheat) -> &'static str {
    use super::feed::Cheat;
    match cheat {
        Cheat::Heal => "Refills the player's health to full immediately.",
        Cheat::ClearWanted => "Clears all active wanted stars immediately.",
        Cheat::WantedUp => "Raises the current wanted level by one star.",
        Cheat::WantedDown => "Lowers the current wanted level by one star.",
        Cheat::NeverWanted(_) => "Continuously clears wanted level while enabled so police never pursue you.",
        Cheat::RepairVehicle => "Restores the current vehicle's body, panels, and engine health.",
        Cheat::VehicleGodMode(_) => "Continuously repairs your current vehicle on every tick while driving.",
        Cheat::FlipVehicle => "Levels an overturned vehicle upright and clears any frozen state.",
        Cheat::DeleteVehicle => "Removes your current vehicle (or the last vehicle you spawned).",
        Cheat::WarpIntoLastVehicle => "Warps the player directly into the driver seat of the last spawned vehicle.",
        Cheat::NextWeather => "Cycles the world to the next weather type.",
        Cheat::SetWeather { .. } => "Switches the world immediately to the chosen weather type (with optional lock).",
        Cheat::SetHour(_) | Cheat::SetTime { .. } => "Sets the in-game clock to the chosen time of day.",
        Cheat::FreezeTime(_) => "Pauses or resumes the in-game time-of-day clock.",
        Cheat::SpawnVehicle { .. } => "Spawns any vehicle from the game's live catalog on the ground with active physics, optionally seating you inside.",
        Cheat::GiveWeapon { .. } => "Grants any weapon from the game's live weapon catalog with full ammo (when applicable), optionally equipping it straight into your hand.",
        Cheat::AddCash => "Grants ~$100,000 through the game's reward transaction.",
        Cheat::GodMode(_) => "Continuously refills player health while enabled.",
        Cheat::InfiniteAmmo(_) => "Continuously refills the active clip and reserve ammo for equipped firearms, throwables, and mounted vehicle weapons.",
        Cheat::InfiniteStamina(_) => "Continuously pins player sprint and motion stamina so it never drains.",
        Cheat::TeleportWaypoint => "Teleports your active vehicle (or player ped) directly to your GPS map waypoint with ground-height lookup.",
        Cheat::SetTimeScale(_) => "Changes global simulation speed from 0.1x slow-motion up to 3.0x fast-forward.",
        Cheat::SetGravity(_) => "Changes global world Z-gravity across physics, vehicles, peds, jump arcs, and cloth (default -9.8 m/s²).",
        Cheat::RevealMap(_) => "Instantly reveals the entire pause map and minimap by disabling Fog-of-War compositing live.",
        Cheat::FreeCam(_) => "Detaches the camera via the per-frame camera hook. Close F4/Ins for direct mouse aim + WASD. E/Space up, Q/Ctrl down, Shift 4x, Alt 0.2x.",
        Cheat::TeleportToFreeCam => "Warps your current vehicle (or player ped) straight to the current Free-Cam world position.",
        Cheat::RefreshTunables => "Scans all Live Tunable Manager groups and their RAGE parStructure fields from memory.",
        Cheat::ApplyTunableEdit => "Applies queued live tunable edits directly into the game's registered tuning objects.",
        Cheat::EquipClothing { .. } => "Streams (if needed) and equips an outfit or individual clothing item live on your active character.",
        Cheat::RemoveClothing { .. } => "Removes the selected outfit or clothing item from your active character.",
        Cheat::RefreshCatalogs => "Re-scans the game's live vehicle, weapon, weather, and active character wardrobe catalogs.",
    }
}

const CHEAT_HOURS: [(u8, &str); 4] = [(6, "06:00"), (12, "12:00"), (18, "18:00"), (0, "00:00")];
const CHEAT_TIME_SCALES: [(f32, &str); 4] = [(0.25, "0.25x"), (0.5, "0.5x"), (1.0, "1.0x"), (2.0, "2.0x")];
const CHEAT_FOV_PRESETS: [(f32, &str); 4] = [(55.0, "55°"), (70.0, "70°"), (85.0, "85°"), (100.0, "100°")];
const CHEAT_GRAVITY_PRESETS: [(f32, &str); 6] = [
    (-9.8, "Normal"),
    (-1.62, "Moon"),
    (-3.5, "Low"),
    (0.0, "Zero-G"),
    (-20.0, "Heavy"),
    (9.8, "Reverse"),
];

fn cheats_tab(ui: &mut egui::Ui, state: &mut MenuState, inspector: &mut InspectorInfo) {
    use super::feed::{Cheat, Outcome};
    let cheats = super::feed::cheats();
    let Some(each) = cheats.each.as_ref() else {
        note(ui, "Verifying game functions once loaded...", AMBER);
        return;
    };
    let allowed_of = |c: Cheat| each.iter().find(|e| e.0 == c.kind()).map_or(Err("Not checked.".to_owned()), |e| e.1.clone());

    let vehicles = super::feed::vehicles();
    let weapons = super::feed::weapons();
    let weather_cat = super::feed::weathers();
    let clothing_cat = super::feed::clothing();

    if !state.cheats_catalog_requested
        && (vehicles.is_empty()
            || weapons.is_empty()
            || weather_cat.entries.is_empty()
            || (clothing_cat.outfits.is_empty() && clothing_cat.items.is_empty()))
        && allowed_of(Cheat::RefreshCatalogs).is_ok()
    {
        state.cheats_catalog_requested = true;
        super::feed::request_cheat(Cheat::RefreshCatalogs);
    }

    if let Some((_, outcome, what, at)) = cheats.done.last()
        && at.elapsed().as_secs_f32() < 18.0
    {
        let col = match outcome {
            Outcome::Waiting => AMBER,
            Outcome::Refused => BAD,
            Outcome::Applied => TEAL,
        };
        note(ui, what, col);
        ui.add_space(2.0);
    }

    // 1. Player & Wanted
    section_label(ui, "Player & Wanted");

    let god_ok = allowed_of(Cheat::GodMode(false)).is_ok();
    let mut god = super::feed::god_mode();
    if glass_row(ui, state, "cheat.god", "God mode", Some(("Continuously refills player health", DIM)), None, god, |ui| {
        ui.add_enabled_ui(god_ok, |ui| {
            if vice_toggle(ui, &mut god).changed() {
                super::feed::request_cheat(Cheat::GodMode(god));
            }
        });
    }) {
        *inspector = InspectorInfo { title: "God Mode".to_owned(), body: cheat_description(Cheat::GodMode(false)).to_owned() };
    }

    let nw_ok = allowed_of(Cheat::NeverWanted(false)).is_ok();
    let mut never_wanted = super::feed::never_wanted();
    if glass_row(ui, state, "cheat.never_wanted", "Never wanted", Some(("Keeps police wanted level at 0", DIM)), None, never_wanted, |ui| {
        ui.add_enabled_ui(nw_ok, |ui| {
            if vice_toggle(ui, &mut never_wanted).changed() {
                super::feed::request_cheat(Cheat::NeverWanted(never_wanted));
            }
        });
    }) {
        *inspector = InspectorInfo { title: "Never Wanted".to_owned(), body: cheat_description(Cheat::NeverWanted(false)).to_owned() };
    }

    let ammo_ok = allowed_of(Cheat::InfiniteAmmo(false)).is_ok();
    let mut inf_ammo = super::feed::infinite_ammo();
    if glass_row(ui, state, "cheat.inf_ammo", "Infinite ammo", Some(("Bottomless clip & reserve (on-foot + vehicle)", DIM)), None, inf_ammo, |ui| {
        ui.add_enabled_ui(ammo_ok, |ui| {
            if vice_toggle(ui, &mut inf_ammo).changed() {
                super::feed::request_cheat(Cheat::InfiniteAmmo(inf_ammo));
            }
        });
    }) {
        *inspector = InspectorInfo { title: "Infinite Ammo".to_owned(), body: cheat_description(Cheat::InfiniteAmmo(false)).to_owned() };
    }

    let stam_ok = allowed_of(Cheat::InfiniteStamina(false)).is_ok();
    let mut inf_stamina = super::feed::infinite_stamina();
    if glass_row(ui, state, "cheat.inf_stamina", "Infinite stamina", Some(("Pins player sprint & motion stamina", DIM)), None, inf_stamina, |ui| {
        ui.add_enabled_ui(stam_ok, |ui| {
            if vice_toggle(ui, &mut inf_stamina).changed() {
                super::feed::request_cheat(Cheat::InfiniteStamina(inf_stamina));
            }
        });
    }) {
        *inspector = InspectorInfo { title: "Infinite Stamina".to_owned(), body: cheat_description(Cheat::InfiniteStamina(false)).to_owned() };
    }

    let wp_ok = allowed_of(Cheat::TeleportWaypoint).is_ok();
    if glass_row(ui, state, "cheat.tp_waypoint", "Map waypoint", Some(("Teleports vehicle or ped to GPS marker", DIM)), None, false, |ui| {
        if chip_button(ui, "Teleport", wp_ok, wp_ok).clicked() {
            super::feed::request_cheat(Cheat::TeleportWaypoint);
        }
    }) {
        *inspector = InspectorInfo { title: "Teleport to Map Waypoint".to_owned(), body: cheat_description(Cheat::TeleportWaypoint).to_owned() };
    }

    let heal_ok = allowed_of(Cheat::Heal).is_ok();
    let cash_ok = allowed_of(Cheat::AddCash).is_ok();
    let clear_ok = allowed_of(Cheat::ClearWanted).is_ok();
    let up_ok = allowed_of(Cheat::WantedUp).is_ok();
    let down_ok = allowed_of(Cheat::WantedDown).is_ok();
    if glass_row(ui, state, "cheat.quick_player", "Quick actions", None, None, false, |ui| {
        if chip_button(ui, "+1 ★", false, up_ok).clicked() {
            super::feed::request_cheat(Cheat::WantedUp);
        }
        if chip_button(ui, "-1 ★", false, down_ok).clicked() {
            super::feed::request_cheat(Cheat::WantedDown);
        }
        if chip_button(ui, "Clear ★", false, clear_ok).clicked() {
            super::feed::request_cheat(Cheat::ClearWanted);
        }
        if chip_button(ui, "+$100K", false, cash_ok).clicked() {
            super::feed::request_cheat(Cheat::AddCash);
        }
        if chip_button(ui, "Heal", false, heal_ok).clicked() {
            super::feed::request_cheat(Cheat::Heal);
        }
    }) {
        *inspector = InspectorInfo {
            title: "Quick Player Actions".to_owned(),
            body: "Instantly refill health, add $100,000, or adjust your wanted level.".to_owned(),
        };
    }

    // 2. Vehicle Spawner
    section_label(ui, &format!("Vehicle Spawner ({})", vehicles.len()));

    let spawn_ok = allowed_of(Cheat::SpawnVehicle { hash: 0, warp_in: false }).is_ok();
    let mut veh_classes: Vec<String> = Vec::new();
    for v in &vehicles {
        if !v.class_name.is_empty() && !veh_classes.contains(&v.class_name) {
            veh_classes.push(v.class_name.clone());
        }
    }
    veh_classes.sort();

    let needle = state.veh_search.trim().to_ascii_lowercase();
    let filtered_vehicles: Vec<&super::feed::VehicleEntry> = vehicles
        .iter()
        .filter(|v| {
            let class_ok = state.veh_class.is_empty() || v.class_name == state.veh_class;
            let text_ok = needle.is_empty()
                || v.display_label().to_ascii_lowercase().contains(&needle)
                || v.class_name.to_ascii_lowercase().contains(&needle);
            class_ok && text_ok
        })
        .collect();

    if (state.veh_selected_hash == 0 || !filtered_vehicles.iter().any(|v| v.hash == state.veh_selected_hash))
        && let Some(first) = filtered_vehicles.first()
    {
        state.veh_selected_hash = first.hash;
    }
    let selected_veh_label = filtered_vehicles
        .iter()
        .find(|v| v.hash == state.veh_selected_hash)
        .map(|v| format!("{}  [{}]", v.display_label(), v.class_name))
        .unwrap_or_else(|| {
            if vehicles.is_empty() {
                "Waiting for game catalog...".to_owned()
            } else {
                "No matching vehicles".to_owned()
            }
        });

    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            ui.horizontal(|ui| {
                let search_w = (ui.available_width() - 146.0).max(110.0);
                ui.add(egui::TextEdit::singleline(&mut state.veh_search).hint_text("Search vehicle...").desired_width(search_w));
                let cls_text = if state.veh_class.is_empty() { "All classes" } else { state.veh_class.as_str() };
                egui::ComboBox::from_id_salt("cheat veh class")
                    .selected_text(RichText::new(cls_text).size(11.0).color(TEXT))
                    .width(134.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(state.veh_class.is_empty(), "All classes").clicked() {
                            state.veh_class.clear();
                        }
                        for cls in &veh_classes {
                            if ui.selectable_label(state.veh_class == *cls, cls).clicked() {
                                state.veh_class = cls.clone();
                            }
                        }
                    });
            });

            let combo_w = (ui.available_width() - 4.0).max(160.0);
            egui::ComboBox::from_id_salt("cheat veh select")
                .selected_text(RichText::new(&selected_veh_label).size(11.5).strong().color(TEXT))
                .width(combo_w)
                .height(260.0)
                .show_ui(ui, |ui| {
                    for v in &filtered_vehicles {
                        let label = format!("{}  ·  {}", v.display_label(), v.class_name);
                        if ui.selectable_label(state.veh_selected_hash == v.hash, label).clicked() {
                            state.veh_selected_hash = v.hash;
                        }
                    }
                });

            ui.horizontal(|ui| {
                vice_toggle(ui, &mut state.veh_spawn_inside);
                ui.label(RichText::new("Spawn in vehicle").size(11.5).color(if state.veh_spawn_inside { TEXT } else { DIM }));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_spawn = spawn_ok && state.veh_selected_hash != 0;
                    if chip_button(ui, "Spawn Vehicle", can_spawn, can_spawn).clicked() {
                        super::feed::request_cheat(Cheat::SpawnVehicle {
                            hash: state.veh_selected_hash,
                            warp_in: state.veh_spawn_inside,
                        });
                    }
                    if chip_button(ui, "Refresh", false, allowed_of(Cheat::RefreshCatalogs).is_ok()).clicked() {
                        super::feed::request_cheat(Cheat::RefreshCatalogs);
                    }
                });
            });
        });

    let vgod_ok = allowed_of(Cheat::VehicleGodMode(false)).is_ok();
    let mut vgod = super::feed::vehicle_god_mode();
    if glass_row(ui, state, "cheat.veh_god", "Vehicle god mode", Some(("Continuously repairs your active vehicle", DIM)), None, vgod, |ui| {
        ui.add_enabled_ui(vgod_ok, |ui| {
            if vice_toggle(ui, &mut vgod).changed() {
                super::feed::request_cheat(Cheat::VehicleGodMode(vgod));
            }
        });
    }) {
        *inspector = InspectorInfo { title: "Vehicle God Mode".to_owned(), body: cheat_description(Cheat::VehicleGodMode(false)).to_owned() };
    }

    let rep_ok = allowed_of(Cheat::RepairVehicle).is_ok();
    let flip_ok = allowed_of(Cheat::FlipVehicle).is_ok();
    let warp_ok = allowed_of(Cheat::WarpIntoLastVehicle).is_ok();
    let del_ok = allowed_of(Cheat::DeleteVehicle).is_ok();
    if glass_row(ui, state, "cheat.veh_utils", "Vehicle actions", None, None, false, |ui| {
        if chip_button(ui, "Delete", false, del_ok).clicked() {
            super::feed::request_cheat(Cheat::DeleteVehicle);
        }
        if chip_button(ui, "Enter Last", false, warp_ok).clicked() {
            super::feed::request_cheat(Cheat::WarpIntoLastVehicle);
        }
        if chip_button(ui, "Flip", false, flip_ok).clicked() {
            super::feed::request_cheat(Cheat::FlipVehicle);
        }
        if chip_button(ui, "Repair", false, rep_ok).clicked() {
            super::feed::request_cheat(Cheat::RepairVehicle);
        }
    }) {
        *inspector = InspectorInfo {
            title: "Vehicle Actions".to_owned(),
            body: "Repair damage, flip an overturned car upright, jump back into your last spawned car, or delete it.".to_owned(),
        };
    }

    // 3. Give Weapons
    section_label(ui, &format!("Give Weapons ({})", weapons.len()));

    let give_weap_ok = allowed_of(Cheat::GiveWeapon { hash: 0, equip: false }).is_ok();
    let mut weap_cats: Vec<String> = Vec::new();
    for w in &weapons {
        if !w.category.is_empty() && !weap_cats.contains(&w.category) {
            weap_cats.push(w.category.clone());
        }
    }
    weap_cats.sort();
    if !state.weap_category.is_empty() && !weap_cats.iter().any(|c| c == &state.weap_category) {
        state.weap_category.clear();
    }

    let weap_needle = state.weap_search.trim().to_ascii_lowercase();
    let filtered_weapons: Vec<&super::feed::WeaponEntry> = weapons
        .iter()
        .filter(|w| {
            let cat_ok = state.weap_category.is_empty() || w.category == state.weap_category;
            let text_ok = weap_needle.is_empty()
                || w.name.to_ascii_lowercase().contains(&weap_needle)
                || w.category.to_ascii_lowercase().contains(&weap_needle);
            cat_ok && text_ok
        })
        .collect();

    if (state.weap_selected_hash == 0 || !filtered_weapons.iter().any(|w| w.hash == state.weap_selected_hash))
        && let Some(first) = filtered_weapons.first()
    {
        state.weap_selected_hash = first.hash;
    }
    let selected_weap_label = filtered_weapons
        .iter()
        .find(|w| w.hash == state.weap_selected_hash)
        .map(|w| format!("{}  [{}]", w.name, w.category))
        .unwrap_or_else(|| {
            if weapons.is_empty() {
                "Waiting for game weapon catalog...".to_owned()
            } else {
                "No matching weapons".to_owned()
            }
        });

    let weap_frame = egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            ui.horizontal(|ui| {
                let search_w = (ui.available_width() - 146.0).max(110.0);
                ui.add(egui::TextEdit::singleline(&mut state.weap_search).hint_text("Search weapon...").desired_width(search_w));
                let cat_text = if state.weap_category.is_empty() { "All categories" } else { state.weap_category.as_str() };
                egui::ComboBox::from_id_salt("cheat weap cat")
                    .selected_text(RichText::new(cat_text).size(11.0).color(TEXT))
                    .width(134.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(state.weap_category.is_empty(), "All categories").clicked() {
                            state.weap_category.clear();
                        }
                        for cat in &weap_cats {
                            if ui.selectable_label(state.weap_category == *cat, cat).clicked() {
                                state.weap_category = cat.clone();
                            }
                        }
                    });
            });

            let combo_w = (ui.available_width() - 4.0).max(160.0);
            egui::ComboBox::from_id_salt("cheat weap select")
                .selected_text(RichText::new(&selected_weap_label).size(11.5).strong().color(TEXT))
                .width(combo_w)
                .height(260.0)
                .show_ui(ui, |ui| {
                    for w in &filtered_weapons {
                        let label = format!("{}  ·  {}", w.name, w.category);
                        if ui.selectable_label(state.weap_selected_hash == w.hash, label).clicked() {
                            state.weap_selected_hash = w.hash;
                        }
                    }
                });

            ui.horizontal(|ui| {
                vice_toggle(ui, &mut state.weap_equip_in_hand);
                ui.label(RichText::new("Equip in hand").size(11.5).color(if state.weap_equip_in_hand { TEXT } else { DIM }));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_give = give_weap_ok && state.weap_selected_hash != 0;
                    if chip_button(ui, "Give Weapon", can_give, can_give).clicked() {
                        super::feed::request_cheat(Cheat::GiveWeapon {
                            hash: state.weap_selected_hash,
                            equip: state.weap_equip_in_hand,
                        });
                    }
                });
            });
        });
    if weap_frame.response.hovered() {
        *inspector = InspectorInfo {
            title: "Give Weapons".to_owned(),
            body: cheat_description(Cheat::GiveWeapon { hash: 0, equip: false }).to_owned(),
        };
    }

    // 4. Wardrobe
    let wardrobe_title = if clothing_cat.character_label.is_empty() {
        "Wardrobe · Live Clothing".to_owned()
    } else {
        format!("Wardrobe · {} ({} outfits · {} items)", clothing_cat.character_label, clothing_cat.outfits.len(), clothing_cat.items.len())
    };
    section_label(ui, &wardrobe_title);

    let equip_ok = allowed_of(Cheat::EquipClothing { hash: 0, is_outfit: false }).is_ok();
    let remove_ok = allowed_of(Cheat::RemoveClothing { hash: 0, is_outfit: false }).is_ok();

    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            ui.horizontal(|ui| {
                if chip_button(ui, &format!("Outfits ({})", clothing_cat.outfits.len()), !state.wardrobe_mode_items, true).clicked() {
                    state.wardrobe_mode_items = false;
                }
                if chip_button(ui, &format!("Items ({})", clothing_cat.items.len()), state.wardrobe_mode_items, true).clicked() {
                    state.wardrobe_mode_items = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if chip_button(ui, "Refresh", false, allowed_of(Cheat::RefreshCatalogs).is_ok()).clicked() {
                        super::feed::request_cheat(Cheat::RefreshCatalogs);
                    }
                });
            });

            ui.horizontal(|ui| {
                let search_w = if state.wardrobe_mode_items {
                    (ui.available_width() - 142.0).max(100.0)
                } else {
                    (ui.available_width() - 4.0).max(140.0)
                };
                ui.add(
                    egui::TextEdit::singleline(&mut state.wardrobe_search)
                        .hint_text(if state.wardrobe_mode_items { "Search clothing..." } else { "Search outfits..." })
                        .desired_width(search_w),
                );
                if state.wardrobe_mode_items {
                    if !state.wardrobe_category.is_empty() && !clothing_cat.categories.iter().any(|c| c == &state.wardrobe_category) {
                        state.wardrobe_category.clear();
                    }
                    let cat_text = if state.wardrobe_category.is_empty() { "All categories" } else { state.wardrobe_category.as_str() };
                    egui::ComboBox::from_id_salt("cheat wardrobe cat")
                        .selected_text(RichText::new(cat_text).size(11.0).color(TEXT))
                        .width(136.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(state.wardrobe_category.is_empty(), "All categories").clicked() {
                                state.wardrobe_category.clear();
                            }
                            for cat in &clothing_cat.categories {
                                if ui.selectable_label(state.wardrobe_category == *cat, cat).clicked() {
                                    state.wardrobe_category = cat.clone();
                                }
                            }
                        });
                }
            });

            let w_needle = state.wardrobe_search.trim().to_ascii_lowercase();
            let list: Vec<&super::feed::ClothingEntry> = if !state.wardrobe_mode_items {
                clothing_cat
                    .outfits
                    .iter()
                    .filter(|e| w_needle.is_empty() || e.name.to_ascii_lowercase().contains(&w_needle))
                    .collect()
            } else {
                clothing_cat
                    .items
                    .iter()
                    .filter(|e| {
                        let cat_ok = state.wardrobe_category.is_empty() || e.category == state.wardrobe_category;
                        let text_ok = w_needle.is_empty()
                            || e.name.to_ascii_lowercase().contains(&w_needle)
                            || e.category.to_ascii_lowercase().contains(&w_needle);
                        cat_ok && text_ok
                    })
                    .collect()
            };

            let selected_hash = if !state.wardrobe_mode_items {
                &mut state.wardrobe_selected_outfit
            } else {
                &mut state.wardrobe_selected_item
            };
            if (*selected_hash == 0 || !list.iter().any(|e| e.hash == *selected_hash))
                && let Some(first) = list.first()
            {
                *selected_hash = first.hash;
            }
            let cur_pos = list.iter().position(|e| e.hash == *selected_hash);
            let sel_label = cur_pos
                .and_then(|i| list.get(i))
                .map(|e| if state.wardrobe_mode_items { format!("{}  [{}]", e.name, e.category) } else { e.name.clone() })
                .unwrap_or_else(|| "Load into world & press Refresh".to_owned());

            let combo_w = (ui.available_width() - 4.0).max(160.0);
            let is_outfit = !state.wardrobe_mode_items;
            egui::ComboBox::from_id_salt(("cheat wardrobe select", is_outfit))
                .selected_text(RichText::new(&sel_label).size(11.5).strong().color(TEXT))
                .width(combo_w)
                .height(240.0)
                .show_ui(ui, |ui| {
                    for e in list.iter().take(400) {
                        let label = if is_outfit { e.name.clone() } else { format!("{}  ·  {}", e.name, e.category) };
                        if ui.selectable_label(*selected_hash == e.hash, label).clicked() {
                            *selected_hash = e.hash;
                            if equip_ok {
                                super::feed::request_cheat(Cheat::EquipClothing { hash: e.hash, is_outfit });
                            }
                        }
                    }
                });

            ui.horizontal(|ui| {
                let has_items = !list.is_empty();
                if chip_button(ui, "< Prev", false, equip_ok && has_items).clicked()
                    && let Some(pos) = cur_pos
                {
                    let next_idx = if pos == 0 { list.len() - 1 } else { pos - 1 };
                    let h = list[next_idx].hash;
                    *selected_hash = h;
                    super::feed::request_cheat(Cheat::EquipClothing { hash: h, is_outfit });
                }
                if chip_button(ui, "Next >", false, equip_ok && has_items).clicked()
                    && let Some(pos) = cur_pos
                {
                    let next_idx = (pos + 1) % list.len();
                    let h = list[next_idx].hash;
                    *selected_hash = h;
                    super::feed::request_cheat(Cheat::EquipClothing { hash: h, is_outfit });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let h = *selected_hash;
                    if chip_button(ui, "Equip", h != 0 && equip_ok, h != 0 && equip_ok).clicked() {
                        super::feed::request_cheat(Cheat::EquipClothing { hash: h, is_outfit });
                    }
                    if chip_button(ui, "Remove", false, h != 0 && remove_ok).clicked() {
                        super::feed::request_cheat(Cheat::RemoveClothing { hash: h, is_outfit });
                    }
                });
            });
        });

    // 5. World, Weather, Time & Physics
    section_label(ui, "World · Weather, Time & Physics");

    let set_weather_ok = allowed_of(Cheat::SetWeather { index: 0, lock: false }).is_ok();
    let next_weather_ok = allowed_of(Cheat::NextWeather).is_ok();
    let active_weather_name = weather_cat
        .entries
        .iter()
        .find(|w| w.index == weather_cat.current_to)
        .or_else(|| weather_cat.entries.iter().find(|w| w.index == weather_cat.current_from))
        .map(|w| w.name.clone())
        .unwrap_or_else(|| {
            if weather_cat.entries.is_empty() {
                "Waiting for weather table...".to_owned()
            } else {
                format!("Weather #{}", weather_cat.current_to)
            }
        });

    let mut weather_lock = state.weather_lock;
    if glass_row(
        ui,
        state,
        "cheat.weather_dd",
        "Weather",
        Some((if weather_cat.locked { "Locked" } else { "Instant change" }, if weather_cat.locked { ROSE_TEXT } else { DIM })),
        None,
        weather_cat.locked,
        |ui| {
            if chip_button(ui, "Next", false, next_weather_ok).clicked() {
                super::feed::request_cheat(Cheat::NextWeather);
            }
            egui::ComboBox::from_id_salt("cheat weather select")
                .selected_text(RichText::new(&active_weather_name).size(11.5).strong().color(TEXT))
                .width(156.0)
                .height(240.0)
                .show_ui(ui, |ui| {
                    for w in &weather_cat.entries {
                        let sel = w.index == weather_cat.current_to;
                        if ui.selectable_label(sel, &w.name).clicked() && set_weather_ok {
                            super::feed::request_cheat(Cheat::SetWeather { index: w.index, lock: weather_lock });
                        }
                    }
                });
        },
    ) {
        *inspector = InspectorInfo {
            title: "Weather Control".to_owned(),
            body: cheat_description(Cheat::SetWeather { index: 0, lock: false }).to_owned(),
        };
    }

    if glass_row(ui, state, "cheat.weather_lock", "Lock weather", Some(("Prevents dynamic weather transitions", DIM)), None, weather_lock, |ui| {
        ui.add_enabled_ui(set_weather_ok, |ui| {
            if vice_toggle(ui, &mut weather_lock).changed() && !weather_cat.entries.is_empty() {
                super::feed::request_cheat(Cheat::SetWeather { index: weather_cat.current_to, lock: weather_lock });
            }
        });
    }) {
        *inspector = InspectorInfo {
            title: "Lock Weather".to_owned(),
            body: "Locks the active weather so the game does not cycle away from your chosen preset.".to_owned(),
        };
    }
    state.weather_lock = weather_lock;

    let freeze_ok = allowed_of(Cheat::FreezeTime(false)).is_ok();
    let mut frozen = super::feed::freeze_time();
    if glass_row(ui, state, "cheat.freeze_time", "Freeze time", Some(("Pauses the in-game clock", DIM)), None, frozen, |ui| {
        ui.add_enabled_ui(freeze_ok, |ui| {
            if vice_toggle(ui, &mut frozen).changed() {
                super::feed::request_cheat(Cheat::FreezeTime(frozen));
            }
        });
    }) {
        *inspector = InspectorInfo { title: "Freeze Time".to_owned(), body: cheat_description(Cheat::FreezeTime(false)).to_owned() };
    }

    let time_ok = allowed_of(Cheat::SetHour(0)).is_ok();
    let mut clock_hour = state.clock_hour;
    let mut clock_minute = state.clock_minute;
    if glass_row(ui, state, "cheat.time", "Time presets", None, None, false, |ui| {
        for (hour, text) in CHEAT_HOURS.into_iter().rev() {
            if chip_button(ui, text, false, time_ok).clicked() {
                clock_hour = hour;
                clock_minute = 0;
                super::feed::request_cheat(Cheat::SetHour(hour));
            }
        }
    }) {
        *inspector = InspectorInfo { title: "Time of Day".to_owned(), body: cheat_description(Cheat::SetHour(0)).to_owned() };
    }

    let exact_time_label = format!("Custom clock  {:02}:{:02}", clock_hour, clock_minute);
    if glass_row(ui, state, "cheat.exact_time", &exact_time_label, None, None, false, |ui| {
        if chip_button(ui, "Set", false, time_ok).clicked() {
            super::feed::request_cheat(Cheat::SetTime { hour: clock_hour, minute: clock_minute });
        }
        let mut h_f = f32::from(clock_hour);
        if vice_slider(ui, &mut h_f, 0.0, 23.0).changed() {
            clock_hour = h_f.round() as u8;
        }
    }) {
        *inspector = InspectorInfo {
            title: "Custom Clock".to_owned(),
            body: "Drag to choose any hour (00:00-23:00) and press Set to jump immediately.".to_owned(),
        };
    }
    state.clock_hour = clock_hour;
    state.clock_minute = clock_minute;

    let ts_ok = allowed_of(Cheat::SetTimeScale(0)).is_ok();
    let live_scale = super::feed::time_scale();
    let ts_sub = format!("Active: {live_scale:.2}x");
    let ts_non_default = (live_scale - 1.0).abs() > 0.02;
    let mut ts_slider = state.time_scale_slider;
    if glass_row(ui, state, "cheat.time_scale", "Time scale", Some((&ts_sub, if ts_non_default { ROSE_TEXT } else { DIM })), None, ts_non_default, |ui| {
        for (scale, text) in CHEAT_TIME_SCALES.into_iter().rev() {
            let is_cur = (live_scale - scale).abs() < 0.03;
            if chip_button(ui, text, is_cur, ts_ok).clicked() {
                ts_slider = scale;
                super::feed::request_cheat(Cheat::SetTimeScale(scale.to_bits()));
            }
        }
    }) {
        *inspector = InspectorInfo { title: "Time Scale".to_owned(), body: cheat_description(Cheat::SetTimeScale(0)).to_owned() };
    }

    let ts_custom_label = format!("Custom speed  {ts_slider:.2}x");
    if glass_row(ui, state, "cheat.time_scale_custom", &ts_custom_label, None, None, false, |ui| {
        if chip_button(ui, "Set", false, ts_ok).clicked() {
            super::feed::request_cheat(Cheat::SetTimeScale(ts_slider.to_bits()));
        }
        if vice_slider(ui, &mut ts_slider, 0.1, 3.0).changed() {
            ts_slider = (ts_slider * 20.0).round() / 20.0;
        }
    }) {
        *inspector = InspectorInfo {
            title: "Custom Simulation Speed".to_owned(),
            body: "Drag between 0.10x (slow-motion) and 3.00x (fast-forward) and press Set.".to_owned(),
        };
    }
    state.time_scale_slider = ts_slider;

    let grav_ok = allowed_of(Cheat::SetGravity(0)).is_ok();
    let live_grav = super::feed::gravity();
    let grav_non_default = (live_grav - (-9.8)).abs() > 0.05;
    let grav_frame = egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, if grav_non_default { ROSE_BORDER } else { BORDER_SUBTLE }))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("World gravity").size(12.0).strong().color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{live_grav:+.2} m/s²")).size(11.0).color(if grav_non_default { ROSE_TEXT } else { DIM }));
                });
            });
            ui.horizontal_wrapped(|ui| {
                for (gz, label) in CHEAT_GRAVITY_PRESETS {
                    let is_cur = (live_grav - gz).abs() < 0.05;
                    if chip_button(ui, label, is_cur, grav_ok).clicked() {
                        super::feed::request_cheat(Cheat::SetGravity(gz.to_bits()));
                    }
                }
            });
        });
    if grav_frame.response.hovered() {
        *inspector = InspectorInfo { title: "World Gravity".to_owned(), body: cheat_description(Cheat::SetGravity(0)).to_owned() };
    }

    let fog_ok = allowed_of(Cheat::RevealMap(false)).is_ok();
    let mut reveal_map = super::feed::reveal_map();
    if glass_row(ui, state, "cheat.reveal_map", "Reveal full map", Some(("Disables Fog-of-War on pause map & minimap", DIM)), None, reveal_map, |ui| {
        ui.add_enabled_ui(fog_ok, |ui| {
            if vice_toggle(ui, &mut reveal_map).changed() {
                super::feed::request_cheat(Cheat::RevealMap(reveal_map));
            }
        });
    }) {
        *inspector = InspectorInfo { title: "Reveal Full Map".to_owned(), body: cheat_description(Cheat::RevealMap(false)).to_owned() };
    }

    // 6. Camera: Live FOV & Free-Cam
    section_label(ui, "Camera · Live FOV & Free-Cam");

    let cam_hooked = super::feed::camera_hooked();
    let native_fov = super::feed::camera_native_fov();
    let cur_fov_override = super::feed::camera_fov_override();
    let fov_active_override = cur_fov_override > 0.0;
    let fov_sub = if !cam_hooked {
        "Camera hook inactive on this build".to_owned()
    } else if fov_active_override {
        format!("Override: {cur_fov_override:.0}° (native {native_fov:.0}°)")
    } else if native_fov > 0.0 {
        format!("Auto · game native {native_fov:.0}°")
    } else {
        "Auto · waiting for active camera".to_owned()
    };

    let mut fov_slider = if fov_active_override { cur_fov_override } else { state.fov_slider };
    if glass_row(ui, state, "cheat.cam_fov", "Camera FOV", Some((&fov_sub, if fov_active_override { ROSE_TEXT } else { DIM })), None, fov_active_override, |ui| {
        if chip_button(ui, "Auto", !fov_active_override, cam_hooked).clicked() {
            super::feed::set_camera_fov_override(0.0);
        }
        for (deg, text) in CHEAT_FOV_PRESETS.into_iter().rev() {
            let is_cur = fov_active_override && (cur_fov_override - deg).abs() < 1.0;
            if chip_button(ui, text, is_cur, cam_hooked).clicked() {
                fov_slider = deg;
                super::feed::set_camera_fov_override(deg);
            }
        }
    }) {
        *inspector = InspectorInfo {
            title: "Live Camera FOV".to_owned(),
            body: "Overrides vertical field of view live every frame (25°-120°). Click Auto to return control to the game.".to_owned(),
        };
    }

    let fov_slider_label = format!("FOV slider  {fov_slider:.0}°");
    if glass_row(ui, state, "cheat.cam_fov_slider", &fov_slider_label, None, None, false, |ui| {
        ui.add_enabled_ui(cam_hooked, |ui| {
            if vice_slider(ui, &mut fov_slider, 25.0, 120.0).changed() {
                fov_slider = fov_slider.round();
                super::feed::set_camera_fov_override(fov_slider);
            }
        });
    }) {
        *inspector = InspectorInfo {
            title: "Live FOV Slider".to_owned(),
            body: "Drag continuously between 25° (telephoto) and 120° (ultra-wide). Updates the camera projection live every frame.".to_owned(),
        };
    }
    state.fov_slider = fov_slider;

    let fc_ok = cam_hooked && allowed_of(Cheat::FreeCam(false)).is_ok();
    let mut freecam = super::feed::freecam_enabled();
    let fc_pos = super::feed::freecam_pos();
    let fc_sub = if freecam {
        format!("Pos ({:.0}, {:.0}, {:.0}) · Close F4/Ins for mouse aim + WASD", fc_pos[0], fc_pos[1], fc_pos[2])
    } else {
        "Mouse aim · WASD move · E/Q up/down · Shift 4x · Alt slow".to_owned()
    };
    if glass_row(ui, state, "cheat.freecam", "Free-Cam", Some((&fc_sub, if freecam { ROSE_TEXT } else { DIM })), None, freecam, |ui| {
        ui.add_enabled_ui(fc_ok, |ui| {
            if vice_toggle(ui, &mut freecam).changed() {
                super::feed::request_cheat(Cheat::FreeCam(freecam));
            }
        });
        if freecam && chip_button(ui, "TP Player Here", true, allowed_of(Cheat::TeleportToFreeCam).is_ok()).clicked() {
            super::feed::request_cheat(Cheat::TeleportToFreeCam);
        }
    }) {
        *inspector = InspectorInfo { title: "Free-Cam Hook".to_owned(), body: cheat_description(Cheat::FreeCam(false)).to_owned() };
    }

    let mut fc_speed = super::feed::freecam_speed();
    let mut fc_freeze = super::feed::freecam_freeze_player();
    let fc_opts_label = format!("Fly speed  {fc_speed:.0} m/s");
    if glass_row(ui, state, "cheat.freecam_opts", &fc_opts_label, Some(("Freeze player while flying", DIM)), None, false, |ui| {
        if vice_toggle(ui, &mut fc_freeze).changed() {
            super::feed::set_freecam_freeze_player(fc_freeze);
        }
        if vice_slider(ui, &mut fc_speed, 2.0, 150.0).changed() {
            fc_speed = fc_speed.round();
            super::feed::set_freecam_speed(fc_speed);
        }
    }) {
        *inspector = InspectorInfo {
            title: "Free-Cam Speed & Freeze".to_owned(),
            body: "Adjust base camera flight speed (Shift = 4x boost, Alt = 0.2x crawl) and choose whether to freeze your ped while flying.".to_owned(),
        };
    }
}

// ============================================================================
// Tab 2: Tunables (Live Tunable Manager Explorer & Real-Time Editor)
// ============================================================================

fn tunable_type_color(val: &super::feed::TunableValue) -> Color32 {
    use super::feed::TunableValue;
    match val {
        TunableValue::Bool(_) => TEAL,
        TunableValue::F32(_) | TunableValue::F64(_) => ROSE_TEXT,
        TunableValue::Vec2(_) | TunableValue::Vec3(_) | TunableValue::Vec4(_) => AMBER,
        _ => SUBTEXT,
    }
}

fn tunables_tab(ui: &mut egui::Ui, state: &mut MenuState, inspector: &mut InspectorInfo) {
    use super::feed::{Cheat, Outcome, TunableEdit, TunableValue};

    let cheats = super::feed::cheats();
    let Some(each) = cheats.each.as_ref() else {
        note(ui, "Verifying Live Tunable Manager once loaded...", AMBER);
        return;
    };
    let allowed_of = |c: Cheat| each.iter().find(|e| e.0 == c.kind()).map_or(Err("Not checked.".to_owned()), |e| e.1.clone());
    let refresh_ok = allowed_of(Cheat::RefreshTunables).is_ok();
    let edit_ok = allowed_of(Cheat::ApplyTunableEdit).is_ok();

    if let Err(why) = allowed_of(Cheat::RefreshTunables) {
        note(ui, &why, BAD);
        return;
    }

    let groups = super::feed::tunables();
    if !state.tunable_auto_requested && groups.is_empty() && refresh_ok {
        state.tunable_auto_requested = true;
        super::feed::request_cheat(Cheat::RefreshTunables);
    }

    if let Some((c, outcome, what, at)) = cheats.done.last()
        && matches!(c.kind(), Cheat::RefreshTunables | Cheat::ApplyTunableEdit)
        && at.elapsed().as_secs_f32() < 14.0
    {
        let col = match outcome {
            Outcome::Waiting => AMBER,
            Outcome::Refused => BAD,
            Outcome::Applied => TEAL,
        };
        note(ui, what, col);
        ui.add_space(2.0);
    }

    let total_fields: usize = groups.iter().map(|g| g.fields.len()).sum();
    let named_fields: usize = groups.iter().flat_map(|g| g.fields.iter()).filter(|f| !f.name.is_empty()).count();
    let modified_fields: usize = groups.iter().flat_map(|g| g.fields.iter()).filter(|f| f.is_modified()).count();

    section_label(
        ui,
        &format!("Live Tunable Manager · {} groups · {} fields ({} named)", groups.len(), total_fields, named_fields),
    );

    let needle = state.tunable_search.trim().to_ascii_lowercase();
    let filtered_groups: Vec<&super::feed::TunableGroup> = groups
        .iter()
        .filter(|g| {
            let has_mod = !state.tunable_modified_only || g.fields.iter().any(|f| f.is_modified());
            let has_named = !state.tunable_named_only || g.fields.iter().any(|f| !f.name.is_empty());
            if !has_mod || !has_named {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            g.name.to_ascii_lowercase().contains(&needle)
                || g.fields.iter().any(|f| {
                    f.name.to_ascii_lowercase().contains(&needle)
                        || f.obj_name.to_ascii_lowercase().contains(&needle)
                        || format!("{:#010x}", f.name_hash).contains(&needle)
                        || format!("{:#010x}", f.obj_hash).contains(&needle)
                        || f.value.type_tag().to_ascii_lowercase().contains(&needle)
                })
        })
        .collect();

    if (state.tunable_selected_group.is_empty() || !filtered_groups.iter().any(|g| g.name == state.tunable_selected_group))
        && let Some(first) = filtered_groups.first()
    {
        state.tunable_selected_group = first.name.clone();
    }

    let cur_pos = filtered_groups.iter().position(|g| g.name == state.tunable_selected_group);
    let selected_group = cur_pos.and_then(|i| filtered_groups.get(i).copied());

    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            ui.horizontal(|ui| {
                let search_w = (ui.available_width() - 252.0).max(120.0);
                ui.add(
                    egui::TextEdit::singleline(&mut state.tunable_search)
                        .hint_text("Search name, group, 0xhash, or type...")
                        .desired_width(search_w),
                );
                if chip_button(ui, "Named", state.tunable_named_only, true).clicked() {
                    state.tunable_named_only = !state.tunable_named_only;
                }
                let mod_label = if modified_fields > 0 { format!("Edited ({modified_fields})") } else { "Edited".to_owned() };
                if chip_button(ui, &mod_label, state.tunable_modified_only, true).clicked() {
                    state.tunable_modified_only = !state.tunable_modified_only;
                }
                if chip_button(ui, "Scan", false, refresh_ok).clicked() {
                    super::feed::request_cheat(Cheat::RefreshTunables);
                }
            });

            let combo_label = selected_group
                .map(|g| format!("{}  ({} fields · {} obj)", g.name, g.fields.len(), g.object_count))
                .unwrap_or_else(|| {
                    if groups.is_empty() {
                        "Click Scan once in world...".to_owned()
                    } else {
                        "No matching tunable groups".to_owned()
                    }
                });
            let combo_w = (ui.available_width() - 4.0).max(160.0);
            egui::ComboBox::from_id_salt("tunable group select")
                .selected_text(RichText::new(&combo_label).size(11.5).strong().color(TEXT))
                .width(combo_w)
                .height(300.0)
                .show_ui(ui, |ui| {
                    for g in &filtered_groups {
                        let g_mod = g.fields.iter().filter(|f| f.is_modified()).count();
                        let label = if g_mod > 0 {
                            format!("{}  ·  {} fields  [{} edited]", g.name, g.fields.len(), g_mod)
                        } else {
                            format!("{}  ·  {} fields", g.name, g.fields.len())
                        };
                        if ui.selectable_label(state.tunable_selected_group == g.name, label).clicked() {
                            state.tunable_selected_group = g.name.clone();
                        }
                    }
                });

            ui.horizontal(|ui| {
                let has_groups = !filtered_groups.is_empty();
                if chip_button(ui, "< Prev", false, has_groups).clicked()
                    && let Some(pos) = cur_pos
                {
                    let next_idx = if pos == 0 { filtered_groups.len() - 1 } else { pos - 1 };
                    state.tunable_selected_group = filtered_groups[next_idx].name.clone();
                }
                if chip_button(ui, "Next >", false, has_groups).clicked()
                    && let Some(pos) = cur_pos
                {
                    let next_idx = (pos + 1) % filtered_groups.len();
                    state.tunable_selected_group = filtered_groups[next_idx].name.clone();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let group_has_mods = selected_group.is_some_and(|g| g.fields.iter().any(|f| f.is_modified()));
                    if chip_button(ui, "Reset Group", group_has_mods, group_has_mods && edit_ok).clicked()
                        && let Some(g) = selected_group
                    {
                        super::feed::request_tunable_edit(TunableEdit::ResetGroup { group_name: g.name.clone() });
                    }
                });
            });
        });

    let Some(group) = selected_group else {
        if groups.is_empty() {
            ui.add_space(6.0);
            note(ui, "Waiting for the game to register Live Tunable Manager groups, or press Scan.", DIM);
        }
        return;
    };

    let group_name_matches = !needle.is_empty() && group.name.to_ascii_lowercase().contains(&needle);
    let visible_fields: Vec<&super::feed::TunableField> = group
        .fields
        .iter()
        .filter(|f| {
            if state.tunable_modified_only && !f.is_modified() {
                return false;
            }
            if state.tunable_named_only && f.name.is_empty() {
                return false;
            }
            if needle.is_empty() || group_name_matches {
                return true;
            }
            f.name.to_ascii_lowercase().contains(&needle)
                || f.obj_name.to_ascii_lowercase().contains(&needle)
                || format!("{:#010x}", f.name_hash).contains(&needle)
                || format!("{:#010x}", f.obj_hash).contains(&needle)
                || format!("+{:#x}", f.offset).contains(&needle)
                || f.value.type_tag().to_ascii_lowercase().contains(&needle)
        })
        .collect();

    section_label(ui, &format!("{} ({} fields)", group.name, visible_fields.len()));

    if visible_fields.is_empty() {
        note(ui, "No matching scalar/vector parStructure fields in this group.", DIM);
        return;
    }

    let multi_obj = group.object_count > 1;
    let mut last_obj_idx: Option<u16> = None;

    for f in visible_fields.iter().take(250) {
        if multi_obj && last_obj_idx != Some(f.obj_index) {
            last_obj_idx = Some(f.obj_index);
            ui.add_space(3.0);
            let obj_hdr = if f.obj_name.is_empty() {
                format!("Object #{}  ·  hash {:#010x}  ·  struct {:#010x}", f.obj_index + 1, f.obj_hash, f.struct_hash)
            } else {
                format!("Object #{}  ·  {}  ({:#010x})", f.obj_index + 1, f.obj_name, f.obj_hash)
            };
            ui.label(RichText::new(obj_hdr).size(10.5).monospace().color(AMBER));
        }

        let modified = f.is_modified();
        let is_renaming = state.tunable_renaming_hash == Some(f.name_hash) && f.name_hash != 0;
        let row_resp = egui::Frame::new()
            .fill(if modified { rgba(24, 22, 24, 235) } else { GLASS_PANEL })
            .stroke(Stroke::new(1.0f32, if modified { ROSE_BORDER } else { BORDER_SUBTLE }))
            .corner_radius(2.0)
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.set_width((ui.available_width() - 2.0).max(160.0));
                ui.horizontal(|ui| {
                    pill_badge(ui, f.value.type_tag(), GLASS_WELL, tunable_type_color(&f.value));
                    if is_renaming {
                        let resp = ui.add(egui::TextEdit::singleline(&mut state.tunable_rename_buf).hint_text("Enter field name...").desired_width(180.0));
                        let commit = (resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) || chip_button(ui, "Save", true, true).clicked();
                        let cancel = ui.input(|i| i.key_pressed(Key::Escape)) || chip_button(ui, "Cancel", false, true).clicked();
                        if commit {
                            super::feed::set_custom_tunable_name(f.name_hash, state.tunable_rename_buf.clone());
                            state.tunable_renaming_hash = None;
                        } else if cancel {
                            state.tunable_renaming_hash = None;
                        }
                    } else if !f.name.is_empty() {
                        ui.label(RichText::new(&f.name).size(11.5).strong().color(TEXT));
                        ui.label(RichText::new(format!("+{:#04x}", f.offset)).size(10.0).monospace().color(FAINT));
                    } else {
                        ui.label(RichText::new(format!("+{:#04x}", f.offset)).size(11.0).monospace().color(TEXT));
                        ui.label(RichText::new(format!("{:#010x}", f.name_hash)).size(10.5).monospace().color(DIM));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !is_renaming && f.name_hash != 0 && chip_button(ui, "Rename", false, true).clicked() {
                            state.tunable_renaming_hash = Some(f.name_hash);
                            state.tunable_rename_buf = f.name.clone();
                        }
                        if modified && chip_button(ui, "Reset", false, edit_ok).clicked() {
                            super::feed::request_tunable_edit(TunableEdit::SetField {
                                obj_ptr: f.obj_ptr,
                                offset: f.offset,
                                value: f.original.clone(),
                            });
                        }

                        ui.add_enabled_ui(edit_ok, |ui| {
                            let mut next_val: Option<TunableValue> = None;
                            match &f.value {
                                TunableValue::Bool(v) => {
                                    let mut cur = *v;
                                    if vice_toggle(ui, &mut cur).changed() {
                                        next_val = Some(TunableValue::Bool(cur));
                                    }
                                }
                                TunableValue::F32(v) => {
                                    let mut cur = *v;
                                    let speed = (cur.abs() * 0.01).clamp(0.01, 5.0);
                                    if ui.add(egui::DragValue::new(&mut cur).speed(speed).max_decimals(3)).changed() {
                                        next_val = Some(TunableValue::F32(cur));
                                    }
                                }
                                TunableValue::F64(v) => {
                                    let mut cur = *v;
                                    let speed = (cur.abs() * 0.01).clamp(0.01, 5.0);
                                    if ui.add(egui::DragValue::new(&mut cur).speed(speed).max_decimals(3)).changed() {
                                        next_val = Some(TunableValue::F64(cur));
                                    }
                                }
                                TunableValue::I8(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(0.5)).changed() {
                                        next_val = Some(TunableValue::I8(cur));
                                    }
                                }
                                TunableValue::U8(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(0.5)).changed() {
                                        next_val = Some(TunableValue::U8(cur));
                                    }
                                }
                                TunableValue::I16(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::I16(cur));
                                    }
                                }
                                TunableValue::U16(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::U16(cur));
                                    }
                                }
                                TunableValue::I32(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::I32(cur));
                                    }
                                }
                                TunableValue::U32(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::U32(cur));
                                    }
                                }
                                TunableValue::I64(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::I64(cur));
                                    }
                                }
                                TunableValue::U64(v) => {
                                    let mut cur = *v;
                                    if ui.add(egui::DragValue::new(&mut cur).speed(1.0)).changed() {
                                        next_val = Some(TunableValue::U64(cur));
                                    }
                                }
                                TunableValue::Vec2(v) => {
                                    let mut cur = *v;
                                    let mut changed = false;
                                    changed |= ui.add(egui::DragValue::new(&mut cur[1]).prefix("y:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[0]).prefix("x:").speed(0.05).max_decimals(2)).changed();
                                    if changed {
                                        next_val = Some(TunableValue::Vec2(cur));
                                    }
                                }
                                TunableValue::Vec3(v) => {
                                    let mut cur = *v;
                                    let mut changed = false;
                                    changed |= ui.add(egui::DragValue::new(&mut cur[2]).prefix("z:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[1]).prefix("y:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[0]).prefix("x:").speed(0.05).max_decimals(2)).changed();
                                    if changed {
                                        next_val = Some(TunableValue::Vec3(cur));
                                    }
                                }
                                TunableValue::Vec4(v) => {
                                    let mut cur = *v;
                                    let mut changed = false;
                                    changed |= ui.add(egui::DragValue::new(&mut cur[3]).prefix("w:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[2]).prefix("z:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[1]).prefix("y:").speed(0.05).max_decimals(2)).changed();
                                    changed |= ui.add(egui::DragValue::new(&mut cur[0]).prefix("x:").speed(0.05).max_decimals(2)).changed();
                                    if changed {
                                        next_val = Some(TunableValue::Vec4(cur));
                                    }
                                }
                            }
                            if let Some(value) = next_val {
                                super::feed::request_tunable_edit(TunableEdit::SetField {
                                    obj_ptr: f.obj_ptr,
                                    offset: f.offset,
                                    value,
                                });
                            }
                        });
                    });
                });
            });

        if row_resp.response.hovered() {
            let title = if f.name.is_empty() {
                format!("{} · +{:#x} ({:#010x})", group.name, f.offset, f.name_hash)
            } else {
                format!("{} · {} (+{:#x}, {:#010x})", group.name, f.name, f.offset, f.name_hash)
            };
            *inspector = InspectorInfo {
                title,
                body: format!(
                    "Type {} · Default {} · Click Rename to name this hash (saved in %LOCALAPPDATA%\\larp\\tunable_names.txt).",
                    f.value.type_tag(),
                    f.original.format_short()
                ),
            };
        }
    }
}

// ============================================================================
// Tab 3: HUD & FX (Circular Vehicle Speedometer, Live Vignette/DoF, Layout)
// ============================================================================

fn hud_fx_tab(ui: &mut egui::Ui, state: &mut MenuState, inspector: &mut InspectorInfo) {
    section_label(ui, "Vehicle Speedometer HUD");

    let mut speedo_on = super::speedo_enabled();
    if glass_row(
        ui,
        state,
        "overlay.vehicle_speedo",
        "Show Vehicle Speedometer",
        Some(("Bottom-right circular RPM, speed, gear & pedals · Only in vehicles", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        speedo_on,
        |ui| {
            if vice_toggle(ui, &mut speedo_on).changed() {
                super::set_speedo(speedo_on);
            }
        },
    ) {
        *inspector = InspectorInfo {
            title: "Vehicle Speedometer HUD".to_owned(),
            body: "Displays a frameless circular tachometer, digital speed readout, gear medallion, pedal micro-arcs, and health bar in the bottom-right corner whenever seated in a vehicle. Off by default; saved in overlay.txt.".to_owned(),
        };
    }

    let speedo_metric = super::speedo_metric();
    if glass_row(
        ui,
        state,
        "overlay.vehicle_speedo_unit",
        "Speedometer units",
        Some(("Switch between miles per hour and kilometers per hour", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        speedo_metric,
        |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if ui.selectable_label(!speedo_metric, RichText::new("MPH").size(11.0).strong()).clicked() {
                    super::set_speedo_metric(false);
                }
                if ui.selectable_label(speedo_metric, RichText::new("KM/H").size(11.0).strong()).clicked() {
                    super::set_speedo_metric(true);
                }
            });
        },
    ) {
        *inspector = InspectorInfo {
            title: "Speedometer Units".to_owned(),
            body: "Choose whether the circular bottom-right vehicle speedometer displays speed in MPH or KM/H. Saved in overlay.txt.".to_owned(),
        };
    }

    let mut sp_op = super::speedo_opacity();
    let sp_op_lbl = format!("Speedometer opacity  {:.0}%", sp_op * 100.0);
    if glass_row(ui, state, "overlay.speedo_opacity", &sp_op_lbl, None, None, false, |ui| {
        let r = vice_slider(ui, &mut sp_op, 0.30, 1.0);
        if r.changed() {
            super::set_speedo_opacity(sp_op, r.drag_stopped() || !r.dragged());
        } else if r.drag_stopped() {
            super::set_speedo_opacity(sp_op, true);
        }
    }) {
        *inspector = InspectorInfo {
            title: "Speedometer Opacity".to_owned(),
            body: "Controls the transparency of the bottom-right circular speedometer HUD.".to_owned(),
        };
    }

    section_label(ui, "Live Post-Processing (Zero-Rewarm)");

    let mut vig_on = super::feed::vignette_enabled();
    if glass_row(
        ui,
        state,
        "postfx.vignette",
        "Vignette",
        Some(("Toggles all radial, script & UI vignette passes live", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        !vig_on,
        |ui| {
            if vice_toggle(ui, &mut vig_on).changed() {
                super::feed::set_vignette_enabled(vig_on);
            }
        },
    ) {
        *inspector = InspectorInfo {
            title: "Live Vignette Toggle".to_owned(),
            body: "Turns off or restores the game's vignette passes on the very next frame with zero shader rewarm. Also synced with the F10 Settings Menu.".to_owned(),
        };
    }

    let mut dof_on = super::feed::dof_enabled();
    if glass_row(
        ui,
        state,
        "postfx.dof",
        "Depth of Field",
        Some(("Toggles Bokeh, Adaptive & thin-lens DoF live", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        !dof_on,
        |ui| {
            if vice_toggle(ui, &mut dof_on).changed() {
                super::feed::set_dof_enabled(dof_on);
            }
        },
    ) {
        *inspector = InspectorInfo {
            title: "Live Depth of Field Toggle".to_owned(),
            body: "Turns off or restores Depth of Field on the very next frame with zero shader rewarm. Also synced with the F10 Settings Menu.".to_owned(),
        };
    }

    section_label(ui, "Trainer Overlay Window");

    let cur_layout = super::menu_layout();
    if glass_row(
        ui,
        state,
        "overlay.menu_layout",
        "Drawer position",
        Some(("Left drawer, Right drawer, or movable Floating window", DIM)),
        Some(("LIVE", TEAL_SOFT, TEAL)),
        cur_layout != MenuLayout::Left,
        |ui| {
            egui::ComboBox::from_id_salt("larp menu layout")
                .selected_text(RichText::new(cur_layout.label()).size(11.5).strong().color(TEXT))
                .width(154.0)
                .show_ui(ui, |ui| {
                    for mode in MenuLayout::ALL {
                        if ui.selectable_label(cur_layout == mode, mode.label()).clicked() {
                            super::set_menu_layout(mode);
                        }
                    }
                });
        },
    ) {
        *inspector = InspectorInfo {
            title: "Trainer Drawer Position".to_owned(),
            body: "Dock on the Left or Right side (drag the inner edge to resize), or switch to Floating Window to drag anywhere by its header bar.".to_owned(),
        };
    }

    let mut mw = super::menu_width();
    let mw_lbl = format!("Menu width  {mw:.0} px");
    if glass_row(ui, state, "overlay.menu_width", &mw_lbl, None, None, false, |ui| {
        let r = vice_slider(ui, &mut mw, MENU_MIN_W, MENU_MAX_W);
        if r.changed() {
            super::set_menu_width(mw, r.drag_stopped() || !r.dragged());
        } else if r.drag_stopped() {
            super::set_menu_width(mw, true);
        }
    }) {
        *inspector = InspectorInfo { title: "Drawer Width".to_owned(), body: "Adjusts overlay width (or drag the inner edge directly).".to_owned() };
    }

    if cur_layout == MenuLayout::Floating {
        let mut mh = super::menu_height();
        let mh_lbl = format!("Menu height  {mh:.0} px");
        if glass_row(ui, state, "overlay.menu_height", &mh_lbl, None, None, false, |ui| {
            let r = vice_slider(ui, &mut mh, MENU_MIN_H, MENU_MAX_H);
            if r.changed() {
                super::set_menu_height(mh, r.drag_stopped() || !r.dragged());
            } else if r.drag_stopped() {
                super::set_menu_height(mh, true);
            }
        }) {
            *inspector = InspectorInfo { title: "Floating Height".to_owned(), body: "Adjusts floating window height.".to_owned() };
        }
    }

    let mut mop = super::menu_opacity();
    let mop_lbl = format!("Menu opacity  {:.0}%", mop * 100.0);
    if glass_row(ui, state, "overlay.menu_opacity", &mop_lbl, None, None, false, |ui| {
        let r = vice_slider(ui, &mut mop, 0.50, 1.0);
        if r.changed() {
            super::set_menu_opacity(mop, r.drag_stopped() || !r.dragged());
        } else if r.drag_stopped() {
            super::set_menu_opacity(mop, true);
        }
    }) {
        *inspector = InspectorInfo { title: "Menu Opacity".to_owned(), body: "Background opacity of the F4/Insert overlay drawer.".to_owned() };
    }

    let mut scale = super::overlay_scale();
    let scale_lbl = format!("UI scale  {scale:.2}x");
    if glass_row(ui, state, "overlay.scale", &scale_lbl, None, None, false, |ui| {
        let r = vice_slider(ui, &mut scale, 0.75, 2.0);
        if r.changed() {
            super::set_overlay_scale((scale * 20.0).round() / 20.0, r.drag_stopped() || !r.dragged());
        } else if r.drag_stopped() {
            super::set_overlay_scale((scale * 20.0).round() / 20.0, true);
        }
    }) {
        *inspector = InspectorInfo { title: "Overlay UI Scale".to_owned(), body: "Multiplies DPI scaling for the trainer drawer and speedometer.".to_owned() };
    }

    let mut pt = super::menu_passthrough();
    if glass_row(
        ui,
        state,
        "overlay.passthrough",
        "Move while open (pass-through)",
        Some(("Keep controlling the game while F4/Ins drawer is open", DIM)),
        None,
        pt,
        |ui| {
            if vice_toggle(ui, &mut pt).changed() {
                super::set_menu_passthrough(pt);
            }
        },
    ) {
        *inspector = InspectorInfo {
            title: "Move Pass-Through".to_owned(),
            body: "Forwards gameplay keyboard input while the overlay stays open (cursor remains visible and Free-Cam mouse aim stays paused so controls stay clickable).".to_owned(),
        };
    }

    if glass_row(ui, state, "overlay.reset", "Window placement", None, None, false, |ui| {
        if chip_button(ui, "Reset Size", false, true).clicked() {
            super::reset_menu_window();
        }
        if cur_layout == MenuLayout::Floating && chip_button(ui, "Center", false, true).clicked() {
            super::set_menu_pos(0.5, 0.5, true);
        }
    }) {
        *inspector = InspectorInfo {
            title: "Reset Placement".to_owned(),
            body: "Resets drawer dimensions/opacity or centers the floating window.".to_owned(),
        };
    }
}

// ============================================================================
// Main F4 / Insert Drawer Shell
// ============================================================================

fn compute_menu_rect(screen: Rect, layout: MenuLayout) -> Rect {
    let max_w = (screen.width() - 2.0 * MENU_MARGIN).max(320.0);
    let max_h = (screen.height() - 2.0 * MENU_MARGIN).max(300.0);
    let w = super::menu_width().clamp(MENU_MIN_W, MENU_MAX_W).min(max_w);
    match layout {
        MenuLayout::Left => Rect::from_min_size(pos2(screen.left() + MENU_MARGIN, screen.top() + MENU_MARGIN), vec2(w, max_h)),
        MenuLayout::Right => Rect::from_min_size(pos2(screen.right() - MENU_MARGIN - w, screen.top() + MENU_MARGIN), vec2(w, max_h)),
        MenuLayout::Floating => {
            let h = super::menu_height().clamp(MENU_MIN_H, MENU_MAX_H).min(max_h);
            let travel_x = (max_w - w).max(0.0);
            let travel_y = (max_h - h).max(0.0);
            let (nx, ny) = super::menu_pos();
            let pos = pos2(screen.left() + MENU_MARGIN + travel_x * nx, screen.top() + MENU_MARGIN + travel_y * ny);
            Rect::from_min_size(pos, vec2(w, h))
        }
    }
}

fn floating_pos_to_norm(screen: Rect, x: f32, y: f32, w: f32, h: f32) -> (f32, f32) {
    let max_w = (screen.width() - 2.0 * MENU_MARGIN).max(320.0);
    let max_h = (screen.height() - 2.0 * MENU_MARGIN).max(300.0);
    let travel_x = (max_w - w).max(0.0);
    let travel_y = (max_h - h).max(0.0);
    let nx = if travel_x > 0.5 { ((x - (screen.left() + MENU_MARGIN)) / travel_x).clamp(0.0, 1.0) } else { 0.5 };
    let ny = if travel_y > 0.5 { ((y - (screen.top() + MENU_MARGIN)) / travel_y).clamp(0.0, 1.0) } else { 0.5 };
    (nx, ny)
}

fn paint_drag_grip(ui: &mut egui::Ui, hovered: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
    let col = if hovered { ROSE_TEXT } else { FAINT };
    let p = ui.painter();
    for row in 0..3 {
        for col_i in 0..2 {
            let dot = Rect::from_min_size(
                pos2(rect.left() + 1.5 + col_i as f32 * 4.0, rect.top() + 2.0 + row as f32 * 4.0),
                vec2(2.0, 2.0),
            );
            p.rect_filled(dot, 0.0, col);
        }
    }
}

/// Renders the `F4` / `Insert` Tactical Slate Cheat/Trainer/HUD Drawer.
/// Returns `false` if closed via its Close button.
pub(crate) fn menu(ctx: &egui::Context, state: &mut MenuState) -> bool {
    let mut open = true;
    let screen = ctx.content_rect();
    let layout = super::menu_layout();
    let drawer_rect = compute_menu_rect(screen, layout);
    let drawer_bg = rgba_f(11, 12, 15, super::menu_opacity());

    super::feed::set_menu_open(super::overlay_active());

    if !wants_keyboard() && !super::menu_passthrough() {
        let prev = ui_key(ctx, Key::Q);
        let next = ui_key(ctx, Key::E);
        if (prev || next)
            && let Some(pos) = TABS.iter().position(|(t, _)| *t == state.tab)
        {
            let delta = if next { 1i32 } else { -1 };
            let idx = (pos as i32 + delta).rem_euclid(TABS.len() as i32) as usize;
            state.tab = TABS[idx].0;
        }
    }
    if state.selected_tab != state.tab {
        state.selected_tab = state.tab;
        state.selected_key.clear();
        state.last_inspector = InspectorInfo::default();
    }

    egui::Area::new(egui::Id::new("larp trainer overlay"))
        .fixed_pos(drawer_rect.min)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_min_size(drawer_rect.size());
            ui.set_max_size(drawer_rect.size());

            let p = ui.painter();
            p.rect(drawer_rect, 2.0, drawer_bg, Stroke::new(1.0f32, BORDER_GLASS), StrokeKind::Inside);
            p.rect_filled(Rect::from_min_size(drawer_rect.left_top(), vec2(drawer_rect.width(), 2.0)), 0.0, ROSE);

            let mut header_drag_hovered = false;
            if layout == MenuLayout::Floating {
                let drag_rect = Rect::from_min_size(drawer_rect.min, vec2(drawer_rect.width(), 38.0));
                let drag_resp = ui.interact(drag_rect, egui::Id::new("larp trainer drag"), Sense::drag());
                header_drag_hovered = drag_resp.hovered() || drag_resp.dragged();
                if drag_resp.dragged() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                    let delta = drag_resp.drag_delta();
                    if delta != egui::Vec2::ZERO {
                        let (nx, ny) = floating_pos_to_norm(screen, drawer_rect.left() + delta.x, drawer_rect.top() + delta.y, drawer_rect.width(), drawer_rect.height());
                        super::set_menu_pos(nx, ny, false);
                    }
                } else if drag_resp.hovered() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grab);
                }
                if drag_resp.drag_stopped() {
                    let (nx, ny) = super::menu_pos();
                    super::set_menu_pos(nx, ny, true);
                }
            }

            let inner = drawer_rect.shrink2(vec2(14.0, 12.0));
            let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)));
            body_ui.set_clip_rect(drawer_rect.intersect(ui.clip_rect()));
            body_ui.spacing_mut().item_spacing = vec2(6.0, 8.0);

            // Header bar
            body_ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if layout == MenuLayout::Floating {
                    paint_drag_grip(ui, header_drag_hovered);
                    ui.add_space(4.0);
                }
                let (mark, _) = ui.allocate_exact_size(vec2(3.0, 14.0), Sense::hover());
                ui.painter().rect_filled(mark, 0.0, ROSE);
                ui.add_space(7.0);
                ui.label(RichText::new("VI").size(14.0).strong().color(ROSE));
                ui.label(RichText::new("CTORY TRAINER").size(14.0).strong().color(TEXT));
                ui.add_space(7.0);
                pill_badge(ui, "F4 / INS", GLASS_WELL, DIM);
                ui.add_space(6.0);
                let pt = super::menu_passthrough();
                if chip_button(ui, if pt { "Move: ON" } else { "Move: OFF" }, pt, true).clicked() {
                    super::set_menu_passthrough(!pt);
                }
                ui.add_space(4.0);
                if chip_button(ui, layout.short_label(), layout == MenuLayout::Floating, true).clicked() {
                    super::set_menu_layout(layout.next());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if chip_button(ui, "Close", false, true).clicked() {
                        open = false;
                    }
                });
            });

            // Tab bar
            let tab_bar_resp = body_ui
                .horizontal(|ui| {
                    let n = TABS.len() as f32;
                    let gap = 2.0;
                    let tab_w = ((inner.width() - gap * (n - 1.0)) / n).max(60.0);
                    ui.spacing_mut().item_spacing.x = gap;
                    for (tab, name) in TABS {
                        let selected = state.tab == tab;
                        let (r, resp) = ui.allocate_exact_size(vec2(tab_w, 26.0), Sense::click());
                        if resp.clicked() {
                            state.tab = tab;
                        }
                        let p = ui.painter_at(r);
                        if selected {
                            p.rect_filled(r, 0.0, GLASS_PANEL);
                            p.rect_filled(Rect::from_min_max(pos2(r.left(), r.bottom() - 2.0), r.max), 0.0, ROSE);
                        } else if resp.hovered() {
                            p.rect_filled(r, 0.0, GLASS_PANEL_HOVER);
                        }
                        p.text(
                            r.center(),
                            Align2::CENTER_CENTER,
                            name.to_ascii_uppercase(),
                            FontId::monospace(10.5),
                            if selected { TEXT } else if resp.hovered() { SUBTEXT } else { DIM },
                        );
                    }
                })
                .response;
            body_ui.painter().line_segment(
                [pos2(inner.left(), tab_bar_resp.rect.bottom()), pos2(inner.right(), tab_bar_resp.rect.bottom())],
                Stroke::new(1.0f32, BORDER_GLASS),
            );

            // Scrollable tab body
            let inspector_h = 58.0;
            let footer_h = 28.0;
            let used_top = body_ui.cursor().top() - inner.top();
            let scroll_h = (inner.height() - used_top - inspector_h - footer_h - 14.0).max(140.0);

            let mut inspector = InspectorInfo::default();
            egui::ScrollArea::vertical()
                .id_salt(("larp trainer scroll", state.tab as u8))
                .auto_shrink([false, false])
                .max_width(inner.width())
                .min_scrolled_height(scroll_h)
                .max_height(scroll_h)
                .show(&mut body_ui, |ui| {
                    let scroll_w = ui.available_width().max(160.0);
                    ui.set_width(scroll_w);
                    ui.set_max_width(scroll_w);
                    let clip = ui.clip_rect().intersect(Rect::from_x_y_ranges(inner.left()..=inner.right(), ui.clip_rect().y_range()));
                    ui.set_clip_rect(clip);
                    ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                    match state.tab {
                        Tab::Cheats => cheats_tab(ui, state, &mut inspector),
                        Tab::Tunables => tunables_tab(ui, state, &mut inspector),
                        Tab::HudFx => hud_fx_tab(ui, state, &mut inspector),
                    }
                    ui.add_space(6.0);
                });

            if !inspector.title.is_empty() {
                state.last_inspector = inspector;
            }

            // Contextual inspector card
            let info = &state.last_inspector;
            let insp_inner_h = (inspector_h - 14.0).max(30.0);
            let insp_resp = egui::Frame::new()
                .fill(GLASS_WELL)
                .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
                .corner_radius(2.0)
                .inner_margin(Margin { left: 11, right: 10, top: 6, bottom: 6 })
                .show(&mut body_ui, |ui| {
                    ui.set_width((inner.width() - 22.0).max(160.0));
                    ui.set_min_height(insp_inner_h);
                    ui.set_max_height(insp_inner_h);
                    if info.title.is_empty() {
                        ui.label(RichText::new("Hover any option for details · Q / E switch tabs · F10 Settings · F2 Advisor · F7 1st-Person").size(10.5).color(FAINT));
                    } else {
                        ui.label(RichText::new(info.title.to_ascii_uppercase()).size(10.0).strong().monospace().color(ROSE_TEXT));
                        egui::ScrollArea::vertical()
                            .id_salt("larp trainer inspector")
                            .max_height((insp_inner_h - 16.0).max(16.0))
                            .show(ui, |ui| {
                                ui.add(egui::Label::new(RichText::new(&info.body).size(11.0).color(DIM)).wrap());
                            });
                    }
                })
                .response;
            if !info.title.is_empty() {
                body_ui.painter().rect_filled(Rect::from_min_size(insp_resp.rect.min, vec2(2.0, insp_resp.rect.height())), 0.0, ROSE);
            }

            // Footer
            rose_rule(&mut body_ui);
            body_ui.horizontal(|ui| {
                ui.label(RichText::new("F4 / INS / ESC close · Q / E tabs · F10 Settings · F2 Advisor · F7 1st-Person").size(10.0).monospace().color(DIM));
            });

            // Edge resize handles
            let max_w = (screen.width() - 2.0 * MENU_MARGIN).max(320.0);
            let max_h = (screen.height() - 2.0 * MENU_MARGIN).max(300.0);
            let edge = 7.0;
            match layout {
                MenuLayout::Left => {
                    let r_rect = Rect::from_min_max(pos2(drawer_rect.right() - edge, drawer_rect.top() + 2.0), pos2(drawer_rect.right() + 2.0, drawer_rect.bottom()));
                    let resp = ui.interact(r_rect, egui::Id::new("larp trainer resize r"), Sense::drag());
                    if resp.hovered() || resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        ui.painter().line_segment([pos2(drawer_rect.right() - 1.0, drawer_rect.top() + 2.0), pos2(drawer_rect.right() - 1.0, drawer_rect.bottom())], Stroke::new(2.0f32, ROSE));
                    }
                    if resp.dragged() {
                        super::set_menu_width((drawer_rect.width() + resp.drag_delta().x).clamp(MENU_MIN_W, MENU_MAX_W).min(max_w), false);
                    }
                    if resp.drag_stopped() {
                        super::set_menu_width(super::menu_width(), true);
                    }
                }
                MenuLayout::Right => {
                    let l_rect = Rect::from_min_max(pos2(drawer_rect.left() - 2.0, drawer_rect.top() + 2.0), pos2(drawer_rect.left() + edge, drawer_rect.bottom()));
                    let resp = ui.interact(l_rect, egui::Id::new("larp trainer resize l"), Sense::drag());
                    if resp.hovered() || resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        ui.painter().line_segment([pos2(drawer_rect.left() + 1.0, drawer_rect.top() + 2.0), pos2(drawer_rect.left() + 1.0, drawer_rect.bottom())], Stroke::new(2.0f32, ROSE));
                    }
                    if resp.dragged() {
                        super::set_menu_width((drawer_rect.width() - resp.drag_delta().x).clamp(MENU_MIN_W, MENU_MAX_W).min(max_w), false);
                    }
                    if resp.drag_stopped() {
                        super::set_menu_width(super::menu_width(), true);
                    }
                }
                MenuLayout::Floating => {
                    let c_rect = Rect::from_min_max(pos2(drawer_rect.right() - 16.0, drawer_rect.bottom() - 16.0), pos2(drawer_rect.right() + 2.0, drawer_rect.bottom() + 2.0));
                    let c_resp = ui.interact(c_rect, egui::Id::new("larp trainer resize br"), Sense::drag());
                    let grip_col = if c_resp.hovered() || c_resp.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                        ROSE
                    } else {
                        BORDER_HOVER
                    };
                    let gp = ui.painter();
                    for offset in [4.0, 8.0, 12.0] {
                        gp.line_segment(
                            [pos2(drawer_rect.right() - offset, drawer_rect.bottom() - 2.0), pos2(drawer_rect.right() - 2.0, drawer_rect.bottom() - offset)],
                            Stroke::new(1.25f32, grip_col),
                        );
                    }
                    if c_resp.dragged() {
                        let d = c_resp.drag_delta();
                        let next_w = (drawer_rect.width() + d.x).clamp(MENU_MIN_W, MENU_MAX_W).min(max_w);
                        let next_h = (drawer_rect.height() + d.y).clamp(MENU_MIN_H, MENU_MAX_H).min(max_h);
                        let (nx, ny) = floating_pos_to_norm(screen, drawer_rect.left(), drawer_rect.top(), next_w, next_h);
                        super::set_menu_width(next_w, false);
                        super::set_menu_height(next_h, false);
                        super::set_menu_pos(nx, ny, false);
                    }
                    if c_resp.drag_stopped() {
                        super::set_menu_width(super::menu_width(), true);
                        super::set_menu_height(super::menu_height(), true);
                        let (nx, ny) = super::menu_pos();
                        super::set_menu_pos(nx, ny, true);
                    }
                }
            }
        });
    open
}

fn ui_key(ctx: &egui::Context, key: Key) -> bool {
    ctx.input(|i| i.key_pressed(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tab_and_circular_speedometer_build_cleanly() {
        let ctx = egui::Context::default();
        apply_style(&ctx);
        let mut state = MenuState::default();
        let telem = super::super::feed::VehicleTelemetry {
            in_vehicle: true,
            speed_mps: 42.5,
            forward_speed_mps: 42.5,
            has_rpm: true,
            rpm: 6200.0,
            redline_rpm: 7500.0,
            idle_rpm: 900.0,
            rpm_frac: 0.83,
            has_gear: true,
            gear: 4,
            max_gear: 6,
            throttle: 0.9,
            brake: 0.0,
            handbrake: false,
            steering: 0.15,
            health_frac: 0.85,
            engine_on: true,
            vehicle_name: "Test Coupe".to_owned(),
        };

        for (tab, _) in TABS {
            state.tab = tab;
            for metric in [false, true] {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0))),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    vehicle_speedo(ctx, &telem, metric);
                    assert!(menu(ctx, &mut state));
                });
                assert!(!out.shapes.is_empty());
            }
        }
    }

    #[test]
    fn menu_layouts_stay_within_screen_and_roundtrip_floating_pos() {
        for (w, h) in [(1280.0, 720.0), (1920.0, 1080.0), (3440.0, 1440.0)] {
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(w, h));
            let left = compute_menu_rect(screen, MenuLayout::Left);
            let right = compute_menu_rect(screen, MenuLayout::Right);
            let float = compute_menu_rect(screen, MenuLayout::Floating);
            assert!((left.left() - MENU_MARGIN).abs() < 1e-3);
            assert!((right.right() - (w - MENU_MARGIN)).abs() < 1e-3);
            assert!((left.width() - right.width()).abs() < 1e-3);
            assert!(float.left() >= MENU_MARGIN - 0.5 && float.right() <= w - MENU_MARGIN + 0.5);
            assert!(float.top() >= MENU_MARGIN - 0.5 && float.bottom() <= h - MENU_MARGIN + 0.5);
            let (nx, ny) = floating_pos_to_norm(screen, MENU_MARGIN + 120.0, MENU_MARGIN + 40.0, float.width(), float.height());
            assert!((0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny));
        }
    }
}
