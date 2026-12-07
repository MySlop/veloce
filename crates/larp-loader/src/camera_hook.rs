//! Entry hook on the title's per-frame camera viewport update (`+0x4a247e0`,
//! `game_scarlett_master.exe` 1.0.2.1), enabling live vertical FOV override
//! and Free-Cam in `larp-hle::title_cheats`.

use std::sync::OnceLock;

/// Image offset of `CAMERA_VIEWPORT_UPDATE` in retail build 1.0.2.1.
pub const CAMERA_AT: usize = 0x4a2_47e0;
/// 5-byte prologue replaced by `callhook::hook_entry` (`push r14; push rsi; push rdi; push rbx`).
pub const PROLOGUE: [u8; 5] = [0x41, 0x56, 0x56, 0x57, 0x53];
/// First 16 bytes verified before patching.
pub const HEAD: [u8; 16] = [
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x48, 0xc5, 0xf8, 0x29, 0x74, 0x24, 0x30, 0x4c,
];

static RESULT: OnceLock<Result<(), &'static str>> = OnceLock::new();

/// Whether the camera hook is requested (`LARP_CAMERA_HOOK`, default on unless `0`).
pub fn asked() -> bool {
    !matches!(
        std::env::var("LARP_CAMERA_HOOK").ok().as_deref().map(str::trim),
        Some("0" | "off" | "false" | "no")
    )
}

/// Outcome of [`apply_asked`], or `None` if not attempted yet.
pub fn hooked() -> Option<Result<(), &'static str>> {
    RESULT.get().copied()
}

/// Verifies the 16-byte function head at `base + CAMERA_AT` and installs
/// `before` via [`crate::callhook::hook_entry`].
///
/// # Safety
/// `base` is the mapped title image of `size` bytes and no title thread runs yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, before: crate::callhook::Before) {
    if !asked() {
        let _ = RESULT.set(Err("disabled via LARP_CAMERA_HOOK=0"));
        return;
    }
    let outcome = if CAMERA_AT + HEAD.len() > size {
        Err("camera site outside mapped image")
    } else {
        let site = base + CAMERA_AT;
        // SAFETY: checked within `[base, base + size)`.
        let found = unsafe { std::slice::from_raw_parts(site as *const u8, HEAD.len()) };
        if found != HEAD {
            Err("camera viewport update bytes differ (another build?)")
        } else {
            // SAFETY: prologue verified above and no title threads run yet.
            match unsafe { crate::callhook::hook_entry(site, &PROLOGUE, before) } {
                Ok(()) => Ok(()),
                Err(_) => Err("camera hook_entry failed"),
            }
        }
    };
    match outcome {
        Ok(()) => tracing::info!(
            site = format_args!("{CAMERA_AT:#x}"),
            "camera hook: live FOV & Free-Cam entry hook installed"
        ),
        Err(why) => tracing::warn!(
            site = format_args!("{CAMERA_AT:#x}"),
            why,
            "camera hook: not installed"
        ),
    }
    let _ = RESULT.set(outcome);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_starts_with_prologue() {
        assert!(HEAD.starts_with(&PROLOGUE));
    }
}
