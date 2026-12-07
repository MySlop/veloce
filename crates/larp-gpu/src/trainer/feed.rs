//! Shared cross-crate feed between the `F4` / `Insert` cheat/trainer/HUD
//! overlay (`victory-gpu`), the native `F1` settings menu (`host/menu.rs`),
//! and the HLE cheat/camera/postfx runtime (`victory-hle`).
//!
//! - Cheats & Live Tunables (`larp_hle::title_cheats`): verified per-cheat
//!   availability, queued actions, continuous ticks, live catalogs (vehicles,
//!   weapons, weather, wardrobe), Free-Cam & live FOV controls.
//! - Vehicle Speedometer (`VehicleTelemetry`): live in-vehicle RPM, speed,
//!   gear, throttle/brake/handbrake, steering, health, and vehicle name.
//! - Live PostFX (`Vignette` & `Depth of Field`): synchronized live between
//!   `F1` settings menu, `F4`/`Insert` overlay, and `larp_loader::postfx`.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Where a requested cheat/action stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Asked, not taken by the game yet.
    Waiting,
    /// The game took it and applied it.
    Applied,
    /// Refused or failed, with the reason in the text.
    Refused,
}

/// A cheat exposed by the `F4` / `Insert` trainer overlay (`larp_hle::title_cheats`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cheat {
    /// The player's health back to full.
    Heal,
    /// No wanted level.
    ClearWanted,
    /// One star more.
    WantedUp,
    /// One star less.
    WantedDown,
    /// Keep wanted level at zero on the game's update.
    NeverWanted(bool),
    /// The player's vehicle repaired.
    RepairVehicle,
    /// Keep the player's current vehicle repaired on the game's update.
    VehicleGodMode(bool),
    /// Flip the player's current vehicle upright.
    FlipVehicle,
    /// Delete the player's current (or last spawned) vehicle.
    DeleteVehicle,
    /// Warp the player into the driver seat of the last spawned vehicle.
    WarpIntoLastVehicle,
    /// The next weather.
    NextWeather,
    /// Set weather immediately by table index, optionally locking it.
    SetWeather { index: u32, lock: bool },
    /// The clock moved on to this hour (0-23).
    SetHour(u8),
    /// Set exact clock time (hour, minute).
    SetTime { hour: u8, minute: u8 },
    /// Pause or resume the in-game clock.
    FreezeTime(bool),
    /// Spawn a vehicle by its 64-bit model hash, optionally warping inside.
    SpawnVehicle { hash: u64, warp_in: bool },
    /// Give a weapon by its 32-bit weapon hash (with full ammo when applicable).
    GiveWeapon { hash: u32, equip: bool },
    /// Cash added to the player's inventory by the game's own reward path.
    AddCash,
    /// God mode turned on (`true`) or off.
    GodMode(bool),
    /// Infinite ammo & bottomless clip for equipped weapons and vehicle weapons.
    InfiniteAmmo(bool),
    /// Infinite stamina: pins the player's sprint/motion stamina.
    InfiniteStamina(bool),
    /// Teleport the player (or their current vehicle) to the active map GPS waypoint.
    TeleportWaypoint,
    /// Global game simulation time scale (`f32::to_bits`).
    SetTimeScale(u32),
    /// Global world Z-gravity (`f32::to_bits`, default `-9.8`).
    SetGravity(u32),
    /// Instant full-map Fog-of-War reveal on pause map & minimap.
    RevealMap(bool),
    /// Toggle Free-Cam mode (flies camera independently via camera frame hook).
    FreeCam(bool),
    /// Teleport the player (or active vehicle) to the current Free-Cam position.
    TeleportToFreeCam,
    /// Scan all registered Live Tunable Manager groups and `parStructure` fields.
    RefreshTunables,
    /// Drain and apply queued live tunable edits/resets on the game thread.
    ApplyTunableEdit,
    /// Stream (if needed) and equip a clothing item or full outfit live.
    EquipClothing { hash: u32, is_outfit: bool },
    /// Remove a clothing item or outfit from the player ped.
    RemoveClothing { hash: u32, is_outfit: bool },
    /// Refresh live vehicle, weapon, weather, and character clothing catalogs.
    RefreshCatalogs,
}

/// A vehicle discovered live from the game's vehicle metadata store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VehicleEntry {
    pub hash: u64,
    pub name: String,
    pub make: String,
    pub class_name: String,
}

impl VehicleEntry {
    pub fn display_label(&self) -> String {
        if self.make.is_empty() || self.name.to_ascii_lowercase().starts_with(&self.make.to_ascii_lowercase()) {
            self.name.clone()
        } else {
            format!("{} {}", self.make, self.name)
        }
    }
}

/// A weapon discovered live from the game's weapon metadata store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeaponEntry {
    pub hash: u32,
    pub name: String,
    pub category: String,
    pub has_ammo: bool,
}

/// A weather type discovered live from `g_pWeatherTypeTable`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeatherEntry {
    pub index: u32,
    pub hash: u32,
    pub name: String,
}

/// Live weather catalog + current active weather indices.
#[derive(Clone, Debug, Default)]
pub struct WeatherCatalog {
    pub entries: Vec<WeatherEntry>,
    pub current_from: u32,
    pub current_to: u32,
    pub locked: bool,
}

/// A clothing item or full outfit discovered live for the current character.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClothingEntry {
    pub hash: u32,
    pub name: String,
    pub category: String,
    pub category_hash: u32,
    pub is_outfit: bool,
}

/// Live wardrobe catalog for the active player character.
#[derive(Clone, Debug, Default)]
pub struct ClothingCatalog {
    pub bucket: u8,
    pub character_label: String,
    pub outfits: Vec<ClothingEntry>,
    pub items: Vec<ClothingEntry>,
    pub categories: Vec<String>,
}

/// A live typed value inside a RAGE `parStructure` tunable object.
#[derive(Clone, Debug, PartialEq)]
pub enum TunableValue {
    Bool(bool),
    I8(i8),
    U8(u8),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
}

impl TunableValue {
    pub fn type_tag(&self) -> &'static str {
        match self {
            Self::Bool(_) => "BOOL",
            Self::I8(_) => "I8",
            Self::U8(_) => "U8",
            Self::I16(_) => "I16",
            Self::U16(_) => "U16",
            Self::I32(_) => "I32",
            Self::U32(_) => "U32",
            Self::I64(_) => "I64",
            Self::U64(_) => "U64",
            Self::F32(_) => "F32",
            Self::F64(_) => "F64",
            Self::Vec2(_) => "VEC2",
            Self::Vec3(_) => "VEC3",
            Self::Vec4(_) => "VEC4",
        }
    }

    pub fn format_short(&self) -> String {
        match self {
            Self::Bool(v) => if *v { "true" } else { "false" }.to_owned(),
            Self::I8(v) => v.to_string(),
            Self::U8(v) => v.to_string(),
            Self::I16(v) => v.to_string(),
            Self::U16(v) => v.to_string(),
            Self::I32(v) => v.to_string(),
            Self::U32(v) => v.to_string(),
            Self::I64(v) => v.to_string(),
            Self::U64(v) => v.to_string(),
            Self::F32(v) => format!("{v:.3}"),
            Self::F64(v) => format!("{v:.3}"),
            Self::Vec2(v) => format!("({:.2}, {:.2})", v[0], v[1]),
            Self::Vec3(v) => format!("({:.2}, {:.2}, {:.2})", v[0], v[1], v[2]),
            Self::Vec4(v) => format!("({:.2}, {:.2}, {:.2}, {:.2})", v[0], v[1], v[2], v[3]),
        }
    }
}

/// A single reflected field inside a registered Live Tunable Manager object.
#[derive(Clone, Debug)]
pub struct TunableField {
    pub obj_ptr: usize,
    pub obj_index: u16,
    pub obj_hash: u32,
    pub obj_name: String,
    pub struct_hash: u32,
    pub offset: u32,
    pub name_hash: u32,
    pub name: String,
    pub value: TunableValue,
    pub original: TunableValue,
}

impl TunableField {
    pub fn is_modified(&self) -> bool {
        self.value != self.original
    }
}

/// A tunable group registered in `DAT_14875b708`.
#[derive(Clone, Debug)]
pub struct TunableGroup {
    pub name: String,
    pub flag: u32,
    pub object_count: u16,
    pub fields: Vec<TunableField>,
}

/// Queued live edit or reset sent from the Tunables tab to the game thread.
#[derive(Clone, Debug)]
pub enum TunableEdit {
    SetField { obj_ptr: usize, offset: u32, value: TunableValue },
    ResetGroup { group_name: String },
}

impl Cheat {
    pub const ALL: [Cheat; 32] = [
        Cheat::Heal,
        Cheat::ClearWanted,
        Cheat::WantedUp,
        Cheat::WantedDown,
        Cheat::NeverWanted(false),
        Cheat::RepairVehicle,
        Cheat::VehicleGodMode(false),
        Cheat::FlipVehicle,
        Cheat::DeleteVehicle,
        Cheat::WarpIntoLastVehicle,
        Cheat::NextWeather,
        Cheat::SetWeather { index: 0, lock: false },
        Cheat::SetHour(0),
        Cheat::SetTime { hour: 0, minute: 0 },
        Cheat::FreezeTime(false),
        Cheat::SpawnVehicle { hash: 0, warp_in: false },
        Cheat::GiveWeapon { hash: 0, equip: false },
        Cheat::AddCash,
        Cheat::GodMode(false),
        Cheat::InfiniteAmmo(false),
        Cheat::InfiniteStamina(false),
        Cheat::TeleportWaypoint,
        Cheat::SetTimeScale(0),
        Cheat::SetGravity(0),
        Cheat::RevealMap(false),
        Cheat::FreeCam(false),
        Cheat::TeleportToFreeCam,
        Cheat::RefreshTunables,
        Cheat::ApplyTunableEdit,
        Cheat::EquipClothing { hash: 0, is_outfit: false },
        Cheat::RemoveClothing { hash: 0, is_outfit: false },
        Cheat::RefreshCatalogs,
    ];

    pub fn kind(self) -> Cheat {
        match self {
            Cheat::NeverWanted(_) => Cheat::NeverWanted(false),
            Cheat::VehicleGodMode(_) => Cheat::VehicleGodMode(false),
            Cheat::SetWeather { .. } => Cheat::SetWeather { index: 0, lock: false },
            Cheat::SetHour(_) => Cheat::SetHour(0),
            Cheat::SetTime { .. } => Cheat::SetTime { hour: 0, minute: 0 },
            Cheat::FreezeTime(_) => Cheat::FreezeTime(false),
            Cheat::SpawnVehicle { .. } => Cheat::SpawnVehicle { hash: 0, warp_in: false },
            Cheat::GiveWeapon { .. } => Cheat::GiveWeapon { hash: 0, equip: false },
            Cheat::GodMode(_) => Cheat::GodMode(false),
            Cheat::InfiniteAmmo(_) => Cheat::InfiniteAmmo(false),
            Cheat::InfiniteStamina(_) => Cheat::InfiniteStamina(false),
            Cheat::SetTimeScale(_) => Cheat::SetTimeScale(0),
            Cheat::SetGravity(_) => Cheat::SetGravity(0),
            Cheat::RevealMap(_) => Cheat::RevealMap(false),
            Cheat::FreeCam(_) => Cheat::FreeCam(false),
            Cheat::EquipClothing { .. } => Cheat::EquipClothing { hash: 0, is_outfit: false },
            Cheat::RemoveClothing { .. } => Cheat::RemoveClothing { hash: 0, is_outfit: false },
            c => c,
        }
    }

    pub fn kind_index(self) -> usize {
        let k = self.kind();
        Cheat::ALL.iter().position(|&c| c == k).unwrap_or(0)
    }

    pub fn label(self) -> &'static str {
        match self {
            Cheat::Heal => "Heal",
            Cheat::ClearWanted => "Clear wanted level",
            Cheat::WantedUp => "Wanted level +1",
            Cheat::WantedDown => "Wanted level -1",
            Cheat::NeverWanted(_) => "Never wanted",
            Cheat::RepairVehicle => "Repair vehicle",
            Cheat::VehicleGodMode(_) => "Vehicle god mode",
            Cheat::FlipVehicle => "Flip vehicle upright",
            Cheat::DeleteVehicle => "Delete vehicle",
            Cheat::WarpIntoLastVehicle => "Enter last vehicle",
            Cheat::NextWeather => "Next weather",
            Cheat::SetWeather { .. } => "Set weather",
            Cheat::SetHour(_) => "Time of day",
            Cheat::SetTime { .. } => "Set clock time",
            Cheat::FreezeTime(_) => "Freeze time",
            Cheat::SpawnVehicle { .. } => "Spawn vehicle",
            Cheat::GiveWeapon { .. } => "Give weapon",
            Cheat::AddCash => "Add cash",
            Cheat::GodMode(_) => "God mode",
            Cheat::InfiniteAmmo(_) => "Infinite ammo",
            Cheat::InfiniteStamina(_) => "Infinite stamina",
            Cheat::TeleportWaypoint => "Teleport to waypoint",
            Cheat::SetTimeScale(_) => "Time scale",
            Cheat::SetGravity(_) => "World gravity",
            Cheat::RevealMap(_) => "Reveal full map",
            Cheat::FreeCam(_) => "Free-Cam",
            Cheat::TeleportToFreeCam => "Teleport to Free-Cam",
            Cheat::RefreshTunables => "Refresh tunables",
            Cheat::ApplyTunableEdit => "Edit tunable",
            Cheat::EquipClothing { is_outfit: true, .. } => "Equip outfit",
            Cheat::EquipClothing { is_outfit: false, .. } => "Equip clothing",
            Cheat::RemoveClothing { is_outfit: true, .. } => "Remove outfit",
            Cheat::RemoveClothing { is_outfit: false, .. } => "Remove clothing",
            Cheat::RefreshCatalogs => "Refresh catalogs",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Cheats {
    pub(crate) each: Option<Vec<(Cheat, Result<(), String>)>>,
    pub(crate) done: Vec<(Cheat, Outcome, String, Instant)>,
}

static CHEATS: Mutex<Cheats> = Mutex::new(Cheats { each: None, done: Vec::new() });
static CHEAT_QUEUE: Mutex<VecDeque<(Cheat, Instant)>> = Mutex::new(VecDeque::new());
static CHEAT_PENDING: AtomicBool = AtomicBool::new(false);
static CHEAT_THREAD_POINT: OnceLock<fn()> = OnceLock::new();
static CHEAT_TICKING: AtomicBool = AtomicBool::new(false);
static CHEATS_ON_INIT: OnceLock<()> = OnceLock::new();
static CHEATS_ON: AtomicBool = AtomicBool::new(true);

static GOD_MODE: AtomicBool = AtomicBool::new(false);
static NEVER_WANTED: AtomicBool = AtomicBool::new(false);
static VEHICLE_GOD_MODE: AtomicBool = AtomicBool::new(false);
static FREEZE_TIME: AtomicBool = AtomicBool::new(false);
static INFINITE_AMMO: AtomicBool = AtomicBool::new(false);
static INFINITE_STAMINA: AtomicBool = AtomicBool::new(false);
static TIME_SCALE_BITS: AtomicU32 = AtomicU32::new(1.0_f32.to_bits());
static GRAVITY_BITS: AtomicU32 = AtomicU32::new((-9.8_f32).to_bits());
static REVEAL_MAP: AtomicBool = AtomicBool::new(false);
static CAMERA_HOOKED: AtomicBool = AtomicBool::new(false);
static CAMERA_NATIVE_FOV: AtomicU32 = AtomicU32::new(0.0_f32.to_bits());
static CAMERA_FOV_OVERRIDE: AtomicU32 = AtomicU32::new(0.0_f32.to_bits());
static FREECAM_ON: AtomicBool = AtomicBool::new(false);
static FREECAM_FREEZE_PLAYER: AtomicBool = AtomicBool::new(true);
static FREECAM_SPEED: AtomicU32 = AtomicU32::new(18.0_f32.to_bits());
static FREECAM_POS: Mutex<[f32; 3]> = Mutex::new([0.0; 3]);
static MENU_OPEN: AtomicBool = AtomicBool::new(false);
static MENU_PASSTHROUGH_FLAG: AtomicBool = AtomicBool::new(false);

static TUNABLE_GROUPS: Mutex<Vec<TunableGroup>> = Mutex::new(Vec::new());
static TUNABLE_EDITS: Mutex<Vec<TunableEdit>> = Mutex::new(Vec::new());
static TUNABLE_CUSTOM_NAMES: OnceLock<Mutex<HashMap<u32, String>>> = OnceLock::new();

static VEHICLE_CATALOG: Mutex<Vec<VehicleEntry>> = Mutex::new(Vec::new());
static WEAPON_CATALOG: Mutex<Vec<WeaponEntry>> = Mutex::new(Vec::new());
static WEATHER_CATALOG: Mutex<WeatherCatalog> = Mutex::new(WeatherCatalog {
    entries: Vec::new(),
    current_from: 0,
    current_to: 0,
    locked: false,
});
static CLOTHING_CATALOG: Mutex<ClothingCatalog> = Mutex::new(ClothingCatalog {
    bucket: 0,
    character_label: String::new(),
    outfits: Vec::new(),
    items: Vec::new(),
    categories: Vec::new(),
});

const CHEAT_QUEUE_MAX: usize = 8;

/// Optional fallback thread-point invoked when a title thread calls into the layer.
#[inline]
pub fn title_thread_point() {
    if (CHEAT_PENDING.load(Relaxed) || CHEAT_TICKING.load(Relaxed))
        && let Some(f) = CHEAT_THREAD_POINT.get()
    {
        f();
    }
    if SPEEDO_ENABLED.load(Relaxed)
        && let Some(f) = SPEEDO_THREAD_POINT.get()
    {
        f();
    }
}

pub fn set_cheat_thread_point(f: fn()) {
    let _ = CHEAT_THREAD_POINT.set(f);
}

pub fn set_cheat_ticking(on: bool) {
    CHEAT_TICKING.store(on, Relaxed);
}

pub fn set_god_mode(on: bool) {
    GOD_MODE.store(on, Relaxed);
}

pub fn god_mode() -> bool {
    GOD_MODE.load(Relaxed)
}

pub fn set_never_wanted(on: bool) {
    NEVER_WANTED.store(on, Relaxed);
}

pub fn never_wanted() -> bool {
    NEVER_WANTED.load(Relaxed)
}

pub fn set_vehicle_god_mode(on: bool) {
    VEHICLE_GOD_MODE.store(on, Relaxed);
}

pub fn vehicle_god_mode() -> bool {
    VEHICLE_GOD_MODE.load(Relaxed)
}

pub fn set_freeze_time(on: bool) {
    FREEZE_TIME.store(on, Relaxed);
}

pub fn freeze_time() -> bool {
    FREEZE_TIME.load(Relaxed)
}

pub fn set_infinite_ammo(on: bool) {
    INFINITE_AMMO.store(on, Relaxed);
}

pub fn infinite_ammo() -> bool {
    INFINITE_AMMO.load(Relaxed)
}

pub fn set_infinite_stamina(on: bool) {
    INFINITE_STAMINA.store(on, Relaxed);
}

pub fn infinite_stamina() -> bool {
    INFINITE_STAMINA.load(Relaxed)
}

pub fn set_time_scale(scale: f32) {
    TIME_SCALE_BITS.store(scale.to_bits(), Relaxed);
}

pub fn time_scale() -> f32 {
    f32::from_bits(TIME_SCALE_BITS.load(Relaxed))
}

pub fn set_gravity(gz: f32) {
    GRAVITY_BITS.store(gz.to_bits(), Relaxed);
}

pub fn gravity() -> f32 {
    f32::from_bits(GRAVITY_BITS.load(Relaxed))
}

pub fn set_reveal_map(on: bool) {
    REVEAL_MAP.store(on, Relaxed);
}

pub fn reveal_map() -> bool {
    REVEAL_MAP.load(Relaxed)
}

pub fn set_camera_hooked(on: bool) {
    CAMERA_HOOKED.store(on, Relaxed);
}

pub fn camera_hooked() -> bool {
    CAMERA_HOOKED.load(Relaxed)
}

pub(crate) fn set_menu_passthrough(on: bool) {
    MENU_PASSTHROUGH_FLAG.store(on, Relaxed);
}

pub fn menu_passthrough() -> bool {
    MENU_PASSTHROUGH_FLAG.load(Relaxed)
}

pub fn set_camera_native_fov(fov: f32) {
    CAMERA_NATIVE_FOV.store(fov.to_bits(), Relaxed);
}

pub fn camera_native_fov() -> f32 {
    f32::from_bits(CAMERA_NATIVE_FOV.load(Relaxed))
}

pub fn set_camera_fov_override(fov: f32) {
    let clamped = if fov <= 0.0 || !fov.is_finite() { 0.0 } else { fov.clamp(25.0, 120.0) };
    CAMERA_FOV_OVERRIDE.store(clamped.to_bits(), Relaxed);
}

pub fn camera_fov_override() -> f32 {
    f32::from_bits(CAMERA_FOV_OVERRIDE.load(Relaxed))
}

pub fn set_freecam_enabled(on: bool) {
    FREECAM_ON.store(on, Relaxed);
}

pub fn freecam_enabled() -> bool {
    FREECAM_ON.load(Relaxed)
}

pub fn set_freecam_freeze_player(on: bool) {
    FREECAM_FREEZE_PLAYER.store(on, Relaxed);
}

pub fn freecam_freeze_player() -> bool {
    FREECAM_FREEZE_PLAYER.load(Relaxed)
}

pub fn set_freecam_speed(mps: f32) {
    let clamped = if mps.is_finite() { mps.clamp(1.0, 200.0) } else { 18.0 };
    FREECAM_SPEED.store(clamped.to_bits(), Relaxed);
}

pub fn freecam_speed() -> f32 {
    f32::from_bits(FREECAM_SPEED.load(Relaxed))
}

pub fn set_freecam_pos(pos: [f32; 3]) {
    *FREECAM_POS.lock().unwrap_or_else(|e| e.into_inner()) = pos;
}

pub fn freecam_pos() -> [f32; 3] {
    *FREECAM_POS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_menu_open(open: bool) {
    MENU_OPEN.store(open, Relaxed);
}

pub fn menu_open() -> bool {
    MENU_OPEN.load(Relaxed)
}

pub fn publish_tunables(groups: Vec<TunableGroup>) {
    *TUNABLE_GROUPS.lock().unwrap_or_else(|e| e.into_inner()) = groups;
}

pub fn tunables() -> Vec<TunableGroup> {
    TUNABLE_GROUPS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn request_tunable_edit(edit: TunableEdit) {
    {
        let mut q = TUNABLE_EDITS.lock().unwrap_or_else(|e| e.into_inner());
        if let TunableEdit::SetField { obj_ptr, offset, .. } = &edit {
            q.retain(|e| !matches!(e, TunableEdit::SetField { obj_ptr: p, offset: o, .. } if p == obj_ptr && o == offset));
        }
        q.push(edit);
    }
    request_cheat(Cheat::ApplyTunableEdit);
}

pub fn take_tunable_edits() -> Vec<TunableEdit> {
    let mut q = TUNABLE_EDITS.lock().unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut *q)
}

/// Standard RAGE case-insensitive JOAAT-32 (`atStringHash`).
pub fn joaat_lower(s: &str) -> u32 {
    let mut h = 0u32;
    for b in s.bytes() {
        let c = match b {
            b'A'..=b'Z' => b + 32,
            b'\\' => b'/',
            _ => b,
        };
        h = h.wrapping_add(u32::from(c));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// RAGE case-sensitive signed-char JOAAT-32 (`atLiteralStringHash` / `parMember` names).
pub fn joaat_literal(s: &str) -> u32 {
    let mut h = 0u32;
    for b in s.bytes() {
        h = h.wrapping_add((b as i8) as i32 as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// Path to the user's persistent tunable field name dictionary
/// (`%LOCALAPPDATA%\larp\tunable_names.txt`, or `$LARP_HOME\tunable_names.txt`).
pub fn tunable_names_path() -> Option<PathBuf> {
    Some(super::larp_home_dir()?.join("tunable_names.txt"))
}

fn parse_tunable_names_text(text: &str, out: &mut HashMap<u32, String>) {
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once('=') {
            let lhs = lhs.trim();
            let val = rhs.trim();
            if val.is_empty() {
                continue;
            }
            let parsed = lhs
                .strip_prefix("0x")
                .or_else(|| lhs.strip_prefix("0X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| lhs.parse::<u32>().ok());
            if let Some(hash) = parsed {
                out.insert(hash, val.to_owned());
            } else {
                out.insert(joaat_literal(lhs), val.to_owned());
                out.entry(joaat_lower(lhs)).or_insert_with(|| val.to_owned());
            }
        } else {
            out.insert(joaat_literal(line), line.to_owned());
            out.entry(joaat_lower(line)).or_insert_with(|| line.to_owned());
        }
    }
}

fn custom_names_lock() -> &'static Mutex<HashMap<u32, String>> {
    TUNABLE_CUSTOM_NAMES.get_or_init(|| {
        let mut map = HashMap::new();
        if let Some(path) = tunable_names_path()
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            parse_tunable_names_text(&text, &mut map);
        }
        Mutex::new(map)
    })
}

pub fn reload_custom_tunable_names() -> HashMap<u32, String> {
    let mut map = custom_names_lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(path) = tunable_names_path()
        && let Ok(text) = std::fs::read_to_string(&path)
    {
        parse_tunable_names_text(&text, &mut map);
    }
    map.clone()
}

/// Saves a custom label for `hash` to `%LOCALAPPDATA%\larp\tunable_names.txt`.
pub fn set_custom_tunable_name(hash: u32, label: String) {
    let trimmed = label.trim().to_owned();
    {
        let mut map = custom_names_lock().lock().unwrap_or_else(|e| e.into_inner());
        if trimmed.is_empty() {
            map.remove(&hash);
        } else {
            map.insert(hash, trimmed.clone());
        }
    }
    {
        let mut groups = TUNABLE_GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        for g in groups.iter_mut() {
            for f in g.fields.iter_mut() {
                if f.name_hash == hash {
                    f.name = trimmed.clone();
                }
                if f.obj_hash == hash || f.struct_hash == hash {
                    f.obj_name = trimmed.clone();
                }
            }
        }
    }
    if let Some(path) = tunable_names_path() {
        let key = format!("{hash:#010x}");
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines: Vec<String> = old
            .lines()
            .filter(|l| {
                l.split_once('=')
                    .is_none_or(|(k, _)| !k.trim().eq_ignore_ascii_case(&key))
            })
            .map(str::to_owned)
            .collect();
        if !trimmed.is_empty() {
            lines.push(format!("{key}={trimmed}"));
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, lines.join("\n") + "\n") {
            tracing::warn!(error = %e, path = %path.display(), "tunables: could not save tunable_names.txt");
        }
    }
}

pub fn publish_vehicles(entries: Vec<VehicleEntry>) {
    *VEHICLE_CATALOG.lock().unwrap_or_else(|e| e.into_inner()) = entries;
}

pub fn vehicles() -> Vec<VehicleEntry> {
    VEHICLE_CATALOG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn publish_weapons(entries: Vec<WeaponEntry>) {
    *WEAPON_CATALOG.lock().unwrap_or_else(|e| e.into_inner()) = entries;
}

pub fn weapons() -> Vec<WeaponEntry> {
    WEAPON_CATALOG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn publish_weathers(entries: Vec<WeatherEntry>, current_from: u32, current_to: u32, locked: bool) {
    *WEATHER_CATALOG.lock().unwrap_or_else(|e| e.into_inner()) = WeatherCatalog {
        entries,
        current_from,
        current_to,
        locked,
    };
}

pub fn weathers() -> WeatherCatalog {
    WEATHER_CATALOG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn publish_clothing(catalog: ClothingCatalog) {
    *CLOTHING_CATALOG.lock().unwrap_or_else(|e| e.into_inner()) = catalog;
}

pub fn clothing() -> ClothingCatalog {
    CLOTHING_CATALOG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether trainer cheats are enabled (default `true`; set `LARP_CHEATS=0` to disable).
pub fn cheats_enabled() -> bool {
    CHEATS_ON_INIT.get_or_init(|| {
        let on = super::parse_default_on(std::env::var("LARP_CHEATS").ok().as_deref());
        CHEATS_ON.store(on, Relaxed);
    });
    CHEATS_ON.load(Relaxed)
}

pub fn set_cheats_enabled(on: bool) {
    let _ = CHEATS_ON_INIT.set(());
    CHEATS_ON.store(on, Relaxed);
}

pub fn publish_cheats(each: Vec<(Cheat, Result<(), String>)>) {
    CHEATS.lock().unwrap_or_else(|e| e.into_inner()).each = Some(each);
}

pub(crate) fn cheats() -> Cheats {
    CHEATS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn last_cheat_outcome(cheat: Cheat) -> Option<(Outcome, String)> {
    cheats().done.iter().find(|d| d.0.kind() == cheat.kind()).map(|d| (d.1, d.2.clone()))
}

pub fn cheat_outcome(cheat: Cheat, outcome: Outcome, text: String) {
    let mut cheats = CHEATS.lock().unwrap_or_else(|e| e.into_inner());
    cheats.done.retain(|d| d.0.kind() != cheat.kind());
    cheats.done.push((cheat, outcome, text, Instant::now()));
}

pub(crate) fn request_cheat(cheat: Cheat) {
    let refused = |why: &str| cheat_outcome(cheat, Outcome::Refused, why.to_owned());
    if !cheats_enabled() {
        return refused("Cheats are disabled (LARP_CHEATS=0).");
    }
    match cheats().each.as_ref().and_then(|each| each.iter().find(|e| e.0 == cheat.kind()).map(|e| e.1.clone())) {
        Some(Ok(())) => {}
        Some(Err(why)) => return refused(&why),
        None => return refused("Not checked yet: the game's code is compared once it is loaded."),
    }
    let mut queue = CHEAT_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(waiting) = queue.iter_mut().find(|q| q.0.kind() == cheat.kind()) {
        waiting.0 = cheat;
        return;
    }
    if queue.len() >= CHEAT_QUEUE_MAX {
        drop(queue);
        return refused("The game has not taken the last ones yet; try again in a moment.");
    }
    queue.push_back((cheat, Instant::now()));
    CHEAT_PENDING.store(true, Relaxed);
    drop(queue);
    tracing::info!(cheat = cheat.label(), "overlay: cheat requested");
    cheat_outcome(cheat, Outcome::Waiting, "Asked; waiting for one of the game's threads.".to_owned());
}

#[inline]
pub fn cheats_pending() -> bool {
    CHEAT_PENDING.load(Relaxed)
}

#[inline]
pub fn cheat_wants_thread() -> bool {
    CHEAT_PENDING.load(Relaxed) || CHEAT_TICKING.load(Relaxed)
}

pub fn cheat_request_age() -> Option<std::time::Duration> {
    CHEAT_QUEUE.lock().unwrap_or_else(|e| e.into_inner()).front().map(|q| q.1.elapsed())
}

pub fn take_cheat_request() -> Option<Cheat> {
    let mut queue = CHEAT_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let taken = queue.pop_front().map(|q| q.0);
    if queue.is_empty() {
        CHEAT_PENDING.store(false, Relaxed);
    }
    taken
}

pub fn drop_cheat_requests(why: &str) {
    while let Some(cheat) = take_cheat_request() {
        cheat_outcome(cheat, Outcome::Refused, why.to_owned());
    }
}

// ---------------------------------------------------------------------------
// Live PostFX (Vignette & Depth of Field) — Zero-Rewarm Sync (F1 <-> F4 <-> Loader)
// ---------------------------------------------------------------------------

static POSTFX_INIT: OnceLock<()> = OnceLock::new();
static VIGNETTE_ON: AtomicBool = AtomicBool::new(true);
static DOF_ON: AtomicBool = AtomicBool::new(true);
static POSTFX_CB: OnceLock<fn(bool, bool)> = OnceLock::new();

fn ensure_postfx_loaded() {
    POSTFX_INIT.get_or_init(|| {
        VIGNETTE_ON.store(super::parse_default_on(std::env::var("LARP_VIGNETTE").ok().as_deref()), Relaxed);
        DOF_ON.store(super::parse_default_on(std::env::var("LARP_DOF").ok().as_deref()), Relaxed);
    });
}

/// Live Vignette state (default `true` unless `LARP_VIGNETTE=0`).
pub fn vignette_enabled() -> bool {
    ensure_postfx_loaded();
    VIGNETTE_ON.load(Relaxed)
}

/// Live Depth of Field state (default `true` unless `LARP_DOF=0`).
pub fn dof_enabled() -> bool {
    ensure_postfx_loaded();
    DOF_ON.load(Relaxed)
}

/// Updates live Vignette state and immediately notifies `larp_loader::postfx`.
pub fn set_vignette_enabled(on: bool) {
    ensure_postfx_loaded();
    VIGNETTE_ON.store(on, Relaxed);
    notify_postfx(on, DOF_ON.load(Relaxed));
}

/// Updates live Depth of Field state and immediately notifies `larp_loader::postfx`.
pub fn set_dof_enabled(on: bool) {
    ensure_postfx_loaded();
    DOF_ON.store(on, Relaxed);
    notify_postfx(VIGNETTE_ON.load(Relaxed), on);
}

/// Registers the PostFX live toggle callback and returns the initial
/// `(vignette, dof)` states from `LARP_VIGNETTE` / `LARP_DOF`.
pub fn set_postfx_callback(cb: fn(bool, bool)) -> (bool, bool) {
    ensure_postfx_loaded();
    let _ = POSTFX_CB.set(cb);
    let state = (VIGNETTE_ON.load(Relaxed), DOF_ON.load(Relaxed));
    cb(state.0, state.1);
    state
}

/// Notifies the registered PostFX callback of updated `(vignette, dof)` states.
pub fn notify_postfx(vignette: bool, dof: bool) {
    ensure_postfx_loaded();
    VIGNETTE_ON.store(vignette, Relaxed);
    DOF_ON.store(dof, Relaxed);
    if let Some(cb) = POSTFX_CB.get() {
        cb(vignette, dof);
    }
}

// ---------------------------------------------------------------------------
// Vehicle Speedometer Telemetry
// ---------------------------------------------------------------------------

/// Live vehicle telemetry sampled on the game's simulation thread while the
/// Vehicle Speedometer toggle is enabled.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VehicleTelemetry {
    pub in_vehicle: bool,
    pub speed_mps: f32,
    pub forward_speed_mps: f32,
    pub has_rpm: bool,
    pub rpm: f32,
    pub redline_rpm: f32,
    pub idle_rpm: f32,
    pub rpm_frac: f32,
    pub has_gear: bool,
    pub gear: i16,
    pub max_gear: u16,
    pub throttle: f32,
    pub brake: f32,
    pub handbrake: bool,
    pub steering: f32,
    pub health_frac: f32,
    pub engine_on: bool,
    pub vehicle_name: String,
}

static SPEEDO_ENABLED: AtomicBool = AtomicBool::new(false);
static SPEEDO_IN_VEHICLE: AtomicBool = AtomicBool::new(false);
static VEHICLE_TELEMETRY_SEQ: AtomicU64 = AtomicU64::new(0);
static VEHICLE_TELEMETRY: Mutex<VehicleTelemetry> = Mutex::new(VehicleTelemetry {
    in_vehicle: false,
    speed_mps: 0.0,
    forward_speed_mps: 0.0,
    has_rpm: false,
    rpm: 0.0,
    redline_rpm: 0.0,
    idle_rpm: 0.0,
    rpm_frac: 0.0,
    has_gear: false,
    gear: 0,
    max_gear: 0,
    throttle: 0.0,
    brake: 0.0,
    handbrake: false,
    steering: 0.0,
    health_frac: 1.0,
    engine_on: false,
    vehicle_name: String::new(),
});
static SPEEDO_THREAD_POINT: OnceLock<fn()> = OnceLock::new();

pub fn set_speedo_thread_point(f: fn()) {
    let _ = SPEEDO_THREAD_POINT.set(f);
}

#[inline]
pub fn speedo_enabled() -> bool {
    SPEEDO_ENABLED.load(Relaxed)
}

pub(crate) fn set_speedo_enabled(enabled: bool) {
    let prev = SPEEDO_ENABLED.swap(enabled, Relaxed);
    if prev && !enabled {
        SPEEDO_IN_VEHICLE.store(false, Relaxed);
        *VEHICLE_TELEMETRY.lock().unwrap_or_else(|e| e.into_inner()) = VehicleTelemetry::default();
        VEHICLE_TELEMETRY_SEQ.fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn speedo_active() -> bool {
    SPEEDO_ENABLED.load(Relaxed) && SPEEDO_IN_VEHICLE.load(Relaxed)
}

pub fn publish_vehicle_telemetry(telemetry: VehicleTelemetry) {
    SPEEDO_IN_VEHICLE.store(telemetry.in_vehicle, Relaxed);
    *VEHICLE_TELEMETRY.lock().unwrap_or_else(|e| e.into_inner()) = telemetry;
    VEHICLE_TELEMETRY_SEQ.fetch_add(1, Relaxed);
}

pub(crate) fn vehicle_telemetry() -> VehicleTelemetry {
    VEHICLE_TELEMETRY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cheat_is_asked_for_once_and_only_when_it_can_be() {
        for (i, c) in Cheat::ALL.iter().enumerate() {
            assert_eq!(c.kind(), *c);
            assert_eq!(c.kind_index(), i);
        }
        assert_eq!(Cheat::SetHour(7).kind(), Cheat::SetHour(0));
        assert_eq!(
            Cheat::SpawnVehicle { hash: 0x1234, warp_in: true }.kind(),
            Cheat::SpawnVehicle { hash: 0, warp_in: false }
        );
        assert_eq!(
            Cheat::GiveWeapon { hash: 0x5678, equip: true }.kind(),
            Cheat::GiveWeapon { hash: 0, equip: false }
        );

        let prev = cheats_enabled();
        set_cheats_enabled(false);
        request_cheat(Cheat::Heal);
        assert!(!cheats_pending());
        assert_eq!(last_cheat_outcome(Cheat::Heal).unwrap().0, Outcome::Refused);

        set_cheats_enabled(true);
        let mut each: Vec<_> = Cheat::ALL.iter().map(|c| (*c, Ok(()))).collect();
        each[Cheat::NextWeather.kind_index()].1 = Err("Not available: another build.".to_owned());
        publish_cheats(each);
        request_cheat(Cheat::NextWeather);
        assert!(!cheats_pending());
        assert_eq!(
            last_cheat_outcome(Cheat::NextWeather),
            Some((Outcome::Refused, "Not available: another build.".to_owned()))
        );

        request_cheat(Cheat::ClearWanted);
        request_cheat(Cheat::Heal);
        request_cheat(Cheat::ClearWanted);
        assert!(cheats_pending());
        assert_eq!(take_cheat_request(), Some(Cheat::ClearWanted));
        assert_eq!(take_cheat_request(), Some(Cheat::Heal));
        assert!(!cheats_pending());

        request_cheat(Cheat::SetHour(8));
        request_cheat(Cheat::SetHour(21));
        assert_eq!(take_cheat_request(), Some(Cheat::SetHour(21)));
        assert_eq!(take_cheat_request(), None);

        drop_cheat_requests("cleanup");
        set_cheats_enabled(prev);
    }

    #[test]
    fn postfx_state_notifies_and_syncs() {
        let prev_v = vignette_enabled();
        let prev_d = dof_enabled();
        set_vignette_enabled(false);
        set_dof_enabled(false);
        assert!(!vignette_enabled());
        assert!(!dof_enabled());
        notify_postfx(true, false);
        assert!(vignette_enabled());
        assert!(!dof_enabled());
        notify_postfx(prev_v, prev_d);
    }

    #[test]
    fn tunable_names_path_uses_larp_dir() {
        if let Some(p) = tunable_names_path() {
            let s = p.to_string_lossy().to_ascii_lowercase();
            assert!(s.ends_with("tunable_names.txt"), "{s}");
            assert!(!s.contains("revictory"), "{s}");
        }
    }
}
