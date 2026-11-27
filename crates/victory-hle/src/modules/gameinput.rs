//! `gameinput.dll`: input devices from the host. Gamepads come from XInput
//! (host slots 0-3); while none is connected, the keyboard drives one
//! stand-in gamepad (the table of [`controls`], `controles.toml`, which the
//! settings page of [`page`] changes while the title runs). The keyboard is a device of its own
//! too. A poll thread turns host state into readings (a new one per change)
//! and runs device callbacks on connect and disconnect.
#![allow(non_snake_case)]
// Title code calls these through the objects, passing pointers the real API
// would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::xasync::{E_INVALIDARG, E_NOTIMPL};
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleExport, HleModule};

/// The documented errors.
pub const DEVICE_DISCONNECTED: HRESULT = 0x838A_0001_u32 as i32;
pub const DEVICE_NOT_FOUND: HRESULT = 0x838A_0002_u32 as i32;
pub const READING_NOT_FOUND: HRESULT = 0x838A_0003_u32 as i32;
pub const REFERENCE_TOO_OLD: HRESULT = 0x838A_0004_u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;

/// Input kinds (bits) our devices have.
const KEYBOARD_KIND: u32 = 0x10;
const GAMEPAD_KIND: u32 = 0x4_0000;
const MOUSE_KIND: u32 = 0x20;
/// Device status of a connected device: connected, input enabled.
const STATUS_CONNECTED: u32 = 0x3;
const ASYNC_ENUMERATION: u32 = 1;

/// Gamepad buttons; the title maps each bit to one of its pad buttons.
const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
const A: u32 = 0x4;
const B: u32 = 0x8;
const X: u32 = 0x10;
const Y: u32 = 0x20;
const UP: u32 = 0x40;
const DOWN: u32 = 0x80;
const LEFT: u32 = 0x100;
const RIGHT: u32 = 0x200;
const LEFT_SHOULDER: u32 = 0x400;
const RIGHT_SHOULDER: u32 = 0x800;
const LEFT_STICK: u32 = 0x1000;
const RIGHT_STICK: u32 = 0x2000;

/// Devices: host pad slots, the keyboard's stand-in pad, the keyboard.
const PADS: usize = 4;
const FALLBACK: usize = PADS;
const KEYBOARD: usize = PADS + 1;
const MOUSE: usize = PADS + 2;
const DEVICES: usize = PADS + 3;

/// Readings kept per device for next/previous lookups.
const HISTORY: usize = 256;
const POLL: Duration = Duration::from_millis(8);

/// A gamepad reading: triggers 0 to 1, sticks -1 to 1 (up positive).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PadState {
    buttons: u32,
    left_trigger: f32,
    right_trigger: f32,
    left_x: f32,
    left_y: f32,
    right_x: f32,
    right_y: f32,
}

/// One key held down: scan code (0xE0xx when extended), character, key.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct KeyState {
    scan_code: u32,
    code_point: u32,
    virtual_key: u8,
    dead_key: bool,
}

const _: () = assert!(size_of::<KeyState>() == 12 && size_of::<PadState>() == 28);

/// `GameInputMouseState`: buttons, then positions and wheels summed since the
/// mouse came (GameInput's mouse is relative: a title takes the difference
/// between two readings). Buttons: left 0x1, right 0x2, middle 0x4, the
/// fourth 0x8, the fifth 0x10.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct MouseState {
    buttons: u32,
    _pad: u32,
    position_x: i64,
    position_y: i64,
    wheel_x: i64,
    wheel_y: i64,
}

const _: () = assert!(size_of::<MouseState>() == 40);

/// Host input, or a fake in tests.
trait Source: Send {
    /// The pad in host slot `slot`, `None` when the slot is empty.
    fn pad(&mut self, slot: usize) -> Option<PadState>;
    /// Keys held down; none while the title's window lacks focus.
    fn keys(&mut self) -> Vec<KeyState>;
    /// Motor speeds: low frequency (left), high frequency (right).
    fn rumble(&mut self, slot: usize, low: u16, high: u16);
    /// The mouse, `None` while there is none to show.
    fn mouse(&mut self) -> Option<MouseState> {
        None
    }
}

/// Mouse buttons (GameInput's bits) as the virtual keys the table names.
const MOUSE_KEYS: [(u32, u32); 5] = [(0x1, 0x01), (0x2, 0x02), (0x4, 0x04), (0x8, 0x05), (0x10, 0x06)];

/// The stand-in pad the keys held and the mouse's buttons make, by the
/// table ([`controls::pad`]).
fn fallback(keys: &[KeyState], mouse_buttons: u32) -> PadState {
    let mut held: Vec<u32> = keys.iter().map(|k| u32::from(k.virtual_key)).collect();
    held.extend(MOUSE_KEYS.iter().filter(|(bit, _)| mouse_buttons & bit != 0).map(|(_, key)| *key));
    controls::pad(&held)
}

/// Two pads as one: buttons of both, and of each axis and trigger the one
/// pushed further.
fn merged(a: PadState, b: PadState) -> PadState {
    let further = |x: f32, y: f32| if y.abs() > x.abs() { y } else { x };
    PadState {
        buttons: a.buttons | b.buttons,
        left_trigger: further(a.left_trigger, b.left_trigger),
        right_trigger: further(a.right_trigger, b.right_trigger),
        left_x: further(a.left_x, b.left_x),
        left_y: further(a.left_y, b.left_y),
        right_x: further(a.right_x, b.right_x),
        right_y: further(a.right_y, b.right_y),
    }
}

/// Whether the keys drive the stand-in pad (on by default;
/// `VICTORY_KEYBOARD_PAD=0`: the keyboard is only a keyboard, its keys the
/// title's own (`VICTORY_KBM_LISTEN=1`); the stand-in pad stays there, fed
/// by the mouse only).
fn keyboard_pad() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_KEYBOARD_PAD").is_none_or(|v| v != "0"));
    *ON
}

/// `VICTORY_INPUT_PROBE=1`: each kind of reading the title asks for and each
/// reading method it calls, logged the first time only, so what it would read
/// from a keyboard or a mouse is known without a disassembler.
fn probe(what: &'static str, value: u32) {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_INPUT_PROBE").is_some_and(|v| v == "1"));
    static SEEN: Mutex<Vec<(&'static str, u32)>> = Mutex::new(Vec::new());
    if !*ON {
        return;
    }
    let mut seen = lock(&SEEN);
    if !seen.contains(&(what, value)) {
        seen.push((what, value));
        // Who asked: return addresses on the caller's stack (the title's
        // image is mapped as a DLL; subtract its logged base for an RVA).
        let mut frames = [std::ptr::null_mut::<c_void>(); 12];
        // SAFETY: writes at most `frames.len()` pointers into `frames`.
        let n = unsafe {
            windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace(1, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut())
        } as usize;
        let stack: Vec<String> = frames[..n].iter().map(|f| format!("{:#x}", *f as usize)).collect();
        tracing::info!(what, value = format_args!("{value:#x}"), stack = %stack.join(" "), "input probe: the title asked");    }
}
/// Whether the title sees one pad that is always there, fed by the keyboard
/// and by every host pad (on by default; `VICTORY_ONE_PAD=0` shows each host
/// pad as a device of its own, and the stand-in only while there is none).
/// The title keeps to the pad it started with: with the stand-in taken away
/// when a pad was switched on, it showed its controller-disconnected screen
/// until the pad was off again. It also keeps a pad the host lists twice (its
/// own slot and a remapper's) from being two players.
fn one_pad() -> bool {
    std::env::var_os("VICTORY_ONE_PAD").is_none_or(|v| v != "0")
}

#[repr(C)]
struct Table<const N: usize>([*const (); N]);
// SAFETY: function addresses only.
unsafe impl<const N: usize> Sync for Table<N> {}

/// The input object; one per hub.
#[repr(C)]
pub struct Object {
    vtable: &'static Table<22>,
    hub: *const Hub,
}

#[repr(C)]
pub struct Device {
    vtable: &'static Table<21>,
    hub: *const Hub,
    index: usize,
    info: DeviceInfo,
}

/// What a device says about itself. The title reads `id` (+0x20); the rest
/// follows the public layout and is zero where we have nothing to say.
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)] // read by title code
struct DeviceInfo {
    size: u32,
    vendor: u16,
    product: u16,
    revision: u16,
    interface: u8,
    collection: u8,
    usage: [u16; 2],
    versions: [u16; 8],
    id: [u8; 32],
    root_id: [u8; 32],
    family: i32,
    capabilities: u32,
    supported_input: u32,
    rumble_motors: u32,
    /// Counts and optional detail pointers.
    rest: [u64; 26],
}

const _: () = assert!(std::mem::offset_of!(DeviceInfo, id) == 0x20);

fn kind(index: usize) -> u32 {
    if index == KEYBOARD {
        KEYBOARD_KIND
    } else if index == MOUSE {
        MOUSE_KIND
    } else {
        GAMEPAD_KIND
    }
}

impl Device {
    fn new(index: usize) -> Device {
        let mut id = [0; 32];
        id[..7].copy_from_slice(b"victory");
        id[31] = index as u8 + 1;
        let info = DeviceInfo {
            size: size_of::<DeviceInfo>() as u32,
            id,
            root_id: id,
            supported_input: kind(index),
            // Low and high frequency.
            rumble_motors: if index <= FALLBACK { 0x3 } else { 0 },
            ..Default::default()
        };
        Device {
            vtable: &DEVICE,
            hub: std::ptr::null(),
            index,
            info,
        }
    }

    fn hub(&self) -> &'static Hub {
        // SAFETY: set by `Hub::new`; hubs are never freed.
        unsafe { &*self.hub }
    }
}

#[derive(PartialEq)]
enum Value {
    Pad(PadState),
    Keys(Vec<KeyState>),
    Mouse(MouseState),
}

#[repr(C)]
pub struct Reading {
    vtable: &'static Table<25>,
    refs: AtomicU32,
    device: *const Device,
    sequence: u64,
    timestamp: u64,
    value: Value,
}

impl Reading {
    fn kind(&self) -> u32 {
        match self.value {
            Value::Pad(_) => GAMEPAD_KIND,
            Value::Keys(_) => KEYBOARD_KIND,
            Value::Mouse(_) => MOUSE_KIND,
        }
    }
}

/// A counted reference to a reading.
struct Ref(NonNull<Reading>);

impl Ref {
    fn new(reading: Reading) -> Ref {
        Ref(NonNull::from(Box::leak(Box::new(reading))))
    }

    /// Another reference, for the title.
    fn share(&self) -> *const Reading {
        reading_add_ref(self.0.as_ptr());
        self.0.as_ptr()
    }
}

impl Deref for Ref {
    type Target = Reading;
    fn deref(&self) -> &Reading {
        // SAFETY: we hold a reference, so it is alive.
        unsafe { self.0.as_ref() }
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        reading_release(self.0.as_ptr());
    }
}

type DeviceCallback = extern "system" fn(u64, *mut c_void, *const Device, u64, u32, u32);

#[derive(Clone, Copy)]
struct Registration {
    token: u64,
    /// One device's address, or 0 for any.
    device: usize,
    kind: u32,
    status: u32,
    context: usize,
    callback: DeviceCallback,
}

impl Registration {
    fn matches(&self, devices: &[Device; DEVICES], index: usize) -> bool {
        kind(index) & self.kind != 0
            && (self.device == 0 || self.device == &devices[index] as *const Device as usize)
    }

    fn event(&self, device: usize, timestamp: u64, current: u32, previous: u32) -> Event {
        Event {
            registration: *self,
            device,
            timestamp,
            current,
            previous,
        }
    }
}

struct Event {
    registration: Registration,
    device: usize,
    timestamp: u64,
    current: u32,
    previous: u32,
}

#[derive(Default)]
struct Slot {
    connected: bool,
    sequence: u64,
    history: VecDeque<Ref>,
}

struct State {
    slots: [Slot; DEVICES],
    callbacks: Vec<Registration>,
    /// Asynchronous enumerations, delivered by the next poll.
    pending: Vec<Event>,
    /// Device callbacks running now: token and thread.
    running: Vec<(u64, ThreadId)>,
    /// The mouse as the stand-in pad's right stick ([`mouse_stick`]): the
    /// last reading and the stick, eased.
    aim: Aim,
}

/// The mouse on the stand-in pad: moves turn the right stick (its buttons
/// are keys of the table, [`fallback`]). The stick is eased over a few
/// polls, since a mouse reports in bursts.
#[derive(Default)]
struct Aim {
    last: Option<MouseState>,
    x: f32,
    y: f32,
}

/// The stick's deflection per mouse count in one poll: `VICTORY_MOUSE_STICK`,
/// else `sensibilite` in `controles.toml` as it is now (0.08 by default; 0
/// turns the mouse off on the stand-in pad).
fn mouse_stick() -> f32 {
    static GAIN: std::sync::LazyLock<Option<f32>> =
        std::sync::LazyLock::new(|| std::env::var("VICTORY_MOUSE_STICK").ok().and_then(|v| v.parse().ok()));
    GAIN.unwrap_or_else(|| controls::get().mouse_gain)
}

impl Aim {
    /// The pad the mouse makes now, from its new reading.
    fn pad(&mut self, mouse: Option<MouseState>) -> PadState {
        let gain = mouse_stick();
        let Some(now) = mouse.filter(|_| gain > 0.0) else {
            *self = Aim::default();
            return PadState::default();
        };
        let (dx, dy) = self.last.map_or((0, 0), |last| (now.position_x - last.position_x, now.position_y - last.position_y));
        self.last = Some(now);
        // Past the title's dead zone (about a quarter of the stick) from
        // the first count, then in proportion. Screen down is positive for
        // the mouse, stick up positive.
        let stick = |d: i64| if d == 0 { 0.0 } else { (d.signum() as f32) * (0.3 + 0.7 * (d.abs() as f32 * gain).min(1.0)) };
        let invert = if controls::get().invert_y { -1 } else { 1 };
        let (target_x, target_y) = (stick(dx), stick(-dy * invert));
        self.x = self.x * 0.4 + target_x * 0.6;
        self.y = self.y * 0.4 + target_y * 0.6;
        let small = |v: f32| if v.abs() < 0.1 { 0.0 } else { v };
        PadState {
            right_x: small(self.x),
            right_y: small(self.y),
            ..PadState::default()
        }
    }
}

pub struct Hub {
    object: Object,
    devices: [Device; DEVICES],
    /// Apart from the state: XInput can be slow, and the title reads
    /// readings every frame.
    source: Mutex<Box<dyn Source>>,
    /// The title sees one pad ([`one_pad`]).
    one_pad: bool,
    state: Mutex<State>,
    /// A device callback returned.
    returned: Condvar,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// SAFETY: the back pointers are set before the hub is shared and never
// change; what changes sits behind the mutex or is atomic.
unsafe impl Send for Hub {}
// SAFETY: as above.
unsafe impl Sync for Hub {}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Microseconds, the clock of every timestamp we hand out.
fn now() -> u64 {
    START.elapsed().as_micros() as u64
}

impl Hub {
    fn new(source: Box<dyn Source>, one_pad: bool) -> &'static Hub {
        let hub = Box::into_raw(Box::new(Hub {
            object: Object {
                vtable: &INPUT,
                hub: std::ptr::null(),
            },
            devices: std::array::from_fn(Device::new),
            source: Mutex::new(source),
            one_pad,
            state: Mutex::new(State {
                slots: Default::default(),
                callbacks: Vec::new(),
                pending: Vec::new(),
                running: Vec::new(),
                aim: Aim::default(),
            }),
            returned: Condvar::new(),
        }));
        // SAFETY: just allocated and never freed; nothing else sees it yet.
        unsafe {
            (*hub).object.hub = hub;
            for device in &mut (*hub).devices {
                device.hub = hub;
            }
            &*hub
        }
    }

    /// A hub over the host's input, polled from now on.
    fn start(source: Box<dyn Source>) -> &'static Hub {
        let hub = Hub::new(source, one_pad());
        hub.poll();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(POLL);
                hub.poll();
            }
        });
        hub
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Reads the host once; device callbacks run on the calling thread.
    fn poll(&self) {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let (mut pads, mut keys, mut mouse) = {
            let mut source = lock(&self.source);
            let pads: [_; PADS] = std::array::from_fn(|slot| source.pad(slot));
            (pads, source.keys(), source.mouse())
        };
        // The settings page's keys, while it is shown; the mouse on the
        // title's pause menu.
        #[cfg(windows)]
        {
            page::filter(&mut keys, &mut pads, &mut mouse);
            let shown = page::SHOWN.load(Ordering::Relaxed);
            let in_menu = !shown && page::camera_active() != Some(true);
            menus::filter(in_menu, page::pointer(), &mut mouse);
            if native_mouse() {
                // The movement for the title's device; the buttons as keys.
                if let Some(m) = mouse.filter(|_| !shown) {
                    NATIVE_X.store(m.position_x, Ordering::Release);
                    NATIVE_Y.store(m.position_y, Ordering::Release);
                    NATIVE_HELD.store(true, Ordering::Release);
                    for &(bit, vk) in &MOUSE_KEYS {
                        if m.buttons & bit != 0 && !keys.iter().any(|k| u32::from(k.virtual_key) == vk) {
                            keys.push(KeyState { virtual_key: vk as u8, ..Default::default() });
                        }
                    }
                } else {
                    NATIVE_HELD.store(false, Ordering::Release);
                }
            }
        }
        let events = self.state().poll(&self.devices, self.one_pad, pads, keys, mouse);
        self.deliver(events);
    }

    /// Runs callbacks, never under our lock: they call back into us. One
    /// unregistered since the event was taken does not run, and
    /// `UnregisterCallback` waits for one that runs.
    fn deliver(&self, events: Vec<Event>) {
        let me = std::thread::current().id();
        for e in events {
            let r = e.registration;
            {
                let mut state = self.state();
                if !state.callbacks.iter().any(|c| c.token == r.token) {
                    continue;
                }
                state.running.push((r.token, me));
            }
            (r.callback)(
                r.token,
                r.context as *mut c_void,
                &self.devices[e.device],
                e.timestamp,
                e.current,
                e.previous,
            );
            let mut state = self.state();
            if let Some(i) = state.running.iter().position(|&x| x == (r.token, me)) {
                state.running.swap_remove(i);
            }
            self.returned.notify_all();
        }
    }

    fn index(&self, device: *const Device) -> Option<usize> {
        self.devices.iter().position(|d| std::ptr::eq(d, device))
    }
}

impl State {
    fn poll(
        &mut self,
        devices: &[Device; DEVICES],
        one_pad: bool,
        pads: [Option<PadState>; PADS],
        keys: Vec<KeyState>,
        mouse: Option<MouseState>,
    ) -> Vec<Event> {
        let now = now();
        let mut events = std::mem::take(&mut self.pending);
        self.update(devices, MOUSE, mouse.map(Value::Mouse), now, &mut events);
        // The mouse is on the stand-in pad unless it is the title's own
        // ([`native_mouse`]); `VICTORY_KEYBOARD_PAD=0` takes the keys off it.
        let pad_mouse = mouse.filter(|_| !native_mouse());
        let aim = self.aim.pad(pad_mouse);
        let mut stand_in = fallback(if keyboard_pad() { &keys } else { &[] }, pad_mouse.map_or(0, |m| m.buttons));
        stand_in.buttons |= SYNTHETIC.load(Ordering::Relaxed);
        if one_pad {
            let pad = pads.into_iter().flatten().fold(merged(stand_in, aim), merged);
            self.update(devices, FALLBACK, Some(Value::Pad(pad)), now, &mut events);
            self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
            return events;
        }
        let any_pad = pads.iter().any(Option::is_some);
        for (slot, pad) in pads.into_iter().enumerate() {
            self.update(devices, slot, pad.map(Value::Pad), now, &mut events);
        }
        let fallback = (!any_pad).then(|| Value::Pad(merged(stand_in, aim)));
        self.update(devices, FALLBACK, fallback, now, &mut events);
        self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
        events
    }

    /// Records a device's state: a reading when it changed, callbacks when
    /// the device came or went.
    fn update(
        &mut self,
        devices: &[Device; DEVICES],
        index: usize,
        value: Option<Value>,
        now: u64,
        events: &mut Vec<Event>,
    ) {
        let slot = &mut self.slots[index];
        let was = slot.connected;
        slot.connected = value.is_some();
        if let Some(value) = value
            && (!was || slot.history.back().is_none_or(|r| r.value != value))
        {
            slot.sequence += 1;
            if slot.history.len() == HISTORY {
                slot.history.pop_front();
            }
            slot.history.push_back(Ref::new(Reading {
                vtable: &READING,
                refs: AtomicU32::new(1),
                device: &devices[index],
                sequence: slot.sequence,
                timestamp: now,
                value,
            }));
        }
        if was != slot.connected {
            tracing::info!(device = index, connected = !was, "input device");
            let (current, previous) = if was {
                (0, STATUS_CONNECTED)
            } else {
                (STATUS_CONNECTED, 0)
            };
            events.extend(
                self.callbacks
                    .iter()
                    .filter(|r| r.matches(devices, index) && r.status & STATUS_CONNECTED != 0)
                    .map(|r| r.event(index, now, current, previous)),
            );
        }
    }
}

#[cfg(windows)]
fn host() -> Box<dyn Source> {
    Box::new(host::Host::default())
}

#[cfg(not(windows))]
fn host() -> Box<dyn Source> {
    struct Nothing;
    impl Source for Nothing {
        fn pad(&mut self, _: usize) -> Option<PadState> {
            None
        }
        fn keys(&mut self) -> Vec<KeyState> {
            Vec::new()
        }
        fn rumble(&mut self, _: usize, _: u16, _: u16) {}
    }
    Box::new(Nothing)
}

static HUB: LazyLock<&'static Hub> = LazyLock::new(|| Hub::start(host()));

type This = *const Object;
type Out = *mut *const c_void;

/// The DLL's only export (ordinal 1): the input object, static and shared.
pub extern "system" fn GameInputCreate(out: *mut This) -> HRESULT {
    tracing::info!("GameInputCreate");
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes room for a pointer.
    unsafe { out.write(&HUB.object) };
    S_OK
}

fn hub(this: This) -> &'static Hub {
    // SAFETY: `this` is a hub's object; hubs are never freed.
    unsafe { &*(*this).hub }
}

/// Clears a COM out pointer and returns `hr`.
fn fail(out: Out, hr: HRESULT) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a pointer.
        unsafe { out.write(std::ptr::null()) };
    }
    hr
}

/// Gives the title a reference to `reading`, or fails as with none.
fn hand(out: Out, reading: Option<&Ref>) -> HRESULT {
    match reading {
        _ if out.is_null() => E_INVALIDARG,
        Some(reading) => {
            // SAFETY: checked non-null; the title passes room for a pointer.
            unsafe { out.write(reading.share().cast()) };
            S_OK
        }
        None => fail(out, READING_NOT_FOUND),
    }
}

extern "system" fn no_interface(_: *const c_void, _iid: *const c_void, out: Out) -> HRESULT {
    tracing::warn!("input QueryInterface not implemented");
    fail(out, E_NOINTERFACE)
}
/// The input object and devices live as long as the process.
extern "system" fn add_ref(_: *const c_void) -> u32 {
    1
}

extern "system" fn timestamp(_: This) -> u64 {
    now()
}

extern "system" fn current_reading(
    this: This,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    probe("current reading, kind", kind);
    let hub = hub(this);
    let state = hub.state();
    let newest = |i: usize| {
        state.slots[i]
            .history
            .back()
            .filter(|r| r.kind() & kind != 0)
    };
    let found = if device.is_null() {
        (0..DEVICES)
            .filter(|&i| state.slots[i].connected)
            .filter_map(newest)
            .max_by_key(|r| r.timestamp)
    } else {
        match hub.index(device) {
            None => return fail(out, E_INVALIDARG),
            Some(i) if !state.slots[i].connected => return fail(out, DEVICE_DISCONNECTED),
            Some(i) => newest(i),
        }
    };
    tracing::trace!(
        kind = format_args!("{kind:#x}"),
        device = ?hub.index(device),
        sequence = found.map(|r| r.sequence),
        "current reading"
    );
    hand(out, found)
}

/// The reading after (`forward`) or before `reference` on its device.
fn relative(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
    forward: bool,
) -> HRESULT {
    probe(if forward { "next reading, kind" } else { "previous reading, kind" }, kind);
    if reference.is_null() {
        return fail(out, E_INVALIDARG);
    }
    let hub = hub(this);
    // SAFETY: a reading we handed out and the title still holds.
    let reference = unsafe { &*reference };
    // shortcut: with no device given only the reference's device is walked,
    // not every device's readings in time order; the title walks
    // only keyboard readings (one device) and the current pad's previous one.
    let Some(index) = hub.index(reference.device) else {
        return fail(out, E_INVALIDARG);
    };
    if !device.is_null() && !std::ptr::eq(device, reference.device) {
        return fail(out, E_INVALIDARG);
    }
    let state = hub.state();
    let history = &state.slots[index].history;
    if history
        .front()
        .is_none_or(|oldest| reference.sequence < oldest.sequence)
    {
        return fail(out, REFERENCE_TOO_OLD);
    }
    let wanted = |r: &&Ref| r.kind() & kind != 0;
    let found = if forward {
        history
            .iter()
            .filter(|r| r.sequence > reference.sequence)
            .find(wanted)
    } else {
        history
            .iter()
            .rev()
            .filter(|r| r.sequence < reference.sequence)
            .find(wanted)
    };
    hand(out, found)
}
extern "system" fn next_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, true)
}
extern "system" fn previous_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, false)
}
/// The device's reading at `time`, among those still kept.
extern "system" fn temporal_reading(
    this: This,
    time: u64,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let Some(index) = hub.index(device) else {
        return fail(out, E_INVALIDARG);
    };
    let state = hub.state();
    let history = &state.slots[index].history;
    hand(out, history.iter().rev().find(|r| r.timestamp <= time))
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn token(out: *mut u64) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)) };
    }
    S_OK
}

// shortcut: reading callbacks never run; the title registers none
// (it polls).
extern "system" fn register_reading(
    _: This,
    _device: *const c_void,
    _kind: u32,
    _threshold: f32,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    probe("reading callback, kind", _kind);
    tracing::warn!("input reading callbacks are never called");
    token(out)
}

/// Device callbacks run on our poll thread when a device comes or goes.
/// Enumeration reports the devices already there: blocking on the caller's
/// thread before we return (the title registers holding a lock its callback
/// takes again), asynchronous on the next poll.
extern "system" fn register_device(
    this: This,
    device: *const Device,
    kind: u32,
    status: u32,
    enumeration: u32,
    context: *mut c_void,
    callback: Option<DeviceCallback>,
    out: *mut u64,
) -> HRESULT {
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    probe("device callback, kind", kind);
    let hub = hub(this);
    let registration = Registration {
        token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
        device: device as usize,
        kind,
        status,
        context: context as usize,
        callback,
    };
    let mut found = Vec::new();
    {
        let mut state = hub.state();
        if enumeration != 0 && status & STATUS_CONNECTED != 0 {
            let now = now();
            found = (0..DEVICES)
                .filter(|&i| state.slots[i].connected && registration.matches(&hub.devices, i))
                .map(|i| registration.event(i, now, STATUS_CONNECTED, 0))
                .collect();
        }
        tracing::info!(
            kind = format_args!("{kind:#x}"),
            enumeration,
            devices = found.len(),
            "input device callback"
        );
        state.callbacks.push(registration);
        if enumeration == ASYNC_ENUMERATION {
            state.pending.append(&mut found);
        }
    }
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(registration.token) };
    }
    hub.deliver(found);
    S_OK
}
/// Guide button and keyboard layout callbacks: neither ever changes here.
extern "system" fn register_other(
    _: This,
    _device: *const c_void,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    token(out)
}

fn forget(this: This, token: u64) {
    let mut state = hub(this).state();
    state.callbacks.retain(|r| r.token != token);
    state.pending.retain(|e| e.registration.token != token);
}
extern "system" fn stop_callback(this: This, token: u64) {
    forget(this, token);
}
/// Stops the callback, then waits up to `timeout` µs for a call of it that
/// is running; false on time-out, or from inside that callback (it cannot
/// wait for itself), as documented. Either way it is never called again.
extern "system" fn unregister_callback(this: This, token: u64, timeout: u64) -> bool {
    forget(this, token);
    let hub = hub(this);
    let me = std::thread::current().id();
    let deadline = Instant::now().checked_add(Duration::from_micros(timeout));
    let mut state = hub.state();
    loop {
        let running = state.running.iter().filter(|r| r.0 == token);
        if running.clone().any(|r| r.1 == me) {
            return false;
        }
        if running.count() == 0 {
            return true;
        }
        state = match deadline {
            None => hub.returned.wait(state).unwrap_or_else(PoisonError::into_inner),
            Some(deadline) => {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                let waited = hub.returned.wait_timeout(state, left);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
        };
    }
}

/// Dispatcher and aggregate device: no title of ours asks for them.
extern "system" fn create_dispatcher(_: This, out: Out) -> HRESULT {
    tracing::warn!("input dispatcher not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn create_aggregate(_: This, _kind: u32, out: Out) -> HRESULT {
    tracing::warn!("aggregate input device not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn find_by_id(this: This, id: *const [u8; 32], out: Out) -> HRESULT {
    if id.is_null() || out.is_null() {
        return fail(out, E_INVALIDARG);
    }
    // SAFETY: checked non-null; the title passes a device id.
    let id = unsafe { &*id };
    match hub(this).devices.iter().find(|d| d.info.id == *id) {
        Some(device) => {
            // SAFETY: checked non-null.
            unsafe { out.write((device as *const Device).cast()) };
            S_OK
        }
        None => fail(out, DEVICE_NOT_FOUND),
    }
}
/// Lookup by object, platform handle or platform string: our devices have
/// none of these.
extern "system" fn find_device(_: This, _value: *const c_void, out: Out) -> HRESULT {
    fail(out, DEVICE_NOT_FOUND)
}
extern "system" fn enable_oem_device(
    _: This,
    _vendor: u16,
    _product: u16,
    _interface: u8,
    _collection: u8,
) -> HRESULT {
    S_OK
}
extern "system" fn set_focus_policy(_: This, _policy: u32) {}

static INPUT: Table<22> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    timestamp as *const (),           // 0x18
    current_reading as *const (),     // 0x20
    next_reading as *const (),        // 0x28
    previous_reading as *const (),    // 0x30
    temporal_reading as *const (),    // 0x38
    register_reading as *const (),    // 0x40
    register_device as *const (),     // 0x48
    register_other as *const (),      // 0x50 guide button
    register_other as *const (),      // 0x58 keyboard layout
    stop_callback as *const (),       // 0x60
    unregister_callback as *const (), // 0x68
    create_dispatcher as *const (),   // 0x70
    create_aggregate as *const (),    // 0x78
    find_by_id as *const (),          // 0x80
    find_device as *const (),         // 0x88 by object
    find_device as *const (),         // 0x90 by platform handle
    find_device as *const (),         // 0x98 by platform string
    enable_oem_device as *const (),   // 0xa0
    set_focus_policy as *const (),    // 0xa8
]);

extern "system" fn device_info(this: *const Device) -> *const DeviceInfo {
    // SAFETY: one of our devices.
    unsafe { &(*this).info }
}
extern "system" fn device_status(this: *const Device) -> u32 {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    if device.hub().state().slots[device.index].connected {
        STATUS_CONNECTED
    } else {
        0
    }
}
// shortcut: trigger motors are dropped (XInput has none). The host API that
// drives them without a redistributable is Windows.Gaming.Input (WinRT
// `Gamepad.Vibration`), which needs WinRT bindings this crate lacks outside
// diagnostics builds; the title sends trigger levels in slot 0x50.
extern "system" fn set_rumble(this: *const Device, params: *const [f32; 4]) {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    let one_pad = device.hub().one_pad;
    if device.index >= PADS && !(one_pad && device.index == FALLBACK) {
        return;
    }
    let [low, high, ..] = if params.is_null() {
        [0.0; 4]
    } else {
        // SAFETY: checked non-null; four motor levels.
        unsafe { *params }
    };
    let speed = |level: f32| (level.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16;
    let mut source = lock(&device.hub().source);
    if one_pad {
        // The one pad is every host pad.
        for slot in 0..PADS {
            if source.pad(slot).is_some() {
                source.rumble(slot, speed(low), speed(high));
            }
        }
    } else {
        source.rumble(device.index, speed(low), speed(high));
    }
}
extern "system" fn unsupported<const SLOT: usize>(_: *const c_void) -> HRESULT {
    tracing::warn!(
        slot = format_args!("{SLOT:#x}"),
        "input device method not implemented"
    );
    E_NOTIMPL
}

static DEVICE: Table<21> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    device_info as *const (),         // 0x18
    device_status as *const (),       // 0x20
    unsupported::<0x28> as *const (), // battery
    unsupported::<0x30> as *const (), // force feedback
    unsupported::<0x38> as *const (), //
    unsupported::<0x40> as *const (), //
    unsupported::<0x48> as *const (), // haptics
    set_rumble as *const (),          // 0x50
    unsupported::<0x58> as *const (), // input synchronization
    unsupported::<0x60> as *const (), //
    unsupported::<0x68> as *const (), // power off
    unsupported::<0x70> as *const (), // raw device access
    unsupported::<0x78> as *const (), //
    unsupported::<0x80> as *const (), //
    unsupported::<0x88> as *const (), //
    unsupported::<0x90> as *const (), //
    unsupported::<0x98> as *const (), //
    unsupported::<0xa0> as *const (), //
]);

fn reading<'a>(this: *const Reading) -> &'a Reading {
    // SAFETY: a reading we handed out and the title still holds.
    unsafe { &*this }
}
extern "system" fn reading_add_ref(this: *const Reading) -> u32 {
    reading(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}
extern "system" fn reading_release(this: *const Reading) -> u32 {
    let left = reading(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference is gone; `Ref::new` boxed it.
        drop(unsafe { Box::from_raw(this.cast_mut()) });
    }
    left
}
extern "system" fn input_kind(this: *const Reading) -> u32 {
    reading(this).kind()
}
extern "system" fn sequence_number(this: *const Reading, kind: u32) -> u64 {
    let reading = reading(this);
    if reading.kind() & kind != 0 {
        reading.sequence
    } else {
        0
    }
}
extern "system" fn reading_timestamp(this: *const Reading) -> u64 {
    reading(this).timestamp
}
extern "system" fn reading_device(this: *const Reading, out: *mut *const Device) {
    if !out.is_null() {
        // SAFETY: checked non-null; devices need no reference.
        unsafe { out.write(reading(this).device) };
    }
}
extern "system" fn key_count(this: *const Reading) -> u32 {
    match &reading(this).value {
        Value::Keys(keys) => keys.len() as u32,
        Value::Pad(_) | Value::Mouse(_) => 0,
    }
}
extern "system" fn key_state(this: *const Reading, count: u32, out: *mut KeyState) -> u32 {
    probe("reading method, slot", 0x78);
    #[cfg(windows)]
    listeners::dump_once();
    #[cfg(windows)]
    listeners::bind_once();
    #[cfg(windows)]
    listeners::watch();
    #[cfg(windows)]
    listeners::snapshot();
    let Value::Keys(keys) = &reading(this).value else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let n = keys.len().min(count as usize);
    // SAFETY: the title passes room for `count` keys.
    unsafe { std::ptr::copy_nonoverlapping(keys.as_ptr(), out, n) };
    n as u32
}
extern "system" fn gamepad_state(this: *const Reading, out: *mut PadState) -> bool {
    probe("reading method, slot", 0xb0);
    match &reading(this).value {
        Value::Pad(state) if !out.is_null() => {
            // SAFETY: checked non-null.
            unsafe { out.write(*state) };
            true
        }
        _ => false,
    }
}
extern "system" fn mouse_state(this: *const Reading, out: *mut MouseState) -> bool {
    probe("reading method, slot", 0x80);
    match &reading(this).value {
        Value::Mouse(state) if !out.is_null() => {
            // SAFETY: checked non-null.
            unsafe { out.write(*state) };
            true
        }
        _ => false,
    }
}
pub(crate) mod controls;
#[cfg(windows)]
mod menus;
#[cfg(windows)]
mod page;

/// Pad buttons pressed for the title's menus by code of ours
/// ([`menus`]), added to the stand-in pad.
static SYNTHETIC: AtomicU32 = AtomicU32::new(0);

/// The mouse is the title's own ([`victory_loader::mouse_sites`]): its
/// movement goes to the title's keyboard and mouse device, its buttons are
/// keys (virtual keys 0x01, 0x02, 0x04, 0x05, 0x06), none of it on the
/// stand-in pad.
fn native_mouse() -> bool {
    victory_loader::mouse_sites::ON.load(Ordering::Acquire)
}

/// The mouse's place at the last poll, for the title's device
/// ([`native_mouse_axes`]); `NATIVE_HELD` false while the mouse is not the
/// title's (our page is shown, no mouse).
static NATIVE_X: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static NATIVE_Y: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static NATIVE_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The native mouse's value per count at gain 1 (`VICTORY_MOUSE_NATIVE_SCALE`,
/// 0.25 by default: at the default gain 0.08, 50 counts in a frame make 1);
/// `VICTORY_MOUSE_NATIVE_FLIP_Y=1` turns down into up.
fn native_scale() -> (f32, f32) {
    static SCALE: std::sync::LazyLock<(f32, f32)> = std::sync::LazyLock::new(|| {
        let scale = std::env::var("VICTORY_MOUSE_NATIVE_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.25);
        let flip = if std::env::var_os("VICTORY_MOUSE_NATIVE_FLIP_Y").is_some_and(|v| v == "1") { -1.0 } else { 1.0 };
        (scale, flip)
    });
    *SCALE
}

/// On the title's thread, each frame, from its keyboard and mouse device:
/// the mouse's movement since the last frame, across (right positive) and
/// down (screen down positive, unless the page's inverted look says
/// otherwise), as `f32` bits, across low.
pub extern "system" fn native_mouse_axes() -> u64 {
    static TAKEN: std::sync::Mutex<Option<(i64, i64)>> = std::sync::Mutex::new(None);
    let mut taken = TAKEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !NATIVE_HELD.load(Ordering::Acquire) {
        *taken = None;
        return 0;
    }
    let now = (NATIVE_X.load(Ordering::Acquire), NATIVE_Y.load(Ordering::Acquire));
    let (dx, dy) = taken.map_or((0, 0), |(x, y)| (now.0 - x, now.1 - y));
    *taken = Some(now);
    let (scale, flip) = native_scale();
    let gain = mouse_stick() * scale;
    let invert = if controls::get().invert_y { -1.0 } else { 1.0 };
    let (x, y) = (dx as f32 * gain, dy as f32 * gain * invert * flip);
    if dx != 0 || dy != 0 {
        NATIVE_MOVED.store(self::now(), Ordering::Relaxed);
        static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let said = SAID.fetch_add(1, Ordering::Relaxed);
        if said < 40 || said.is_multiple_of(50) {
            tracing::info!(said, dx, dy, x, y, "native mouse: movement given to the title");
        }
    }
    u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32)
}

/// When [`native_mouse_axes`] last gave a movement (`now()`), for the
/// input probe's watch.
static NATIVE_MOVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The editor of the title's binding sets' lists: the native keys
/// (`victory_loader::binding_sites`).
#[cfg(windows)]
pub fn native_keys_editor() -> (victory_loader::binding_sites::Editor, victory_loader::binding_sites::After) {
    (listeners::edit_list, listeners::made_with_keys)
}

/// `VICTORY_INPUT_PROBE=1`, once, at the title's first read of the keys: the
/// listeners of the title's input manager's processed events, read out of
/// its memory (game_scarlett_master.exe 1.0.2.1 only: the list's place is
/// that build's). Each one is a node `{context, function, next}`; their
/// functions are where sources become actions. Reads go through
/// `ReadProcessMemory`, so a wrong address is a failed read, not a fault.
#[cfg(windows)]
mod listeners {
    use std::ffi::c_void;

    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    /// The list's head, an image offset: the input manager (+0xab77b90)
    /// plus 0xd8, read by +0x41cbda0.
    const LIST: usize = 0xab77c68;
    /// The keyboard update's read of the keys, an image offset: the return
    /// address that tells the title's image.
    const KEYS_READ: usize = 0x43a1dd8;

    fn read(at: usize) -> Option<usize> {
        let mut value = 0usize;
        let mut got = 0usize;
        // SAFETY: reads our own process into `value`; a bad address fails.
        let ok = unsafe {
            ReadProcessMemory(GetCurrentProcess(), at as *const c_void, (&raw mut value).cast(), 8, &mut got)
        };
        (ok != 0 && got == 8).then_some(value)
    }

    /// The image a code address lies in: its allocation's base.
    fn image_of(at: usize) -> Option<usize> {
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: plain query into `info`.
        let n = unsafe { VirtualQuery(at as *const c_void, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        (n != 0).then_some(info.AllocationBase as usize)
    }

    /// The manager's handles of its commands (+0xab7a320: u16 handle, u8
    /// generation, a byte, by command number), its commands (pointer at
    /// +0xab77bd8, 0x160 bytes each) and the generation they must carry
    /// (+0xab7a315), as +0x501bdd0 checks them.
    const HANDLES: usize = 0xab7a320;
    const COMMANDS: usize = 0xab77bd8;
    const GENERATION: usize = 0xab7a315;
    /// Commands looked at, by number in the name table (+0x6191240).
    const LOOKED_AT: [(u32, &str); 17] = [
        (6, "LOOK_LR"), (7, "LOOK_UD"), (48, "SPRINT"), (49, "JUMP"), (50, "ENTER"), (51, "ATTACK"), (52, "AIM"),
        (65, "MOVE_LR"), (66, "MOVE_UD"), (71, "DUCK"), (89, "RELOAD"), (165, "VEH_ACCELERATE"),
        (380, "FRONTEND_DOWN"), (381, "FRONTEND_UP"), (394, "FRONTEND_PAUSE"), (396, "FRONTEND_ACCEPT"), (397, "FRONTEND_CANCEL"),
    ];

    fn read32(at: usize) -> Option<u32> {
        read(at & !7).map(|v| (v >> ((at & 7) * 8)) as u32).filter(|_| at & 7 <= 4)
    }

    fn read8(at: usize) -> Option<u8> {
        read(at & !7).map(|v| (v >> ((at & 7) * 8)) as u8)
    }

    /// Each looked-at command's sets of bindings: set `{+0x41 on, +0x10 ->
    /// {+4 count, +8 -> entries of 12 bytes: source, second source (0xf000:
    /// none), a parameter}}`.
    fn bindings(base: usize) {
        let (Some(commands), Some(generation)) = (read(base + COMMANDS), read8(base + GENERATION)) else {
            tracing::warn!("input probe: the manager's commands not readable");
            return;
        };
        for (number, name) in LOOKED_AT {
            let slot = base + HANDLES + number as usize * 4;
            let (Some(word), Some(carried)) = (read32(slot), read8(slot + 2)) else { continue };
            let handle = (word & 0xffff) as usize;
            if handle == 0 || carried == 0 || carried != generation {
                tracing::info!(name, number, handle, carried, generation, "input probe: command without a live handle");
                continue;
            }
            let command = commands + handle * 0x160;
            let (Some(sets), Some(list)) = (read32(command + 4), read(command + 8)) else { continue };
            let mut text = String::new();
            for s in 0..sets.min(8) as usize {
                let Some(set) = read(list + s * 8) else { break };
                let on = read8(set + 0x41).unwrap_or(0xff);
                let inner = read(set + 0x10).unwrap_or(0);
                let n = read32(inner + 4).unwrap_or(0);
                let entries = read(inner + 8).unwrap_or(0);
                let vt = read(set).unwrap_or(0);
                let state = read32(set + 0x1c).unwrap_or(0xffff_ffff);
                let subs = read32(set + 0x2c).unwrap_or(0xffff_ffff);
                let sub0 = read(set + 0x30).and_then(read).unwrap_or(0);
                let sub0_vt = if sub0 != 0 { read(sub0).unwrap_or(0) } else { 0 };
                let rv = |a: usize| if a >= base && a < base + 0x1000_0000 { format!("+{:#x}", a - base) } else { format!("{a:#x}") };
                text.push_str(&format!(" | set {s} table={} state={state} subs={subs} sub0_table={} on={on} n={n}:", rv(vt), rv(sub0_vt)));
                for e in 0..n.min(12) as usize {
                    let at = entries + e * 12;
                    let (a, b, c) = (read32(at).unwrap_or(0), read32(at + 4).unwrap_or(0), read32(at + 8).unwrap_or(0));
                    text.push_str(&format!(" {a:#x}/{b:#x}/{c:#x}"));
                }
            }
            tracing::info!(name, number, handle, sets, bindings = %text, "input probe: command");
        }
    }

    fn write(at: usize, bytes: &[u8]) -> bool {
        let mut done = 0usize;
        // SAFETY: writes our own process; a bad address fails.
        let ok = unsafe {
            windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory(
                GetCurrentProcess(),
                at as *const c_void,
                bytes.as_ptr().cast(),
                bytes.len(),
                &mut done,
            )
        };
        ok != 0 && done == bytes.len()
    }

    /// The title's image, from the keys' read on the caller's stack.
    fn image() -> Option<usize> {
        let mut frames = [std::ptr::null_mut::<c_void>(); 8];
        // SAFETY: writes at most `frames.len()` pointers.
        let n = unsafe {
            windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace(0, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut())
        } as usize;
        frames[..n].iter().filter_map(|f| image_of(*f as usize)).find(|b| frames[..n].iter().any(|f| (*f as usize).wrapping_sub(*b) == KEYS_READ))
    }

    /// Commands in the name table (+0x6191240), and the table: a joaat hash
    /// of each command's name (`INPUT_JUMP`...) by number.
    const COMMAND_COUNT: u32 = 0x35a;
    const NAMES: usize = 0x6191240;
    /// The general kind of set (+0x1414053d0/+0x141405630 make it).
    const GENERAL_SET: usize = 0x65b4c80;
    /// The set's own resizes, as its maker calls them: its states
    /// (+0x48: capacity, count, data, then room for one), and its
    /// per-entry devices (+0x28: capacity, count, data; new ones 0xf000ff).
    const STATES_RESERVE: usize = 0x575af60;
    const DEVICES_RESIZE: usize = 0x1405720;

    /// The title's allocator, +0x4d9c140 (alignment, size): what it frees
    /// must come from it (+0x40003ab0 traps on anything else).
    const ALLOCATE: usize = 0x4d9c140;

    /// A zeroed block of the title's of `size` bytes. Called on the title's
    /// thread (its allocator is per thread).
    fn allocate(base: usize, size: usize) -> Option<usize> {
        // SAFETY: the title's allocation function, at its build's offset
        // (`image()` found this build's code there), on one of its threads.
        let f = unsafe { std::mem::transmute::<usize, extern "system" fn(u64, u64) -> usize>(base + ALLOCATE) };
        let at = f(16, size as u64);
        (at != 0 && write(at, &vec![0u8; size])).then_some(at)
    }
    /// The sets' per-entry devices (+0x28) stay at the list's old count
    /// (`VICTORY_KBM_KEEP_DEVICES=0`: they grow with it). +0x1441c2690
    /// records an entry's device only below that count, so the added key's
    /// presses leave the pad's device in place: run bind10 (devices not
    /// grown) had G working, runs with them grown had it ignored.
    /// Run natif8: grown (keyboard and mouse as the pad's device), a set
    /// kept Enter's event and value at entry 2 and went off (state 7), yet
    /// the command's values (+0xd0, grown to 3) stayed empty and the profile
    /// screen did not move. Kept at the pad's count, with our entries first
    /// ([`keys_first`]).
    fn keep_devices() -> bool {
        std::env::var_os("VICTORY_KBM_KEEP_DEVICES").is_none_or(|v| v != "0")
    }

    /// Our entries before the title's (keyboard and mouse as the pad's
    /// device, `victory_loader::binding_sites::AS_PAD`): a set keeps the
    /// event and value of its first entries only (as many as the pad's), so
    /// a key or the mouse there is kept as the pad's input would be, its
    /// value whole (run natif7: past them, Z and S both gave MOVE_UD 1.0).
    fn keys_first() -> bool {
        victory_loader::binding_sites::AS_PAD.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Grows one set's per-entry arrays from `count` to `count + 1` with its
    /// own functions (as its maker +0x141405630 calls them); the new state
    /// is a copy of the state of entry `like` (its mode).
    fn grow_set(base: usize, set: usize, count: u32, like: usize) -> Result<(), &'static str> {
        let state = read(read(set + 0x50).ok_or("no state data")? + like * 8).ok_or("state unreadable")?;
        // SAFETY: the title's own functions at this build's offsets
        // (`image()` found its code), on its thread, with the set they were
        // made for.
        let (reserve, resize) = unsafe {
            (
                std::mem::transmute::<usize, extern "system" fn(usize, u32)>(base + STATES_RESERVE),
                std::mem::transmute::<usize, extern "system" fn(usize, u32)>(base + DEVICES_RESIZE),
            )
        };
        reserve(set + 0x48, count + 1);
        let state_data = read(set + 0x50).ok_or("no state data")?;
        if !(write(state_data + count as usize * 8, &state.to_le_bytes()) && write(set + 0x4c, &(count + 1).to_le_bytes())) {
            return Err("states not written");
        }
        // Per-entry devices grow with the list only where they matched it.
        if keep_devices() || read32(set + 0x2c) != Some(count) {
            return Ok(());
        }
        resize(set, count + 1);
        if read32(set + 0x2c) != Some(count + 1) {
            return Err("devices not grown");
        }
        Ok(())
    }

    /// The other kinds of set seen: they keep no per-entry states, only
    /// per-entry devices (+0x28, grown by +0x141405720), made at one
    /// (+0x14575aec0, kind +0x65b4f20) or at a count of the owner's
    /// (+0x141405930, kind +0x65b4e00).
    const DEVICE_ONLY_SETS: [usize; 2] = [0x65b4e00, 0x65b4f20];

    /// One set gets `key` beside `pad` in a list of its own (a copy of its
    /// list's 0x20 bytes with the new count and entries): the list is
    /// shared by every set of the pad source, and every set grows its
    /// per-entry arrays to the new count first, with its own functions.
    fn bind_set(base: usize, set: usize, pad: u32, key: u32, second: Option<u32>) -> Result<(), String> {
        let kind = read(set).ok_or("set unreadable")?.wrapping_sub(base);
        let inner = read(set + 0x10).ok_or("no list")?;
        let (count, entries) = (read32(inner + 4).ok_or("no count")?, read(inner + 8).ok_or("no entries")?);
        if count == 0 || count > 16 {
            return Err("odd count".into());
        }
        let n = count as usize;
        let mut bytes = vec![0u8; n * 12];
        for k in 0..n * 3 {
            bytes[k * 4..k * 4 + 4].copy_from_slice(&read32(entries + k * 4).ok_or("entries unreadable")?.to_le_bytes());
        }
        let source = |e: usize| u32::from_le_bytes(bytes[e * 12..e * 12 + 4].try_into().unwrap_or_default());
        let Some(like) = (0..n).find(|&e| source(e) == pad) else {
            return Err("pad source not there".into());
        };
        if (0..n).any(|e| source(e) == key) {
            return Err("already bound".into());
        }
        if kind == GENERAL_SET {
            // The title makes sets of two entries with one device: only
            // the states must match the list.
            if read32(set + 0x4c) != Some(count) {
                return Err("states differ from the list".into());
            }
            grow_set(base, set, count, like).map_err(String::from)?;
        } else if DEVICE_ONLY_SETS.contains(&kind) {
            let devices = read32(set + 0x2c).ok_or("no devices")?;
            if devices < count + 1 && !keep_devices() {
                // SAFETY: the title's own function at this build's offset,
                // on its thread, with a set it was made for (both makers
                // call it).
                let resize = unsafe { std::mem::transmute::<usize, extern "system" fn(usize, u32)>(base + DEVICES_RESIZE) };
                resize(set, count + 1);
                if read32(set + 0x2c) != Some(count + 1) {
                    return Err("devices not grown".into());
                }
            }
        } else {
            return Err(format!("unknown kind +{kind:#x}"));
        }
        let flags = u32::from_le_bytes(bytes[like * 12 + 8..like * 12 + 12].try_into().unwrap_or_default()) & 0xff;
        bytes.extend(key.to_le_bytes());
        bytes.extend(second.unwrap_or(0xf000).to_le_bytes());
        bytes.extend(flags.to_le_bytes());
        let header = (0..4).map(|k| read(inner + k * 8)).collect::<Option<Vec<usize>>>().ok_or("list unreadable")?;
        let new_entries = allocate(base, (n + 1) * 12).ok_or("no memory")?;
        let own = allocate(base, 0x20).ok_or("no memory")?;
        let mut own_bytes: Vec<u8> = header.iter().flat_map(|w| w.to_le_bytes()).collect();
        own_bytes[4..8].copy_from_slice(&(count + 1).to_le_bytes());
        own_bytes[8..16].copy_from_slice(&new_entries.to_le_bytes());
        if write(new_entries, &bytes) && write(own, &own_bytes) && write(set + 0x10, &own.to_le_bytes()) {
            Ok(())
        } else {
            Err("not written".into())
        }
    }
    /// The title's maker of binding sets passes each set's list of sources
    /// here first (`victory_loader::binding_sites`, `VICTORY_KBM_LISTEN=1`):
    /// a list holding a pad input of the table ([`super::controls::bindings`])
    /// comes back as a list of its own (the title's allocator) with that
    /// input's key beside it, the same kind as the pad's entry. So the key is
    /// among the set's sources before the set goes into service, and the
    /// set listens to it like to the pad. Other lists come back as they are.
    /// On the title's thread.
    pub(crate) extern "system" fn edit_list(list: usize, _handle: usize) -> usize {
        static EDITED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let base = victory_loader::TITLE_BASE.load(std::sync::atomic::Ordering::Acquire);
        if base == 0 {
            return list;
        }
        let (Some(count), Some(entries)) = (read32(list + 4), read(list + 8)) else { return list };
        if count == 0 || count > 16 {
            return list;
        }
        let n = count as usize;
        let mut sources = Vec::with_capacity(n);
        for e in 0..n {
            let at = entries + e * 12;
            let (Some(a), Some(b), Some(kind)) = (read32(at), read32(at + 4), read32(at + 8)) else { return list };
            sources.push((a, b, kind));
        }
        let mut added: Vec<(u32, u32, u32)> = Vec::new();
        // The native mouse's axes beside the right stick's (looking, aiming).
        if super::native_mouse() {
            for (stick, axis) in [(0x3012, 0x2000), (0x3013, 0x2001)] {
                if let Some(&(_, _, kind)) = sources.iter().find(|(a, _, _)| *a == stick)
                    && !sources.iter().any(|(a, _, _)| *a == axis)
                {
                    added.push((axis, 0xf000, kind & 0xff));
                }
            }
        }
        for binding in super::controls::bindings() {
            let Some(&(_, _, kind)) = sources.iter().find(|(a, _, _)| *a == binding.pad) else { continue };
            if sources.iter().chain(&added).any(|(a, _, _)| *a == binding.key) {
                continue;
            }
            // A pair's first source counts down, its second up
            // (+0x1441c26d0); the vertical axes' up is the other way (run
            // natif9: Z backed, S went forward, Q and D right), so their
            // pair is given the other way round.
            let (first, second) = match binding.second {
                Some(plus) if matches!(binding.pad, 0x3011 | 0x3013) => (plus, binding.key),
                Some(plus) => (binding.key, plus),
                None => (binding.key, 0xf000),
            };
            added.push((first, second, kind & 0xff));
        }
        if added.is_empty() {
            return list;
        }
        let total = n + added.len();
        let mut bytes = Vec::with_capacity(total * 12);
        let ordered: Vec<&(u32, u32, u32)> = if keys_first() { added.iter().chain(&sources).collect() } else { sources.iter().chain(&added).collect() };
        for (a, b, kind) in ordered {
            bytes.extend(a.to_le_bytes());
            bytes.extend(b.to_le_bytes());
            bytes.extend(kind.to_le_bytes());
        }
        let Some(header) = (0..4).map(|k| read(list + k * 8)).collect::<Option<Vec<usize>>>() else { return list };
        let (Some(new_entries), Some(own)) = (allocate(base, total * 12), allocate(base, 0x20)) else { return list };
        let mut own_bytes: Vec<u8> = header.iter().flat_map(|w| w.to_le_bytes()).collect();
        own_bytes[4..8].copy_from_slice(&(total as u32).to_le_bytes());
        own_bytes[8..16].copy_from_slice(&new_entries.to_le_bytes());
        if !(write(new_entries, &bytes) && write(own, &own_bytes)) {
            return list;
        }
        let edited = EDITED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if edited <= 8 || edited.is_multiple_of(100) {
            let pads: Vec<String> = sources.iter().map(|(a, _, _)| format!("{a:#x}")).collect();
            let keys: Vec<String> = added.iter().map(|(a, b, _)| if *b == 0xf000 { format!("{a:#x}") } else { format!("{a:#x}+{b:#x}") }).collect();
            tracing::info!(edited, pads = %pads.join(" "), keys = %keys.join(" "), "native keys: a binding set made with keys beside its pad inputs");
        }
        own
    }

    /// A set made with a list of [`edit_list`]'s: its per-entry devices
    /// (+0x2c, their count) back to the title's list's count, unless
    /// `VICTORY_KBM_KEEP_DEVICES=0`. +0x1441c2690 records an entry's device
    /// only below that count: a key's press then leaves the pad's device on
    /// the set, and the title, which takes only its player's device, acts on
    /// it (run bind10: G worked so, and not with the count grown).
    pub(crate) extern "system" fn made_with_keys(set: usize, list: usize, _edited: usize) {
        if !keep_devices() {
            return;
        }
        let (Some(count), Some(devices)) = (read32(list + 4), read32(set + 0x2c)) else { return };
        if devices > count {
            write(set + 0x2c, &count.to_le_bytes());
        }
    }

    /// Bindings added (`VICTORY_INPUT_PROBE=1`): a key beside a pad's
    /// source, in every list of entries holding that source.
    /// Pad sources (+0x6191240's names, GTA V's order): 0x3004 Y, 0x3005 B,
    /// 0x3006 A, 0x3007 X (the last one inferred from that order). Keys are
    /// the engine's codes (Windows virtual keys: 0x20 Space, 0xa0 left
    /// Shift).
    /// The keys bound beside the pad's sources: `controles.toml`
    /// ([`super::controls`]).
    fn added() -> Vec<super::controls::Binding> {
        super::controls::bindings()
    }

    /// On the title's thread at its reads of the keys, every two seconds:
    /// The keys of `controles.toml` in every list not bound yet (sets made later, at a world's
    /// load, are covered by a later pass; a bound list is left alone).
    pub(super) fn bind_once() {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        // The native keys: with the keyboard heard (`VICTORY_KBM_LISTEN=1`)
        // or the probe on.
        let on = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
        if !on("VICTORY_KBM_LISTEN") && !on("VICTORY_INPUT_PROBE") {
            return;
        }
        let now = super::now();
        let last = LAST.load(std::sync::atomic::Ordering::Relaxed);
        if last != 0 && now.saturating_sub(last) < 2_000_000 {
            return;
        }
        LAST.store(now.max(1), std::sync::atomic::Ordering::Relaxed);
        let Some(base) = image() else { return };
        let (Some(commands), Some(generation)) = (read(base + COMMANDS), read8(base + GENERATION)) else { return };
        // Every set of every command, by its list of entries.
        let mut lists: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
        for number in 0..COMMAND_COUNT {
            let slot = base + HANDLES + number as usize * 4;
            let (Some(word), Some(carried)) = (read32(slot), read8(slot + 2)) else { continue };
            let handle = (word & 0xffff) as usize;
            if handle == 0 || carried != generation {
                continue;
            }
            let command = base_command(commands, handle);
            let (Some(sets), Some(list)) = (read32(command + 4), read(command + 8)) else { continue };
            for s in 0..sets.min(8) as usize {
                if let Some(set) = read(list + s * 8)
                    && let Some(inner) = read(set + 0x10)
                {
                    lists.entry(inner).or_default().push(set);
                }
            }
        }
        for binding in added() {
            let (pad, what, key, second) = (binding.pad, binding.what.as_str(), binding.key, binding.second);
            let mut bound = 0;
            let mut refused: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
            for sets in lists.values() {
                for &set in sets {
                    match bind_set(base, set, pad, key, second) {
                        Ok(()) => bound += 1,
                        Err(why) if why == "pad source not there" || why == "already bound" => {}
                        Err(why) => *refused.entry(why).or_default() += 1,
                    }
                }
            }
            if bound > 0 || !refused.is_empty() {
                tracing::info!(what, sets = bound, refused = ?refused, "input probe: keyboard binding added");
            }
            listen_like(base, pad, key, what);
            if let Some(second) = second {
                listen_like(base, pad, second, what);
            }
        }
    }

    /// The manager's map of the sources' states (+0xab77e80, the manager
    /// +0x2f0): groups of 16 records of 0x78 bytes at +0x10, 0x790 each,
    /// a control byte per record (top bit clear: used), the source at +0.
    fn source_record(base: usize, source: u32) -> Option<usize> {
        let map = base + 0xab77b90 + 0x2f0;
        let (groups, data) = (read32(map)?, read(map + 8)?);
        for g in 0..groups.min(4096) as usize {
            let group = data + g * 0x790;
            for k in 0..16 {
                if read8(group + k).is_some_and(|c| c & 0x80 == 0) && read32(group + 0x10 + k * 0x78) == Some(source) {
                    return Some(group + 0x10 + k * 0x78);
                }
            }
        }
        None
    }

    /// +0x1401d69d0 (record+8, list, set): appends a set to a source's list
    /// of sets to wake (record +0x08, or +0x18 for the other kind of
    /// command), as +0x1401d67c0 does for each source of a set it turns on.
    const LISTEN: usize = 0x1d69d0;

    /// Sets turned on before their list had `key` never listen to it:
    /// every set in one of `pad`'s lists whose list now holds `key` goes
    /// into the same list of `key`'s record (made at the key's first
    /// press: before that, a later pass does it). On the title's thread.
    fn listen_like(base: usize, pad: u32, key: u32, what: &str) {
        let (Some(pad_record), Some(key_record)) = (source_record(base, pad), source_record(base, key)) else {
            return;
        };
        // SAFETY: the title's own function at this build's offset, on its
        // thread, with a record and a set of its own, as its caller does.
        let listen = unsafe { std::mem::transmute::<usize, extern "system" fn(usize, usize, usize)>(base + LISTEN) };
        let members = |list: usize| -> Vec<usize> {
            let (Some(count), Some(data)) = (read32(list + 4), read(list + 8)) else { return Vec::new() };
            (0..count.min(256) as usize).filter_map(|i| read(data + i * 8)).collect()
        };
        let holds_key = |set: usize| -> bool {
            let Some(inner) = read(set + 0x10) else { return false };
            let (Some(n), Some(entries)) = (read32(inner + 4), read(inner + 8)) else { return false };
            (0..n.min(16) as usize).any(|e| read32(entries + e * 12) == Some(key))
        };
        let mut added = 0;
        for offset in [0x08, 0x18] {
            let present = members(key_record + offset);
            for set in members(pad_record + offset) {
                if present.contains(&set) {
                    continue;
                }
                static SEEN: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
                let first = SEEN.lock().is_ok_and(|mut seen| !seen.contains(&set) && {
                    seen.push(set);
                    true
                });
                if !holds_key(set) {
                    if !first {
                        continue;
                    }
                    // A set listening to the pad that no command's list led
                    // to: say whose it is, then bind it as the others.
                    let handle = read32(set + 0x18).unwrap_or(0) & 0xffff;
                    let number = (0..COMMAND_COUNT as usize)
                        .find(|n| read32(base + HANDLES + n * 4).is_some_and(|w| w & 0xffff == handle))
                        .map_or(-1, |n| n as i64);
                    let result = bind_set(base, set, pad, key, None);
                    let inner = read(set + 0x10).unwrap_or(0);
                    tracing::info!(
                        what,
                        list = offset,
                        set = format_args!("{set:#x}"),
                        kind = format_args!("+{:#x}", read(set).unwrap_or(0).wrapping_sub(base)),
                        handle,
                        command = number,
                        state = read32(set + 0x1c).unwrap_or(0xffff_ffff),
                        on = read8(set + 0x41).unwrap_or(0xff),
                        entries = read32(inner + 4).unwrap_or(0),
                        devices = read32(set + 0x2c).unwrap_or(0),
                        result = ?result,
                        "input probe: a set listening to the pad, not bound before"
                    );
                    if !holds_key(set) {
                        continue;
                    }
                }
                listen(key_record + 8, key_record + offset, set);
                added += 1;
            }
        }
        if added > 0 {
            tracing::info!(what, sets = added, "input probe: sets now listen to the key");
        }
    }
    /// The input manager (+0xab77b90): the kinds of sources whose events it
    /// drops (+0x26c0 count, +0x26d0 groups of 16 keys at +0x10, 0x50
    /// each), and the sources that have a state (+0x2f0, the map at
    /// +0xab77e80: +0 groups, +8 data, groups of 16 records of 0x78 at
    /// +0x10, the source at the record's +0).
    fn tables(base: usize) {
        let manager = base + 0xab77b90;
        let keys_of = |groups: u32, data: usize, stride: usize, step: usize| -> Vec<u32> {
            let mut out = Vec::new();
            for g in 0..groups.min(4096) as usize {
                let group = data + g * stride;
                for k in 0..16 {
                    // A control byte with its top bit clear is a full slot.
                    let Some(control) = read8(group + k) else { return out };
                    if control & 0x80 == 0
                        && let Some(key) = read32(group + 0x10 + k * step)
                    {
                        out.push(key);
                    }
                }
            }
            out
        };
        let dropped_groups = read32(manager + 0x26c0).unwrap_or(0);
        let dropped_data = read(manager + 0x26d0).unwrap_or(0);
        let dropped = if dropped_data != 0 { keys_of(dropped_groups, dropped_data, 0x50, 4) } else { Vec::new() };
        tracing::info!(groups = dropped_groups, kinds = ?dropped.iter().map(|k| format!("{k:#x}")).collect::<Vec<_>>(), "input probe: kinds of sources the manager drops");
        let map = manager + 0x2f0;
        let groups = read32(map).unwrap_or(0);
        let data = read(map + 8).unwrap_or(0);
        let mut sources = if data != 0 { keys_of(groups, data, 0x790, 0x78) } else { Vec::new() };
        sources.sort_unstable();
        tracing::info!(groups, count = sources.len(), sources = ?sources.iter().map(|k| format!("{k:#x}")).collect::<Vec<_>>(), "input probe: sources with a state");
    }
    /// `VICTORY_INPUT_PROBE=1`, every 0.3 s while Z, Q, S, D are held or the
    /// native mouse moves: the looking and moving commands' sets, entries,
    /// per-entry states and values. F10 (or G, Enter) held adds
    /// FRONTEND_ACCEPT's command bytes +0x28..+0x60, its first set's
    /// entries' states, and the states of G (0x47) and the pad's A (0x3006)
    /// in the manager's map.
    pub(super) fn watch() {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if std::env::var_os("VICTORY_INPUT_PROBE").is_none_or(|v| v != "1") {
            return;
        }
        // F10, G (0x47) or Enter (0x0d) held: G and Enter alone let a
        // driver that presses one key at a time watch a press. Also Z, Q,
        // S, D held, or the native mouse moved in the last 0.3 s: the
        // looking and moving commands below.
        // SAFETY: plain queries.
        let held = |k: i32| unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(k) } < 0;
        let now = super::now();
        let moved = now.saturating_sub(super::NATIVE_MOVED.load(std::sync::atomic::Ordering::Relaxed)) < 300_000;
        if !moved && ![0x79, 0x47, 0x0d, 0x5a, 0x51, 0x53, 0x44].into_iter().any(held) {
            return;
        }
        if now.saturating_sub(LAST.load(std::sync::atomic::Ordering::Relaxed)) < 300_000 {
            return;
        }
        LAST.store(now, std::sync::atomic::Ordering::Relaxed);
        let Some(base) = image() else { return };
        let (Some(commands), Some(generation)) = (read(base + COMMANDS), read8(base + GENERATION)) else { return };
        let hex = |at: usize, len: usize| -> String {
            (0..len / 4).map(|k| read32(at + k * 4).map_or("?".into(), |v| format!("{v:08x}"))).collect::<Vec<_>>().join(" ")
        };
        // Each looked-at command in short: every set's state/on/entries/
        // devices, its entries, per-entry devices and states; the command's
        // value tail (+0x110 scale, +0x115 on) and flags (+0x158); and the
        // player's controls (+0xab778d0): active device +0x3810, last
        // event +0x3844, beside the last input (+0x9ab14c0).
        for (number, name) in [(6usize, "LOOK_LR"), (7, "LOOK_UD"), (65, "MOVE_LR"), (66, "MOVE_UD")] {
            let slot = base + HANDLES + number * 4;
            let (Some(word), Some(carried)) = (read32(slot), read8(slot + 2)) else { continue };
            let handle = (word & 0xffff) as usize;
            if handle == 0 || carried != generation {
                tracing::info!(name, "input probe: watch, command not live");
                continue;
            }
            let command = base_command(commands, handle);
            let count = read32(command + 4).unwrap_or(0).min(8) as usize;
            let list = read(command + 8).unwrap_or(0);
            let sets = (0..count)
                .map(|s| {
                    let set = read(list + s * 8).unwrap_or(0);
                    let inner = read(set + 0x10).unwrap_or(0);
                    let n = read32(inner + 4).unwrap_or(0).min(6) as usize;
                    let d = read32(set + 0x2c).unwrap_or(0).min(6) as usize;
                    let st = read32(set + 0x4c).unwrap_or(0).min(6) as usize;
                    format!(
                        "[{} on{} +{:#x} e({}) d({}) s({})]",
                        read32(set + 0x1c).unwrap_or(0xffff_ffff),
                        read8(set + 0x41).unwrap_or(0xff),
                        read(set).unwrap_or(0).wrapping_sub(base),
                        hex(read(inner + 8).unwrap_or(0), n * 12),
                        hex(read(set + 0x30).unwrap_or(0), d * 8),
                        hex(read(set + 0x50).unwrap_or(0), st * 8)
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            tracing::info!(
                name,
                sets = %sets,
                value = %hex(command + 0xd0, 0x40),
                value_tail = %hex(command + 0x110, 0x10),
                flags = %hex(command + 0x158, 8),
                player_device = %hex(base + 0xab778d0 + 0x3810, 4),
                player_last = %hex(base + 0xab778d0 + 0x3844, 4),
                last_input = %hex(base + 0x9ab14c0, 4),
                "input probe: watch command"
            );
        }
        if ![0x79, 0x47, 0x0d].into_iter().any(held) {
            return;
        }
        let slot = base + HANDLES + 396 * 4;
        let (Some(word), Some(carried)) = (read32(slot), read8(slot + 2)) else { return };
        let handle = (word & 0xffff) as usize;
        if handle == 0 || carried != generation {
            return;
        }
        let command = base_command(commands, handle);
        let set = read(command + 8).and_then(read).unwrap_or(0);
        let states = read32(set + 0x4c).unwrap_or(0);
        let state_data = read(set + 0x50).unwrap_or(0);
        // The manager's map of sources (+0x2f0): find a source's record.
        let map = base + 0xab77b90 + 0x2f0;
        let groups = read32(map).unwrap_or(0);
        let data = read(map + 8).unwrap_or(0);
        let record = |source: u32| -> String {
            for g in 0..groups.min(4096) as usize {
                let group = data + g * 0x790;
                for k in 0..16 {
                    if read8(group + k).is_some_and(|c| c & 0x80 == 0) && read32(group + 0x10 + k * 0x78) == Some(source) {
                        return hex(group + 0x10 + k * 0x78, 0x78);
                    }
                }
            }
            "none".into()
        };
        let inner = read(set + 0x10).unwrap_or(0);
        let entries = read(inner + 8).unwrap_or(0);
        let n = read32(inner + 4).unwrap_or(0).min(4) as usize;
        let devices = read32(set + 0x2c).unwrap_or(0).min(4) as usize;
        // The command's value (+0xd0, returned by +0x14501bc50 when +0x158
        // bit 2 is set): +0xd4 count, +0xd8 records of 0x30 (+4 value),
        // +0x110 scale, +0x115 on, +0x116, +0x118 flags. Every set's state.
        let value_records = read(command + 0xd8).unwrap_or(0);
        let record0 = if value_records != 0 { hex(value_records, 0x30) } else { "none".into() };
        let sets = read32(command + 4).unwrap_or(0).min(8) as usize;
        let set_list = read(command + 8).unwrap_or(0);
        let all_sets = (0..sets)
            .map(|s| {
                let set = read(set_list + s * 8).unwrap_or(0);
                format!(
                    "{}:{}/n{}/d{}",
                    read32(set + 0x1c).unwrap_or(0xffff_ffff),
                    read8(set + 0x41).unwrap_or(0xff),
                    read(set + 0x10).and_then(|inner| read32(inner + 4)).unwrap_or(0),
                    read32(set + 0x2c).unwrap_or(0)
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        tracing::info!(
            value = %hex(command + 0xd0, 0x50),
            flags = %hex(command + 0x158, 8),
            record0 = %record0,
            sets = %all_sets,
            "input probe: watch FRONTEND_ACCEPT value"
        );
        tracing::info!(
            set_state = read32(set + 0x1c).unwrap_or(0xffff_ffff),
            on = read8(set + 0x41).unwrap_or(0xff),
            entries = %hex(entries, n * 12),
            devices = %hex(read(set + 0x30).unwrap_or(0), devices * 8),
            last_input = %hex(base + 0xab7b114, 8),
            command = %hex(command + 0x28, 0x38),
            entry_states = %hex(state_data, states.min(4) as usize * 8),
            g = %record(0x47),
            a = %record(0x3006),
            "input probe: watch FRONTEND_ACCEPT"
        );
    }

    fn base_command(commands: usize, handle: usize) -> usize {
        commands + handle * 0x160
    }

    /// F9 pressed (`VICTORY_INPUT_PROBE=1`), two seconds apart at least:
    /// the commands in service now (any of their sets on, +0x41) and those
    /// active (+0x115), by number. The title puts in service the sets of
    /// the place the player is in (on foot, a vehicle, the water...): taken
    /// in each, they tell which commands are which place's actions, for
    /// keys by action.
    pub(super) fn snapshot() {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        static TAKEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if std::env::var_os("VICTORY_INPUT_PROBE").is_none_or(|v| v != "1") {
            return;
        }
        // SAFETY: plain query.
        if unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x78) } >= 0 {
            return;
        }
        let now = super::now();
        let last = LAST.load(std::sync::atomic::Ordering::Relaxed);
        if last != 0 && now.saturating_sub(last) < 2_000_000 {
            return;
        }
        LAST.store(now.max(1), std::sync::atomic::Ordering::Relaxed);
        let Some(base) = image() else { return };
        let (Some(commands), Some(generation)) = (read(base + COMMANDS), read8(base + GENERATION)) else { return };
        let mut on = Vec::new();
        let mut active = Vec::new();
        for number in 0..COMMAND_COUNT as usize {
            let slot = base + HANDLES + number * 4;
            let (Some(word), Some(carried)) = (read32(slot), read8(slot + 2)) else { continue };
            let handle = (word & 0xffff) as usize;
            if handle == 0 || carried != generation {
                continue;
            }
            let command = base_command(commands, handle);
            if read8(command + 0x115) == Some(1) {
                active.push(number.to_string());
            }
            let sets = read32(command + 4).unwrap_or(0).min(8) as usize;
            let list = read(command + 8).unwrap_or(0);
            if (0..sets).filter_map(|s| read(list + s * 8)).any(|set| read8(set + 0x41) == Some(1)) {
                on.push(number.to_string());
            }
        }
        let taken = TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        tracing::info!(taken, in_service = on.len(), active = active.len(), on = %on.join(" "), active_numbers = %active.join(" "), "input probe: F9 context snapshot");
    }

    pub(super) fn dump_once() {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if std::env::var_os("VICTORY_INPUT_PROBE").is_none_or(|v| v != "1") {
            return;
        }
        // F12 held: the player picks the moment (the commands are made
        // once the game runs, not at the title screen).
        // SAFETY: plain query.
        if unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x7b) } >= 0 {
            return;
        }
        // Each press of F12, two seconds apart at least.
        let now = super::now();
        let last = LAST.load(std::sync::atomic::Ordering::Relaxed);
        if last != 0 && now.saturating_sub(last) < 2_000_000 {
            return;
        }
        LAST.store(now.max(1), std::sync::atomic::Ordering::Relaxed);
        tracing::info!("input probe: F12 seen");
        (|| {
            let mut frames = [std::ptr::null_mut::<c_void>(); 8];
            // SAFETY: writes at most `frames.len()` pointers.
            let n = unsafe {
                windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace(0, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut())
            } as usize;
            let Some(base) = frames[..n].iter().filter_map(|f| image_of(*f as usize)).find(|b| frames[..n].iter().any(|f| (*f as usize).wrapping_sub(*b) == KEYS_READ)) else {
                tracing::warn!("input probe: the title's image not found from the keys' read; listeners not listed");
                return;
            };
            let mut node = read(base + LIST).unwrap_or(0);
            tracing::info!(base = format_args!("{base:#x}"), head = format_args!("{node:#x}"), "input probe: the input manager's listeners");
            let mut count = 0;
            while node != 0 && count < 64 {
                let (Some(context), Some(function), Some(next)) = (read(node), read(node + 8), read(node + 16)) else {
                    tracing::warn!(node = format_args!("{node:#x}"), "input probe: a listener node not readable");
                    break;
                };
                let table = if context != 0 { read(context).unwrap_or(0) } else { 0 };
                let rva = |a: usize| if a >= base && a < base + 0x1000_0000 { format!("+{:#x}", a - base) } else { format!("{a:#x}") };
                tracing::info!(
                    index = count,
                    function = %rva(function),
                    context = %rva(context),
                    context_table = %rva(table),
                    "input probe: listener"
                );
                node = next;
                count += 1;
            }
            tracing::info!(count, "input probe: listeners listed");
            bindings(base);
            tables(base);
            commands(base);
        })();
    }

    /// Every command with a live handle and its sources, by set (A or A+B,
    /// `/` between sets): which pad inputs, keys and mouse inputs move
    /// each command now, to find each action of the title's controls among
    /// the commands (their numbers index the name table, +0x6191240; two
    /// numbers on one command show as `same as`).
    fn commands(base: usize) {
        let (Some(commands), Some(generation)) = (read(base + COMMANDS), read8(base + GENERATION)) else {
            tracing::warn!("input probe: the manager's commands not readable");
            return;
        };
        let names = read(base + NAMES).map(|_| base + NAMES);
        let mut seen: Vec<(usize, u32)> = Vec::new();
        let mut listed = 0;
        for number in 0..COMMAND_COUNT {
            let slot = base + HANDLES + number as usize * 4;
            let (Some(word), Some(carried)) = (read32(slot), read8(slot + 2)) else { continue };
            let handle = (word & 0xffff) as usize;
            if handle == 0 || carried != generation {
                continue;
            }
            let command = base_command(commands, handle);
            let hash = names.and_then(|n| read32(n + number as usize * 4)).unwrap_or(0);
            if let Some(&(_, first)) = seen.iter().find(|(c, _)| *c == command) {
                tracing::info!(number, hash = format_args!("{hash:#010x}"), same_as = first, "input probe: command map");
                continue;
            }
            seen.push((command, number));
            let (Some(sets), Some(list)) = (read32(command + 4), read(command + 8)) else { continue };
            let mut text = String::new();
            let mut owners = String::new();
            for s in 0..sets.min(8) as usize {
                let Some(set) = read(list + s * 8) else { break };
                // The set's owner (+8, what made it) and its mode (+0x10 of
                // the owner), state (+0x1c) and on (+0x41): sets of one
                // place may share an owner.
                let owner = read(set + 8).unwrap_or(0);
                owners.push_str(&format!(
                    " {owner:#x}:{}:{}:{}",
                    read32(owner + 0x10).unwrap_or(0xffff_ffff),
                    read32(set + 0x1c).unwrap_or(0xffff_ffff),
                    read8(set + 0x41).unwrap_or(0xff)
                ));
                let inner = read(set + 0x10).unwrap_or(0);
                let n = read32(inner + 4).unwrap_or(0);
                let entries = read(inner + 8).unwrap_or(0);
                if !text.is_empty() {
                    text.push_str(" /");
                }
                for e in 0..n.min(12) as usize {
                    let at = entries + e * 12;
                    let (a, b) = (read32(at).unwrap_or(0), read32(at + 4).unwrap_or(0xf000));
                    if b == 0xf000 {
                        text.push_str(&format!(" {a:#x}"));
                    } else {
                        text.push_str(&format!(" {a:#x}+{b:#x}"));
                    }
                }
            }
            listed += 1;
            tracing::info!(number, hash = format_args!("{hash:#010x}"), handle, sets, sources = %text, owners = %owners, "input probe: command map");
        }
        tracing::info!(listed, aliases = seen.len(), "input probe: command map done");
    }
}

/// Kinds our devices do not have: no count, no state (each slot probed).
extern "system" fn nothing<const SLOT: u32>(_: *const c_void) -> usize {
    probe("reading method, slot", SLOT);
    0
}

static READING: Table<25> = Table([
    no_interface as *const (),      // 0x00
    reading_add_ref as *const (),   // 0x08
    reading_release as *const (),   // 0x10
    input_kind as *const (),        // 0x18
    sequence_number as *const (),   // 0x20
    reading_timestamp as *const (), // 0x28
    reading_device as *const (),    // 0x30
    nothing::<0x38> as *const (),           // 0x38 raw report
    nothing::<0x40> as *const (),           // 0x40 controller axes, buttons, switches
    nothing::<0x48> as *const (),           // 0x48
    nothing::<0x50> as *const (),           // 0x50
    nothing::<0x58> as *const (),           // 0x58
    nothing::<0x60> as *const (),           // 0x60
    nothing::<0x68> as *const (),           // 0x68
    key_count as *const (),         // 0x70
    key_state as *const (),         // 0x78
    mouse_state as *const (),               // 0x80 mouse
    nothing::<0x88> as *const (),           // 0x88 touch
    nothing::<0x90> as *const (),           // 0x90
    nothing::<0x98> as *const (),           // 0x98 motion
    nothing::<0xa0> as *const (),           // 0xa0 arcade stick
    nothing::<0xa8> as *const (),           // 0xa8 flight stick
    gamepad_state as *const (),     // 0xb0
    nothing::<0xb8> as *const (),           // 0xb8 racing wheel
    nothing::<0xc0> as *const (),           // 0xc0 UI navigation
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "gameinput",
        dlls: &["gameinput.dll"],
        // Titles import it by ordinal only.
        exports: vec![HleExport {
            name: "#1",
            address: GameInputCreate as *const () as usize,
        }],
    }
}

/// Host input: XInput pads, the keyboard while our process has focus.
#[cfg(windows)]
mod host {
    use std::time::{Duration, Instant};

    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetKeyboardLayout, MAPVK_VK_TO_VSC_EX, MapVirtualKeyExW,
    };
    use windows_sys::Win32::UI::Input::XboxController::{
        XINPUT_GAMEPAD, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK,
        XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT,
        XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_LEFT_THUMB,
        XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_RIGHT_THUMB, XINPUT_GAMEPAD_START,
        XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y, XINPUT_STATE, XINPUT_VIBRATION, XInputGetState,
        XInputSetState,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };

    use super::*;

    /// Asking XInput about an empty slot is slow; look again this often.
    const EMPTY_SLOT_RECHECK: Duration = Duration::from_secs(1);

    const BUTTONS: [(u16, u32); 14] = [
        (XINPUT_GAMEPAD_START, MENU),
        (XINPUT_GAMEPAD_BACK, VIEW),
        (XINPUT_GAMEPAD_A, A),
        (XINPUT_GAMEPAD_B, B),
        (XINPUT_GAMEPAD_X, X),
        (XINPUT_GAMEPAD_Y, Y),
        (XINPUT_GAMEPAD_DPAD_UP, UP),
        (XINPUT_GAMEPAD_DPAD_DOWN, DOWN),
        (XINPUT_GAMEPAD_DPAD_LEFT, LEFT),
        (XINPUT_GAMEPAD_DPAD_RIGHT, RIGHT),
        (XINPUT_GAMEPAD_LEFT_SHOULDER, LEFT_SHOULDER),
        (XINPUT_GAMEPAD_RIGHT_SHOULDER, RIGHT_SHOULDER),
        (XINPUT_GAMEPAD_LEFT_THUMB, LEFT_STICK),
        (XINPUT_GAMEPAD_RIGHT_THUMB, RIGHT_STICK),
    ];

    /// Raw values, no dead zone: titles apply their own.
    pub(super) fn convert(pad: &XINPUT_GAMEPAD) -> PadState {
        let stick = |v: i16| (f32::from(v) / 32767.0).max(-1.0);
        PadState {
            buttons: BUTTONS
                .iter()
                .filter(|(host, _)| pad.wButtons & host != 0)
                .fold(0, |all, (_, bit)| all | bit),
            left_trigger: f32::from(pad.bLeftTrigger) / 255.0,
            right_trigger: f32::from(pad.bRightTrigger) / 255.0,
            left_x: stick(pad.sThumbLX),
            left_y: stick(pad.sThumbLY),
            right_x: stick(pad.sThumbRX),
            right_y: stick(pad.sThumbRY),
        }
    }

    #[derive(Default)]
    pub(super) struct Host {
        empty_until: [Option<Instant>; PADS],
    }

    impl Source for Host {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            if self.empty_until[slot].is_some_and(|until| Instant::now() < until) {
                return None;
            }
            let mut state = XINPUT_STATE::default();
            // SAFETY: room for the state.
            if unsafe { XInputGetState(slot as u32, &mut state) } != 0 {
                self.empty_until[slot] = Some(Instant::now() + EMPTY_SLOT_RECHECK);
                return None;
            }
            self.empty_until[slot] = None;
            #[allow(unused_mut)]
            let mut pad = convert(&state.Gamepad);
            // The scripted keys (`VICTORY_KEYS`) also press the first
            // pad's buttons, by the stand-in pad's table: with a real pad
            // connected the stand-in is not there, and a title that listens
            // to the pad (the title's start screen) saw nothing.
            #[cfg(feature = "diagnostics")]
            if slot == 0 {
                for vk in scripted() {
                    pad.buttons |= super::controls::pad(&[u32::from(vk)]).buttons;
                }
            }
            Some(pad)
        }

        fn keys(&mut self) -> Vec<KeyState> {
            #[cfg(feature = "diagnostics")]
            let mut down = scripted();
            #[cfg(not(feature = "diagnostics"))]
            let mut down = Vec::new();
            if focused() {
                // Left/right modifier keys only, as devices report them; no
                // mouse buttons (below 0x08).
                let held: Vec<u8> = (0x08..=0xFE_u8)
                    .filter(|vk| !(0x10..=0x12).contains(vk) && !down.contains(vk))
                    // SAFETY: plain queries.
                    .filter(|&vk| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0)
                    .collect();
                down.extend(held);
            }
            // The layout of the window that has the keys (the player's, say
            // AZERTY), not this thread's.
            // SAFETY: plain queries; a null window gives the default layout.
            let layout = unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut())) };
            down.into_iter()
                .map(|vk| KeyState {
                    // SAFETY: plain query.
                    scan_code: unsafe { MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC_EX, layout) },
                    virtual_key: vk,
                    // shortcut: no characters (code point 0);
                    // the title reads scan codes and virtual keys only.
                    ..Default::default()
                })
                .collect()
        }

        fn mouse(&mut self) -> Option<MouseState> {
            raw::state()
        }

        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            let speeds = XINPUT_VIBRATION {
                wLeftMotorSpeed: low,
                wRightMotorSpeed: high,
            };
            // SAFETY: a valid vibration; an empty slot just fails.
            unsafe { XInputSetState(slot as u32, &speeds) };
        }
    }

    /// Debugging aid: `VICTORY_KEYS=<seconds>:<key>,...` holds each key for
    /// 0.2 s that long after input starts (`<from>-<to>:<key>`: all that
    /// time), with or without focus. A key is a
    /// letter, a digit, or `Enter`, `Esc`, `Tab`, `Back`, `Up`, `Down`,
    /// `Left`, `Right` (the stand-in pad's table maps them to buttons).
    #[cfg(feature = "diagnostics")]
    fn scripted() -> Vec<u8> {
        static SCRIPT: LazyLock<(Instant, Vec<(Duration, Duration, u8)>)> = LazyLock::new(|| {
            let list = std::env::var("VICTORY_KEYS").unwrap_or_default();
            let keys = list.split(',').filter_map(|entry| {
                let (at, key) = entry.split_once(':')?;
                let vk = match key.trim() {
                    "Enter" => 0x0D,
                    "Esc" => 0x1B,
                    "Tab" => 0x09,
                    "Back" => 0x08,
                    "Up" => 0x26,
                    "Down" => 0x28,
                    "Left" => 0x25,
                    "Right" => 0x27,
                    k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
                        k.as_bytes()[0].to_ascii_uppercase()
                    }
                    _ => return None,
                };
                let time = |t: &str| Duration::try_from_secs_f64(t.trim().parse().ok()?).ok();
                let (from, to) = match at.split_once('-') {
                    Some((from, to)) => (time(from)?, time(to)?),
                    None => (time(at)?, time(at)? + Duration::from_millis(200)),
                };
                Some((from, to, vk))
            });
            (Instant::now(), keys.collect())
        });
        let (start, keys) = &*SCRIPT;
        let now = start.elapsed();
        keys.iter()
            .filter(|&&(from, to, _)| (from..to).contains(&now))
            .map(|&(_, _, vk)| vk)
            .collect()
    }

    /// The host's mouse through Raw Input (`VICTORY_MOUSE=0`: no mouse). A
    /// thread of its own owns a message-only window that takes the mouse's
    /// reports whatever window has focus (`RIDEV_INPUTSINK`); moves, buttons
    /// and wheels count only while one of our windows has it. Raw counts, no
    /// pointer acceleration: what a mouse reports, as GameInput gives it.
    mod raw {
        use std::sync::LazyLock;
        use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::Input::{
            GetRawInputData, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK,
            RegisterRawInputDevices,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
            RegisterClassW, WM_INPUT, WNDCLASSW,
        };

        use super::super::MouseState;
        use super::focused;

        static X: AtomicI64 = AtomicI64::new(0);
        static Y: AtomicI64 = AtomicI64::new(0);
        static WHEEL_X: AtomicI64 = AtomicI64::new(0);
        static WHEEL_Y: AtomicI64 = AtomicI64::new(0);
        static BUTTONS: AtomicU32 = AtomicU32::new(0);

        /// Raw Input's button flags, down and up, in GameInput's bit order.
        const BUTTON_FLAGS: [(u16, u16); 5] = [(0x1, 0x2), (0x4, 0x8), (0x10, 0x20), (0x40, 0x80), (0x100, 0x200)];
        const RI_MOUSE_WHEEL: u16 = 0x400;
        const RI_MOUSE_HWHEEL: u16 = 0x800;
        const MOUSE_MOVE_ABSOLUTE: u16 = 0x1;
        /// `RAWINPUTHEADER` on 64-bit hosts, then `RAWMOUSE`.
        const HEADER: usize = 24;

        fn on() -> bool {
            std::env::var_os("VICTORY_MOUSE").is_none_or(|v| v != "0")
        }

        /// The mouse now, the reports' thread started on first use.
        pub(super) fn state() -> Option<MouseState> {
            static STARTED: LazyLock<bool> = LazyLock::new(|| {
                if !on() {
                    return false;
                }
                std::thread::Builder::new().name("raw mouse".into()).spawn(reports).is_ok()
            });
            if !*STARTED {
                return None;
            }
            capture();
            Some(MouseState {
                buttons: if focused() { BUTTONS.load(Ordering::Relaxed) } else { 0 },
                position_x: X.load(Ordering::Relaxed),
                position_y: Y.load(Ordering::Relaxed),
                wheel_x: WHEEL_X.load(Ordering::Relaxed),
                wheel_y: WHEEL_Y.load(Ordering::Relaxed),
                ..Default::default()
            })
        }

        /// `VICTORY_MOUSE_CAPTURE=0` leaves the cursor free. Otherwise, while
        /// one of our windows is really in front (whatever
        /// `VICTORY_INPUT_ANY_FOCUS` says), the cursor is hidden and kept at
        /// the window's middle: raw reports keep coming, it cannot leave the
        /// window. It shows, free, while the settings page of ours is shown
        /// (it is clicked) and while the camera does not answer the player
        /// (`super::super::page::camera_active`: the first screens, the
        /// menus); Alt+Tab frees it while another window is in front.
        fn capture() {
            use std::sync::atomic::{AtomicBool, AtomicIsize};

            use windows_sys::Win32::Foundation::{POINT, RECT};
            use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
            use windows_sys::Win32::System::Threading::GetCurrentProcessId;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                ClipCursor, GWLP_WNDPROC, GetClientRect, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId,
                SetCursorPos, SetWindowLongPtrW,
            };
            static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_MOUSE_CAPTURE").is_none_or(|v| v != "0"));
            /// We hold it now (to free it once on leaving).
            static HELD: AtomicBool = AtomicBool::new(false);
            static SAID: AtomicBool = AtomicBool::new(false);
            /// The window we answer the cursor's shape for, and its own
            /// procedure.
            static SUBCLASSED: AtomicIsize = AtomicIsize::new(0);
            let free = || {
                if HELD.swap(false, Ordering::Relaxed) {
                    HIDDEN.store(false, Ordering::Relaxed);
                    // SAFETY: lets the cursor go anywhere.
                    unsafe { ClipCursor(std::ptr::null()) };
                }
            };
            // SAFETY: plain queries; our own window's procedure and the
            // cursor's place. A stale window just fails.
            unsafe {
                let window = GetForegroundWindow();
                let mut process = 0;
                GetWindowThreadProcessId(window, &mut process);
                let mut rect: RECT = std::mem::zeroed();
                if window.is_null() || process != GetCurrentProcessId() || GetClientRect(window, &mut rect) == 0 || rect.right <= 0 || rect.bottom <= 0 {
                    free();
                    return;
                }
                let ours = procedure_with_cursor as *const () as isize;
                if SUBCLASSED.load(Ordering::Relaxed) != window as isize {
                    // Its own procedure kept first, so that no message
                    // finds ours without it.
                    let own = GetWindowLongPtrW(window, GWLP_WNDPROC);
                    if own != 0 && own != ours {
                        OWN_PROCEDURE.store(own, Ordering::Relaxed);
                        SetWindowLongPtrW(window, GWLP_WNDPROC, ours);
                    }
                    SUBCLASSED.store(window as isize, Ordering::Relaxed);
                }
                // (The window's procedure is ours even with the cursor left
                // free: our settings page takes its wheel from it.)
                if !*ON {
                    return;
                }
                // Our settings page is clicked, and where the camera does
                // not answer (the first screens, the menus) the cursor is
                // the player's: it shows there.
                if super::super::page::SHOWN.load(Ordering::Relaxed) || super::super::page::camera_active() != Some(true) {
                    if HELD.load(Ordering::Relaxed) {
                        // Put back where the page's rows are, not on the last place it was held.
                        let mut middle = POINT { x: rect.right / 2, y: rect.bottom / 2 };
                        ClientToScreen(window, &mut middle);
                        SetCursorPos(middle.x, middle.y);
                    }
                    free();
                    return;
                }
                // The client area's middle on the screen: the cursor cannot
                // leave it between two polls.
                let mut top_left = POINT { x: rect.right / 2 - 1, y: rect.bottom / 2 - 1 };
                let mut bottom_right = POINT { x: rect.right / 2 + 1, y: rect.bottom / 2 + 1 };
                if ClientToScreen(window, &mut top_left) != 0 && ClientToScreen(window, &mut bottom_right) != 0 {
                    let clip = RECT { left: top_left.x, top: top_left.y, right: bottom_right.x, bottom: bottom_right.y };
                    HIDDEN.store(true, Ordering::Relaxed);
                    let clipped = ClipCursor(&clip) != 0;
                    SetCursorPos(top_left.x + 1, top_left.y + 1);
                    HELD.store(true, Ordering::Relaxed);
                    if !SAID.swap(true, Ordering::Relaxed) {
                        tracing::info!(
                            clipped,
                            subclassed = SUBCLASSED.load(Ordering::Relaxed) != 0,
                            "raw mouse: the cursor is hidden and held in the window's middle (free on our settings page and in other windows; VICTORY_MOUSE_CAPTURE=0 leaves it free)"
                        );
                    }
                }
            }
        }

        /// The cursor is hidden over our window while [`capture`] holds it.
        static HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        /// The window's own procedure, called for everything else.
        static OWN_PROCEDURE: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

        /// Our window's procedure in front of its own: the cursor's shape
        /// over the client area (none while held, the arrow otherwise), and
        /// the wheel's turns counted for our settings page (some mice turn
        /// it in messages only, not in raw reports).
        unsafe extern "system" fn procedure_with_cursor(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            use windows_sys::Win32::UI::WindowsAndMessaging::{CallWindowProcW, HTCLIENT, IDC_ARROW, LoadCursorW, SetCursor, WM_MOUSEWHEEL, WM_SETCURSOR, WNDPROC};
            if message == WM_MOUSEWHEEL {
                super::super::page::WHEEL.fetch_add(i64::from((wparam >> 16) as u16 as i16), Ordering::Relaxed);
            }
            if message == WM_SETCURSOR && (lparam & 0xffff) as u32 == HTCLIENT {
                // SAFETY: the system's arrow, or none.
                unsafe { SetCursor(if HIDDEN.load(Ordering::Relaxed) { std::ptr::null_mut() } else { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) }) };
                return 1;
            }
            let own = OWN_PROCEDURE.load(Ordering::Relaxed);
            // SAFETY: the procedure the window had before ours (kept right
            // after ours went in; until then the default one), with the
            // message as it came.
            unsafe {
                if own == 0 {
                    return windows_sys::Win32::UI::WindowsAndMessaging::DefWindowProcW(window, message, wparam, lparam);
                }
                let own: WNDPROC = std::mem::transmute::<isize, WNDPROC>(own);
                CallWindowProcW(own, window, message, wparam, lparam)
            }
        }

        fn reports() {
            let class: Vec<u16> = "victory raw mouse\0".encode_utf16().collect();
            // SAFETY: a window class and a message-only window of our own,
            // and the messages of this thread's queue.
            unsafe {
                let instance = GetModuleHandleW(std::ptr::null());
                let mut window_class: WNDCLASSW = std::mem::zeroed();
                window_class.lpfnWndProc = Some(procedure);
                window_class.hInstance = instance;
                window_class.lpszClassName = class.as_ptr();
                RegisterClassW(&window_class);
                let window = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    class.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    instance,
                    std::ptr::null(),
                );
                if window.is_null() {
                    tracing::warn!(error = %std::io::Error::last_os_error(), "no window for the raw mouse: no mouse");
                    return;
                }
                let device = RAWINPUTDEVICE {
                    usUsagePage: 1, // generic desktop
                    usUsage: 2,     // mouse
                    dwFlags: RIDEV_INPUTSINK,
                    hwndTarget: window,
                };
                if RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) == 0 {
                    tracing::warn!(error = %std::io::Error::last_os_error(), "raw mouse not registered: no mouse");
                    return;
                }
                tracing::info!("raw mouse: reports taken");
                let mut message: MSG = std::mem::zeroed();
                while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&message);
                }
            }
        }

        unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            if message == WM_INPUT {
                take(lparam);
            }
            // SAFETY: the default handling, which also frees the report.
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        }

        fn take(lparam: LPARAM) {
            let mut bytes = [0u8; 64];
            let mut size = bytes.len() as u32;
            // SAFETY: room for `size` bytes; the handle is the message's.
            let n = unsafe {
                GetRawInputData(lparam as HRAWINPUT, RID_INPUT, bytes.as_mut_ptr().cast(), &mut size, size_of::<RAWINPUTHEADER>() as u32)
            };
            if n == u32::MAX || (n as usize) < HEADER + 20 {
                return;
            }
            let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
            let i32_at = |at: usize| i32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
            // `dwType` 0: a mouse's report.
            if i32_at(0) != 0 || !focused() {
                return;
            }
            let flags = u16_at(HEADER);
            let buttons = u16_at(HEADER + 4);
            let data = u16_at(HEADER + 6) as i16;
            if flags & MOUSE_MOVE_ABSOLUTE == 0 {
                X.fetch_add(i64::from(i32_at(HEADER + 12)), Ordering::Relaxed);
                Y.fetch_add(i64::from(i32_at(HEADER + 16)), Ordering::Relaxed);
            }
            for (bit, (down, up)) in BUTTON_FLAGS.iter().enumerate() {
                if buttons & down != 0 {
                    BUTTONS.fetch_or(1 << bit, Ordering::Relaxed);
                }
                if buttons & up != 0 {
                    BUTTONS.fetch_and(!(1 << bit), Ordering::Relaxed);
                }
            }
            if buttons & RI_MOUSE_WHEEL != 0 {
                WHEEL_Y.fetch_add(i64::from(data), Ordering::Relaxed);
            }
            if buttons & RI_MOUSE_HWHEEL != 0 {
                WHEEL_X.fetch_add(i64::from(data), Ordering::Relaxed);
            }
        }
    }

    /// The foreground window is one of ours (the title's or our fallback).
    fn focused() -> bool {
        // `VICTORY_INPUT_ANY_FOCUS=1`: keys count whatever window has focus
        // (tests driven from outside, whose tool keeps the focus).
        if std::env::var_os("VICTORY_INPUT_ANY_FOCUS").is_some_and(|v| v == "1") {
            return true;
        }
        let mut process = 0;
        // SAFETY: plain queries; a null window gives process 0.
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
            process == GetCurrentProcessId()
        }
    }

    #[test]
    fn host_pads_convert_to_console_pads() {
        let pad = XINPUT_GAMEPAD {
            wButtons: XINPUT_GAMEPAD_A | XINPUT_GAMEPAD_START | XINPUT_GAMEPAD_DPAD_LEFT,
            bLeftTrigger: 255,
            sThumbLX: -32768,
            sThumbLY: 32767,
            ..Default::default()
        };
        let state = convert(&pad);
        assert_eq!(state.buttons, A | MENU | LEFT);
        assert_eq!(
            (
                state.left_trigger,
                state.left_x,
                state.left_y,
                state.right_x
            ),
            (1.0, -1.0, 1.0, 0.0)
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::HleResolver;
    use crate::HostPolicy;
    use victory_loader::Provenance;
    use victory_pe::ImportSymbol;

    #[derive(Default)]
    struct FakeHost {
        pads: [Option<PadState>; PADS],
        keys: Vec<KeyState>,
        rumble: Vec<(usize, u16, u16)>,
        mouse: Option<MouseState>,
    }

    struct Fake(Arc<Mutex<FakeHost>>);

    impl Source for Fake {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            self.0.lock().unwrap().pads[slot]
        }
        fn keys(&mut self) -> Vec<KeyState> {
            self.0.lock().unwrap().keys.clone()
        }
        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            self.0.lock().unwrap().rumble.push((slot, low, high));
        }
        fn mouse(&mut self) -> Option<MouseState> {
            self.0.lock().unwrap().mouse
        }
    }

    #[test]
    fn the_mouse_is_a_device_of_its_own_with_readings() {
        let (hub, host) = fake();
        assert!(!hub.state().slots[MOUSE].connected);
        host.lock().unwrap().mouse = Some(MouseState { buttons: 0x1, position_x: 5, position_y: -3, wheel_y: 120, ..Default::default() });
        hub.poll();
        let log = Log::default();
        register(hub, MOUSE_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(MOUSE, STATUS_CONNECTED, 0)]);
        let state = hub.state();
        let reading = state.slots[MOUSE].history.back().unwrap();
        assert_eq!(reading.kind(), MOUSE_KIND);
        let mut out = MouseState::default();
        assert!(mouse_state(&**reading, &mut out));
        assert_eq!((out.buttons, out.position_x, out.position_y, out.wheel_y), (0x1, 5, -3, 120));
        // No mouse reading for a keyboard or a pad.
        assert_eq!(key_count(&**reading), 0);
    }

    fn fake() -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        fake_with(false)
    }

    fn fake_with(one_pad: bool) -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        let host = Arc::new(Mutex::new(FakeHost::default()));
        let hub = Hub::new(Box::new(Fake(Arc::clone(&host))), one_pad);
        hub.poll();
        (hub, host)
    }

    /// A key held (the stand-in pad goes by virtual key; the scan code is
    /// an unused one).
    fn key(virtual_key: u8) -> KeyState {
        KeyState {
            scan_code: u32::from(virtual_key) + 0x100,
            virtual_key,
            ..Default::default()
        }
    }

    fn slot<F: Copy, T>(object: *const T, offset: usize) -> F {
        // SAFETY: our objects start with their table, which has the slot.
        let f = unsafe { *(*(object as *const *const *const ())).add(offset / 8) };
        // SAFETY: the caller names the slot's signature.
        unsafe { std::mem::transmute_copy(&f) }
    }

    /// Device callbacks seen: device index, current and previous status.
    type Log = Mutex<Vec<(usize, u32, u32)>>;

    extern "system" fn record(
        _token: u64,
        context: *mut c_void,
        device: *const Device,
        _timestamp: u64,
        current: u32,
        previous: u32,
    ) {
        // SAFETY: the test passes its log and one of the hub's devices.
        let (log, index) = unsafe { (&*(context as *const Log), (*device).index) };
        log.lock().unwrap().push((index, current, previous));
    }

    fn register(hub: &Hub, kind: u32, enumeration: u32, log: &Log) -> u64 {
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let mut token = 0;
        let context = log as *const Log as *mut c_void;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let hr = register(
            &hub.object,
            std::ptr::null(),
            kind,
            1,
            enumeration,
            context,
            Some(record),
            &mut token,
        );
        assert_eq!(hr, S_OK);
        assert_ne!(token, 0);
        token
    }

    fn result(hr: HRESULT, out: *const c_void) -> Result<*const Reading, HRESULT> {
        if hr == S_OK {
            Ok(out.cast())
        } else {
            assert!(out.is_null());
            Err(hr)
        }
    }

    fn current(hub: &Hub, kind: u32, device: usize) -> Result<*const Reading, HRESULT> {
        type Current = extern "system" fn(This, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let hr = slot::<Current, _>(&hub.object, 0x20)(
            &hub.object,
            kind,
            &hub.devices[device],
            &mut out,
        );
        result(hr, out)
    }

    fn walk(hub: &Hub, offset: usize, from: *const Reading) -> Result<*const Reading, HRESULT> {
        type Walk = extern "system" fn(This, *const Reading, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let device = reading(from).device;
        let hr =
            slot::<Walk, _>(&hub.object, offset)(&hub.object, from, GAMEPAD_KIND, device, &mut out);
        result(hr, out)
    }

    fn pad(reading: *const Reading) -> PadState {
        let mut state = PadState::default();
        let get =
            slot::<extern "system" fn(*const Reading, *mut PadState) -> bool, _>(reading, 0xb0);
        assert!(get(reading, &mut state));
        state
    }

    fn stamp(reading: *const Reading) -> (u64, u64) {
        let time = slot::<extern "system" fn(*const Reading) -> u64, _>(reading, 0x28);
        let sequence = slot::<extern "system" fn(*const Reading, u32) -> u64, _>(reading, 0x20);
        (time(reading), sequence(reading, GAMEPAD_KIND))
    }

    fn release(reading: *const Reading) {
        slot::<extern "system" fn(*const Reading) -> u32, _>(reading, 0x10)(reading);
    }

    #[test]
    fn ordinal_one_resolves_to_create() {
        let r = HleResolver::new(HostPolicy::none());
        assert_eq!(
            r.classify("GameInput.dll", &ImportSymbol::Ordinal(1)),
            Some(Provenance::Hle)
        );
        assert_eq!(r.classify("GameInput.dll", &ImportSymbol::Ordinal(2)), None);
    }

    #[test]
    fn pads_connect_report_and_disconnect() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        // Blocking enumeration ran before registration returned: with no
        // host pad the keyboard's stand-in is the only one.
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        host.lock().unwrap().pads[1] = Some(PadState {
            buttons: A,
            left_x: 0.5,
            ..Default::default()
        });
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[1..],
            [(1, STATUS_CONNECTED, 0), (FALLBACK, 0, STATUS_CONNECTED)]
        );

        let first = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(first).buttons, A);
        assert_eq!(pad(first).left_x, 0.5);
        // No change, no new reading.
        hub.poll();
        let again = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(again, first);
        release(again);

        std::thread::sleep(Duration::from_millis(2));
        host.lock().unwrap().pads[1].as_mut().unwrap().buttons = B;
        hub.poll();
        let second = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(second).buttons, B);
        let (t1, s1) = stamp(first);
        let (t2, s2) = stamp(second);
        assert!(t2 > t1 && s2 == s1 + 1);
        assert!(t2 <= now());

        // The title's edge check: previous of current, and back again.
        assert_eq!(walk(hub, 0x30, second), Ok(first));
        assert_eq!(walk(hub, 0x28, first), Ok(second));
        assert_eq!(walk(hub, 0x28, second), Err(READING_NOT_FOUND));
        assert_eq!(walk(hub, 0x30, first), Err(READING_NOT_FOUND));
        for r in [first, first, second, second] {
            release(r);
        }

        host.lock().unwrap().pads[1] = None;
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[3..],
            [(1, 0, STATUS_CONNECTED), (FALLBACK, STATUS_CONNECTED, 0)]
        );
        assert_eq!(current(hub, GAMEPAD_KIND, 1), Err(DEVICE_DISCONNECTED));
        // The stand-in is back, at rest.
        let rest = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(rest), PadState::default());
        release(rest);
    }

    #[test]
    fn keys_feed_the_keyboard_and_the_stand_in_pad() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, KEYBOARD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(KEYBOARD, STATUS_CONNECTED, 0)]);

        // The default table: Z forward, Enter A, C R3, the right button LT.
        let keys = vec![key(b'Z'), key(0x0D), key(b'C'), key(b'P')];
        host.lock().unwrap().keys = keys.clone();
        host.lock().unwrap().mouse = Some(MouseState { buttons: 0x2, ..Default::default() });
        hub.poll();
        let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
        let count = slot::<extern "system" fn(*const Reading) -> u32, _>(r, 0x70);
        let state =
            slot::<extern "system" fn(*const Reading, u32, *mut KeyState) -> u32, _>(r, 0x78);
        assert_eq!(count(r), 4);
        let mut got = [KeyState::default(); 8];
        assert_eq!(state(r, 8, got.as_mut_ptr()), 4);
        assert_eq!(got[..4], keys[..]);
        release(r);

        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(
            pad(r),
            PadState {
                buttons: A | RIGHT_STICK,
                left_y: 1.0,
                left_trigger: 1.0,
                ..Default::default()
            }
        );
        release(r);
        // A keyboard reading is no gamepad reading.
        assert_eq!(current(hub, GAMEPAD_KIND, KEYBOARD), Err(READING_NOT_FOUND));
    }

    #[test]
    fn a_host_pad_feeds_the_one_pad_which_never_goes() {
        let (hub, host) = fake_with(true);
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);
        let pad = |hub: &Hub| match &hub.state().slots[FALLBACK].history.back().unwrap().value {
            Value::Pad(p) => *p,
            _ => unreachable!(),
        };
        host.lock().unwrap().keys = vec![key(b'D')];
        hub.poll();
        assert_eq!(pad(hub).left_x, 1.0);
        // A pad is switched on, in any slot: its input arrives, beside the
        // keyboard's, and no device comes or goes.
        host.lock().unwrap().pads[2] = Some(PadState { buttons: A, left_y: -0.5, ..Default::default() });
        hub.poll();
        let p = pad(hub);
        assert_eq!((p.buttons, p.left_x, p.left_y), (A, 1.0, -0.5));
        let device: *const Device = &hub.devices[FALLBACK];
        set_rumble(device, &[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(host.lock().unwrap().rumble, [(2, u16::MAX, 0)]);
        // And off again.
        host.lock().unwrap().pads[2] = None;
        host.lock().unwrap().keys.clear();
        hub.poll();
        assert_eq!(pad(hub), PadState::default());
        assert_eq!(log.lock().unwrap().len(), 1);
        assert!(!hub.state().slots[2].connected);
    }

    #[test]
    fn async_enumeration_waits_for_the_poll_and_unregistering_stops_callbacks() {
        let (hub, host) = fake();
        let log = Log::default();
        let token = register(hub, GAMEPAD_KIND, ASYNC_ENUMERATION, &log);
        assert!(log.lock().unwrap().is_empty());
        hub.poll();
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(unregister(&hub.object, token, 5000));
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn unregistering_waits_for_a_running_callback() {
        use std::sync::atomic::AtomicBool;
        static INSIDE: AtomicBool = AtomicBool::new(false);
        static LEAVE: AtomicBool = AtomicBool::new(false);
        static FROM_INSIDE: AtomicU32 = AtomicU32::new(0);
        extern "system" fn slow(
            token: u64,
            context: *mut c_void,
            _: *const Device,
            _: u64,
            _: u32,
            _: u32,
        ) {
            // From inside its own callback, unregistering fails at once.
            let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(context, 0x68);
            if !unregister(context.cast(), token, 0) {
                FROM_INSIDE.fetch_add(1, Ordering::SeqCst);
            }
            INSIDE.store(true, Ordering::SeqCst);
            while !LEAVE.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let (hub, host) = fake();
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let mut token = 0;
        let context = (&raw const hub.object).cast_mut().cast();
        assert_eq!(
            register(&hub.object, std::ptr::null(), GAMEPAD_KIND, 1, 0, context, Some(slow), &mut token),
            S_OK
        );
        host.lock().unwrap().pads[1] = Some(PadState::default());
        let poller = std::thread::spawn(|| hub.poll());
        while !INSIDE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(!unregister(&hub.object, token, 5000), "times out while it runs");
        let leave = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            LEAVE.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        assert!(unregister(&hub.object, token, u64::MAX), "waits for it");
        assert!(start.elapsed() >= Duration::from_millis(40));
        assert_eq!(FROM_INSIDE.load(Ordering::SeqCst), 1);
        poller.join().unwrap();
        leave.join().unwrap();
    }

    #[test]
    fn devices_are_found_by_id_and_rumble_reaches_the_host() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[2] = Some(PadState::default());
        hub.poll();
        let device = &hub.devices[2] as *const Device;
        let info = slot::<extern "system" fn(*const Device) -> *const u8, _>(device, 0x18);
        // SAFETY: the info has the id at +0x20.
        let id = unsafe { *(info(device).add(0x20) as *const [u8; 32]) };
        assert_ne!(id, [0; 32]);

        type Find = extern "system" fn(This, *const [u8; 32], Out) -> HRESULT;
        let find = slot::<Find, _>(&hub.object, 0x80);
        let mut out = std::ptr::null();
        assert_eq!(find(&hub.object, &id, &mut out), S_OK);
        assert_eq!(out, device.cast());
        assert_eq!(find(&hub.object, &[1; 32], &mut out), DEVICE_NOT_FOUND);
        assert!(out.is_null());

        type Rumble = extern "system" fn(*const Device, *const [f32; 4]);
        let rumble = slot::<Rumble, _>(device, 0x50);
        rumble(device, &[0.5, 1.0, 1.0, 1.0]);
        rumble(&hub.devices[FALLBACK], &[1.0; 4]);
        rumble(device, std::ptr::null());
        assert_eq!(host.lock().unwrap().rumble, [(2, 32767, 65535), (2, 0, 0)]);
    }
}
