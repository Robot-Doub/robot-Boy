//! Native keys from the start (`VICTORY_KBM_LISTEN=1`, off without it): the
//! title's maker of its input manager's binding sets passes each set's list
//! of sources through code of ours first, which may give it a list of its
//! own with keys added ([`set_editor`]).
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets;
//! `re/input.md` beside the game has the whole chain): +0x1405630 makes a
//! binding set of the general kind (`rcx` its owner, `rdx` its list of
//! sources: `{+4 count, +8 entries of 12 bytes: source, second source,
//! kind}`, shared by every command of the same pad input; `r8` the
//! command's handle) and sizes the set's own arrays to the list. Keys added
//! to a list later reach no set already in service (their sources are
//! listened to when a set goes into service), which is why keys added once
//! the title ran worked only on screens made after them. Here they are in
//! the list before the set is made.
//!
//! The function's first 9 bytes (`push r14; push rsi; push rdi; push rbx;
//! sub rsp, 0x28`, nothing relative) become a jump to a stub of ours that
//! calls [`made`]; [`made`] calls the editor, then the title's function by
//! a copy of those 9 bytes followed by a jump back. The bytes are compared
//! before anything is written; others are left alone and said so.

use std::sync::atomic::{AtomicUsize, Ordering};

/// The binding sets' maker and its first bytes.
pub const MAKE_SET: usize = 0x1405630;
pub const PROLOGUE: [u8; 9] = [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28];

/// The list a set is made with: given the list and the command's handle's
/// address, the list to use (the same one when nothing is added).
pub type Editor = extern "system" fn(list: usize, handle: usize) -> usize;
/// After a set was made with an edited list: the set, the title's list and
/// ours.
pub type After = extern "system" fn(set: usize, list: usize, edited: usize);

/// The editor, as an address (0: none yet), and the copy of the title's
/// first bytes that goes on with its function.
static EDITOR: AtomicUsize = AtomicUsize::new(0);
static AFTER: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// The title's image once patched (0 before).
pub static BASE: AtomicUsize = AtomicUsize::new(0);

/// The keyboard and mouse device's events under the pad's device number
/// (with the native keys, unless `VICTORY_KBM_AS_PAD=0`). An event's key is
/// `source << 8 | device`, the device's number from +0x54579f0; a set keeps
/// each entry's last event and value (+0x1441c2690, +0x30 per entry), and
/// the title acts only on its player's device (+0xab778d0 +0x3810: 1, the
/// pad). Run natif7: with the per-entry devices held at the pad's count
/// (`VICTORY_KBM_KEEP_DEVICES`) and our entries after the pad's, a key's
/// value was never kept: Z and S both gave MOVE_UD 1.0, Q and D both
/// MOVE_LR 1.0, the mouse turned one way. The device's two calls to
/// +0x54579f0 (its axes' writer +0xa75a50 and its keys' +0x43a1890, both
/// reached only from its update +0x5457890) become `mov al, 1`: its events
/// count as the player's, and the editor puts our entries first, where the
/// set keeps their event and value as it would the pad's.
pub const DEVICE_CALLS: [usize; 2] = [0xa75aad, 0x43a18e4];
pub const DEVICE_NUMBER: usize = 0x54579f0;
/// The pad's device number the keyboard and mouse take.
pub const AS_DEVICE: u8 = 1;

/// On once [`DEVICE_CALLS`] are patched.
pub static AS_PAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// With the native keys, unless `VICTORY_KBM_AS_PAD=0`.
pub fn as_pad_asked() -> bool {
    asked() && std::env::var_os("VICTORY_KBM_AS_PAD").is_none_or(|v| v != "0")
}

/// `call rel32` from `at` to `to`, as the title has it.
pub fn call_bytes(at: usize, to: usize) -> Option<[u8; 5]> {
    let mut bytes = [0xe8, 0, 0, 0, 0];
    bytes[1..].copy_from_slice(&rel(at + 5, to)?);
    Some(bytes)
}

/// What a call becomes: `mov al, AS_DEVICE` and a 3-byte nop.
pub const AS_DEVICE_BYTES: [u8; 5] = [0xb0, AS_DEVICE, 0x0f, 0x1f, 0x00];

/// Sets the editor of every set made from now on, and what runs once a
/// set was made with an edited list.
pub fn set_editor(editor: Editor, after: After) {
    AFTER.store(after as usize, Ordering::Release);
    EDITOR.store(editor as usize, Ordering::Release);
}

/// `VICTORY_KBM_LISTEN=1` asks for it (the keys are the title's own then).
pub fn asked() -> bool {
    std::env::var_os("VICTORY_KBM_LISTEN").is_some_and(|v| v == "1")
}

/// Where the title's maker comes to: the editor's list, then the title's
/// function.
extern "system" fn made(owner: usize, list: usize, handle: usize) -> usize {
    let editor = EDITOR.load(Ordering::Acquire);
    let edited = if editor != 0 && list != 0 {
        // SAFETY: an `Editor` stored by `set_editor`.
        let editor = unsafe { std::mem::transmute::<usize, Editor>(editor) };
        editor(list, handle)
    } else {
        list
    };
    // SAFETY: the copy of the title's first bytes and its jump back, made
    // by `apply` before the jump to us was written.
    let original = unsafe { std::mem::transmute::<usize, extern "system" fn(usize, usize, usize) -> usize>(ORIGINAL.load(Ordering::Acquire)) };
    let set = original(owner, edited, handle);
    let after = AFTER.load(Ordering::Acquire);
    if set != 0 && edited != list && after != 0 {
        // SAFETY: an `After` stored by `set_editor`.
        let after = unsafe { std::mem::transmute::<usize, After>(after) };
        after(set, list, edited);
    }
    set
}

/// `rel32` from the end of an instruction at `next` to `to`, if it reaches.
fn rel(next: usize, to: usize) -> Option<[u8; 4]> {
    Some(i32::try_from(to as i64 - next as i64).ok()?.to_le_bytes())
}

/// Our code at `stub` (within reach of the title's function at `at`): a
/// jump to [`made`] at `entry`, then the title's first bytes and an
/// absolute jump back to `at` + 9. The entry is the stub, the original
/// right after it.
pub fn stub_code(at: usize, entry: usize) -> (Vec<u8>, usize) {
    let mut code = vec![0x48, 0xb8]; // mov rax, entry
    code.extend((entry as u64).to_le_bytes());
    code.extend([0xff, 0xe0]); // jmp rax
    let original = code.len();
    code.extend(PROLOGUE);
    code.extend([0xff, 0x25, 0, 0, 0, 0]); // jmp [rip]
    code.extend(((at + PROLOGUE.len()) as u64).to_le_bytes());
    (code, original)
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
        BASE.store(base, Ordering::Release);
    }
    match done {
        Patched::Done => tracing::info!(site = "0x1405630", "keyboard and mouse: keys go into the binding sets as the title makes them (VICTORY_KBM_LISTEN)"),
        Patched::Differs => tracing::warn!(site = "0x1405630", "keyboard and mouse: binding sets not patched, the title's bytes there are not the ones expected (another build?)"),
        Patched::Failed(why) => tracing::warn!(site = "0x1405630", why, "keyboard and mouse: binding sets not patched"),
    }
    println!("keyboard and mouse: keys into the binding sets at title+0x1405630: {done:?}");
    if done == Patched::Done && as_pad_asked() {
        // SAFETY: the caller's promise.
        let device = unsafe { apply_as_pad(base, size) };
        match device {
            Patched::Done => {
                AS_PAD.store(true, Ordering::Release);
                tracing::info!(sites = "0xa75aad 0x43a18e4", device = AS_DEVICE, "keyboard and mouse: its events count as the pad's device, the player's (VICTORY_KBM_AS_PAD)");
            }
            Patched::Differs => tracing::warn!("keyboard and mouse: device number not patched, the title's bytes there are not the ones expected (another build?)"),
            Patched::Failed(why) => tracing::warn!(why, "keyboard and mouse: device number not patched"),
        }
        println!("keyboard and mouse: events as the pad's device at title+0xa75aad, +0x43a18e4: {device:?}");
    }
}

/// # Safety
/// As [`apply_asked`].
#[cfg(windows)]
unsafe fn apply_as_pad(base: usize, size: usize) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    for site in DEVICE_CALLS {
        if site + 5 > size {
            return Patched::Failed("outside the image");
        }
        let Some(expected) = call_bytes(base + site, base + DEVICE_NUMBER) else {
            return Patched::Failed("call out of reach");
        };
        // SAFETY: inside the mapped image (checked above).
        if unsafe { std::slice::from_raw_parts((base + site) as *const u8, 5) } != expected {
            return Patched::Differs;
        }
    }
    for site in DEVICE_CALLS {
        let at = base + site;
        let mut old = 0;
        // SAFETY: the call's 5 bytes, compared above, made writable for this
        // and put back; nothing runs them yet.
        unsafe {
            if VirtualProtect(at as *const _, 5, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Patched::Failed("Windows would not make it writable");
            }
            std::ptr::copy_nonoverlapping(AS_DEVICE_BYTES.as_ptr(), at as *mut u8, 5);
            VirtualProtect(at as *const _, 5, old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, 5);
        }
    }
    Patched::Done
}

/// # Safety
/// As [`apply_asked`].
#[cfg(windows)]
unsafe fn apply(base: usize, size: usize) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if MAKE_SET + PROLOGUE.len() > size {
        return Patched::Failed("outside the image");
    }
    let at = base + MAKE_SET;
    // SAFETY: inside the mapped image (checked above).
    let there = unsafe { std::slice::from_raw_parts(at as *const u8, PROLOGUE.len()) };
    if there != PROLOGUE {
        return Patched::Differs;
    }
    let Some(stub) = crate::console_insn::near(at) else {
        return Patched::Failed("no memory for code near the title's");
    };
    let (body, original) = stub_code(at, made as *const () as usize);
    let Some(to) = rel(at + 5, stub) else {
        return Patched::Failed("our code is out of reach");
    };
    let mut jump = [0x90u8; 9];
    jump[0] = 0xe9;
    jump[1..5].copy_from_slice(&to);
    let mut old = 0;
    // SAFETY: our new memory, then the function's first 9 bytes, made
    // writable for this and put back; nothing runs them yet.
    unsafe {
        std::ptr::copy_nonoverlapping(body.as_ptr(), stub as *mut u8, body.len());
        FlushInstructionCache(GetCurrentProcess(), stub as *const _, body.len());
        ORIGINAL.store(stub + original, Ordering::Release);
        if VirtualProtect(at as *const _, jump.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Patched::Failed("Windows would not make it writable");
        }
        std::ptr::copy_nonoverlapping(jump.as_ptr(), at as *mut u8, jump.len());
        VirtualProtect(at as *const _, jump.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, jump.len());
    }
    Patched::Done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_jumps_to_us_and_its_copy_goes_back() {
        let (code, original) = stub_code(0x1_4140_5630, 0x7ff6_0000_1234);
        assert_eq!(&code[..2], &[0x48, 0xb8]);
        assert_eq!(u64::from_le_bytes(code[2..10].try_into().unwrap()), 0x7ff6_0000_1234);
        assert_eq!(&code[10..12], &[0xff, 0xe0]);
        assert_eq!(&code[original..original + 9], &PROLOGUE);
        assert_eq!(&code[original + 9..original + 15], &[0xff, 0x25, 0, 0, 0, 0]);
        assert_eq!(u64::from_le_bytes(code[original + 15..].try_into().unwrap()), 0x1_4140_5639);
    }

    #[test]
    fn the_device_calls_are_the_titles() {
        // The title's bytes at both sites (1.0.2.1).
        let base = 0x1_4000_0000;
        assert_eq!(call_bytes(base + DEVICE_CALLS[0], base + DEVICE_NUMBER), Some([0xe8, 0x3e, 0x1f, 0x9e, 0x04]));
        assert_eq!(call_bytes(base + DEVICE_CALLS[1], base + DEVICE_NUMBER), Some([0xe8, 0x07, 0x61, 0x0b, 0x01]));
    }
}
