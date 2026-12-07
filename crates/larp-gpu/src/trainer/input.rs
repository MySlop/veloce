//! Win32 input hook for the `F4` / `Insert` cheat/trainer egui overlay.
//!
//! Coexists cleanly with CNF's native hotkeys:
//! - Unmodified **F4** (never Alt+F4!) or **Insert** toggles the trainer.
//! - **Esc** closes the trainer when open and no text box holds focus.
//! - Pressing **F10** while the trainer is open closes it and passes `F10`
//!   through so CNF's settings menu opens cleanly.
//! - **Alt+F4**, **Alt+Enter**, **F5**, **F6**, **F7**, **F8**, **F9** always pass through.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU16, Ordering::Relaxed};

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Raw {
    Moved([f32; 2]),
    Button { at: [f32; 2], button: u8, pressed: bool },
    Wheel([f32; 2]),
    Key { vk: u16, pressed: bool, repeat: bool },
    Text(String),
    Gone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Mods {
    pub(crate) alt: bool,
    pub(crate) ctrl: bool,
    pub(crate) shift: bool,
}

const MOST: usize = 1024;
const MOUSE_LEAVE: u32 = 0x02A3;

static QUEUE: Mutex<Vec<(Raw, Mods)>> = Mutex::new(Vec::new());
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static SEEN: AtomicBool = AtomicBool::new(false);
static HIGH: AtomicU16 = AtomicU16::new(0);
static CURSOR: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Cursor {
    Arrow = 0,
    Text = 1,
    Hand = 2,
    SizeWe = 3,
    SizeNs = 4,
    SizeAll = 5,
    SizeNwSe = 6,
}

pub(crate) fn set_cursor(cursor: Cursor) {
    CURSOR.store(cursor as u8, Relaxed);
}

fn cursor_id() -> windows_sys::core::PCWSTR {
    match CURSOR.load(Relaxed) {
        1 => IDC_IBEAM,
        2 => IDC_HAND,
        3 => IDC_SIZEWE,
        4 => IDC_SIZENS,
        5 => IDC_SIZEALL,
        6 => IDC_SIZENWSE,
        _ => IDC_ARROW,
    }
}

fn push(raw: Raw, mods: Mods) {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if queue.len() < MOST {
        queue.push((raw, mods));
    }
}

pub(crate) fn take() -> Vec<(Raw, Mods)> {
    std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|e| e.into_inner()))
}

fn mods() -> Mods {
    let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(vk)) } < 0;
    Mods { alt: down(VK_MENU), ctrl: down(VK_CONTROL), shift: down(VK_SHIFT) }
}

fn share(hwnd: HWND, x: i32, y: i32) -> [f32; 2] {
    let mut rect = RECT::default();
    unsafe { GetClientRect(hwnd, &mut rect) };
    let w = (rect.right - rect.left).max(1) as f32;
    let h = (rect.bottom - rect.top).max(1) as f32;
    [x as f32 / w, y as f32 / h]
}

fn point(lparam: isize) -> (i32, i32) {
    (i32::from(lparam as u16 as i16), i32::from((lparam >> 16) as u16 as i16))
}

pub(crate) fn is_toggle_hotkey(vk: u16, alt_down: bool) -> bool {
    (vk == VK_F4 && !alt_down) || vk == VK_INSERT
}

pub fn message(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
    if !super::enabled() {
        return None;
    }
    let window = hwnd as HWND;
    WINDOW.store(hwnd, Relaxed);
    SEEN.store(true, Relaxed);

    let key_down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
    let key_up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
    if key_down || key_up {
        let vk = wparam as u16;
        let repeat = lparam & (1 << 30) != 0;
        let m = mods();
        let alt = m.alt || (lparam & (1 << 29)) != 0 || msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP;

        if is_toggle_hotkey(vk, alt) {
            if key_down && !repeat {
                super::set_menu(!super::menu_open());
            }
            return Some(0);
        }

        if alt && (vk == VK_F4 || vk == VK_RETURN) {
            return None;
        }

        // Pressing F10 while trainer is open closes trainer cleanly so CNF's F10 menu opens.
        if vk == VK_F10 {
            if key_down && !repeat && super::overlay_active() {
                super::set_menu(false);
            }
            return None;
        }
        // Never steal CNF's F5 / F6 / F7 / F8 / F9 shortcuts.
        if matches!(vk, VK_F5 | VK_F6 | VK_F7 | VK_F8 | VK_F9) {
            return None;
        }

        if !super::overlay_active() {
            return None;
        }
        if key_down && vk == VK_ESCAPE && !super::ui::wants_keyboard() {
            super::set_menu(false);
            return Some(0);
        }
        if !super::captured() {
            return None;
        }
        push(Raw::Key { vk, pressed: key_down, repeat }, m);
        return Some(0);
    }

    if !super::overlay_active() {
        return None;
    }

    match msg {
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            push(Raw::Moved(share(window, x, y)), mods());
            Some(0)
        }
        WM_LBUTTONDOWN
        | WM_LBUTTONUP
        | WM_LBUTTONDBLCLK
        | WM_RBUTTONDOWN
        | WM_RBUTTONUP
        | WM_RBUTTONDBLCLK
        | WM_MBUTTONDOWN
        | WM_MBUTTONUP
        | WM_MBUTTONDBLCLK => {
            let (x, y) = point(lparam);
            let button = match msg {
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => 0,
                WM_RBUTTONDOWN | WM_RBUTTONUP | WM_RBUTTONDBLCLK => 1,
                _ => 2,
            };
            let pressed = !matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP);
            unsafe {
                if pressed {
                    SetCapture(window);
                } else {
                    ReleaseCapture();
                }
            }
            push(Raw::Button { at: share(window, x, y), button, pressed }, mods());
            Some(0)
        }
        WM_XBUTTONDOWN | WM_XBUTTONUP | WM_XBUTTONDBLCLK => Some(1),
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let notches = f32::from((wparam >> 16) as u16 as i16) / 120.0;
            let delta = if msg == WM_MOUSEWHEEL { [0.0, notches] } else { [-notches, 0.0] };
            push(Raw::Wheel(delta), mods());
            Some(0)
        }
        MOUSE_LEAVE => {
            push(Raw::Gone, Mods::default());
            Some(0)
        }
        WM_CHAR => {
            if !super::captured() {
                return None;
            }
            let unit = wparam as u16;
            if (0xD800..0xDC00).contains(&unit) {
                HIGH.store(unit, Relaxed);
                return Some(0);
            }
            let units = match HIGH.swap(0, Relaxed) {
                0 => vec![unit],
                high => vec![high, unit],
            };
            let text: String = char::decode_utf16(units)
                .filter_map(Result::ok)
                .filter(|c| !c.is_control())
                .collect();
            if !text.is_empty() {
                push(Raw::Text(text), mods());
            }
            Some(0)
        }
        WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR | WM_UNICHAR | WM_HOTKEY | WM_APPCOMMAND => {
            if super::captured() { Some(0) } else { None }
        }
        WM_INPUT => {
            if super::captured() {
                Some(unsafe { DefWindowProcW(window, msg, wparam, lparam) })
            } else {
                None
            }
        }
        WM_SETCURSOR if lparam as u32 & 0xFFFF == HTCLIENT => {
            unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), cursor_id())) };
            Some(1)
        }
        WM_KILLFOCUS => {
            push(Raw::Gone, Mods::default());
            None
        }
        _ => None,
    }
}

pub(crate) fn menu_changed(open: bool) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).clear();
    HIGH.store(0, Relaxed);
    if !open {
        set_cursor(Cursor::Arrow);
    }
    let hwnd = WINDOW.load(Relaxed) as HWND;
    if !hwnd.is_null() {
        let lparam = (HTCLIENT as isize) | ((WM_MOUSEMOVE as isize) << 16);
        unsafe { PostMessageW(hwnd, WM_SETCURSOR, hwnd as usize, lparam) };
        if !open {
            unsafe { ReleaseCapture() };
        }
    }
}

pub(crate) fn poll() {
    static DOWN: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
    static AT: Mutex<Option<(i32, i32)>> = Mutex::new(None);
    if SEEN.load(Relaxed) || !super::enabled() {
        return;
    }
    let Some(hwnd) = foreground() else { return };
    let alt_down = unsafe { GetAsyncKeyState(i32::from(VK_MENU)) } < 0;
    for (i, vk) in [VK_F4, VK_INSERT, VK_ESCAPE, VK_LBUTTON].into_iter().enumerate() {
        let down = unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
        if DOWN[i].swap(down, Relaxed) == down {
            continue;
        }
        match (i, down) {
            (0, true) if !alt_down => super::set_menu(!super::menu_open()),
            (1, true) => super::set_menu(!super::menu_open()),
            (2, true) if super::overlay_active() && !super::ui::wants_keyboard() => {
                super::set_menu(false)
            }
            (3, _) if super::overlay_active() => {
                let at = cursor_share(hwnd);
                push(Raw::Button { at, button: 0, pressed: down }, mods_async());
            }
            _ => {}
        }
    }
    if super::overlay_active() {
        let mut pos = POINT::default();
        if unsafe { GetCursorPos(&mut pos) } != 0 {
            let mut at = AT.lock().unwrap_or_else(|e| e.into_inner());
            if *at != Some((pos.x, pos.y)) {
                *at = Some((pos.x, pos.y));
                push(Raw::Moved(cursor_share(hwnd)), mods_async());
            }
        }
    }
}

fn mods_async() -> Mods {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
    Mods { alt: down(VK_MENU), ctrl: down(VK_CONTROL), shift: down(VK_SHIFT) }
}

fn foreground() -> Option<HWND> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (pid == unsafe { GetCurrentProcessId() }).then_some(hwnd)
}

fn cursor_share(hwnd: HWND) -> [f32; 2] {
    use windows::Win32::Foundation::{HWND as WinHwnd, POINT as WinPoint};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos as WinGetCursorPos;
    let mut pt = WinPoint::default();
    unsafe {
        if WinGetCursorPos(&mut pt).is_err() || !ScreenToClient(WinHwnd(hwnd), &mut pt).as_bool() {
            return [0.0, 0.0];
        }
    }
    share(hwnd, pt.x, pt.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_hotkeys_accept_f4_and_insert_and_ignore_alt_f4_and_f10() {
        assert!(is_toggle_hotkey(VK_F4, false));
        assert!(is_toggle_hotkey(VK_INSERT, false));
        assert!(is_toggle_hotkey(VK_INSERT, true));
        assert!(!is_toggle_hotkey(VK_F4, true));
        assert!(!is_toggle_hotkey(VK_F10, false));
        assert!(!is_toggle_hotkey(VK_F9, false));
        assert!(!is_toggle_hotkey(VK_F7, false));
    }
}
