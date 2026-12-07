//! Live post-processing toggles in the title's PostFX subsystem:
//! **Vignette** (`LARP_VIGNETTE`) and **Depth of Field** (`LARP_DOF`),
//! both on by default and switchable live from the in-game F4/Insert trainer
//! HUD & FX tab with zero shader translation or PSO rewarm.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Outcome of attempting to patch a PostFX hook site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Patched {
    Done,
    Differs,
    Failed(&'static str),
}

static VIGNETTE_ENABLED: AtomicBool = AtomicBool::new(true);
static DOF_ENABLED: AtomicBool = AtomicBool::new(true);

#[repr(C, align(16))]
struct ZeroVignette([u8; 64]);

static ZERO_VIGNETTE: ZeroVignette = ZeroVignette([0u8; 64]);

pub fn set_vignette(on: bool) {
    VIGNETTE_ENABLED.store(on, Relaxed);
}

pub fn set_dof(on: bool) {
    DOF_ENABLED.store(on, Relaxed);
}

pub fn vignette_enabled() -> bool {
    VIGNETTE_ENABLED.load(Relaxed)
}

pub fn dof_enabled() -> bool {
    DOF_ENABLED.load(Relaxed)
}

pub fn parse_default_on(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

pub fn env_defaults() -> (bool, bool) {
    (
        parse_default_on(std::env::var("LARP_VIGNETTE").ok().as_deref()),
        parse_default_on(std::env::var("LARP_DOF").ok().as_deref()),
    )
}

pub struct Layout {
    pub vignette_at: usize,
    pub vignette_head: &'static [u8],
    pub dof_at: usize,
    pub dof_head: &'static [u8],
    pub dof_range_at: usize,
    pub dof_range_head: &'static [u8],
    pub dof_focus_at: usize,
    pub dof_focus_head: &'static [u8],
}

pub const VIGNETTE_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x60];
pub const DOF_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20];
pub const DOF_RANGE_PROLOGUE: [u8; 7] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53];
pub const DOF_FOCUS_PROLOGUE: [u8; 5] = [0x41, 0x56, 0x56, 0x57, 0x53];

/// `game_scarlett_master.exe` 1.0.2.1.
pub const TITLE: Layout = Layout {
    vignette_at: 0x67_e270,
    vignette_head: &[
        0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x60, 0xc5, 0x78, 0x29, 0x4c, 0x24, 0x50, 0xc5, 0x78,
        0x29,
    ],
    dof_at: 0x98_3660,
    dof_head: &[
        0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x8b, 0x99, 0xb8, 0x01, 0x00, 0x00, 0x48, 0x89,
        0xce, 0x48, 0x89, 0xd7, 0x89, 0xd9, 0xe8, 0xf6, 0x2a, 0x68, 0xff, 0x84, 0xc0, 0x74, 0x1f,
    ],
    dof_range_at: 0x1fb_3ee0,
    dof_range_head: &[
        0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0x05, 0x7e,
        0x86,
    ],
    dof_focus_at: 0x9d_8300,
    dof_focus_head: &[
        0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x78, 0xc5, 0xf8, 0x29, 0x7c, 0x24, 0x60,
        0xc5,
    ],
};

fn rel(end: usize, to: usize) -> Option<[u8; 4]> {
    Some(i32::try_from(to as i64 - end as i64).ok()?.to_le_bytes())
}

fn vignette_stub(stub_at: usize, site: usize, flag_ptr: usize, zero_ptr: usize) -> Option<Vec<u8>> {
    let mut code = Vec::with_capacity(37);
    code.extend([0x48, 0xb8]);
    code.extend((flag_ptr as u64).to_le_bytes());
    code.extend([0x80, 0x38, 0x00]);
    code.extend([0x75, 0x0a]);
    code.extend([0x48, 0xba]);
    code.extend((zero_ptr as u64).to_le_bytes());
    code.extend(VIGNETTE_PROLOGUE);
    code.push(0xe9);
    let jmp_end = stub_at + code.len() + 4;
    code.extend(rel(jmp_end, site + VIGNETTE_PROLOGUE.len())?);
    Some(code)
}

fn dof_stub(stub_at: usize, site: usize, flag_ptr: usize) -> Option<Vec<u8>> {
    let mut code = Vec::with_capacity(53);
    code.extend([0x48, 0xb8]);
    code.extend((flag_ptr as u64).to_le_bytes());
    code.extend([0x45, 0x31, 0xd2]);
    code.extend([0x80, 0x38, 0x00]);
    code.extend([0x75, 0x09]);
    code.extend([0xc6, 0x81, 0x78, 0x02, 0x00, 0x00, 0x00]);
    code.extend([0xeb, 0x07]);
    code.extend([0x44, 0x8b, 0x91, 0xa4, 0x00, 0x00, 0x00]);
    code.extend([0x44, 0x89, 0x91, 0xb8, 0x01, 0x00, 0x00]);
    code.extend(DOF_PROLOGUE);
    code.push(0xe9);
    let jmp_end = stub_at + code.len() + 4;
    code.extend(rel(jmp_end, site + DOF_PROLOGUE.len())?);
    Some(code)
}

fn dof_range_stub(stub_at: usize, site: usize, flag_ptr: usize) -> Option<Vec<u8>> {
    let mut code = Vec::with_capacity(65);
    code.extend([0x48, 0xb8]);
    code.extend((flag_ptr as u64).to_le_bytes());
    code.extend([0x80, 0x38, 0x00]);
    code.extend([0x75, 0x26]);
    code.extend([0x4d, 0x85, 0xc0]);
    code.extend([0x74, 0x07]);
    code.extend([0x41, 0xc7, 0x00, 0x00, 0x00, 0x00, 0x00]);
    code.extend([0x4d, 0x85, 0xc9]);
    code.extend([0x74, 0x07]);
    code.extend([0x41, 0xc7, 0x01, 0x00, 0x00, 0x00, 0x00]);
    code.extend([0x48, 0x8b, 0x44, 0x24, 0x28]);
    code.extend([0x48, 0x85, 0xc0]);
    code.extend([0x74, 0x03]);
    code.extend([0xc6, 0x00, 0x00]);
    code.push(0xc3);
    code.extend(DOF_RANGE_PROLOGUE);
    code.push(0xe9);
    let jmp_end = stub_at + code.len() + 4;
    code.extend(rel(jmp_end, site + DOF_RANGE_PROLOGUE.len())?);
    Some(code)
}

fn dof_focus_stub(stub_at: usize, site: usize, flag_ptr: usize) -> Option<Vec<u8>> {
    let mut code = Vec::with_capacity(27);
    code.extend([0x48, 0xb8]);
    code.extend((flag_ptr as u64).to_le_bytes());
    code.extend([0x80, 0x38, 0x00]);
    code.extend([0x75, 0x02]);
    code.extend([0x31, 0xc9]);
    code.extend(DOF_FOCUS_PROLOGUE);
    code.push(0xe9);
    let jmp_end = stub_at + code.len() + 4;
    code.extend(rel(jmp_end, site + DOF_FOCUS_PROLOGUE.len())?);
    Some(code)
}

#[cfg(windows)]
unsafe fn install_one(
    base: usize,
    size: usize,
    at: usize,
    head: &[u8],
    prologue: &[u8],
    build: impl FnOnce(usize, usize) -> Option<Vec<u8>>,
) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_RELEASE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualFree, VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    if prologue.len() < 5 || !head.starts_with(prologue) {
        return Patched::Failed("the layout's prologue does not match");
    }
    if at + head.len() > size {
        return Patched::Failed("site outside mapped image");
    }
    let site = base + at;
    // SAFETY: checked within `[base, base + size)`.
    let found = unsafe { std::slice::from_raw_parts(site as *const u8, head.len()) };
    if found != head {
        return Patched::Differs;
    }
    let Ok(page) = crate::tls::near(base, size) else {
        return Patched::Failed("no room for code near the title's");
    };
    let stub_at = page as usize;
    let (Some(code), Some(to_stub)) = (build(stub_at, site), rel(site + 5, stub_at)) else {
        unsafe { VirtualFree(page.cast(), 0, MEM_RELEASE) };
        return Patched::Failed("out of reach");
    };
    let mut jump = vec![0x90u8; prologue.len()];
    jump[0] = 0xe9;
    jump[1..5].copy_from_slice(&to_stub);
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len());
        let mut old = 0;
        if VirtualProtect(page.cast(), 4096, PAGE_EXECUTE_READ, &mut old) == 0 {
            VirtualFree(page.cast(), 0, MEM_RELEASE);
            return Patched::Failed("trampoline would not become executable");
        }
        FlushInstructionCache(GetCurrentProcess(), page.cast(), code.len());
        if VirtualProtect(site as *const _, jump.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            VirtualFree(page.cast(), 0, MEM_RELEASE);
            return Patched::Failed("site would not become writable");
        }
        std::ptr::copy_nonoverlapping(jump.as_ptr(), site as *mut u8, jump.len());
        VirtualProtect(site as *const _, jump.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), site as *const _, jump.len());
    }
    Patched::Done
}

/// Installs the PostFX live toggle hooks on the image at `base`.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn install(
    base: usize,
    size: usize,
    layout: &Layout,
    vignette: bool,
    dof: bool,
) -> (Patched, Patched) {
    VIGNETTE_ENABLED.store(vignette, Relaxed);
    DOF_ENABLED.store(dof, Relaxed);
    let vig_ptr = (&VIGNETTE_ENABLED as *const AtomicBool) as usize;
    let zero_ptr = (&ZERO_VIGNETTE as *const ZeroVignette) as usize;
    let dof_ptr = (&DOF_ENABLED as *const AtomicBool) as usize;
    let v = unsafe {
        install_one(
            base,
            size,
            layout.vignette_at,
            layout.vignette_head,
            &VIGNETTE_PROLOGUE,
            |stub, site| vignette_stub(stub, site, vig_ptr, zero_ptr),
        )
    };
    let d_main = unsafe {
        install_one(
            base,
            size,
            layout.dof_at,
            layout.dof_head,
            &DOF_PROLOGUE,
            |stub, site| dof_stub(stub, site, dof_ptr),
        )
    };
    let d_range = unsafe {
        install_one(
            base,
            size,
            layout.dof_range_at,
            layout.dof_range_head,
            &DOF_RANGE_PROLOGUE,
            |stub, site| dof_range_stub(stub, site, dof_ptr),
        )
    };
    let d_focus = unsafe {
        install_one(
            base,
            size,
            layout.dof_focus_at,
            layout.dof_focus_head,
            &DOF_FOCUS_PROLOGUE,
            |stub, site| dof_focus_stub(stub, site, dof_ptr),
        )
    };
    let d = if d_main == Patched::Done && d_range == Patched::Done && d_focus == Patched::Done {
        Patched::Done
    } else if d_main == Patched::Done {
        tracing::warn!(?d_range, ?d_focus, "postfx: secondary DoF hooks did not all install");
        Patched::Done
    } else {
        d_main
    };
    (v, d)
}

#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, vignette: bool, dof: bool) {
    let (v, d) = unsafe { install(base, size, &TITLE, vignette, dof) };
    let report = |name: &str, site: usize, on: bool, res: Patched| match res {
        Patched::Done => tracing::info!(
            site = format_args!("{site:#x}"),
            enabled = on,
            "postfx: {name} live toggle hook installed"
        ),
        Patched::Differs => tracing::warn!(
            site = format_args!("{site:#x}"),
            "postfx: {name} not patched, bytes differ (another build?)"
        ),
        Patched::Failed(why) => tracing::warn!(
            site = format_args!("{site:#x}"),
            why,
            "postfx: {name} not patched"
        ),
    };
    report("vignette", TITLE.vignette_at, vignette, v);
    report("depth of field", TITLE.dof_at, dof, d);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_layout_and_stubs_valid() {
        assert!(TITLE.vignette_head.starts_with(&VIGNETTE_PROLOGUE));
        assert!(TITLE.dof_head.starts_with(&DOF_PROLOGUE));
        assert!(TITLE.dof_range_head.starts_with(&DOF_RANGE_PROLOGUE));
        assert!(TITLE.dof_focus_head.starts_with(&DOF_FOCUS_PROLOGUE));
        assert_eq!((&ZERO_VIGNETTE as *const ZeroVignette as usize) % 16, 0);
        assert_eq!(vignette_stub(0x1000, 0x2000, 0x1234, 0x5678).unwrap().len(), 37);
        assert_eq!(dof_stub(0x3000, 0x4000, 0x1234).unwrap().len(), 53);
        assert_eq!(dof_range_stub(0x5000, 0x6000, 0x1234).unwrap().len(), 65);
        assert_eq!(dof_focus_stub(0x7000, 0x8000, 0x1234).unwrap().len(), 27);
    }
}
