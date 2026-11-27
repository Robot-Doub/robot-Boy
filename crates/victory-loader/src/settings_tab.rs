//! A "Mouse & Keyboard" tab in the title's settings menu
//! (`VICTORY_KBM_TAB=1`, off without it). The title makes no page for it:
//! `victory-hle` draws one over the picture while the tab is shown
//! ([`BASE`], [`MENU_AT`], [`SHOWN_TAB`]).
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//! +0x23a5590 makes the settings menu's tabs, one call to +0x23a5790 each
//! (`rcx` the menu, `rdx` a pointer to the tab's hash, `r8d` its lower-case
//! hash, `r9d` its page, the fifth argument its look: "default"). The page's
//! hash is also the key of the tab's text in the title's own text tables;
//! `mo_mouse_keyboard_controls` (0x88c15863) is there, in every language
//! ("Mouse & Keyboard", "Clavier et souris"), although no page of that name
//! is made on this build.
//!
//! Here the call that makes the first tab, the controller's ("Controls",
//! look "controls"), at +0x23a55f7, becomes a call to code of ours that
//! makes ours, then the controller's: ours comes first. The window's bytes
//! (from the `lea rdx` to the call) are compared before anything is written;
//! a window whose bytes differ is left alone and said so (another build).

/// The window at +0x23a55d5: the controller tab's arguments and the call.
pub const WINDOW_AT: usize = 0x23a55d5;
pub const WINDOW: [u8; 39] = [
    0x48, 0x8d, 0x54, 0x24, 0x50, 0x48, 0x89, 0xf1, 0x41, 0xb8, 0x0d, 0x3a, 0x68, 0x23, 0x41, 0xb9, 0x53, 0x91, 0xe1, 0x67,
    0xc7, 0x44, 0x24, 0x20, 0x0d, 0x3a, 0x68, 0x23, 0xc7, 0x02, 0xdf, 0x3a, 0x24, 0x1b, 0xe8, 0x94, 0x01, 0x00, 0x00,
];
/// Where the call to replace is, in the window.
const CALL_IN_WINDOW: usize = 34;
/// The menu's "add a tab".
pub const ADD_TAB: usize = 0x23a5790;

/// Our tab: joaat("KeyboardMouse"), joaat("keyboardmouse"), its page
/// joaat("mo_mouse_keyboard_controls"), and the look of the others,
/// joaat("default").
pub const TAB: u32 = 0xb379_34cb;
pub const TAB_LOWER: u32 = 0xaade_507d;
pub const PAGE: u32 = 0x88c1_5863;
pub const LOOK: u32 = 0xe4df_46d5;

/// The settings menu, while it is open: a pointer at this image offset,
/// written by +0x23a5490 and cleared by +0x23a59a0 when it closes.
pub const MENU_AT: usize = 0x78a_ef40;
/// The menu's tab shown now: its hash, at this offset in the menu
/// (+0x2350ff0 compares `[screen+0x12b4]`; the menu is the screen +0x80).
pub const SHOWN_TAB: usize = 0x1234;

/// The title's image, once the tab is in (0 before, and without it): the
/// page drawn for it (`victory-hle`) reads the menu from here.
pub static BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `VICTORY_KBM_TAB=1` asks for it.
pub fn asked() -> bool {
    std::env::var_os("VICTORY_KBM_TAB").is_some_and(|v| v == "1")
}

/// `rel32` from the end of an instruction at `next` to `to`, if it reaches.
fn rel(next: usize, to: usize) -> Option<[u8; 4]> {
    Some(i32::try_from(to as i64 - next as i64).ok()?.to_le_bytes())
}

/// The code at `stub` for an image at `base`: our tab, then the
/// controller's with the title's own arguments (kept meanwhile; the fifth
/// one is on its stack, above our return address). 0x48 keeps the calls
/// 16-byte aligned and gives them home space, room for a fifth argument
/// and the title's four.
pub fn stub_code(base: usize, stub: usize) -> Option<Vec<u8>> {
    let mut code = vec![
        0x48, 0x83, 0xec, 0x48, // sub rsp, 0x48
        0x48, 0x89, 0x4c, 0x24, 0x28, // mov [rsp+0x28], rcx
        0x48, 0x89, 0x54, 0x24, 0x30, // mov [rsp+0x30], rdx
        0x4c, 0x89, 0x44, 0x24, 0x38, // mov [rsp+0x38], r8
        0x4c, 0x89, 0x4c, 0x24, 0x40, // mov [rsp+0x40], r9
    ];
    let call = |code: &mut Vec<u8>, to: usize| -> Option<()> {
        code.push(0xe8);
        let next = stub + code.len() + 4;
        code.extend(rel(next, to)?);
        Some(())
    };
    // Ours (rcx is still the menu).
    code.extend([0x48, 0x8d, 0x15]); // lea rdx, [rip + hash]
    let lea_end = stub + code.len() + 4;
    let lea_at = code.len();
    code.extend([0; 4]);
    code.extend([0x41, 0xb8]); // mov r8d, lower-case hash
    code.extend(TAB_LOWER.to_le_bytes());
    code.extend([0x41, 0xb9]); // mov r9d, page
    code.extend(PAGE.to_le_bytes());
    code.extend([0xc7, 0x44, 0x24, 0x20]); // mov dword [rsp+0x20], look
    code.extend(LOOK.to_le_bytes());
    call(&mut code, base + ADD_TAB)?;
    // The title's.
    code.extend([0x48, 0x8b, 0x4c, 0x24, 0x28]); // mov rcx, [rsp+0x28]
    code.extend([0x48, 0x8b, 0x54, 0x24, 0x30]); // mov rdx, [rsp+0x30]
    code.extend([0x4c, 0x8b, 0x44, 0x24, 0x38]); // mov r8, [rsp+0x38]
    code.extend([0x4c, 0x8b, 0x4c, 0x24, 0x40]); // mov r9, [rsp+0x40]
    code.extend([0x8b, 0x44, 0x24, 0x70]); // mov eax, [rsp+0x70] (the title's fifth argument)
    code.extend([0x89, 0x44, 0x24, 0x20]); // mov [rsp+0x20], eax
    call(&mut code, base + ADD_TAB)?;
    code.extend([0x48, 0x83, 0xc4, 0x48, 0xc3]); // add rsp, 0x48 ; ret
    let hash_at = stub + code.len();
    code[lea_at..lea_at + 4].copy_from_slice(&rel(lea_end, hash_at)?);
    code.extend(TAB.to_le_bytes());
    Some(code)
}

/// What became of the site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patched {
    Done,
    /// Its bytes are not the ones expected: left alone.
    Differs,
    Failed(&'static str),
}

/// Applies it when asked; a line in the log and on standard output.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) {
    if !asked() {
        return;
    }
    // SAFETY: the caller's promise.
    let done = unsafe { apply(base, size) };
    if done == Patched::Done {
        BASE.store(base, std::sync::atomic::Ordering::Release);
    }
    match done {
        Patched::Done => tracing::info!(site = "0x23a55f7", "settings menu: a Mouse & Keyboard tab first, before the controller's (VICTORY_KBM_TAB)"),
        Patched::Differs => tracing::warn!(site = "0x23a55f7", "settings menu: no tab added, the title's bytes there are not the ones expected (another build?)"),
        Patched::Failed(why) => tracing::warn!(site = "0x23a55f7", why, "settings menu: no tab added"),
    }
    println!("settings menu: a Mouse & Keyboard tab at title+0x23a55f7: {done:?}");
}

/// # Safety
/// As [`apply_asked`].
#[cfg(windows)]
unsafe fn apply(base: usize, size: usize) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if WINDOW_AT + WINDOW.len() > size || ADD_TAB >= size {
        return Patched::Failed("outside the image");
    }
    let window = base + WINDOW_AT;
    // SAFETY: inside the mapped image (checked above).
    let there = unsafe { std::slice::from_raw_parts(window as *const u8, WINDOW.len()) };
    if there != WINDOW {
        return Patched::Differs;
    }
    let at = window + CALL_IN_WINDOW;
    let Some(stub) = crate::console_insn::near(at) else {
        return Patched::Failed("no memory for code near the title's");
    };
    let (Some(body), Some(to)) = (stub_code(base, stub), rel(at + 5, stub)) else {
        return Patched::Failed("our code is out of reach");
    };
    let call = [0xe8, to[0], to[1], to[2], to[3]];
    let mut old = 0;
    // SAFETY: our new memory, then the call's 5 bytes, made writable for
    // this and put back; nothing runs them yet.
    unsafe {
        std::ptr::copy_nonoverlapping(body.as_ptr(), stub as *mut u8, body.len());
        FlushInstructionCache(GetCurrentProcess(), stub as *const _, body.len());
        if VirtualProtect(at as *const _, 5, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Patched::Failed("Windows would not make it writable");
        }
        std::ptr::copy_nonoverlapping(call.as_ptr(), at as *mut u8, 5);
        VirtualProtect(at as *const _, 5, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, 5);
    }
    Patched::Done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joaat(text: &str) -> u32 {
        let mut h: u32 = 0;
        for b in text.bytes() {
            h = h.wrapping_add(u32::from(b));
            h = h.wrapping_add(h << 10);
            h ^= h >> 6;
        }
        h = h.wrapping_add(h << 3);
        h ^= h >> 11;
        h.wrapping_add(h << 15)
    }

    #[test]
    fn the_hashes_are_the_names() {
        assert_eq!(joaat("KeyboardMouse"), TAB);
        assert_eq!(joaat("keyboardmouse"), TAB_LOWER);
        assert_eq!(joaat("mo_mouse_keyboard_controls"), PAGE);
        assert_eq!(joaat("default"), LOOK);
        // The controller tab's, in the window: its hash, lower-case hash
        // and look.
        assert_eq!(joaat("controls").to_le_bytes(), WINDOW[10..14]);
        assert_eq!(joaat("controls").to_le_bytes(), WINDOW[24..28]);
        assert_eq!(joaat("Controls").to_le_bytes(), WINDOW[30..34]);
    }

    #[test]
    fn the_window_calls_add_tab() {
        let disp = i32::from_le_bytes(WINDOW[CALL_IN_WINDOW + 1..].try_into().unwrap());
        assert_eq!((WINDOW_AT + WINDOW.len()) as i64 + i64::from(disp), ADD_TAB as i64);
        assert_eq!(WINDOW[CALL_IN_WINDOW], 0xe8);
    }

    #[test]
    fn our_code_adds_our_tab_then_the_controllers() {
        let base = 0x1_4000_0000;
        let stub = base + 0x0800_0000;
        let code = stub_code(base, stub).unwrap();
        let target = |at: usize| (stub + at + 5) as i64 + i64::from(i32::from_le_bytes(code[at + 1..at + 5].try_into().unwrap()));
        let calls: Vec<usize> = (0..code.len() - 4).filter(|&at| code[at] == 0xe8 && target(at) == (base + ADD_TAB) as i64).collect();
        assert_eq!(calls.len(), 2);
        // Ours first: the lea finds our tab's hash, the code's last 4 bytes.
        let lea = 24 + 3;
        let to = (stub + lea + 4) as i64 + i64::from(i32::from_le_bytes(code[lea..lea + 4].try_into().unwrap()));
        assert_eq!(to, (stub + code.len() - 4) as i64);
        assert!(lea < calls[0]);
        assert_eq!(code[code.len() - 4..], TAB.to_le_bytes());
        // The title's four arguments and its fifth go back before the second.
        assert_eq!(&code[calls[1] - 8..calls[1]], &[0x8b, 0x44, 0x24, 0x70, 0x89, 0x44, 0x24, 0x20]);
        assert_eq!(&code[code.len() - 9..code.len() - 4], &[0x48, 0x83, 0xc4, 0x48, 0xc3]);
    }

    #[test]
    fn far_code_is_refused() {
        assert!(stub_code(0x1_4000_0000, 0x7fff_0000_0000).is_none());
    }
}
