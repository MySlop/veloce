//! Our implementation of the Xbox system API surface.
//!
//! A title imports from three kinds of DLLs, and each gets its own policy:
//!
//! | kind | examples | handled by |
//! |------|----------|------------|
//! | Windows API sets the console shares with PC | `api-ms-win-core-synch-*`, `ws2_32.dll` | host pass-through, overridden here where console behaviour differs (paths, memory) |
//! | console-only system APIs | `xgameruntime.dll`, `xmem.dll`, `d3d12_xs.dll` | implemented here, in [`modules`] |
//! | anything else | | an unimplemented-import stub from the loader |
//!
//! Resolution order for every import: an implementation in [`modules`],
//! then the host if [`HostPolicy`] allows that DLL, then `Missing`.

/// Asserts a struct's size and field offsets against the Xbox console ABI.
#[cfg(test)]
macro_rules! assert_layout {
    ($t:ty, $size:expr, { $($field:ident: $offset:expr),* $(,)? }) => {{
        assert_eq!(::core::mem::size_of::<$t>(), $size, "size of {}", stringify!($t));
        $(
            assert_eq!(
                ::core::mem::offset_of!($t, $field),
                $offset,
                "{}.{}",
                stringify!($t),
                stringify!($field)
            );
        )*
    }};
}

pub mod firstperson;
mod host;
pub mod mousehook;
pub mod modules;
mod registry;
pub mod rainrange;
pub mod runtime;
pub mod mapmouse;
pub mod settings;
pub mod title_cheats;
pub mod vehicle;

/// True while either the F4/Insert trainer or F10 settings menu owns the mouse cursor.
pub fn overlay_captures_mouse() -> bool {
    title_cheats::overlay_captures_mouse()
}

/// Installs the in-game F4/Insert Cheat Menu / Trainer, Live FOV / Free-Cam,
/// Vehicle Speedometer, and Live PostFX (Vignette / DoF) hooks before the title runs.
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running yet.
#[cfg(windows)]
pub unsafe fn install_title_cheats(base: usize, size: usize) {
    larp_gpu::trainer::on_open_close_settings(settings::close_if_open);
    let (vig, dof) = larp_gpu::trainer::feed::set_postfx_callback(|v, d| {
        larp_loader::postfx::set_vignette(v);
        larp_loader::postfx::set_dof(d);
    });
    // SAFETY: caller guarantees mapped title image is idle.
    unsafe {
        larp_loader::postfx::apply_asked(base, size, vig, dof);
        larp_loader::camera_hook::apply_asked(base, size, title_cheats::on_camera_viewport);
        title_cheats::sync_camera_hook_state();
        title_cheats::install_queue_hook(base, size);
    }
    title_cheats::start(base);
}

pub use host::HostPolicy;
pub use registry::{HleExport, HleModule, registry};
pub use larp_gpu::bvh;
pub use larp_gpu::cardmem;
pub use larp_gpu::cardzones;
pub use larp_gpu::dlss;
pub use larp_gpu::dlssfg;
pub use larp_gpu::mfg;
pub use larp_gpu::rr;
pub use larp_gpu::ffx;
pub use larp_gpu::fsr;
pub use larp_gpu::sharpen;
pub use larp_gpu::slfg;
pub use larp_gpu::console;
pub use larp_gpu::copyback;
pub use larp_gpu::descriptor::translate_as_host;
pub use larp_gpu::reflex;
pub use modules::xmem::alias_pool_pages;
pub use larp_gpu::title_wc_heap;
pub use larp_gpu::wcdemand;
pub use larp_gpu::descriptor::view_slot_freed;
pub use larp_gpu::descriptor::view_slot_freeing;
pub use larp_gpu::heapfeed;
pub use larp_gpu::mips;
pub use larp_gpu::slotfree;
#[cfg(feature = "diagnostics")]
pub use larp_gpu::tableslots;
pub use larp_gpu::rootsize;
pub use larp_gpu::pager;
pub use larp_gpu::pieces;
pub use larp_gpu::streamed;
pub use larp_gpu::tablefill;
pub use larp_gpu::texevents;
pub use larp_gpu::wcheap;

use larp_loader::{ImportResolver, Provenance, Resolution};
use larp_pe::ImportSymbol;

/// Resolves a title's imports against our runtime and the host.
#[derive(Debug, Default)]
pub struct HleResolver {
    pub host: HostPolicy,
}

impl HleResolver {
    pub fn new(host: HostPolicy) -> Self {
        HleResolver { host }
    }

    /// Where an import would come from, without binding anything.
    pub fn classify(&self, dll: &str, symbol: &ImportSymbol) -> Option<Provenance> {
        match self.resolve(dll, symbol) {
            Resolution::Found { provenance, .. } => Some(provenance),
            Resolution::Missing => None,
        }
    }
}

impl ImportResolver for HleResolver {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        // Ordinal imports look up `#n`.
        if let Some(address) = registry::lookup(dll, &symbol.to_string()) {
            return Resolution::Found {
                address,
                provenance: Provenance::Hle,
            };
        }
        match self.host.resolve(dll, symbol) {
            Some(address) => Resolution::Found {
                address,
                provenance: Provenance::Host,
            },
            None => Resolution::Missing,
        }
    }
}
