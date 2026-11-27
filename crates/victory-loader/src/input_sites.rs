//! The keyboard and mouse as the player's input (`VICTORY_KBM_LISTEN=1`, off
//! without it): one place in the title's code is changed at load so that the
//! input manager listens to the keyboard-and-mouse device as well as to the
//! player's pad.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets;
//! `re/input.md` beside the game has the whole chain):
//!
//! - Keys and the mouse are one device of the title's, a static object at
//!   +0x9ab1bc0 (its table +0x65f2100; it takes sources of kinds 0x0000 keys,
//!   0x1000 mouse buttons, 0x2000 mouse axes, +0x141b43ca0). It reads the
//!   keyboard through GameInput every frame and sends an event for each key
//!   that changes, to whatever listens to it.
//! - +0x2232bb0 picks the player's device when the player's pad changes: the
//!   pad of the player's controller (+0x52f40e0), its index among the 32
//!   registered devices (+0x54579f0), and +0x41c9310 makes the input manager
//!   (+0xab77b90) listen to it, in one of 8 places (+0xab7a0c0, 0x30 each).
//!   Nothing ever does that for the keyboard-and-mouse device: keys reach no
//!   one, which is why they did nothing.
//!
//! Here the call to +0x41c9310 at +0x2232c25 becomes a call to code of ours
//! that makes it, then makes it again for the keyboard-and-mouse device's
//! index. +0x41c9310 returns at once for an index that is no device's (0xff,
//! not registered) or one already listened to, so a second change of pad
//! adds nothing. Whether key presses then do anything depends on the input
//! manager's bindings, which this does not touch.
//!
//! The window's bytes (from the `mov ecx, eax` to the call) are compared
//! before anything is written; a window whose bytes differ is left alone and
//! said so (another build of the title).

/// The window at +0x2232c1d: `mov ecx, eax ; mov [+0xab7b0e0], al ; call
/// +0x41c9310`; the call is its last 5 bytes.
pub const WINDOW_AT: usize = 0x2232c1d;
pub const WINDOW: [u8; 13] = [0x89, 0xc1, 0x88, 0x05, 0xbb, 0x84, 0x94, 0x08, 0xe8, 0xe6, 0x66, 0xf9, 0x01];
/// Where the call to replace is, in the window.
const CALL_IN_WINDOW: usize = 8;
/// The input manager's "listen to the device of this index" (one byte in
/// `cl`).
pub const LISTEN: usize = 0x41c9310;
/// A device's index among the registered ones, 0xff for none (`rcx` the
/// device).
pub const INDEX_OF: usize = 0x54579f0;
/// The keyboard-and-mouse device.
pub const KEYBOARD_AND_MOUSE: usize = 0x9ab1bc0;

/// `VICTORY_KBM_LISTEN=1` asks for it.
pub fn asked() -> bool {
    std::env::var_os("VICTORY_KBM_LISTEN").is_some_and(|v| v == "1")
}

/// `rel32` from the end of an instruction at `next` to `to`, if it reaches.
fn rel(next: usize, to: usize) -> Option<[u8; 4]> {
    Some(i32::try_from(to as i64 - next as i64).ok()?.to_le_bytes())
}

/// The code at `stub` for an image at `base`: listen to the pad (`ecx`, as
/// the title asked), then to the keyboard-and-mouse device. The stack is as
/// the call left it (16-byte aligned before the call), so 0x28 keeps the
/// calls aligned and gives them their 32 bytes of home space.
pub fn stub_code(base: usize, stub: usize) -> Option<Vec<u8>> {
    let mut code = vec![0x48, 0x83, 0xec, 0x28]; // sub rsp, 0x28
    let call = |code: &mut Vec<u8>, to: usize| -> Option<()> {
        code.push(0xe8);
        let next = stub + code.len() + 4;
        code.extend(rel(next, to)?);
        Some(())
    };
    call(&mut code, base + LISTEN)?; // the title's own call, ecx untouched
    code.extend([0x48, 0x8d, 0x0d]); // lea rcx, [rip + device]
    let next = stub + code.len() + 4;
    code.extend(rel(next, base + KEYBOARD_AND_MOUSE)?);
    call(&mut code, base + INDEX_OF)?;
    code.extend([0x89, 0xc1]); // mov ecx, eax
    call(&mut code, base + LISTEN)?;
    code.extend([0x48, 0x83, 0xc4, 0x28, 0xc3]); // add rsp, 0x28 ; ret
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
    match done {
        Patched::Done => tracing::info!(site = "0x2232c25", "keyboard and mouse: the input manager listens to them too (VICTORY_KBM_LISTEN)"),
        Patched::Differs => tracing::warn!(site = "0x2232c25", "keyboard and mouse: not patched, the title's bytes there are not the ones expected (another build?)"),
        Patched::Failed(why) => tracing::warn!(site = "0x2232c25", why, "keyboard and mouse: not patched"),
    }
    println!("keyboard and mouse: the input manager listens to them at title+0x2232c25: {done:?}");
}

/// # Safety
/// As [`apply_asked`].
#[cfg(windows)]
unsafe fn apply(base: usize, size: usize) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if WINDOW_AT + WINDOW.len() > size || KEYBOARD_AND_MOUSE >= size {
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

    #[test]
    fn the_window_calls_the_listen_function() {
        // The call's target, from the end of the window.
        let disp = i32::from_le_bytes(WINDOW[9..13].try_into().unwrap());
        assert_eq!((WINDOW_AT + WINDOW.len()) as i64 + i64::from(disp), LISTEN as i64);
        // The store is of the player's device index, +0xab7b0e0.
        let disp = i32::from_le_bytes(WINDOW[4..8].try_into().unwrap());
        assert_eq!((WINDOW_AT + 8) as i64 + i64::from(disp), 0xab7b0e0);
    }

    #[test]
    fn our_code_calls_listen_twice_with_the_device_between() {
        let base = 0x1_4000_0000;
        let stub = base + 0x0800_0000;
        let code = stub_code(base, stub).unwrap();
        let target = |at: usize| (stub + at + 5) as i64 + i64::from(i32::from_le_bytes(code[at + 1..at + 5].try_into().unwrap()));
        assert_eq!(&code[..4], &[0x48, 0x83, 0xec, 0x28]);
        assert_eq!(code[4], 0xe8);
        assert_eq!(target(4), (base + LISTEN) as i64);
        assert_eq!(&code[9..12], &[0x48, 0x8d, 0x0d]);
        let lea = (stub + 16) as i64 + i64::from(i32::from_le_bytes(code[12..16].try_into().unwrap()));
        assert_eq!(lea, (base + KEYBOARD_AND_MOUSE) as i64);
        assert_eq!(code[16], 0xe8);
        assert_eq!(target(16), (base + INDEX_OF) as i64);
        assert_eq!(&code[21..23], &[0x89, 0xc1]);
        assert_eq!(target(23), (base + LISTEN) as i64);
        assert_eq!(&code[28..], &[0x48, 0x83, 0xc4, 0x28, 0xc3]);
    }

    #[test]
    fn far_code_is_refused() {
        assert!(stub_code(0x1_4000_0000, 0x7fff_0000_0000).is_none());
    }
}