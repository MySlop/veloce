//! The card's memory as one budget for the whole layer: what the system
//! allows, what the layer aims to stay under, and what each pool may be
//! asked to give up for it.
//!
//! The system accounts a budget of the card's own memory to the process and
//! does not refuse what goes past it: it moves the excess to the PC's
//! memory, the card then reads it from there, and frames take seconds until
//! the device is removed (two release runs on a card with a budget of
//! 7.1 GB, as a Series S: 11.8 and 13.6 GB in use at the removal). Nothing
//! of the title's sizes itself by the host's card (its budgets are constants
//! by console), so the bound is the layer's to keep. `crate::hostmem` is
//! the account of what each pool holds; this module is what is done with it.
//!
//! **The figures.** The system's budget and use ([`figures`]) are asked once
//! a frame and held: every reader in a frame goes by the same figures, and
//! a copy made on a title thread costs no call into the system. The launch
//! may name a lower budget (`larp run --card-budget`, [`ask`]): for a
//! card other programs share, and for a run on a large card that is to
//! behave as a small one.
//!
//! **The target** is the budget less a margin ([`Figures::target`]): the
//! system's budget moves by hundreds of MB while a title runs, and what no
//! pool names (the runtime's and the driver's own) grows with it. The layer
//! aims to keep the use at or under the target.
//!
//! **The classes.** A pool is of one class ([`Class`]), which says what is
//! done with it when the use nears the target, in this order:
//! - a cache is dropped (the kept mip textures, `crate::mips` `Store::trim`;
//!   free space of the layer's heaps);
//! - what can be placed in the PC's memory instead is placed there
//!   ([`may_place`], asked when a copy is made);
//! - the title's own demand is left to the title, which bounds it by its
//!   stream budget: that budget stepped down while the world ran had the
//!   title retry refused loads tens of thousands of times a frame and shed
//!   slowly, so nothing here moves it; the player can ask for coarser
//!   streamed textures (the texture detail, [`ask_texture_drop`]), and the
//!   streaming pressure ([`Pressure`]) thins far textures first while the
//!   pool refuses or the card is past its target, which the title then
//!   streams by its own level choice;
//! - the rest is required and is never refused.
//!
//! What was given up is counted in every build and said with the account's
//! line ([`line`]).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::time::{Duration, Instant};

use crate::hostmem::Pool;

/// What may be done with a pool's memory when the use nears the target
/// (module comment), in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Class {
    /// Held to save work, made again from what the title or the layer still
    /// has: dropped first.
    Cache = 0,
    /// On the card for speed, with a variant in the PC's memory.
    Placeable,
    /// What the title streams, bounded by its own stream budget.
    TitleDemand,
    /// What the title's frame cannot do without.
    Required,
}

/// Every class, in [`Class`]'s order, with its name in the line.
pub(crate) const CLASSES: [(Class, &str); 4] = [
    (Class::Cache, "cache"),
    (Class::Placeable, "placeable"),
    (Class::TitleDemand, "the title's streaming"),
    (Class::Required, "required"),
];

/// The class of `pool`'s memory on the card. The streamed textures are two
/// classes in one pool: the kept ones are a cache, counted apart by the
/// caller (`crate::mips::kept_bytes`).
pub(crate) fn class(pool: Pool) -> Class {
    match pool {
        Pool::Streamed | Pool::Geometry => Class::TitleDemand,
        Pool::Copies | Pool::Bind => Class::Placeable,
        Pool::Textures
        | Pool::FedHeap
        | Pool::RayTracing
        | Pool::FrameGen
        | Pool::Sharpen
        | Pool::Upload
        | Pool::ReadBack
        | Pool::Diagnostics
        | Pool::AliasPool => Class::Required,
    }
}

/// The budget the launch asked for, in bytes; 0: the system's.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// The launch names a budget of the card's memory (`larp run
/// --card-budget`), in bytes: it takes the place of the system's where it
/// is lower. Call before the title runs.
pub fn ask(budget: Option<u64>) {
    ASKED.store(budget.unwrap_or(0), Relaxed);
    VRAM_TIER.store(TIER_UNINIT, Relaxed);
    cache_figures(None, 0);
    if let Some(b) = budget {
        tracing::info!("card memory: budget {} MB (--card-budget); the lower of it and the system's holds", b >> 20);
    }
}

/// The card's memory as the layer goes by it, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Figures {
    /// The budget: the system's, or the launch's where that is lower.
    pub(crate) budget: u64,
    /// The system's own budget.
    pub(crate) system: u64,
    /// The card's own memory in use, by the system's count.
    pub(crate) used: u64,
}

impl Figures {
    /// What the layer aims to stay under: the budget less a sixteenth
    /// of it, at least [`MARGIN_LEAST`]. Keeps ~690 MiB of headroom on a 12 GB
    /// card so RT / DLSS-RR / FG spikes do not spill into WDDM shared RAM.
    pub(crate) fn target(&self) -> u64 {
        self.budget.saturating_sub((self.budget / 16).max(MARGIN_LEAST))
    }

    /// The free space the streamed textures' heaps are held at while the
    /// use is near the target (`crate::mips` `Store::trim`): what the
    /// textures of the next frames take with no heap made. On `< 14 GiB`
    /// budgets (`Small` and `Mid`, 6-12 GB GPUs) where [`Self::target`]
    /// already subtracts `budget / 16`, use `budget / 32` clamped to
    /// `128..256 MiB` so double headroom does not drain the kept-mip cache
    /// well below `target`; on `>= 14 GiB` cards keep `budget / 16` up to
    /// [`RESERVE_MOST`].
    pub(crate) fn reserve(&self) -> u64 {
        if self.budget < MID_UNDER {
            (self.budget / 32).clamp(128 << 20, RESERVE_LEAST)
        } else {
            (self.budget / 16).clamp(RESERVE_LEAST, RESERVE_MOST)
        }
    }
}

/// The least margin between the budget and the target (`256 MiB`, paired with
/// `budget / 16` headroom on larger cards).
const MARGIN_LEAST: u64 = 256 << 20;
/// The bounds of [`Figures::reserve`].
const RESERVE_LEAST: u64 = 256 << 20;
const RESERVE_MOST: u64 = 1 << 30;

/// How long figures are held when no frame begins (a load).
const HELD: Duration = Duration::from_millis(50);

/// The last look at the system: the frame and the time of it, what it
/// gave, and the bytes of the streamed textures' heaps then.
struct Look {
    frame: u64,
    at: Option<Instant>,
    figures: Option<Figures>,
    heaps: u64,
}

static LOOK: Mutex<Look> = Mutex::new(Look { frame: 0, at: None, figures: None, heaps: 0 });

/// Lock-free snapshot of the latest [`look`] figures so hot-path checks
/// ([`may_grow`]) never acquire [`LOOK`]. `CACHED_BUDGET == 0` means no valid
/// sample has been cached yet.
static CACHED_USED: AtomicU64 = AtomicU64::new(0);
static CACHED_TARGET: AtomicU64 = AtomicU64::new(0);
static CACHED_BUDGET: AtomicU64 = AtomicU64::new(0);
static CACHED_HEAPS: AtomicU64 = AtomicU64::new(0);

fn cache_figures(figures: Option<Figures>, heaps: u64) {
    if let Some(f) = figures {
        CACHED_USED.store(f.used, Relaxed);
        CACHED_TARGET.store(f.target(), Relaxed);
        CACHED_HEAPS.store(heaps, Relaxed);
        // Release pairs with Acquire in `may_grow` so readers seeing a non-zero
        // budget observe the corresponding used/target/heaps values.
        CACHED_BUDGET.store(f.budget, Release);
    } else {
        CACHED_BUDGET.store(0, Release);
        CACHED_USED.store(0, Relaxed);
        CACHED_TARGET.store(0, Relaxed);
        CACHED_HEAPS.store(0, Relaxed);
    }
}

/// The figures of this frame and the streamed textures' heaps' bytes at the
/// look that gave them; the system is asked at the first call of a frame
/// (and after [`HELD`] where none begins). `None`: the system reports none,
/// or no host is made yet (the frame line's telemetry asks too, and must
/// not make one).
fn look() -> (Option<Figures>, u64) {
    // Before the look is kept: a later caller with a host gets its own.
    let Some(host) = crate::host::host_if_initialized() else {
        return (None, 0);
    };
    let frame = crate::frame::current();
    let mut l = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if l.at.is_some_and(|at| l.frame == frame && at.elapsed() < HELD) {
        return (l.figures, l.heaps);
    }
    let asked = ASKED.load(Relaxed);
    l.figures = host.video_memory().map(|[system, used, _, shared]| {
        let f = Figures {
            budget: if asked == 0 { system } else { system.min(asked) },
            system,
            used,
        };
        let _ = VRAM_TIER.compare_exchange(TIER_UNINIT, tier_for_budget(f.budget) as u8, Relaxed, Relaxed);
        crate::perflog::note_vram(f.used, f.target(), f.budget, shared);
        f
    });
    l.heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
    cache_figures(l.figures, l.heaps);
    PLACED_SINCE.store(0, Relaxed);
    (l.frame, l.at) = (frame, Some(Instant::now()));
    add(LOOKS, 1);
    if l.figures.is_some_and(|f| f.used > f.target()) {
        add(LOOKS_OVER, 1);
    }
    (l.figures, l.heaps)
}

/// The card's memory as the layer goes by it this frame; `None`: the
/// system reports no figures.
pub(crate) fn figures() -> Option<Figures> {
    look().0
}

/// Last available sample for logging. Calling look here could refresh the
/// budget and reset the allocation counters just to produce a report.
pub(crate) fn last_figures() -> Option<Figures> {
    LOOK.try_lock().ok()?.figures
}

/// The texture detail the player asked for (`larp_game` `settings.rs`
/// `Target::TextureDetail`): how many levels below the title's choice every
/// streamed texture is asked for, 0 to 2. The title's own band choice is
/// replaced whole by one that takes this many bands off its answer
/// (`apps/larp` `hooks.rs` `stream_band`); the title then drops the
/// levels through its own jobs and sets its own views. Textures loaded
/// whole with their resource have no bands and keep every level.
static TEXTURE_DROP: AtomicU64 = AtomicU64::new(0);

/// Whether the title's band choice is the layer's (`stream_band` placed).
static TEXTURE_DROP_PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The player's texture detail: `levels` below the title's choice.
pub fn ask_texture_drop(levels: u32) {
    let levels = levels.min(MOST_TEXTURE_DROP);
    if TEXTURE_DROP.swap(u64::from(levels), Relaxed) != u64::from(levels) {
        tracing::info!("card memory: streamed textures {levels} levels below the title's choice");
    }
}

/// The most levels [`ask_texture_drop`] takes: the bands are four, and the
/// coarsest stays.
const MOST_TEXTURE_DROP: u32 = 2;

/// The levels below the title's choice; read at every band the title
/// chooses.
pub fn texture_drop() -> u32 {
    TEXTURE_DROP.load(Relaxed) as u32
}

/// The levels below the title's choice for a texture the title put in
/// `band` (0 the coarsest, 3 the finest and nearest): the player's texture
/// detail, or the streaming pressure's where that asks for more
/// ([`Pressure`]). Called at every band the title chooses; the pressure is
/// stepped by the frame ([`pressure_tick`]), not here: the title chooses
/// bands only when it looks at a texture again, which may be seldom.
pub fn band_drop(band: u32) -> u32 {
    BAND_CALLS.fetch_add(1, Relaxed);
    texture_drop().max(adaptive_drop(PRESSURE_LEVEL.load(Relaxed) as u32, band))
}

/// Bands chosen since the start, for the pressure's periodic line.
static BAND_CALLS: AtomicU64 = AtomicU64::new(0);

/// The levels the streaming pressure `level` takes off a texture in `band`:
/// the farthest bands first, the nearest last, so what is in front of the
/// camera keeps its detail longest.
///
/// | level | bands 0-1 (far) | band 2 | band 3 (near) |
/// |-------|-----------------|--------|---------------|
/// | 0     | 0               | 0      | 0             |
/// | 1     | 1               | 0      | 0             |
/// | 2     | 1               | 1      | 0             |
/// | 3     | 2               | 1      | 1             |
/// | 4     | 2               | 2      | 2             |
pub(crate) fn adaptive_drop(level: u32, band: u32) -> u32 {
    let far = band <= 1;
    match level {
        0 => 0,
        1 => u32::from(far),
        2 => u32::from(band <= 2),
        3 => 1 + u32::from(far),
        _ => MOST_TEXTURE_DROP,
    }
}

/// The streaming pressure: how far the streamed textures are thinned below
/// the title's choice, by distance ([`adaptive_drop`]), so the title's
/// streamed pool and the card hold what is near and needed now.
///
/// The title's streaming is sized for a console's memory. On a small card
/// its pool fills, and the title then retries the loads refused at the
/// pool's budget without end: tens of millions of refusals a minute, each
/// under its pager's lock, the CPU spent on them and the refused models
/// (roads, faces) and their lighting left out (#3080). Thinning far textures
/// gives that room back to what is near, which the title then streams by its
/// own jobs; its own priorities and prefetch by motion stay its own.
///
/// Stepped once a frame: up one level after [`RAISE_FRAMES`] frames in a row
/// with refusals at the pool's budget or the card's use past its target;
/// down one after a calm of [`LOWER_FRAMES`] frames (no refusals, the pool
/// under nine tenths of its budget, the card under its target), the calm
/// asked for doubling each time a lowering is undone soon after
/// ([`BOUNCE_FRAMES`]), up to [`MOST_BOUNCES`] doublings. A card with room
/// stays at level 0: nothing changes there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pressure {
    pub(crate) level: u32,
    /// Frames in a row with pool refusals (`s.refused > 0`).
    hot: u32,
    /// Frames in a row with `s.card_over && self.level < CARD_OVER_MOST`.
    card_hot: u32,
    /// Frames in a row calm (neither pressed nor holding).
    calm: u32,
    /// Lowerings undone soon after, which lengthen the calm asked for.
    bounces: u32,
    /// Frames since the last lowering (saturating).
    since_lower: u32,
    /// Frames since the last raise (saturating), gating `card_over` raises
    /// behind [`POST_RAISE_COOLDOWN`].
    since_raise: u32,
}

/// One frame's figures for [`Pressure::step`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sample {
    /// Hand-outs refused at the pool's budget or for room since the last step.
    pub(crate) refused: u64,
    /// The pool's use in thousandths of its budget.
    pub(crate) pool_milli: u64,
    /// The card's use is past the layer's target (`f.used > f.target()`).
    pub(crate) card_over: bool,
    /// The card's use is significantly past the layer's target
    /// (`f.used > target + CARD_HARD_OVER_MARGIN`), warranting an immediate
    /// calm reset rather than leaky decay.
    pub(crate) card_hard: bool,
}

pub(crate) const MOST_PRESSURE: u32 = 4;
/// The most the card past its target raises the pressure to (far and middle
/// bands thinned, the nearest whole).
const CARD_OVER_MOST: u32 = 2;
/// Excess over `Figures::target()` that counts as hard VRAM pressure and
/// resets calm progress immediately (transient dips under this use leaky decay).
const CARD_HARD_OVER_MARGIN: u64 = 128 << 20;
/// Pool fill (in thousandths of budget) that holds the current pressure level
/// even with zero refusals. Raised from 900 to 960 so a healthy 90-95%
/// streaming pool with DXGI VRAM headroom cleanly recovers `thin_lvl 2 -> 1 -> 0`.
const POOL_HOLD_MILLI: u64 = 960;
const RAISE_FRAMES: u32 = 8;
/// Consecutive frames over the VRAM target required before raising pressure
/// due to `card_over` alone (avoids transient spikes triggering mip thinning).
const CARD_OVER_RAISE_FRAMES: u32 = 45;
/// Cooldown frames after any raise before another `card_over` raise is
/// permitted (gives streaming jobs time to shed VRAM; `refused > 0` still
/// raises immediately in [`RAISE_FRAMES`]).
const POST_RAISE_COOLDOWN: u32 = 180;
const LOWER_FRAMES: u32 = 450;
const BOUNCE_FRAMES: u32 = 300;
const MOST_BOUNCES: u32 = 2;
/// Sustained frames without any raise required to decay one bounce step.
const BOUNCE_DECAY_FRAMES: u32 = 1800;

impl Default for Pressure {
    fn default() -> Self {
        Self::NEW
    }
}

impl Pressure {
    /// At level 0, with no lowering or raise behind it.
    const NEW: Pressure = Pressure {
        level: 0,
        hot: 0,
        card_hot: 0,
        calm: 0,
        bounces: 0,
        since_lower: u32::MAX,
        since_raise: u32::MAX,
    };

    /// Steps by one frame's figures; the new level if it changed.
    pub(crate) fn step(&mut self, s: Sample) -> Option<u32> {
        let changed = self.step_inner(s);
        crate::perflog::note_thin_level(u64::from(self.level));
        changed
    }

    fn step_inner(&mut self, s: Sample) -> Option<u32> {
        self.since_lower = self.since_lower.saturating_add(1);
        self.since_raise = self.since_raise.saturating_add(1);
        if self.bounces > 0
            && self.since_raise >= BOUNCE_DECAY_FRAMES
            && self.since_raise.is_multiple_of(BOUNCE_DECAY_FRAMES)
        {
            self.bounces -= 1;
        }
        // The card past its target raises only to CARD_OVER_MOST and holds
        // there: much of its use is no streamed texture's (the runtime's,
        // the title's targets and geometry), and thinning the near ones for
        // it would leave them blurred for good. Refusals raise to the top.
        let refused_pressed = s.refused > 0;
        let card_pressed = s.card_over && self.level < CARD_OVER_MOST;
        if refused_pressed || card_pressed {
            if refused_pressed || s.card_hard {
                self.calm = 0;
            } else {
                self.calm = self.calm.saturating_sub(2);
            }
            if refused_pressed {
                self.hot += 1;
            } else {
                self.hot = 0;
            }
            if card_pressed {
                self.card_hot += 1;
            } else {
                self.card_hot = 0;
            }
            let raise_refused = refused_pressed && self.hot >= RAISE_FRAMES && self.level < MOST_PRESSURE;
            let raise_card = card_pressed
                && self.card_hot >= CARD_OVER_RAISE_FRAMES
                && self.since_raise >= POST_RAISE_COOLDOWN
                && self.level < CARD_OVER_MOST;
            if raise_refused || raise_card {
                self.hot = 0;
                self.card_hot = 0;
                self.calm = 0;
                self.since_raise = 0;
                if self.since_lower <= BOUNCE_FRAMES {
                    self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
                }
                self.level += 1;
                return Some(self.level);
            }
            return None;
        }
        self.hot = 0;
        self.card_hot = 0;
        let card_clear = !s.card_over;
        if s.pool_milli >= POOL_HOLD_MILLI || (!card_clear && self.level <= CARD_OVER_MOST) {
            // Full or mildly over target: decay calm gradually instead of
            // wiping all recovery progress on a single-frame spike; hard
            // over-target resets calm immediately.
            if s.card_hard && s.card_over {
                self.calm = 0;
            } else {
                self.calm = self.calm.saturating_sub(2);
            }
            return None;
        }
        if self.level > 0 {
            self.calm = self.calm.saturating_add(1);
        } else {
            self.calm = 0;
        }
        if self.level > 0 && self.calm >= LOWER_FRAMES << self.bounces {
            self.calm = 0;
            self.level -= 1;
            self.since_lower = 0;
            if self.level == 0 {
                self.bounces = self.bounces.saturating_sub(1);
            }
            return Some(self.level);
        }
        None
    }
}

/// [`Pressure::level`], read at every band.
static PRESSURE_LEVEL: AtomicU64 = AtomicU64::new(0);
/// The frame the pressure was last stepped in.
static PRESSURE_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
/// The pressure and the refusal count at its last step.
static PRESSURE: Mutex<(Pressure, u64)> = Mutex::new((Pressure::NEW, 0));

/// Steps the pressure once for the title's frame `frame`; called as the
/// frame begins (`crate::frame`). A second call for the same frame does
/// nothing.
pub(crate) fn pressure_tick(frame: u64) {
    let last = PRESSURE_FRAME.load(Relaxed);
    if last == frame || PRESSURE_FRAME.compare_exchange(last, frame, Relaxed, Relaxed).is_err() {
        return;
    }
    let Some((refused_total, used, budget)) = crate::pager::pressure_sample() else { return };
    let Ok(mut g) = PRESSURE.try_lock() else { return };
    let (p, seen) = &mut *g;
    let refused = refused_total.saturating_sub(*seen);
    *seen = refused_total;
    let (card_over, card_hard) = figures().map_or((false, false), |f| {
        let target = f.target();
        let hard_limit = target.saturating_add(CARD_HARD_OVER_MARGIN).min(f.budget);
        (f.used > target, f.used > hard_limit)
    });
    let pool_milli = if budget == 0 { 0 } else { (u128::from(used) * 1000 / u128::from(budget)) as u64 };
    if frame % 600 == 0 {
        tracing::debug!(
            level = p.level,
            pool_mb = used >> 20,
            budget_mb = budget >> 20,
            refused,
            card_over,
            bands = BAND_CALLS.load(Relaxed),
            "streaming pressure"
        );
    }
    if let Some(level) = p.step(Sample { refused, pool_milli, card_over, card_hard }) {
        PRESSURE_LEVEL.store(u64::from(level), Relaxed);
        crate::perflog::note_thin_level(u64::from(level));
        tracing::info!(
            level,
            pool_mb = used >> 20,
            budget_mb = budget >> 20,
            refused,
            card_over,
            "streaming pressure: far streamed textures thinned to level {level} of {MOST_PRESSURE} (0: as the title \
             chooses); the nearest keep their detail longest"
        );
    }
}

/// The streaming pressure's level now, for the menu and the panel.
pub fn pressure_level() -> u32 {
    PRESSURE_LEVEL.load(Relaxed) as u32
}

/// The title's band choice is the layer's: [`ask_texture_drop`] reaches it.
pub fn texture_drop_placed() {
    TEXTURE_DROP_PLACED.store(true, Relaxed);
}

/// The texture detail's line for the menu: empty when it takes effect.
pub fn texture_drop_status() -> String {
    if TEXTURE_DROP_PLACED.load(Relaxed) {
        String::new()
    } else {
        larp_core::i18n::text("status.texture_drop_inactive").to_owned()
    }
}

#[inline]
fn may_grow_with(used: u64, target: u64, at_look: u64, current_heaps: u64, extra: u64) -> bool {
    let grown = current_heaps.saturating_sub(at_look);
    used.saturating_add(grown).saturating_add(extra) <= target
}

/// Whether the streamed textures' heaps may grow by `extra`: the use, with
/// what those heaps grew by since the frame's look, stays at or under the
/// target. With no figures, they may.
///
/// Lock-free on the hot path: reads the atomic snapshot cached by [`look`]
/// without acquiring [`LOOK`].
pub(crate) fn may_grow(extra: u64) -> bool {
    let budget = CACHED_BUDGET.load(Acquire);
    let (used, target, at_look) = if budget != 0 {
        (CACHED_USED.load(Relaxed), CACHED_TARGET.load(Relaxed), CACHED_HEAPS.load(Relaxed))
    } else {
        let (Some(f), at_look) = look() else { return true };
        (f.used, f.target(), at_look)
    };
    let current_heaps = crate::texheap::bytes().map_or(at_look, |[heaps, _]| heaps);
    may_grow_with(used, target, at_look, current_heaps, extra)
}

/// Coarse VRAM tier used by placed-buffer heap sizing (`crate::heaps`).
/// Latched atomically on the first [`look`] update (reset by [`ask`]) so
/// hot-path allocations never take [`LOOK`] and transient WDDM budget dips
/// never oscillate heap sizing mid-session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum VramTier {
    /// Budget under 10 GiB (6-8 GB cards).
    Small = 0,
    /// Budget 10..14 GiB (12 GB cards such as RTX 5070 / 4070 / 4070 Ti / 3080 12 GB).
    Mid = 1,
    /// Budget 14 GiB and above (16-32 GB cards).
    Large = 2,
}

/// Budget ceiling for [`VramTier::Mid`]: a 12 GB GPU reports ~10.6-11.2 GiB
/// WDDM budget, while a 16 GB GPU reports ~14.8-15.2 GiB.
const MID_UNDER: u64 = 14 << 30;

const TIER_UNINIT: u8 = u8::MAX;
static VRAM_TIER: AtomicU8 = AtomicU8::new(TIER_UNINIT);

#[inline]
pub(crate) const fn tier_for_budget(budget: u64) -> VramTier {
    if budget < SHARE_UNDER {
        VramTier::Small
    } else if budget < MID_UNDER {
        VramTier::Mid
    } else {
        VramTier::Large
    }
}

/// Lock-free VRAM tier of the active GPU, defaulting to [`VramTier::Large`]
/// before the host device reports memory figures.
#[inline]
pub(crate) fn vram_tier() -> VramTier {
    match VRAM_TIER.load(Relaxed) {
        0 => VramTier::Small,
        1 => VramTier::Mid,
        2 => VramTier::Large,
        _ => figures().map_or(VramTier::Large, |f| tier_for_budget(f.budget)),
    }
}

/// Whether a copy of title memory of `bytes` may be made in the card's
/// memory instead of the PC's (`crate::shadow`, `Pool::Bind`): with it the
/// use stays under the budget share for placeable buffers (80% on >= 10 GB
/// cards, 55% on smaller cards, or 45% while DLSS frame generation is
/// active so textures and 4K/FG targets keep room).
/// With no figures, it may. What was allowed since the frame's look is
/// counted atomically with the use.
pub(crate) fn may_place(bytes: u64) -> bool {
    let Some(f) = figures() else { return true };
    let pct = if f.budget < SHARE_UNDER {
        if crate::dlssfg::asked_count() > 0 { 45 } else { 55 }
    } else {
        80
    };
    let limit = f.budget / 100 * pct;
    PLACED_SINCE
        .fetch_update(Relaxed, Relaxed, |placed| {
            let next = placed.saturating_add(bytes);
            (f.used.saturating_add(next) <= limit).then_some(next)
        })
        .is_ok()
}

/// Whether the host copies of the title's alias pool share memory as the
/// title's resources share pages (`crate::poolheap`): on a UMA host (its
/// card memory is the system's) and on a card whose budget is under
/// [`share_under`]. Sharing saves memory and nothing else,
/// so a card with room keeps a host copy of its own for each resource.
/// `LARP_ALIAS_SHARE=1` or `0` (also `true`/`on`/`yes` or `false`/`off`/`no`)
/// says it for the run, whatever the card.
pub(crate) fn share_pool() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| parse_alias_share_override(std::env::var_os("LARP_ALIAS_SHARE").as_deref()));
    // By the first figures there are, and then for the run: the budget
    // moves while the title runs, and a pool laid out is not taken apart.
    static DECIDED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if let Some(&share) = DECIDED.get() {
        return share;
    }
    let asked = *ASKED;
    // The look at the system is taken only when nothing above it decides.
    let uma = asked.is_none() && crate::host::is_uma_if_ready();
    let budget = if asked.is_none() && !uma { figures().map(|f| f.budget) } else { None };
    let Some(decision) = share_decision(asked, uma, budget, crate::host::on_wine()) else {
        return false;
    };
    *DECIDED.get_or_init(|| {
        match decision.source {
            ShareSource::Override => tracing::info!(
                "alias pool: host memory sharing {} (LARP_ALIAS_SHARE set)",
                if decision.share { "on" } else { "off" }
            ),
            ShareSource::Uma => {
                tracing::info!("alias pool: host memory sharing on (UMA host); LARP_ALIAS_SHARE=0 turns it off");
            }
            ShareSource::Budget { budget, threshold } => tracing::info!(
                "alias pool: host memory sharing {} (card budget {} MB, threshold {} MB, wine {}); \
                 LARP_ALIAS_SHARE=1 or 0 sets it",
                if decision.share { "on" } else { "off" },
                budget >> 20,
                threshold >> 20,
                crate::host::on_wine()
            ),
        }
        decision.share
    })
}

/// What decided [`share_pool`], for the log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShareSource {
    /// `LARP_ALIAS_SHARE`.
    Override,
    /// The host is UMA.
    Uma,
    /// The card's budget against the threshold, both in bytes.
    Budget { budget: u64, threshold: u64 },
}

/// [`share_pool`]'s answer and what decided it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShareDecision {
    share: bool,
    source: ShareSource,
}

/// [`share_pool`]'s rule, in the order it applies: the override, then a UMA
/// host, then the card's `budget` against [`share_under`]. `None` when only
/// the budget could decide and there are no figures yet.
fn share_decision(asked: Option<bool>, uma: bool, budget: Option<u64>, wine: bool) -> Option<ShareDecision> {
    if let Some(share) = asked {
        return Some(ShareDecision { share, source: ShareSource::Override });
    }
    if uma {
        return Some(ShareDecision { share: true, source: ShareSource::Uma });
    }
    let budget = budget?;
    let threshold = share_under(wine);
    Some(ShareDecision { share: budget < threshold, source: ShareSource::Budget { budget, threshold } })
}

/// Whether the small host copies are packed into heaps they share
/// (`crate::copyheaps`): on an AMD card whose budget is under
/// [`SHARE_UNDER`], on Windows ([`packs_on`]), where a committed buffer of
/// 64 KiB takes 256 KiB. Packing saves memory and nothing else, so other
/// cards make each copy committed. `LARP_PACK_COPIES=1` or `0` says it for
/// the run, whatever the card.
pub(crate) fn pack_copies() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| pack_copies_asked(std::env::var("LARP_PACK_COPIES").ok().as_deref()));
    // By the first figures there are, and then for the run, as
    // [`share_pool`].
    static BY_CARD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ASKED.unwrap_or_else(|| match BY_CARD.get() {
        Some(&pack) => pack,
        None => figures().is_some_and(|f| {
            *BY_CARD.get_or_init(|| {
                packs_on(crate::host::host().is_some_and(|h| h.is_amd()), crate::host::on_wine(), f.budget)
            })
        }),
    })
}

/// What `LARP_PACK_COPIES`'s value `value` asks for: `1` packs, `0` does
/// not, and anything else (unset or not text included) leaves it to the
/// card. The spaces around the word are gone first: cmd keeps the one after
/// `set LARP_PACK_COPIES=1 && ...`, which would otherwise read as the card's
/// rule. No other word is taken, as before (`on` included).
fn pack_copies_asked(value: Option<&str>) -> Option<bool> {
    match value.map(str::trim) {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    }
}

/// [`pack_copies`]' rule by the card: an AMD card's, with a budget under
/// [`SHARE_UNDER`], on Windows' own driver. Under Wine the calls go to
/// vkd3d-proton, whose small committed buffers were not measured, so there
/// each copy stays committed (`LARP_PACK_COPIES=1` still packs them).
fn packs_on(amd: bool, wine: bool, budget: u64) -> bool {
    amd && !wine && budget < SHARE_UNDER
}

/// Parses `LARP_ALIAS_SHARE` using the shared switch words (case-insensitive,
/// surrounding whitespace ignored). Blank or unrecognised values return `None`
/// so the automatic budget rule applies ([`share_under`]).
fn parse_alias_share_override(value: Option<&std::ffi::OsStr>) -> Option<bool> {
    match larp_core::switch::word_in("LARP_ALIAS_SHARE", value, &["1", "true", "on", "yes", "0", "false", "off", "no"]) {
        Some("1" | "true" | "on" | "yes") => Some(true),
        Some("0" | "false" | "off" | "no") => Some(false),
        _ => None,
    }
}

/// The budget under which the AMD card's small host copies are packed
/// ([`pack_copies`]) and, on native Windows, the alias pool's host copies
/// share memory ([`share_pool`]): as a Series S, with a host copy each, the
/// layer held 9.4 to 9.7 GB on the card. (The system's budget is under the
/// card's size: a card of 10 GB has about 9.)
const SHARE_UNDER: u64 = 10 << 30;

/// The budget under which the alias pool's host copies share memory under
/// Wine ([`share_pool`]). Native Windows keeps [`SHARE_UNDER`]. A budget is
/// under its card's size, so a card of 16 GB is under this line and shares.
const SHARE_UNDER_WINE: u64 = 16 << 30;

/// The budget under which the alias pool's host copies share memory.
fn share_under(wine: bool) -> u64 {
    if wine { SHARE_UNDER_WINE } else { SHARE_UNDER }
}

/// The bytes [`may_place`] allowed since the last look at the system.
static PLACED_SINCE: AtomicU64 = AtomicU64::new(0);

// What was given up and what went past the target, since the last line.
const LOOKS: usize = 0;
const LOOKS_OVER: usize = 1;
/// Kept textures dropped for the target, and their bytes.
pub(crate) const KEPT_DROPPED: usize = 2;
pub(crate) const KEPT_DROPPED_BYTES: usize = 3;
/// Textures placed in a heap made past the target (no room in the heaps
/// there were), and textures larger than a heap, given one of their own.
pub(crate) const PAST_TARGET: usize = 4;
pub(crate) const OWN_HEAP: usize = 5;
/// Streamed textures placed; those of them placed on 4 KiB, and the bytes
/// that took less than the default alignment would have
/// (`crate::texheap`).
pub(crate) const PLACED: usize = 6;
pub(crate) const PLACED_SMALL: usize = 7;
pub(crate) const PLACED_SMALL_SAVED: usize = 8;
const COUNTS: usize = 9;

static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Counts `n` of `what` (one of the constants above).
pub(crate) fn add(what: usize, n: u64) {
    COUNT[what].fetch_add(n, Relaxed);
}

/// The budget's part of the account's line (`crate::hostmem` `line`), with
/// `kept` bytes of kept textures and the account `a`; the counts are since
/// the last call.
pub(crate) fn line(a: &crate::hostmem::Account, kept: u64) -> String {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].swap(0, Relaxed));
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else {
        return "; the card's budget: the system reports no figures, so nothing is bounded".to_owned();
    };
    let mut by = [0u64; CLASSES.len()];
    for (pool, bytes) in a.largest(crate::hostmem::Place::Card) {
        by[class(pool) as usize] += bytes;
    }
    // The kept textures are the streamed pool's cache; the heaps' free
    // space is nobody's.
    let kept = kept.min(by[Class::TitleDemand as usize]);
    by[Class::TitleDemand as usize] -= kept;
    by[Class::Cache as usize] += kept + a.free[crate::hostmem::Place::Card as usize];
    let named: u64 = by.iter().sum();
    by[Class::Required as usize] += f.used.saturating_sub(named);
    let classes = CLASSES.iter().map(|&(class, name)| format!("{name} {}", mb(by[class as usize]))).collect::<Vec<_>>().join(", ");
    let heaps = crate::texheap::blocks().map_or(String::new(), |[blocks, pooled, all]| {
        format!(
            "; the streamed textures' heaps: {blocks} of {} MB, {} MB in heaps of one texture",
            mb(crate::texheap::block()),
            mb(all.saturating_sub(pooled))
        )
    });
    format!(
        "; the card's budget: target {} of a budget of {}{}, the use {} it by {}; by class: {classes} (what no pool names \
         is with the required){heaps}; since the last line: {} of {} looks over the target, {} kept textures dropped for \
         it ({} MB), {} textures placed in a heap made past it, {} given a heap of their own; of {} streamed textures \
         placed {} on 4 KiB, {} MB less than at 64 KiB",
        mb(f.target()),
        mb(f.budget),
        if f.budget < f.system { " (--card-budget)" } else { "" },
        if f.used > f.target() { "over" } else { "under" },
        mb(f.used.abs_diff(f.target())),
        c[LOOKS_OVER],
        c[LOOKS],
        c[KEPT_DROPPED],
        mb(c[KEPT_DROPPED_BYTES]),
        c[PAST_TARGET],
        c[OWN_HEAP],
        c[PLACED],
        c[PLACED_SMALL],
        mb(c[PLACED_SMALL_SAVED]),
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    #[test]
    fn copies_are_packed_only_on_an_amd_card_short_of_memory() {
        let gb = |n: u64| n << 30;
        // An 8 GB AMD card (a budget of about 6.5 to 7.4 GB): packed.
        assert!(packs_on(true, false, gb(6) + (512 << 20)));
        assert!(packs_on(true, false, gb(10) - 1));
        // A larger AMD card, and any other vendor's: as before.
        assert!(!packs_on(true, false, gb(10)));
        assert!(!packs_on(true, false, gb(15)));
        assert!(!packs_on(false, false, gb(6)));
        assert!(!packs_on(false, false, gb(23)));
    }

    #[test]
    fn copies_are_not_packed_by_default_under_wine() {
        let gb = |n: u64| n << 30;
        // The same 8 GB AMD card under vkd3d-proton: not measured there, so
        // as before.
        assert!(!packs_on(true, true, gb(6) + (512 << 20)));
        assert!(!packs_on(true, true, gb(10) - 1));
        assert!(!packs_on(false, true, gb(6)));
    }

    #[test]
    fn pack_copies_asked_is_trimmed_one_or_zero_only() {
        // `1` and `0`, the spaces around them gone (cmd keeps the trailing
        // one after `set LARP_PACK_COPIES=1 && ...`).
        for (value, asked) in [("1", true), ("1 ", true), (" 1 ", true), ("0", false), ("0 ", false), (" 0", false)] {
            assert_eq!(pack_copies_asked(Some(value)), Some(asked), "{value:?}");
        }
        // Nothing else is taken: the card's rule decides, as before.
        for value in [None, Some(""), Some("   "), Some("on"), Some("true"), Some("2"), Some("11")] {
            assert_eq!(pack_copies_asked(value), None, "{value:?}");
        }
    }

    #[test]
    fn alias_share_override_accepts_switch_words_and_whitespace() {
        for on in ["1", "true", "TRUE", "on", " yes ", " 1 "] {
            assert_eq!(parse_alias_share_override(Some(OsStr::new(on))), Some(true), "{on:?}");
        }
        for off in ["0", "false", "FALSE", "off", " no ", " 0 "] {
            assert_eq!(parse_alias_share_override(Some(OsStr::new(off))), Some(false), "{off:?}");
        }
        for auto in [None, Some(""), Some("   "), Some("auto"), Some("maybe")] {
            assert_eq!(parse_alias_share_override(auto.map(OsStr::new)), None, "{auto:?}");
        }
    }

    /// What [`share_decision`] answers for a card's budget.
    fn shares(asked: Option<bool>, uma: bool, budget: Option<u64>, wine: bool) -> Option<bool> {
        share_decision(asked, uma, budget, wine).map(|d| d.share)
    }

    #[test]
    fn alias_pool_shares_below_16_gib_under_wine_and_below_10_gib_natively() {
        let gib = |n: u64| n << 30;
        // Wine: a 12 GiB card (a budget near 10.3 GB, then a full 12) shares.
        assert_eq!(shares(None, false, Some(gib(10) + (300 << 20)), true), Some(true));
        assert_eq!(shares(None, false, Some(gib(12)), true), Some(true));
        assert_eq!(shares(None, false, Some(gib(16) - 1), true), Some(true));
        // Wine: a 16 GB card's budget is under its size (about 15 GiB): shares.
        assert_eq!(shares(None, false, Some(gib(15) + (512 << 20)), true), Some(true));
        // Wine: a budget of 16 GiB and larger does not (a 24 GB card).
        assert_eq!(shares(None, false, Some(gib(16)), true), Some(false));
        assert_eq!(shares(None, false, Some(gib(24)), true), Some(false));
        // Native: 12 GiB does not; the 10 GiB line is as it was.
        assert_eq!(shares(None, false, Some(gib(12)), false), Some(false));
        assert_eq!(shares(None, false, Some(gib(10)), false), Some(false));
        assert_eq!(shares(None, false, Some(gib(10) - 1), false), Some(true));
        assert_eq!(shares(None, false, Some(gib(8)), false), Some(true));
        // No figures and nothing else to go by: undecided.
        assert_eq!(shares(None, false, None, true), None);
        assert_eq!(shares(None, false, None, false), None);
    }

    #[test]
    fn alias_pool_override_wins_both_ways_and_uma_always_shares() {
        let gib = |n: u64| n << 30;
        for wine in [false, true] {
            for budget in [None, Some(gib(8)), Some(gib(12)), Some(gib(24))] {
                // Asked on or off, whatever the card, the host or the figures.
                assert_eq!(shares(Some(true), false, budget, wine), Some(true), "{wine} {budget:?}");
                assert_eq!(shares(Some(false), false, budget, wine), Some(false), "{wine} {budget:?}");
                assert_eq!(shares(Some(false), true, budget, wine), Some(false), "{wine} {budget:?}");
                // A UMA host shares, with or without figures, however large.
                assert_eq!(shares(None, true, budget, wine), Some(true), "{wine} {budget:?}");
            }
        }
    }

    #[test]
    fn alias_pool_decision_names_what_decided_it() {
        let gib = |n: u64| n << 30;
        let source = |asked, uma, budget, wine| share_decision(asked, uma, budget, wine).map(|d| d.source);
        assert_eq!(source(Some(true), true, Some(gib(8)), true), Some(ShareSource::Override));
        assert_eq!(source(None, true, Some(gib(24)), false), Some(ShareSource::Uma));
        assert_eq!(
            source(None, false, Some(gib(12)), true),
            Some(ShareSource::Budget { budget: gib(12), threshold: gib(16) })
        );
        assert_eq!(
            source(None, false, Some(gib(12)), false),
            Some(ShareSource::Budget { budget: gib(12), threshold: gib(10) })
        );
    }

    const PRESSED: Sample = Sample { refused: 1000, pool_milli: 1000, card_over: false, card_hard: false };
    const CALM: Sample = Sample { refused: 0, pool_milli: 700, card_over: false, card_hard: false };

    fn run(p: &mut Pressure, s: Sample, frames: u32) -> Vec<u32> {
        (0..frames).filter_map(|_| p.step(s)).collect()
    }

    #[test]
    fn far_bands_are_thinned_first_and_the_nearest_last() {
        for level in 0..=MOST_PRESSURE {
            for band in 0..3 {
                assert!(adaptive_drop(level, band) >= adaptive_drop(level, band + 1), "level {level} band {band}");
            }
            if level < MOST_PRESSURE {
                for band in 0..=3 {
                    assert!(adaptive_drop(level, band) <= adaptive_drop(level + 1, band));
                }
            }
        }
        assert_eq!((0..=3).map(|b| adaptive_drop(0, b)).collect::<Vec<_>>(), [0, 0, 0, 0]);
        assert_eq!((0..=3).map(|b| adaptive_drop(1, b)).collect::<Vec<_>>(), [1, 1, 0, 0]);
        assert_eq!((0..=3).map(|b| adaptive_drop(MOST_PRESSURE, b)).collect::<Vec<_>>(), [2, 2, 2, 2]);
    }

    #[test]
    fn a_card_with_room_is_never_thinned() {
        let mut p = Pressure::default();
        assert!(run(&mut p, CALM, 10_000).is_empty());
        assert!(run(&mut p, Sample { refused: 0, pool_milli: 950, card_over: false, card_hard: false }, 10_000).is_empty());
        assert_eq!(p.level, 0);
    }

    #[test]
    fn refusals_raise_fast_and_calm_lowers_slowly() {
        let mut p = Pressure::default();
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES * MOST_PRESSURE), [1, 2, 3, 4]);
        // Held at the most.
        assert!(run(&mut p, PRESSED, 1000).is_empty());
        // A full pool that takes what it asks for holds the level.
        assert!(run(&mut p, Sample { refused: 0, pool_milli: 990, card_over: false, card_hard: false }, 10_000).is_empty());
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES - 1), Vec::<u32>::new());
        assert_eq!(run(&mut p, CALM, 1), [3]);
        // The card past its target uses the longer `CARD_OVER_RAISE_FRAMES` threshold.
        let mut q = Pressure::default();
        assert!(run(&mut q, Sample { refused: 0, pool_milli: 500, card_over: true, card_hard: false }, RAISE_FRAMES).is_empty());
        assert_eq!(
            run(
                &mut q,
                Sample { refused: 0, pool_milli: 500, card_over: true, card_hard: false },
                CARD_OVER_RAISE_FRAMES - RAISE_FRAMES
            ),
            [1]
        );
    }

    #[test]
    fn card_over_requires_45_frames_and_180_frame_post_raise_cooldown() {
        const OVER: Sample = Sample { refused: 0, pool_milli: 500, card_over: true, card_hard: false };
        let mut p = Pressure::default();
        // 44 frames over target is not enough; 45th frame raises to level 1.
        assert!(run(&mut p, OVER, CARD_OVER_RAISE_FRAMES - 1).is_empty());
        assert_eq!(run(&mut p, OVER, 1), [1]);

        // Post-raise cooldown blocks another `card_over` raise for 179 frames,
        // then allows level 2 on the 180th frame of sustained pressure.
        assert!(run(&mut p, OVER, POST_RAISE_COOLDOWN - 1).is_empty());
        assert_eq!(run(&mut p, OVER, 1), [2]);

        // Transient spikes shorter than `CARD_OVER_RAISE_FRAMES` never raise.
        let mut q = Pressure::default();
        assert!(run(&mut q, OVER, CARD_OVER_RAISE_FRAMES - 1).is_empty());
        assert!(run(&mut q, CALM, 1).is_empty());
        assert!(run(&mut q, OVER, CARD_OVER_RAISE_FRAMES - 1).is_empty());
        assert_eq!(q.level, 0);

        // Pool refusals bypass `POST_RAISE_COOLDOWN` and still raise in `RAISE_FRAMES`.
        let mut r = Pressure::default();
        assert_eq!(run(&mut r, OVER, CARD_OVER_RAISE_FRAMES), [1]);
        assert!(run(&mut r, PRESSED, RAISE_FRAMES - 1).is_empty());
        assert_eq!(run(&mut r, PRESSED, 1), [2]);

        // After a refusal-triggered raise, a subsequent `card_over` raise still
        // respects `POST_RAISE_COOLDOWN`.
        let mut s = Pressure::default();
        assert_eq!(run(&mut s, PRESSED, RAISE_FRAMES), [1]);
        assert!(run(&mut s, OVER, POST_RAISE_COOLDOWN - 1).is_empty());
        assert_eq!(run(&mut s, OVER, 1), [2]);
    }

    #[test]
    fn may_grow_reads_lock_free_cached_figures() {
        let budget = 10 << 30;
        let f = Figures { budget, system: budget, used: 8 << 30 };
        let headroom = f.target() - f.used;

        // Pure helper checks including heap growth delta and overflow safety.
        assert!(may_grow_with(f.used, f.target(), 100 << 20, 100 << 20, headroom));
        assert!(!may_grow_with(f.used, f.target(), 100 << 20, 100 << 20, headroom + 1));
        assert!(may_grow_with(f.used, f.target(), 100 << 20, 164 << 20, headroom - (64 << 20)));
        assert!(!may_grow_with(f.used, f.target(), 100 << 20, 164 << 20, headroom - (64 << 20) + 1));
        assert!(!may_grow_with(f.used, f.target(), 0, 0, u64::MAX));

        // Hold `LOOK` on this thread while calling `may_grow` to prove the hot
        // path never acquires `LOOK` (and serialize against any parallel `look`).
        let guard = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = (guard.figures, guard.heaps);
        let cur_heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
        cache_figures(Some(f), cur_heaps);
        assert!(may_grow(headroom));
        assert!(!may_grow(headroom + 1));
        assert!(!may_grow(u64::MAX));
        cache_figures(prev.0, prev.1);
        drop(guard);
    }

    #[test]
    fn a_small_cards_target_leaves_a_sixteenth_of_its_budget() {
        let f = |budget: u64| Figures { budget, system: budget, used: 0 };
        // A 6 GB budget leaves 1/16 (~326 MB) headroom.
        assert_eq!(f(5226 << 20).target() >> 20, 5226 - 5226 / 16 - 1);
        // A small budget keeps the least margin (256 MB).
        assert_eq!(f(4096 << 20).target(), (4096 - 256) << 20);
        // A 12 GB / 16 GB card leaves a sixteenth (~690 MB / 1024 MB).
        assert_eq!(f(11053 << 20).target() >> 20, 11053 - 11053 / 16 - 1);
        assert_eq!(f(16 << 30).target(), (16 << 30) - (1024 << 20));
    }

    #[test]
    fn the_card_past_its_target_thins_far_bands_only_and_holds() {
        const OVER: Sample = Sample { refused: 0, pool_milli: 500, card_over: true, card_hard: false };
        let mut p = Pressure::default();
        // Raised to the card's most and held there, however long.
        assert_eq!(run(&mut p, OVER, 100_000), (1..=CARD_OVER_MOST).collect::<Vec<_>>());
        // Refusals raise past it; the card past its target alone then
        // lowers back to its most, not below.
        let hot = Sample { refused: 5, pool_milli: 1000, card_over: true, card_hard: false };
        assert_eq!(run(&mut p, hot, RAISE_FRAMES * 2), [3, 4]);
        let levels = run(&mut p, OVER, 1_000_000);
        assert_eq!(levels.last(), Some(&CARD_OVER_MOST));
        assert!(levels.iter().all(|&l| l >= CARD_OVER_MOST));
    }

    #[test]
    fn thin_level_2_recovers_to_0_with_healthy_95_percent_pool_and_transient_spikes() {
        const OVER_MILD: Sample = Sample { refused: 0, pool_milli: 930, card_over: true, card_hard: false };
        const OVER_HARD: Sample = Sample { refused: 0, pool_milli: 930, card_over: true, card_hard: true };
        const HEALTHY_FULL: Sample = Sample { refused: 0, pool_milli: 950, card_over: false, card_hard: false };
        const SATURATED: Sample = Sample { refused: 0, pool_milli: 960, card_over: false, card_hard: false };

        let mut p = Pressure::default();
        assert_eq!(run(&mut p, OVER_MILD, CARD_OVER_RAISE_FRAMES + POST_RAISE_COOLDOWN), [1, 2]);
        assert_eq!(p.level, 2);

        // Pool at 96%+ still holds level 2.
        assert!(run(&mut p, SATURATED, LOWER_FRAMES * 2).is_empty());
        assert_eq!(p.level, 2);

        // Healthy 95% pool with occasional 2-frame mild over-target spikes uses
        // leaky decay (saturating_sub(2)) instead of wiping calm to 0, so it
        // cleanly recovers 2 -> 1 -> 0.
        let mut changes = Vec::new();
        for frame in 0..1200 {
            let sample = if frame % 60 < 2 { OVER_MILD } else { HEALTHY_FULL };
            if let Some(lvl) = p.step(sample) {
                changes.push(lvl);
            }
        }
        assert_eq!(changes, vec![1, 0]);
        assert_eq!(p.level, 0);

        // A hard over-target spike still resets calm immediately.
        let mut q = Pressure::default();
        assert_eq!(run(&mut q, OVER_MILD, CARD_OVER_RAISE_FRAMES + POST_RAISE_COOLDOWN), [1, 2]);
        assert!(run(&mut q, HEALTHY_FULL, LOWER_FRAMES - 1).is_empty());
        assert!(q.step(OVER_HARD).is_none());
        assert_eq!(q.calm, 0);
        assert!(run(&mut q, HEALTHY_FULL, LOWER_FRAMES - 1).is_empty());
        assert_eq!(q.step(HEALTHY_FULL), Some(1));
    }

    #[test]
    fn bounces_cap_at_2_and_decay_after_sustained_calm() {
        assert_eq!(MOST_BOUNCES, 2);
        let mut p = Pressure::default();
        run(&mut p, PRESSED, RAISE_FRAMES * 2);
        assert_eq!(p.level, 2);
        // Bounce twice to hit MOST_BOUNCES = 2.
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES), [1]);
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES), [2]);
        assert_eq!(p.bounces, 1);
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES << 1), [1]);
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES), [2]);
        assert_eq!(p.bounces, 2);
        // Sustained frames without a raise decay `bounces` once `since_raise` hits 1800.
        let hold = Sample { refused: 0, pool_milli: POOL_HOLD_MILLI, card_over: false, card_hard: false };
        assert!(run(&mut p, hold, BOUNCE_DECAY_FRAMES - 1).is_empty());
        assert_eq!(p.bounces, 2);
        assert!(p.step(hold).is_none());
        assert_eq!(p.bounces, 1);
    }

    #[test]
    fn a_lowering_undone_soon_after_asks_for_a_longer_calm() {
        let mut p = Pressure::default();
        run(&mut p, PRESSED, RAISE_FRAMES * 2);
        assert_eq!(p.level, 2);
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES), [1]);
        // Pressed again at once: a bounce.
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES), [2]);
        assert_eq!(p.bounces, 1);
        assert!(run(&mut p, CALM, LOWER_FRAMES * 2 - 1).is_empty());
        assert_eq!(run(&mut p, CALM, 1), [1]);
        // Bounces are bounded.
        for _ in 0..10 {
            run(&mut p, PRESSED, RAISE_FRAMES);
            run(&mut p, CALM, LOWER_FRAMES << MOST_BOUNCES);
        }
        assert!(p.bounces <= MOST_BOUNCES);
    }

    #[test]
    fn vram_tier_classifies_small_mid_and_large_budgets() {
        assert_eq!(tier_for_budget(7100 << 20), VramTier::Small);
        assert_eq!(tier_for_budget((10 << 30) - 1), VramTier::Small);
        // 12 GB GPUs report ~10.6-11.2 GiB WDDM budget -> Mid tier.
        assert_eq!(tier_for_budget(10 << 30), VramTier::Mid);
        assert_eq!(tier_for_budget(11055 << 20), VramTier::Mid);
        assert_eq!(tier_for_budget((14 << 30) - 1), VramTier::Mid);
        // 16 GB+ GPUs report ~14.8+ GiB WDDM budget -> Large tier.
        assert_eq!(tier_for_budget(14 << 30), VramTier::Large);
        assert_eq!(tier_for_budget(15360 << 20), VramTier::Large);
        assert_eq!(tier_for_budget(23000 << 20), VramTier::Large);
    }

    #[test]
    fn mid_vram_reserve_caps_at_256_mib_without_double_headroom() {
        let f = |budget: u64| Figures { budget, system: budget, used: 0 };
        // 12 GB GPU (~11,050 MiB budget): target leaves 690 MiB, reserve caps at 256 MiB.
        assert_eq!(f(11050 << 20).reserve(), RESERVE_LEAST);
        // 6 GB GPU keeps proportional 1/32 (~163 MiB).
        assert_eq!(f(5226 << 20).reserve() >> 20, 5226 / 32);
        // 16 GB GPU keeps 1/16 (1024 MiB).
        assert_eq!(f(16 << 30).reserve(), RESERVE_MOST);
    }
}
