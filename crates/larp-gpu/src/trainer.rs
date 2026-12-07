//! In-game Cheat / Trainer / Free-Cam / Live FOV / Vehicle Speedometer / Live
//! PostFX egui overlay, bound to **F4** and **Insert** (`Esc` closes).
//!
//! Coexists cleanly with CNF's native **F10** settings menu, **F9** perf panel,
//! and **F7** first-person toggle. Persists settings to
//! `%LOCALAPPDATA%\larp\trainer_overlay.txt` (or `$LARP_HOME\trainer_overlay.txt`),
//! never touching game saves.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

pub mod feed;
#[cfg(windows)]
pub mod input;
#[cfg(windows)]
mod paint;
mod ui;

/// Where the overlay drawer sits on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum MenuLayout {
    #[default]
    Left = 0,
    Right = 1,
    Floating = 2,
}

impl MenuLayout {
    pub const ALL: [Self; 3] = [Self::Left, Self::Right, Self::Floating];

    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "Left Side Drawer",
            Self::Right => "Right Side Drawer",
            Self::Floating => "Floating Window",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Left => "Dock: Left",
            Self::Right => "Dock: Right",
            Self::Floating => "Floating",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Floating,
            Self::Floating => Self::Left,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Floating => "floating",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "floating" | "float" => Some(Self::Floating),
            _ => None,
        }
    }
}

const DEFAULT_MENU_WIDTH: f32 = 580.0;
const DEFAULT_MENU_HEIGHT: f32 = 680.0;
const DEFAULT_MENU_POS_X: f32 = 0.04;
const DEFAULT_MENU_POS_Y: f32 = 0.04;
const DEFAULT_MENU_OPACITY: f32 = 0.88;
const DEFAULT_SPEEDO_OPACITY: f32 = 0.90;
const DEFAULT_OVERLAY_SCALE: f32 = 1.0;

static MENU: AtomicBool = AtomicBool::new(false);
static SPEEDO: AtomicBool = AtomicBool::new(false);
static SPEEDO_METRIC: AtomicBool = AtomicBool::new(false);
static MENU_LAYOUT: AtomicU8 = AtomicU8::new(MenuLayout::Left as u8);
static MENU_WIDTH: AtomicU32 = AtomicU32::new(DEFAULT_MENU_WIDTH.to_bits());
static MENU_HEIGHT: AtomicU32 = AtomicU32::new(DEFAULT_MENU_HEIGHT.to_bits());
static MENU_POS_X: AtomicU32 = AtomicU32::new(DEFAULT_MENU_POS_X.to_bits());
static MENU_POS_Y: AtomicU32 = AtomicU32::new(DEFAULT_MENU_POS_Y.to_bits());
static MENU_OPACITY: AtomicU32 = AtomicU32::new(DEFAULT_MENU_OPACITY.to_bits());
static SPEEDO_OPACITY: AtomicU32 = AtomicU32::new(DEFAULT_SPEEDO_OPACITY.to_bits());
static MENU_PASSTHROUGH: AtomicBool = AtomicBool::new(false);
static OVERLAY_SCALE: AtomicU32 = AtomicU32::new(DEFAULT_OVERLAY_SCALE.to_bits());

static LOADED: OnceLock<()> = OnceLock::new();
static SAVE_LOCK: Mutex<()> = Mutex::new(());
static CLOSE_SETTINGS_CB: OnceLock<fn()> = OnceLock::new();

/// Registers a callback invoked when the F4/Insert trainer opens so CNF's F10
/// settings menu closes cleanly (mutual exclusion).
pub fn on_open_close_settings(cb: fn()) {
    let _ = CLOSE_SETTINGS_CB.set(cb);
}

/// Parses an opt-out boolean env var (`true` unless `"0"`, `"off"`, `"false"`, `"no"`).
pub(crate) fn parse_default_on(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// Whether the egui cheat/trainer/speedometer overlay is enabled (`LARP_TRAINER_OVERLAY`,
/// on by default; set `0` to disable).
pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        parse_default_on(std::env::var("LARP_TRAINER_OVERLAY").ok().as_deref())
    })
}

/// User settings root (`$LARP_HOME` if set, else `%LOCALAPPDATA%\larp`).
pub(crate) fn larp_home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("LARP_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("larp"))
}

pub fn settings_path() -> Option<PathBuf> {
    Some(larp_home_dir()?.join("trainer_overlay.txt"))
}

fn parse_settings_map(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if !k.is_empty() {
                map.insert(k.to_owned(), v.trim().to_owned());
            }
        }
    }
    map
}

fn ensure_loaded() {
    LOADED.get_or_init(|| {
        let saved = settings_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| parse_settings_map(&t))
            .unwrap_or_default();

        if let Some(on) = saved.get("speedo").and_then(|v| parse_bool(v)) {
            SPEEDO.store(on, Relaxed);
            feed::set_speedo_enabled(on);
        }
        if let Some(unit) = saved.get("speedo_unit") {
            let metric = matches!(
                unit.trim().to_ascii_lowercase().as_str(),
                "kmh" | "km/h" | "kph" | "metric" | "1"
            );
            SPEEDO_METRIC.store(metric, Relaxed);
        }
        if let Some(layout) = saved.get("menu_layout").and_then(|v| MenuLayout::parse(v)) {
            MENU_LAYOUT.store(layout as u8, Relaxed);
        }
        if let Some(w) = saved
            .get("menu_width")
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite())
        {
            MENU_WIDTH.store(w.clamp(420.0, 820.0).to_bits(), Relaxed);
        }
        if let Some(h) = saved
            .get("menu_height")
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite())
        {
            MENU_HEIGHT.store(h.clamp(420.0, 960.0).to_bits(), Relaxed);
        }
        if let Some(x) = saved
            .get("menu_pos_x")
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite())
        {
            MENU_POS_X.store(x.clamp(0.0, 1.0).to_bits(), Relaxed);
        }
        if let Some(y) = saved
            .get("menu_pos_y")
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite())
        {
            MENU_POS_Y.store(y.clamp(0.0, 1.0).to_bits(), Relaxed);
        }
        if let Some(op) = saved
            .get("menu_opacity")
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite())
        {
            MENU_OPACITY.store(op.clamp(0.50, 1.0).to_bits(), Relaxed);
        }
        if let Some(op) = saved
            .get("speedo_opacity")
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite())
        {
            SPEEDO_OPACITY.store(op.clamp(0.30, 1.0).to_bits(), Relaxed);
        }
        if let Some(pt) = saved.get("menu_passthrough").and_then(|v| parse_bool(v)) {
            MENU_PASSTHROUGH.store(pt, Relaxed);
            feed::set_menu_passthrough(pt);
        }
        let scale = std::env::var("LARP_OVERLAY_SCALE")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .or_else(|| saved.get("overlay_scale").and_then(|v| v.parse::<f32>().ok()))
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.75, 2.0))
            .unwrap_or(DEFAULT_OVERLAY_SCALE);
        OVERLAY_SCALE.store(scale.to_bits(), Relaxed);
    });
}

fn save_key(key: &str, value: &str) {
    let Some(path) = settings_path() else { return };
    let _guard = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut map = std::fs::read_to_string(&path)
        .ok()
        .map(|t| parse_settings_map(&t))
        .unwrap_or_default();
    map.insert(key.to_owned(), value.to_owned());
    let mut text = String::from("# Larp cheat/trainer overlay settings\n");
    for (k, v) in &map {
        text.push_str(k);
        text.push('=');
        text.push_str(v);
        text.push('\n');
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if std::fs::write(&tmp, text.as_bytes()).is_ok()
        && std::fs::rename(&tmp, &path).is_err()
    {
        let _ = std::fs::write(&path, text.as_bytes());
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn menu_open() -> bool {
    MENU.load(Relaxed)
}

pub fn overlay_active() -> bool {
    enabled() && menu_open()
}

pub fn overlay_captures_mouse() -> bool {
    overlay_active()
}

pub fn captured() -> bool {
    overlay_active() && (!menu_passthrough() || ui::wants_keyboard())
}

pub fn set_menu(open: bool) {
    ensure_loaded();
    if !enabled() || MENU.swap(open, Relaxed) == open {
        return;
    }
    if open {
        if let Some(close_settings) = CLOSE_SETTINGS_CB.get() {
            close_settings();
        }
    } else {
        ui::set_wants_keyboard(false);
    }
    feed::set_menu_open(overlay_active());
    tracing::info!(open, "trainer: cheat menu (F4 / Insert)");
    #[cfg(windows)]
    input::menu_changed(open);
}

pub fn speedo_enabled() -> bool {
    ensure_loaded();
    SPEEDO.load(Relaxed)
}

pub fn set_speedo(on: bool) {
    ensure_loaded();
    SPEEDO.store(on, Relaxed);
    feed::set_speedo_enabled(on);
    save_key("speedo", if on { "1" } else { "0" });
}

pub fn speedo_metric() -> bool {
    ensure_loaded();
    SPEEDO_METRIC.load(Relaxed)
}

pub fn set_speedo_metric(metric: bool) {
    ensure_loaded();
    SPEEDO_METRIC.store(metric, Relaxed);
    save_key("speedo_unit", if metric { "kmh" } else { "mph" });
}

pub fn speedo_shown() -> bool {
    enabled() && speedo_enabled() && feed::speedo_active()
}

pub(crate) fn shown() -> bool {
    enabled() && (menu_open() || speedo_shown())
}

pub fn menu_layout() -> MenuLayout {
    ensure_loaded();
    match MENU_LAYOUT.load(Relaxed) {
        1 => MenuLayout::Right,
        2 => MenuLayout::Floating,
        _ => MenuLayout::Left,
    }
}

pub fn set_menu_layout(layout: MenuLayout) {
    ensure_loaded();
    MENU_LAYOUT.store(layout as u8, Relaxed);
    save_key("menu_layout", layout.as_str());
}

pub(crate) fn menu_width() -> f32 {
    ensure_loaded();
    f32::from_bits(MENU_WIDTH.load(Relaxed)).clamp(420.0, 820.0)
}

pub(crate) fn set_menu_width(w: f32, save: bool) {
    ensure_loaded();
    let clamped = w.clamp(420.0, 820.0);
    MENU_WIDTH.store(clamped.to_bits(), Relaxed);
    if save {
        save_key("menu_width", &format!("{clamped:.0}"));
    }
}

pub(crate) fn menu_height() -> f32 {
    ensure_loaded();
    f32::from_bits(MENU_HEIGHT.load(Relaxed)).clamp(420.0, 960.0)
}

pub(crate) fn set_menu_height(h: f32, save: bool) {
    ensure_loaded();
    let clamped = h.clamp(420.0, 960.0);
    MENU_HEIGHT.store(clamped.to_bits(), Relaxed);
    if save {
        save_key("menu_height", &format!("{clamped:.0}"));
    }
}

pub(crate) fn menu_pos() -> (f32, f32) {
    ensure_loaded();
    (
        f32::from_bits(MENU_POS_X.load(Relaxed)).clamp(0.0, 1.0),
        f32::from_bits(MENU_POS_Y.load(Relaxed)).clamp(0.0, 1.0),
    )
}

pub(crate) fn set_menu_pos(nx: f32, ny: f32, save: bool) {
    ensure_loaded();
    let cx = nx.clamp(0.0, 1.0);
    let cy = ny.clamp(0.0, 1.0);
    MENU_POS_X.store(cx.to_bits(), Relaxed);
    MENU_POS_Y.store(cy.to_bits(), Relaxed);
    if save {
        save_key("menu_pos_x", &format!("{cx:.4}"));
        save_key("menu_pos_y", &format!("{cy:.4}"));
    }
}

pub(crate) fn reset_menu_window() {
    set_menu_width(DEFAULT_MENU_WIDTH, true);
    set_menu_height(DEFAULT_MENU_HEIGHT, true);
    set_menu_pos(DEFAULT_MENU_POS_X, DEFAULT_MENU_POS_Y, true);
    set_menu_opacity(DEFAULT_MENU_OPACITY, true);
}

pub(crate) fn menu_opacity() -> f32 {
    ensure_loaded();
    f32::from_bits(MENU_OPACITY.load(Relaxed)).clamp(0.50, 1.0)
}

pub(crate) fn set_menu_opacity(v: f32, save: bool) {
    ensure_loaded();
    let clamped = v.clamp(0.50, 1.0);
    MENU_OPACITY.store(clamped.to_bits(), Relaxed);
    if save {
        save_key("menu_opacity", &format!("{clamped:.2}"));
    }
}

pub(crate) fn speedo_opacity() -> f32 {
    ensure_loaded();
    f32::from_bits(SPEEDO_OPACITY.load(Relaxed)).clamp(0.30, 1.0)
}

pub(crate) fn set_speedo_opacity(v: f32, save: bool) {
    ensure_loaded();
    let clamped = v.clamp(0.30, 1.0);
    SPEEDO_OPACITY.store(clamped.to_bits(), Relaxed);
    if save {
        save_key("speedo_opacity", &format!("{clamped:.2}"));
    }
}

pub fn menu_passthrough() -> bool {
    ensure_loaded();
    MENU_PASSTHROUGH.load(Relaxed)
}

pub fn set_menu_passthrough(on: bool) {
    ensure_loaded();
    MENU_PASSTHROUGH.store(on, Relaxed);
    feed::set_menu_passthrough(on);
    feed::set_menu_open(overlay_active());
    save_key("menu_passthrough", if on { "1" } else { "0" });
}

pub(crate) fn overlay_scale() -> f32 {
    ensure_loaded();
    f32::from_bits(OVERLAY_SCALE.load(Relaxed)).clamp(0.75, 2.0)
}

pub(crate) fn set_overlay_scale(scale: f32, save: bool) {
    ensure_loaded();
    let clamped = scale.clamp(0.75, 2.0);
    OVERLAY_SCALE.store(clamped.to_bits(), Relaxed);
    if save {
        save_key("overlay_scale", &format!("{clamped:.2}"));
    }
}

#[cfg(windows)]
static RENDERER: Mutex<Option<TrainerRenderer>> = Mutex::new(None);

/// Per-frame housekeeping called from `Host::present` (before FG dispatch).
#[cfg(windows)]
pub(crate) fn frame() {
    if !enabled() {
        return;
    }
    ensure_loaded();
    input::poll();
    feed::title_thread_point();
}

/// Draws the egui trainer / speedometer directly onto `back` (assumed in
/// `COPY_DEST`, restored to `COPY_DEST`). Returns transient D3D12 resources
/// that the caller must retire on the command list's completion fence.
#[cfg(windows)]
pub(crate) fn draw(
    host: &crate::host::Host,
    list: &windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,
    back: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    size: (u32, u32),
) -> Option<Vec<windows::Win32::Graphics::Direct3D12::ID3D12Resource>> {
    if !enabled() || size.0 == 0 || size.1 == 0 {
        return None;
    }
    let mut guard = RENDERER.lock().unwrap_or_else(|e| e.into_inner());
    let renderer = guard.get_or_insert_with(TrainerRenderer::new);
    renderer.draw(host, list, back, format, size)
}

#[cfg(windows)]
struct TrainerRenderer {
    ctx: egui::Context,
    painter: Option<paint::Painter>,
    failed: bool,
    state: ui::MenuState,
    started: std::time::Instant,
}

#[cfg(windows)]
impl TrainerRenderer {
    fn new() -> Self {
        ensure_loaded();
        let ctx = egui::Context::default();
        ui::apply_style(&ctx);
        Self {
            ctx,
            painter: None,
            failed: false,
            state: ui::MenuState::default(),
            started: std::time::Instant::now(),
        }
    }

    fn draw(
        &mut self,
        host: &crate::host::Host,
        list: &windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,
        back: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
        size: (u32, u32),
    ) -> Option<Vec<windows::Win32::Graphics::Direct3D12::ID3D12Resource>> {
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_RENDER_TARGET,
        };

        if self.failed || !enabled() || size.0 == 0 || size.1 == 0 {
            return None;
        }
        let open = menu_open();
        let speedo = speedo_shown();
        if !open && !speedo {
            ui::set_wants_keyboard(false);
            return None;
        }
        if self.painter.is_none() {
            match paint::Painter::new(&host.device) {
                Ok(p) => self.painter = Some(p),
                Err(e) => {
                    tracing::warn!(error = %e, "trainer: D3D12 egui painter failed to initialize");
                    self.failed = true;
                    return None;
                }
            }
        }
        let painter = self.painter.as_mut()?;

        let base_dpi = (size.1 as f32 / 1080.0).clamp(1.0, 2.0);
        let pixels_per_point = (base_dpi * overlay_scale()).clamp(0.75, 3.0);
        let screen_pts = egui::vec2(size.0 as f32 / pixels_per_point, size.1 as f32 / pixels_per_point);

        let mut events = Vec::new();
        let mut last_mods = egui::Modifiers::default();
        if open {
            for (raw, m) in input::take() {
                let modifiers = egui::Modifiers {
                    alt: m.alt,
                    ctrl: m.ctrl,
                    shift: m.shift,
                    mac_cmd: false,
                    command: m.ctrl,
                };
                last_mods = modifiers;
                match raw {
                    input::Raw::Moved([sx, sy]) => {
                        events.push(egui::Event::PointerMoved(egui::pos2(sx * screen_pts.x, sy * screen_pts.y)));
                    }
                    input::Raw::Button { at: [sx, sy], button, pressed } => {
                        let btn = match button {
                            0 => egui::PointerButton::Primary,
                            1 => egui::PointerButton::Secondary,
                            _ => egui::PointerButton::Middle,
                        };
                        events.push(egui::Event::PointerButton {
                            pos: egui::pos2(sx * screen_pts.x, sy * screen_pts.y),
                            button: btn,
                            pressed,
                            modifiers,
                        });
                    }
                    input::Raw::Wheel([dx, dy]) => {
                        events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Line,
                            delta: egui::vec2(dx * 3.0, dy * 3.0),
                            modifiers,
                        });
                    }
                    input::Raw::Key { vk, pressed, repeat } => {
                        if let Some(key) = vk_to_egui_key(vk) {
                            events.push(egui::Event::Key {
                                key,
                                physical_key: None,
                                pressed,
                                repeat,
                                modifiers,
                            });
                        }
                    }
                    input::Raw::Text(text) => {
                        events.push(egui::Event::Text(text));
                    }
                    input::Raw::Gone => {
                        events.push(egui::Event::PointerGone);
                    }
                }
            }
        }

        let mut raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen_pts)),
            time: Some(self.started.elapsed().as_secs_f64()),
            modifiers: last_mods,
            events,
            ..Default::default()
        };
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(pixels_per_point);

        let telem = if speedo { Some(feed::vehicle_telemetry()) } else { None };
        let metric = speedo_metric();
        let mut keep_open = open;

        let out = self.ctx.run(raw_input, |ctx| {
            if let Some(ref t) = telem {
                ui::vehicle_speedo(ctx, t, metric);
            }
            if open {
                keep_open = ui::menu(ctx, &mut self.state);
            }
        });

        ui::set_wants_keyboard(open && self.ctx.wants_keyboard_input());
        if open {
            input::set_cursor(match out.platform_output.cursor_icon {
                egui::CursorIcon::Text => input::Cursor::Text,
                egui::CursorIcon::PointingHand => input::Cursor::Hand,
                egui::CursorIcon::ResizeHorizontal => input::Cursor::SizeWe,
                egui::CursorIcon::ResizeVertical => input::Cursor::SizeNs,
                egui::CursorIcon::Grab | egui::CursorIcon::Grabbing | egui::CursorIcon::Move => {
                    input::Cursor::SizeAll
                }
                egui::CursorIcon::ResizeNwSe => input::Cursor::SizeNwSe,
                _ => input::Cursor::Arrow,
            });
            if !keep_open {
                set_menu(false);
            }
        }

        let meshes = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        if meshes.is_empty() && out.textures_delta.is_empty() {
            return None;
        }
        let mut retired = Vec::new();
        painter.set_textures(host, list, &out.textures_delta, &mut retired);
        if !meshes.is_empty() {
            // SAFETY: `back` arrives in `COPY_DEST` and is restored to `COPY_DEST` after egui renders.
            unsafe {
                list.ResourceBarrier(&[crate::host::transition(
                    back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
            }
            if let Err(e) = painter.paint(
                host,
                list,
                back,
                format,
                size,
                out.pixels_per_point,
                &meshes,
                &mut retired,
            ) {
                tracing::warn!(error = %e, "trainer: egui draw failed");
            }
            // SAFETY: restore `back` to `COPY_DEST` for the presenter's trailing PRESENT barrier.
            unsafe {
                list.ResourceBarrier(&[crate::host::transition(
                    back,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
            }
        }
        painter.free_textures(&out.textures_delta, &mut retired);
        (!retired.is_empty()).then_some(retired)
    }
}

#[cfg(windows)]
fn vk_to_egui_key(vk: u16) -> Option<egui::Key> {
    use egui::Key;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    Some(match vk {
        VK_BACK => Key::Backspace,
        VK_TAB => Key::Tab,
        VK_RETURN => Key::Enter,
        VK_ESCAPE => Key::Escape,
        VK_SPACE => Key::Space,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_END => Key::End,
        VK_HOME => Key::Home,
        VK_LEFT => Key::ArrowLeft,
        VK_UP => Key::ArrowUp,
        VK_RIGHT => Key::ArrowRight,
        VK_DOWN => Key::ArrowDown,
        VK_INSERT => Key::Insert,
        VK_DELETE => Key::Delete,
        0x30 => Key::Num0,
        0x31 => Key::Num1,
        0x32 => Key::Num2,
        0x33 => Key::Num3,
        0x34 => Key::Num4,
        0x35 => Key::Num5,
        0x36 => Key::Num6,
        0x37 => Key::Num7,
        0x38 => Key::Num8,
        0x39 => Key::Num9,
        0x41 => Key::A,
        0x42 => Key::B,
        0x43 => Key::C,
        0x44 => Key::D,
        0x45 => Key::E,
        0x46 => Key::F,
        0x47 => Key::G,
        0x48 => Key::H,
        0x49 => Key::I,
        0x4A => Key::J,
        0x4B => Key::K,
        0x4C => Key::L,
        0x4D => Key::M,
        0x4E => Key::N,
        0x4F => Key::O,
        0x50 => Key::P,
        0x51 => Key::Q,
        0x52 => Key::R,
        0x53 => Key::S,
        0x54 => Key::T,
        0x55 => Key::U,
        0x56 => Key::V,
        0x57 => Key::W,
        0x58 => Key::X,
        0x59 => Key::Y,
        0x5A => Key::Z,
        VK_OEM_MINUS => Key::Minus,
        VK_OEM_PLUS => Key::Equals,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_open_feed_stays_true_with_passthrough_enabled() {
        let prev_pt = MENU_PASSTHROUGH.load(Relaxed);
        let prev_menu = MENU.load(Relaxed);
        MENU_PASSTHROUGH.store(true, Relaxed);
        feed::set_menu_passthrough(true);
        MENU.store(false, Relaxed);
        feed::set_menu_open(false);

        set_menu(true);
        assert!(feed::menu_open());
        assert!(overlay_captures_mouse());
        assert!(!captured());

        set_menu(false);
        assert!(!feed::menu_open());
        assert!(!overlay_captures_mouse());

        MENU.store(prev_menu, Relaxed);
        MENU_PASSTHROUGH.store(prev_pt, Relaxed);
        feed::set_menu_passthrough(prev_pt);
        feed::set_menu_open(overlay_active());
    }

    #[test]
    fn settings_path_never_touches_saves() {
        if let Some(p) = settings_path() {
            let s = p.to_string_lossy().to_ascii_lowercase();
            assert!(s.ends_with("trainer_overlay.txt"), "{s}");
            assert!(!s.contains("\\storage\\"), "{s}");
        }
    }
}
