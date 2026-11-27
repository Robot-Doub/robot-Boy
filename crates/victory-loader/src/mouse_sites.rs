//! The native mouse (with the native keys, `VICTORY_KBM_LISTEN=1`; off with
//! `VICTORY_MOUSE_NATIVE=0`): the title's keyboard and mouse device gives its
//! mouse's movement to the input manager as sources 0x2000 (across) and
//! 0x2001 (down), but this build multiplies it by zero.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//! +0x5457890 updates the device each frame (`rdi` the device): the keys
//! first, then `xmm6 = 0` and, for each axis, `xmm0 = xmm6 * a constant`
//! passed to +0xa75a50 (which stores the value and tells the manager when it
//! changed). Here:
//! - at +0x54578ed, `vxorps xmm6, xmm6, xmm6; vmulss xmm0, xmm6, [rip+..]`
//!   (12 bytes) become `mov rax, stub; call rax`: our stub asks [`set_axes`]'s
//!   function for both values and returns across in `xmm0`, down in `xmm6`;
//! - at +0x545791f, `vmulss xmm0, xmm6, [rip+..]` (8 bytes) becomes
//!   `vmovaps xmm0, xmm6` and a nop: the second axis is `xmm6` as given.
//!
//! Nothing at those places is live in the registers the stub uses (`rax`,
//! `rcx`, `rdx`, `r8` to `r11`, `xmm0` to `xmm5` are set again before use),
//! and `xmm6` is the function's own, put back at its end. The bytes are
//! compared before anything is written; others are left alone and said so.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The first site and its bytes, the second and its bytes, and what the
/// second becomes.
pub const FIRST: usize = 0x54578ed;
pub const FIRST_BYTES: [u8; 12] = [0xc5, 0xc8, 0x57, 0xf6, 0xc5, 0xca, 0x59, 0x05, 0x97, 0x0f, 0x59, 0x05];
pub const SECOND: usize = 0x545791f;
pub const SECOND_BYTES: [u8; 8] = [0xc5, 0xca, 0x59, 0x05, 0x6d, 0x0f, 0x59, 0x05];
pub const SECOND_NOW: [u8; 8] = [0xc5, 0xf8, 0x28, 0xc6, 0x0f, 0x1f, 0x40, 0x00];

/// The mouse's values for this frame: across in the low half, down in the
/// high half (`f32` bits each).
pub type Axes = extern "system" fn() -> u64;

static AXES: AtomicUsize = AtomicUsize::new(0);

/// On once the sites are patched: the mouse is the title's own.
pub static ON: AtomicBool = AtomicBool::new(false);

/// Where the values come from.
pub fn set_axes(axes: Axes) {
    AXES.store(axes as usize, Ordering::Release);
}

/// With the native keys, unless `VICTORY_MOUSE_NATIVE=0`.
pub fn asked() -> bool {
    crate::binding_sites::asked() && std::env::var_os("VICTORY_MOUSE_NATIVE").is_none_or(|v| v != "0")
}

/// What the stub calls: the function set, or none (0, 0).
extern "system" fn axes() -> u64 {
    let f = AXES.load(Ordering::Acquire);
    if f == 0 {
        return 0;
    }
    // SAFETY: an `Axes` stored by `set_axes`.
    let f = unsafe { std::mem::transmute::<usize, Axes>(f) };
    f()
}

/// Our stub: calls `entry`, then across into `xmm0` and down into `xmm6`.
pub fn stub_code(entry: usize) -> Vec<u8> {
    let mut code = vec![0x48, 0x83, 0xec, 0x28]; // sub rsp, 0x28
    code.extend([0x48, 0xb8]); // mov rax, entry
    code.extend((entry as u64).to_le_bytes());
    code.extend([0xff, 0xd0]); // call rax
    code.extend([0x48, 0x83, 0xc4, 0x28]); // add rsp, 0x28
    code.extend([0xc5, 0xf9, 0x6e, 0xc0]); // vmovd xmm0, eax
    code.extend([0x48, 0xc1, 0xe8, 0x20]); // shr rax, 32
    code.extend([0xc5, 0xf9, 0x6e, 0xf0]); // vmovd xmm6, eax
    code.push(0xc3); // ret
    code
}

/// The first site's new bytes: `mov rax, stub; call rax`.
pub fn first_now(stub: usize) -> [u8; 12] {
    let mut bytes = [0u8; 12];
    bytes[..2].copy_from_slice(&[0x48, 0xb8]);
    bytes[2..10].copy_from_slice(&(stub as u64).to_le_bytes());
    bytes[10..].copy_from_slice(&[0xff, 0xd0]);
    bytes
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
        Ok(()) => {
            ON.store(true, Ordering::Release);
            tracing::info!(site = "0x54578ed", "native mouse: the title's keyboard and mouse device takes the mouse's movement (VICTORY_MOUSE_NATIVE)");
        }
        Err(why) => tracing::warn!(site = "0x54578ed", why, "native mouse: not patched, the mouse stays on the stand-in pad"),
    }
    println!("native mouse at title+0x54578ed: {done:?}");
}

/// # Safety
/// As [`apply_asked`].
#[cfg(windows)]
unsafe fn apply(base: usize, size: usize) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if FIRST + FIRST_BYTES.len() > size || SECOND + SECOND_BYTES.len() > size {
        return Err("outside the image");
    }
    let (first, second) = (base + FIRST, base + SECOND);
    // SAFETY: inside the mapped image (checked above).
    let (a, b) = unsafe {
        (std::slice::from_raw_parts(first as *const u8, FIRST_BYTES.len()), std::slice::from_raw_parts(second as *const u8, SECOND_BYTES.len()))
    };
    if a != FIRST_BYTES || b != SECOND_BYTES {
        return Err("the title's bytes there are not the ones expected (another build?)");
    }
    let stub = crate::console_insn::near(first).ok_or("no memory for code")?;
    let body = stub_code(axes as *const () as usize);
    let writes: [(usize, &[u8]); 2] = [(first, &first_now(stub)), (second, &SECOND_NOW)];
    // SAFETY: our new memory, then the two sites, made writable for this and
    // put back; nothing runs them yet.
    unsafe {
        std::ptr::copy_nonoverlapping(body.as_ptr(), stub as *mut u8, body.len());
        FlushInstructionCache(GetCurrentProcess(), stub as *const _, body.len());
        for (at, bytes) in writes {
            let mut old = 0;
            if VirtualProtect(at as *const _, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Err("Windows would not make it writable");
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
            VirtualProtect(at as *const _, bytes.len(), old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, bytes.len());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_returns_both_axes() {
        let code = stub_code(0x7ff6_0000_1234);
        assert_eq!(&code[..4], &[0x48, 0x83, 0xec, 0x28]);
        assert_eq!(u64::from_le_bytes(code[6..14].try_into().unwrap()), 0x7ff6_0000_1234);
        assert_eq!(*code.last().unwrap(), 0xc3);
        let first = first_now(0x1_2345_6789);
        assert_eq!(first.len(), FIRST_BYTES.len());
        assert_eq!(&first[10..], &[0xff, 0xd0]);
        assert_eq!(SECOND_NOW.len(), SECOND_BYTES.len());
    }
}
