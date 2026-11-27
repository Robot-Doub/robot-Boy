//! The page of the settings menu's "Clavier et souris" tab
//! (`victory_loader::settings_tab`, `VICTORY_KBM_TAB=1`): the title makes
//! none, so it is drawn here, over the picture ([`victory_gpu::overlay`]),
//! while the tab is shown, in the look of the title's other pages: its
//! rows on the left, a description on the right.
//!
//! The rows are the title's actions as its controls overview lists them
//! ([`controls::ACTIONS`]: its eight sections in its order, a stick's line
//! one row per direction, the camera's the mouse), then the menus' keys,
//! then the mouse's sensitivity and vertical axis: each an action and its
//! key, as the title's own keyboard will have them. Up and down (the
//! arrows, or a pad's cross) choose a row, Enter (or a pad's A) waits for
//! the next key or mouse button and puts it there (Delete: no key; Escape,
//! or a pad's B, gives up; a key another action had goes to that action in
//! exchange), left and right change a setting. Every change goes to the
//! table at once, and to the file.
//!
//! The mouse works it too: the cursor shows (`super::host`'s capture lets
//! it go while [`SHOWN`]), a row under it is chosen, a click does what Enter
//! does (on the sensitivity's bar: that value), the wheel moves along.
//!
//! While the page is shown the title gets neither the arrows nor Enter (nor
//! a pad's cross and A, nor the mouse's buttons); while it waits for a key,
//! nothing at all. The shoulder buttons (the tabs) and B (back) go through.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::SIZE;
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DeleteDC, DeleteObject, FW_NORMAL,
    GdiFlush, GetTextExtentPoint32W, HDC, HFONT, OUT_TT_PRECIS, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    TextOutW,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyNameTextW, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW};

use super::controls::{self, Controls, GAIN_MAX, GENERAL, SECTIONS};
use super::{A, B, DOWN, KeyState, LEFT, MOUSE_KEYS, MouseState, PADS, PadState, RIGHT, UP};

/// A row of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// An action of the table, by its index.
    Action(usize),
    /// Looking around, in a section: the mouse.
    Look,
    Sensitivity,
    Invert,
}

/// The rows by section, in the page's order: the general actions and
/// looking around, each of the title's sections' own actions, the menus';
/// the mouse's settings.
fn rows(controls: &Controls) -> Vec<(&'static str, Row)> {
    let mut rows = Vec::new();
    for (s, (heading, _)) in SECTIONS.iter().enumerate() {
        rows.extend(controls.entries.iter().enumerate().filter(|(_, e)| e.section == s).map(|(i, _)| (*heading, Row::Action(i))));
        if s == GENERAL {
            rows.push((*heading, Row::Look));
        }
    }
    rows.push(("SOURIS", Row::Sensitivity));
    rows.push(("SOURIS", Row::Invert));
    rows
}

/// An action as the description names it: its label, and its section's
/// when it is not `here`.
fn action_name(controls: &Controls, i: usize, here: usize) -> String {
    let e = &controls.entries[i];
    if e.section == here {
        format!("« {} »", e.label)
    } else {
        let section = SECTIONS[e.section].0;
        let mut words = section.chars();
        let section: String = words.next().into_iter().chain(words.flat_map(char::to_lowercase)).collect();
        format!("« {} » ({section})", e.label)
    }
}

/// A place in the list: a section's title, or a row (its index).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Item {
    heading: &'static str,
    row: Option<usize>,
    top: f32,
    height: f32,
}

/// The list as the title lays out its own: each section's title, then its
/// rows, one after the other.
fn layout(rows: &[(&'static str, Row)]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut y = 0.0;
    let mut section = "";
    for (index, &(heading, _)) in rows.iter().enumerate() {
        if heading != section {
            if index > 0 {
                y += HEADING_GAP;
            }
            items.push(Item { heading, row: None, top: y, height: HEADING });
            y += HEADING;
            section = heading;
        }
        items.push(Item { heading, row: Some(index), top: y, height: ROW });
        y += ROW;
    }
    items
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nav {
    Up,
    Down,
    Left,
    Right,
    Enter,
}

/// The keys and pad buttons that move on the page, kept from the title.
const NAV_KEYS: [(u32, Nav); 5] = [(0x26, Nav::Up), (0x28, Nav::Down), (0x25, Nav::Left), (0x27, Nav::Right), (0x0d, Nav::Enter)];
const NAV_BUTTONS: [(u32, Nav); 5] = [(UP, Nav::Up), (DOWN, Nav::Down), (LEFT, Nav::Left), (RIGHT, Nav::Right), (A, Nav::Enter)];
const ESCAPE: u32 = 0x1b;
/// Delete: no key on the line asked for.
const DELETE: u32 = 0x2e;

/// A held arrow moves again after this, then this often.
const REPEAT_AFTER: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(90);
/// The list's window (1080p units): its top and bottom; the rows and
/// section titles scroll in it, as in the title's lists.
const LIST_TOP: f32 = 190.0;
const LIST_BOTTOM: f32 = 815.0;
/// A row's height, a section title's (its text 4 below its top), and the
/// space above a section title that follows rows.
const ROW: f32 = 63.0;
const HEADING: f32 = 58.0;
const HEADING_GAP: f32 = 36.0;

/// The page is shown (the cursor shows over it).
pub(super) static SHOWN: AtomicBool = AtomicBool::new(false);
/// The wheel's turns in the window's messages (`super::host`'s window
/// procedure counts them), beside the raw reports'.
pub(super) static WHEEL: AtomicI64 = AtomicI64::new(0);

/// A visible row (1080p units): its top, its bottom, its index.
type Hit = (f32, f32, usize);

struct Page {
    open: bool,
    /// The rows shown at the last picture, for the mouse.
    hits: Vec<Hit>,
    /// The cursor's last place (1080p units) and the wheel's last counts:
    /// the raw reports', the window messages'. Once the messages have
    /// turned, they alone count (both turn for most mice).
    pointer: Option<(f32, f32)>,
    wheel: i64,
    wheel_messages: i64,
    messages_turn: bool,
    selected: usize,
    /// How far the list is scrolled (1080p units).
    scroll: f32,
    /// Waiting for the key of the selected row's line of this place.
    capturing: Option<usize>,
    /// Keys (virtual keys, mouse buttons among them) and pad buttons held
    /// at the last poll.
    held: Vec<u32>,
    pad_held: u32,
    /// Keys kept from the title until they are let go (the one just put
    /// on a row).
    swallowed: Vec<u32>,
    repeat: Option<(Nav, Instant)>,
    /// A line for the description (what an exchange did).
    note: Option<String>,
    /// The picture needs making again.
    dirty: bool,
    /// The size the shown picture was made for.
    shown_at: Option<(u32, u32)>,
}

static PAGE: Mutex<Page> = Mutex::new(Page {
    open: false,
    hits: Vec::new(),
    pointer: None,
    wheel: 0,
    wheel_messages: 0,
    messages_turn: false,
    selected: 0,
    scroll: 0.0,
    capturing: None,
    held: Vec::new(),
    pad_held: 0,
    swallowed: Vec::new(),
    repeat: None,
    note: None,
    dirty: false,
    shown_at: None,
});

fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    let mut value = [0u8; N];
    let mut got = 0usize;
    // SAFETY: reads our own process into `value`; a bad address fails.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const c_void, value.as_mut_ptr().cast(), N, &mut got) };
    (ok != 0 && got == N).then_some(value)
}

/// The cursor in 1080p units of the page, while one of our windows is in
/// front.
pub(super) fn pointer() -> Option<(f32, f32)> {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId};
    // SAFETY: plain queries into our own structures.
    unsafe {
        let window = GetForegroundWindow();
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        let mut rect: RECT = std::mem::zeroed();
        let mut at = POINT { x: 0, y: 0 };
        if window.is_null()
            || process != std::process::id()
            || GetClientRect(window, &mut rect) == 0
            || rect.right <= 0
            || rect.bottom <= 0
            || GetCursorPos(&mut at) == 0
            || ScreenToClient(window, &mut at) == 0
        {
            return None;
        }
        // The window's pixels to the picture's (the swap chain's size).
        let (width, height) = victory_gpu::overlay::presented_size();
        let (x, y) = (at.x as f32 * width as f32 / rect.right as f32, at.y as f32 * height as f32 / rect.bottom as f32);
        let scale = (width as f32 / 1920.0).min(height as f32 / 1080.0);
        let (left, top) = ((width as f32 - 1920.0 * scale) / 2.0, (height as f32 - 1080.0 * scale) / 2.0);
        Some(((x - left) / scale, (y - top) / scale))
    }
}

/// A command of the title's (by number in its name table, as
/// `re/controls.txt` lists them): its value's active byte (+0x115) and how
/// many of its binding sets are in service (+0x41), of how many. `None`
/// while the title has not made it.
fn command_state(number: usize) -> Option<(u8, usize, usize)> {
    const COMMANDS: usize = 0xab77bd8;
    const HANDLES: usize = 0xab7a320;
    const GENERATION: usize = 0xab7a315;
    let base = victory_loader::TITLE_BASE.load(Ordering::Acquire);
    if base == 0 {
        return None;
    }
    let commands = read::<8>(base + COMMANDS).map(usize::from_le_bytes).filter(|&c| c != 0)?;
    let [generation] = read::<1>(base + GENERATION)?;
    let word = u32::from_le_bytes(read::<4>(base + HANDLES + number * 4)?);
    let (handle, carried) = ((word & 0xffff) as usize, (word >> 16) as u8);
    if handle == 0 || carried != generation {
        return None;
    }
    let command = commands + handle * 0x160;
    let [active] = read::<1>(command + 0x115)?;
    let sets = read::<4>(command + 4).map_or(0, u32::from_le_bytes).min(8) as usize;
    let list = read::<8>(command + 8).map_or(0, usize::from_le_bytes);
    let on = (0..sets)
        .filter_map(|k| read::<8>(list + k * 8).map(usize::from_le_bytes))
        .filter(|&set| read::<1>(set + 0x41).is_some_and(|b| b[0] == 1))
        .count();
    Some((active, on, sets))
}

/// The title's game time stands still: the pause of its timers' update
/// +0x22264d0 (a byte at +0xabbe2e0, set and cleared from requests at
/// +0x744627a/+0x744627b; or +0x7446278, read by +0x4f7b6a0), which stops
/// game time at +0xabbef40. Run curseur1: the pause menu (story mode, the
/// game frozen) leaves every command as in play after its first second, so
/// the commands alone do not tell it.
fn paused() -> bool {
    const USER_PAUSE: usize = 0xabbe2e0;
    const OTHER_PAUSE: usize = 0x7446278;
    let base = victory_loader::TITLE_BASE.load(Ordering::Acquire);
    base != 0 && [USER_PAUSE, OTHER_PAUSE].iter().any(|&at| read::<1>(base + at).is_some_and(|b| b[0] != 0))
}

/// Whether the player is in play (the camera theirs, the cursor hidden)
/// rather than in a menu (the cursor theirs). Run natif4: in play,
/// `INPUT_MOVE_UD` (66) is active; in the pause menu it is inactive (the
/// menus' commands active); while a world loads every command is inactive
/// at once. Run natif10: in play its set may be out of service while the
/// camera still turns (`LOOK_LR` (6) active, in service; `MOVE_UD`, `JUMP`,
/// `ATTACK` active, out of service), so play is both active, in service or
/// not. The title's first screens (start, profile) look like play, so play
/// begins only after that first load. `VICTORY_CURSOR_AUTO=0`: always in
/// play (the cursor held as before, except on our page).
pub(super) fn camera_active() -> Option<bool> {
    const LOOK_LR: usize = 6;
    const MOVE_UD: usize = 66;
    const FRONTEND_ACCEPT: usize = 396;
    static AUTO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static LOADED: AtomicBool = AtomicBool::new(false);
    static PLAYED: AtomicBool = AtomicBool::new(false);
    static LAST: AtomicI64 = AtomicI64::new(-1);
    if !*AUTO.get_or_init(|| std::env::var_os("VICTORY_CURSOR_AUTO").is_none_or(|v| v != "0")) {
        return Some(true);
    }
    let moving = command_state(MOVE_UD);
    let accept = command_state(FRONTEND_ACCEPT);
    let looking = command_state(LOOK_LR);
    // A world loads: every command inactive at once (run natif4), or the
    // looking command's sets all out of service (run curseur2: the first
    // load went so, 35 s, every command still active).
    let loading = matches!((moving, accept), (Some((0, _, _)), Some((0, _, _)))) || looking.is_some_and(|(_, on, sets)| sets > 0 && on == 0);
    if loading && !LOADED.swap(true, Ordering::Relaxed) {
        tracing::info!(move_ud = ?moving, look_lr = ?looking, frontend_accept = ?accept, "cursor: a world loads, play may begin");
    }
    let paused = paused();
    let in_play = !paused && moving.is_some_and(|(active, _, _)| active == 1) && looking.is_some_and(|(active, _, _)| active == 1);
    if in_play && moving.is_some_and(|(_, on, _)| on > 0) && LOADED.load(Ordering::Relaxed) {
        PLAYED.store(true, Ordering::Relaxed);
    }
    let answer = PLAYED.load(Ordering::Relaxed) && in_play;
    if LAST.swap(i64::from(answer), Ordering::Relaxed) != i64::from(answer) {
        tracing::info!(in_play = answer, paused, move_ud = ?moving, look_lr = ?looking, frontend_accept = ?accept, "cursor: {}", if answer { "in play, held" } else { "in a menu, shown" });
    }
    Some(answer)
}

/// Run natif4's question: which of the title's commands tell its menus
/// from play. Each poll, for a few commands (by number in the title's name
/// table: 6 LOOK_LR, 66 MOVE_UD, 49 JUMP, 51 ATTACK, 380/381
/// FRONTEND_DOWN/UP, 394 FRONTEND_PAUSE, 396 FRONTEND_ACCEPT), its value's
/// active byte (+0x115) and how many of its binding sets are in service
/// (+0x41 of each), logged when any changes.
pub(super) fn watch_commands() {
    const COMMANDS: usize = 0xab77bd8;
    const HANDLES: usize = 0xab7a320;
    const GENERATION: usize = 0xab7a315;
    const WATCHED: [(usize, &str); 8] =
        [(6, "LOOK_LR"), (66, "MOVE_UD"), (49, "JUMP"), (51, "ATTACK"), (380, "FE_DOWN"), (381, "FE_UP"), (394, "FE_PAUSE"), (396, "FE_ACCEPT")];
    static LAST: Mutex<String> = Mutex::new(String::new());
    let base = victory_loader::TITLE_BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let Some(commands) = read::<8>(base + COMMANDS).map(usize::from_le_bytes).filter(|&c| c != 0) else { return };
    let Some([generation]) = read::<1>(base + GENERATION) else { return };
    let mut text = String::new();
    for (number, name) in WATCHED {
        let Some(word) = read::<4>(base + HANDLES + number * 4).map(u32::from_le_bytes) else { continue };
        let (handle, carried) = ((word & 0xffff) as usize, (word >> 16) as u8);
        if handle == 0 || carried != generation {
            text.push_str(&format!(" {name}=-"));
            continue;
        }
        let command = commands + handle * 0x160;
        let active = read::<1>(command + 0x115).map_or(9, |b| b[0]);
        let sets = read::<4>(command + 4).map_or(0, u32::from_le_bytes).min(8) as usize;
        let list = read::<8>(command + 8).map_or(0, usize::from_le_bytes);
        let on = (0..sets)
            .filter_map(|k| read::<8>(list + k * 8).map(usize::from_le_bytes))
            .filter(|&set| read::<1>(set + 0x41).is_some_and(|b| b[0] == 1))
            .count();
        text.push_str(&format!(" {name}={handle}:{active}/{on}of{sets}"));
    }
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if *last != text {
        tracing::info!(commands = %text, "menus or play: the watched commands changed (handle:active/sets in service)");
        *last = text;
    }
    drop(last);
    watch_menu_and_commands(base, commands, generation);
}

/// Run natif11's question: the pause menu leaves the watched commands as in
/// play (all inactive for half a second only as it opens). Every 0.25 s:
/// the settings menu's object (`settings_tab::MENU_AT`, its shown tab) and,
/// for every command number below 700, whether it is active and how many of
/// its sets are in service; logged as what changed (`number:active/on`).
fn watch_menu_and_commands(base: usize, commands: usize, generation: u8) {
    use std::sync::atomic::AtomicU64;
    const HANDLES: usize = 0xab7a320;
    static LAST_AT: AtomicU64 = AtomicU64::new(0);
    static LAST_MENU: Mutex<Option<(usize, u32, bool)>> = Mutex::new(None);
    static LAST_STATES: Mutex<Vec<(u8, u8)>> = Mutex::new(Vec::new());
    let now = super::now();
    if now.saturating_sub(LAST_AT.load(Ordering::Relaxed)) < 250_000 {
        return;
    }
    LAST_AT.store(now, Ordering::Relaxed);
    let menu_base = victory_loader::settings_tab::BASE.load(Ordering::Acquire);
    let menu = if menu_base == 0 { 0 } else { read::<8>(menu_base + victory_loader::settings_tab::MENU_AT).map_or(0, usize::from_le_bytes) };
    let tab = if menu == 0 { 0 } else { read::<4>(menu + victory_loader::settings_tab::SHOWN_TAB).map_or(0, u32::from_le_bytes) };
    {
        let mut last = LAST_MENU.lock().unwrap_or_else(PoisonError::into_inner);
        let paused = paused();
        if *last != Some((menu, tab, paused)) {
            tracing::info!(menu = %format!("{menu:#x}"), tab = %format!("{tab:#x}"), paused, "menus or play: the settings menu's object or the game's pause changed");
            *last = Some((menu, tab, paused));
        }
    }
    let states: Vec<(u8, u8)> = (0..700)
        .map(|number| {
            let Some(word) = read::<4>(base + HANDLES + number * 4).map(u32::from_le_bytes) else { return (9, 9) };
            let (handle, carried) = ((word & 0xffff) as usize, (word >> 16) as u8);
            if handle == 0 || carried != generation {
                return (9, 9);
            }
            let command = commands + handle * 0x160;
            let active = read::<1>(command + 0x115).map_or(9, |b| b[0]);
            let sets = read::<4>(command + 4).map_or(0, u32::from_le_bytes).min(8) as usize;
            let list = read::<8>(command + 8).map_or(0, usize::from_le_bytes);
            let on = (0..sets)
                .filter_map(|k| read::<8>(list + k * 8).map(usize::from_le_bytes))
                .filter(|&set| read::<1>(set + 0x41).is_some_and(|b| b[0] == 1))
                .count();
            (active, on.min(9) as u8)
        })
        .collect();
    let mut last = LAST_STATES.lock().unwrap_or_else(PoisonError::into_inner);
    if last.len() == states.len() {
        let changed: Vec<String> = (0..states.len()).filter(|&n| last[n] != states[n]).map(|n| format!("{n}:{}/{}", states[n].0, states[n].1)).collect();
        if !changed.is_empty() {
            let inactive = states.iter().filter(|s| s.0 == 0).count();
            tracing::info!(count = changed.len(), inactive, changed = %changed.join(" "), "menus or play: commands changed (number:active/sets in service)");
        }
    }
    *last = states;
}

/// Our tab is the menu's shown one.
fn tab_open() -> bool {
    use victory_loader::settings_tab::{BASE, MENU_AT, SHOWN_TAB, TAB};
    let base = BASE.load(std::sync::atomic::Ordering::Acquire);
    if base == 0 {
        return false;
    }
    let Some(menu) = read::<8>(base + MENU_AT).map(usize::from_le_bytes).filter(|&m| m != 0) else {
        return false;
    };
    read::<4>(menu + SHOWN_TAB).map(u32::from_le_bytes) == Some(TAB)
}

/// Takes what is the page's out of the host's input, before the title
/// sees it; shows, changes and hides the page.
pub(super) fn filter(keys: &mut Vec<KeyState>, pads: &mut [Option<PadState>; PADS], mouse: &mut Option<MouseState>) {
    if std::env::var_os("VICTORY_INPUT_PROBE").is_some_and(|v| v == "1") {
        watch_commands();
    }
    let open = tab_open();
    let mut page = PAGE.lock().unwrap_or_else(PoisonError::into_inner);
    if !open {
        if page.open {
            page.open = false;
            page.capturing = None;
            page.shown_at = None;
            SHOWN.store(false, Ordering::Relaxed);
            victory_gpu::overlay::hide();
            tracing::info!("settings page: closed");
        }
        return;
    }
    let mut now_held: Vec<u32> = keys.iter().map(|k| u32::from(k.virtual_key)).collect();
    let mouse_buttons = mouse.map_or(0, |m| m.buttons);
    now_held.extend(MOUSE_KEYS.iter().filter(|(bit, _)| mouse_buttons & bit != 0).map(|(_, key)| *key));
    let pad_buttons = pads.iter().flatten().fold(0, |all, p| all | p.buttons);
    if !page.open {
        // What is held already is no press.
        (page.open, page.capturing, page.dirty, page.repeat) = (true, None, true, None);
        page.held = now_held.clone();
        page.pad_held = pad_buttons;
        page.note = None;
        page.pointer = pointer();
        page.wheel = mouse.map_or(0, |m| m.wheel_y);
        page.wheel_messages = WHEEL.load(Ordering::Relaxed);
        SHOWN.store(true, Ordering::Relaxed);
        tracing::info!("settings page: shown");
    }
    let pressed: Vec<u32> = now_held.iter().copied().filter(|k| !page.held.contains(k)).collect();
    let pad_pressed = pad_buttons & !page.pad_held;
    page.held = now_held.clone();
    page.pad_held = pad_buttons;
    page.swallowed.retain(|k| now_held.contains(k));

    if page.capturing.is_some() {
        if pressed.contains(&ESCAPE) || pad_pressed & B != 0 {
            page.capturing = None;
            page.dirty = true;
        } else if pressed.contains(&DELETE) {
            page.assign(None);
            page.swallowed = now_held.clone();
        } else if let Some(&key) = pressed.first() {
            page.assign(Some(key));
            page.swallowed = now_held.clone();
        }
        // Nothing goes to the title meanwhile.
        keys.clear();
        for pad in pads.iter_mut().flatten() {
            *pad = PadState::default();
        }
        if let Some(m) = mouse.as_mut() {
            m.buttons = 0;
        }
    } else {
        let held = |nav: Nav| {
            NAV_KEYS.iter().any(|&(k, n)| n == nav && now_held.contains(&k)) || NAV_BUTTONS.iter().any(|&(b, n)| n == nav && pad_buttons & b != 0)
        };
        let first_press = NAV_KEYS
            .iter()
            .filter(|(k, _)| pressed.contains(k))
            .map(|&(_, n)| n)
            .chain(NAV_BUTTONS.iter().filter(|(b, _)| pad_pressed & b != 0).map(|&(_, n)| n))
            .next();
        let now = Instant::now();
        let mut act = None;
        if let Some(nav) = first_press {
            act = Some(nav);
            page.repeat = (nav != Nav::Enter).then_some((nav, now + REPEAT_AFTER));
        } else if let Some((nav, at)) = page.repeat {
            if !held(nav) {
                page.repeat = None;
            } else if now >= at {
                act = Some(nav);
                page.repeat = Some((nav, now + REPEAT_EVERY));
            }
        }
        if let Some(nav) = act {
            page.go(nav);
        }
        page.mouse(pointer(), pressed.contains(&0x01), mouse.map(|m| m.wheel_y));
        let kept: Vec<u32> = NAV_KEYS.iter().map(|&(k, _)| k).chain(page.swallowed.iter().copied()).collect();
        keys.retain(|k| !kept.contains(&u32::from(k.virtual_key)));
        let nav_bits = NAV_BUTTONS.iter().fold(0, |all, &(b, _)| all | b);
        for pad in pads.iter_mut().flatten() {
            pad.buttons &= !nav_bits;
        }
        if let Some(m) = mouse.as_mut() {
            // Clicks are the page's.
            m.buttons = 0;
        }
    }

    let size = victory_gpu::overlay::presented_size();
    if page.dirty || page.shown_at != Some(size) {
        page.dirty = false;
        page.shown_at = Some(size);
        let began = Instant::now();
        let (pixels, mask) = page.picture(&controls::get(), size);
        victory_gpu::overlay::show(pixels, size.0, size.1, mask);
        tracing::debug!(took_us = began.elapsed().as_micros() as u64, "settings page: drawn");
    }
}

impl Page {
    /// The mouse: a row under a cursor that moved is chosen, a click on
    /// one does what Enter does (on the sensitivity's bar: sets it there),
    /// each notch of the wheel moves one row.
    fn mouse(&mut self, at: Option<(f32, f32)>, clicked: bool, wheel: Option<i64>) {
        let messages = WHEEL.load(Ordering::Relaxed);
        if messages != self.wheel_messages && !self.messages_turn {
            self.messages_turn = true;
            tracing::info!("settings page: the wheel from the window's messages");
        }
        let turns = if self.messages_turn {
            // The raw count follows along, unused.
            if let Some(raw) = wheel {
                self.wheel = raw;
            }
            Some((messages, true))
        } else {
            wheel.map(|raw| (raw, false))
        };
        if let Some((count, from_messages)) = turns {
            let last = if from_messages { &mut self.wheel_messages } else { &mut self.wheel };
            let notches = (count - *last) / 120;
            if notches != 0 {
                *last += notches * 120;
                tracing::debug!(notches, from_messages, "settings page: the wheel turned");
                let nav = if notches > 0 { Nav::Up } else { Nav::Down };
                for _ in 0..notches.abs().min(10) {
                    self.go(nav);
                }
            }
        }
        let Some((x, y)) = at else { return };
        let moved = self.pointer.is_none_or(|(px, py)| (px - x).abs() + (py - y).abs() > 0.5);
        self.pointer = Some((x, y));
        let hit = (82.0..968.0).contains(&x).then(|| self.hits.iter().find(|h| (h.0..h.1).contains(&y)).map(|h| h.2)).flatten();
        let Some(index) = hit else { return };
        if (moved || clicked) && index != self.selected {
            self.selected = index;
            self.note = None;
            self.dirty = true;
        }
        if !clicked {
            return;
        }
        let row = rows(&controls::get())[index].1;
        match row {
            Row::Look => {}
            Row::Sensitivity if (685.0..=857.0).contains(&x) => {
                let gain = ((x - 685.0) / 172.0 * GAIN_MAX * 100.0).round() / 100.0;
                controls::change(|c| c.mouse_gain = gain.clamp(0.0, GAIN_MAX));
                self.dirty = true;
            }
            Row::Sensitivity => {}
            _ => self.go(Nav::Enter),
        }
    }

    fn go(&mut self, nav: Nav) {
        let controls = controls::get();
        let rows = rows(&controls);
        self.selected = self.selected.min(rows.len() - 1);
        let row = rows[self.selected].1;
        drop(controls);
        match (nav, row) {
            (Nav::Up, _) => {
                self.selected = (self.selected + rows.len() - 1) % rows.len();
                self.note = None;
            }
            (Nav::Down, _) => {
                self.selected = (self.selected + 1) % rows.len();
                self.note = None;
            }
            (Nav::Enter, Row::Action(_)) => self.capturing = Some(0),
            (Nav::Left | Nav::Right, Row::Sensitivity) => {
                let step = if nav == Nav::Right { 0.01 } else { -0.01 };
                controls::change(|c| c.mouse_gain = ((c.mouse_gain + step) * 100.0).round().clamp(0.0, GAIN_MAX * 100.0) / 100.0);
            }
            (Nav::Left | Nav::Right | Nav::Enter, Row::Invert) => controls::change(|c| c.invert_y = !c.invert_y),
            _ => return,
        }
        self.dirty = true;
    }

    /// `key` on the selected action; an action that had it takes the
    /// selected one's old key in exchange.
    fn assign(&mut self, key: Option<u32>) {
        self.capturing = None;
        self.dirty = true;
        let Some(&(_, Row::Action(at))) = rows(&controls::get()).get(self.selected) else {
            return;
        };
        let mut note = None;
        controls::change(|c| {
            let old = c.entries[at].key;
            let exchanged = controls::assign(c, at, key);
            if let Some(&j) = exchanged.first() {
                note = Some(format!("{} prend {}.", action_name(c, j, c.entries[at].section), old.map_or("aucune touche".to_owned(), shown)));
            }
        });
        tracing::info!(action = at, key = %controls::file_name(key), exchanged = note.is_some(), "settings page: a key changed");
        self.note = note;
    }

    /// The page at `size`, and the box of the title's text to clear.
    fn picture(&mut self, controls: &Controls, (width, height): (u32, u32)) -> (Vec<u8>, [u32; 4]) {
        let rows = rows(controls);
        self.selected = self.selected.min(rows.len() - 1);
        let row = rows[self.selected].1;
        let items = layout(&rows);
        let content = items.last().map_or(0.0, |i| i.top + i.height);
        // Scrolled so the selected row shows, with its section's title when
        // it is the section's first row.
        let view = LIST_BOTTOM - LIST_TOP;
        let at = items.iter().position(|i| i.row == Some(self.selected)).unwrap_or(0);
        let wanted_top = if at > 0 && items[at - 1].row.is_none() { items[at - 1].top } else { items[at].top };
        let bottom = items[at].top + items[at].height;
        if wanted_top < self.scroll {
            self.scroll = wanted_top;
        } else if bottom > self.scroll + view {
            self.scroll = bottom - view;
        }
        self.scroll = self.scroll.clamp(0.0, (content - view).max(0.0));

        let mut c = Canvas::new(width, height);
        let Some(mut gdi) = Gdi::new(c.scale) else {
            return (c.pixels, [0; 4]);
        };
        let title = gdi.font(44, FW_NORMAL, "Bahnschrift SemiBold Condensed");
        let line = gdi.font(26, FW_NORMAL, "Segoe UI");
        let small = gdi.font(22, FW_NORMAL, "Segoe UI");
        let white = [255, 255, 255];
        let dark = [24, 24, 28];
        let pink = [236, 72, 153];

        c.clip = Some((c.y(LIST_TOP), c.y(LIST_BOTTOM)));
        self.hits.clear();
        for item in &items {
            let y = LIST_TOP + item.top - self.scroll;
            if y + item.height <= LIST_TOP || y >= LIST_BOTTOM {
                continue;
            }
            let Some(index) = item.row else {
                c.text(&mut gdi, title, 82.0, y + 4.0, item.heading, white, 1.0, Align::Left);
                continue;
            };
            self.hits.push((y.max(LIST_TOP), (y + item.height).min(LIST_BOTTOM), index));
            let r = rows[index].1;
            let chosen = r == row;
            if chosen {
                c.gradient(82.0, y, 968.0, y + ROW, white, 0.96, 0.30);
            } else {
                c.fill(82.0, y + ROW - 2.0, 968.0, y + ROW - 1.0, white, 0.20);
            }
            let ink = if chosen { dark } else { white };
            let text_y = y + 13.0;
            match r {
                Row::Action(i) => {
                    let e = &controls.entries[i];
                    c.text(&mut gdi, line, 97.0, text_y, &e.label, ink, 1.0, Align::Left);
                    let capturing = chosen && self.capturing.is_some();
                    let value = if capturing { "Appuyez sur une touche…".to_owned() } else { e.key.map_or("—".to_owned(), shown) };
                    let colour = if capturing { [200, 40, 120] } else { ink };
                    c.text(&mut gdi, line, 950.0, text_y, &value, colour, 1.0, Align::Right);
                }
                Row::Look => {
                    c.text(&mut gdi, line, 97.0, text_y, "Observer", ink, 1.0, Align::Left);
                    c.text(&mut gdi, line, 950.0, text_y, "Souris", ink, 0.7, Align::Right);
                }
                Row::Sensitivity => {
                    c.text(&mut gdi, line, 97.0, text_y, "Sensibilité de la souris", ink, 1.0, Align::Left);
                    let part = (controls.mouse_gain / GAIN_MAX).clamp(0.0, 1.0);
                    let (track, alpha) = if chosen { (dark, 0.25) } else { (white, 0.30) };
                    c.fill(685.0, y + 28.0, 857.0, y + 35.0, track, alpha);
                    c.fill(685.0, y + 28.0, 685.0 + 172.0 * part, y + 35.0, pink, 1.0);
                    let value = format!("{}", (controls.mouse_gain * 100.0).round() as i32);
                    c.text(&mut gdi, line, 908.0, text_y, &value, ink, 1.0, Align::Left);
                }
                Row::Invert => {
                    c.text(&mut gdi, line, 97.0, text_y, "Inverser l'axe vertical", ink, 1.0, Align::Left);
                    // As the title's choices: the value, its place among
                    // them, then the arrows.
                    let (word, place) = if controls.invert_y { ("Oui", "2") } else { ("Non", "1") };
                    let x = c.text(&mut gdi, line, 856.0, text_y, "2", ink, 1.0, Align::Right);
                    let x = c.text(&mut gdi, line, x, text_y, "  /  ", ink, 0.45, Align::Right);
                    let x = c.text(&mut gdi, line, x, text_y, place, ink, 1.0, Align::Right);
                    c.text(&mut gdi, line, x - 14.0, text_y, word, ink, 1.0, Align::Right);
                    c.text(&mut gdi, line, 890.0, text_y, "‹", ink, 1.0, Align::Left);
                    c.text(&mut gdi, line, 925.0, text_y, "›", ink, 1.0, Align::Left);
                }
            }
        }
        c.clip = None;
        // The scroll bar, beside the list, when it does not all show.
        if content > view {
            let (track_top, track) = (LIST_TOP, view);
            let thumb = (track * view / content).max(40.0);
            let thumb_top = track_top + (track - thumb) * (self.scroll / (content - view));
            c.fill(976.0, track_top, 982.0, track_top + track, white, 0.10);
            c.fill(976.0, thumb_top, 982.0, thumb_top + thumb, white, 0.60);
        }
        // As the title's lists: the row's number white, the count greyed.
        let shown_at = c.text(&mut gdi, line, 82.0, 832.0, &format!("{}", self.selected + 1), white, 1.0, Align::Left);
        c.text(&mut gdi, line, shown_at, 832.0, &format!("  /  {}", rows.len()), white, 0.45, Align::Left);

        // The description, where the title's other tabs have theirs.
        let (heading, body) = match row {
            Row::Action(i) => {
                let e = &controls.entries[i];
                let mut body = if self.capturing.is_some() {
                    "Appuyez sur la nouvelle touche, au clavier ou à la souris.\nSuppr : aucune touche.\nÉchap : annuler.".to_owned()
                } else {
                    format!(
                        "Touche : {}\n\nEntrée ou clic : changer la touche. Une touche déjà prise par une autre action lui est échangée.",
                        e.key.map_or("aucune".to_owned(), shown)
                    )
                };
                // Until the title's own keyboard answers, actions of other
                // sections share this one's key.
                let others: Vec<String> =
                    controls::linked(controls, i).into_iter().filter(|&j| j != i).map(|j| action_name(controls, j, e.section)).collect();
                if !others.is_empty() && self.capturing.is_none() {
                    let shown_others = others.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
                    let more = if others.len() > 6 { format!(" et {} autres", others.len() - 6) } else { String::new() };
                    body.push_str(&format!("\n\nEn attendant le clavier natif, la même touche sert aussi pour : {shown_others}{more}."));
                }
                if let Some(note) = &self.note {
                    body.push_str("\n\n");
                    body.push_str(note);
                }
                (e.label.to_uppercase(), body)
            }
            Row::Look => (
                "OBSERVER".to_owned(),
                "La caméra suit la souris.\nSa vitesse et son sens se règlent plus bas, dans SOURIS.".to_owned(),
            ),
            Row::Sensitivity => (
                "SENSIBILITÉ DE LA SOURIS".to_owned(),
                "Vitesse de la caméra quand la souris bouge.\n← → : régler. 0 coupe la souris.".to_owned(),
            ),
            Row::Invert => (
                "INVERSER L'AXE VERTICAL".to_owned(),
                "Oui : pousser la souris vers l'avant fait regarder vers le bas.\n← → ou Entrée : changer.".to_owned(),
            ),
        };
        c.text(&mut gdi, title, 1169.0, 194.0, &heading, white, 1.0, Align::Left);
        let mut y = 268.0;
        for paragraph in body.split('\n') {
            if paragraph.is_empty() {
                y += 16.0;
                continue;
            }
            for wrapped in gdi.wrap(small, paragraph, 620.0 * c.scale) {
                c.text(&mut gdi, small, 1169.0, y, &wrapped, white, 0.92, Align::Left);
                y += 32.0;
            }
        }
        let mask = c.device_box(mask_box());
        (c.pixels, mask)
    }
}

/// The box of the title's text left from another tab (1080p units):
/// `VICTORY_KBM_MASK=left,top,right,bottom`, else the description's place.
fn mask_box() -> [f32; 4] {
    static MASK: std::sync::OnceLock<[f32; 4]> = std::sync::OnceLock::new();
    *MASK.get_or_init(|| {
        std::env::var("VICTORY_KBM_MASK")
            .ok()
            .and_then(|v| {
                let n: Vec<f32> = v.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                <[f32; 4]>::try_from(n).ok()
            })
            .unwrap_or([1140.0, 252.0, 1880.0, 400.0])
    })
}

/// A key's name on the page: ours, else the layout's (AZERTY's ², é, ù…).
fn shown(key: u32) -> String {
    if let Some(name) = controls::shown_name(key) {
        return name;
    }
    // SAFETY: plain queries into our buffer.
    unsafe {
        let scan = MapVirtualKeyW(key, MAPVK_VK_TO_VSC_EX);
        let lparam = ((scan & 0xff) << 16) | if scan & 0xff00 != 0 { 1 << 24 } else { 0 };
        let mut name = [0u16; 64];
        let n = GetKeyNameTextW(lparam as i32, name.as_mut_ptr(), name.len() as i32);
        if n > 0 {
            let text = String::from_utf16_lossy(&name[..n as usize]);
            // A letter as it is printed.
            return if text.chars().count() == 1 { text.to_uppercase() } else { text };
        }
    }
    controls::file_name(Some(key))
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Right,
}

/// The picture: premultiplied RGBA at the presented size, drawn in 1080p
/// units (scaled, centred: 16:9 as the title's menus).
struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    scale: f32,
    left: f32,
    top: f32,
    /// Rows drawn into (device pixels), when not all.
    clip: Option<(i64, i64)>,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Canvas {
        let scale = (width as f32 / 1920.0).min(height as f32 / 1080.0);
        Canvas {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
            scale,
            left: (width as f32 - 1920.0 * scale) / 2.0,
            top: (height as f32 - 1080.0 * scale) / 2.0,
            clip: None,
        }
    }

    fn x(&self, x: f32) -> i64 {
        (self.left + x * self.scale).round() as i64
    }

    fn y(&self, y: f32) -> i64 {
        (self.top + y * self.scale).round() as i64
    }

    fn device_box(&self, [l, t, r, b]: [f32; 4]) -> [u32; 4] {
        let clamp = |v: i64, max: u32| v.clamp(0, i64::from(max)) as u32;
        [clamp(self.x(l), self.width), clamp(self.y(t), self.height), clamp(self.x(r), self.width), clamp(self.y(b), self.height)]
    }

    /// `colour` at `alpha` (0 to 1) over pixel `(x, y)`.
    fn blend(&mut self, x: i64, y: i64, colour: [u8; 3], alpha: f32) {
        if x < 0 || y < 0 || x >= i64::from(self.width) || y >= i64::from(self.height) || alpha <= 0.0 {
            return;
        }
        if self.clip.is_some_and(|(top, bottom)| y < top || y >= bottom) {
            return;
        }
        let at = (y as usize * self.width as usize + x as usize) * 4;
        let a = alpha.min(1.0);
        let px = &mut self.pixels[at..at + 4];
        for k in 0..3 {
            px[k] = (f32::from(colour[k]) * a + f32::from(px[k]) * (1.0 - a)).round() as u8;
        }
        px[3] = (255.0 * a + f32::from(px[3]) * (1.0 - a)).round() as u8;
    }

    fn fill(&mut self, l: f32, t: f32, r: f32, b: f32, colour: [u8; 3], alpha: f32) {
        let (x0, x1, y0, y1) = (self.x(l), self.x(r).max(self.x(l) + 1), self.y(t), self.y(b).max(self.y(t) + 1));
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend(x, y, colour, alpha);
            }
        }
    }

    /// A box whose alpha goes from `from` at its left to `to` at its right.
    #[allow(clippy::too_many_arguments)]
    fn gradient(&mut self, l: f32, t: f32, r: f32, b: f32, colour: [u8; 3], from: f32, to: f32) {
        let (x0, x1, y0, y1) = (self.x(l), self.x(r), self.y(t), self.y(b));
        let span = (x1 - x0).max(1) as f32;
        for y in y0..y1 {
            for x in x0..x1 {
                let a = from + (to - from) * ((x - x0) as f32 / span);
                self.blend(x, y, colour, a);
            }
        }
    }

    /// `text` with its top left (or top right) at `(x, y)`; its other end
    /// (1080p units).
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, gdi: &mut Gdi, font: HFONT, x: f32, y: f32, text: &str, colour: [u8; 3], alpha: f32, align: Align) -> f32 {
        let Some((w, h, coverage, advance)) = gdi.render(font, text) else { return x };
        // The bitmap's first column is one pixel left of the text.
        let left = match align {
            Align::Left => self.x(x) - 1,
            Align::Right => self.x(x) - i64::from(advance) - 1,
        };
        let top = self.y(y);
        for row in 0..h {
            for col in 0..w {
                let c = coverage[(row * w + col) as usize];
                if c != 0 {
                    self.blend(left + i64::from(col), top + i64::from(row), colour, alpha * f32::from(c) / 255.0);
                }
            }
        }
        match align {
            Align::Left => x + advance as f32 / self.scale,
            Align::Right => x - advance as f32 / self.scale,
        }
    }
}

/// Text through GDI: each piece drawn white on black into a bitmap of its
/// own, its brightness the text's coverage. Fonts are made at the
/// picture's scale and freed with it.
struct Gdi {
    dc: HDC,
    fonts: Vec<HFONT>,
    scale: f32,
}

impl Gdi {
    fn new(scale: f32) -> Option<Gdi> {
        // SAFETY: a memory device context of our own, freed on drop.
        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        if dc.is_null() {
            return None;
        }
        Some(Gdi { dc, fonts: Vec::new(), scale })
    }

    /// A font `px` pixels high at 1080p.
    fn font(&mut self, px: u32, weight: u32, face: &str) -> HFONT {
        let face: Vec<u16> = face.encode_utf16().chain([0]).collect();
        let height = -((px as f32 * self.scale).round().max(6.0) as i32);
        // SAFETY: a font of our own; the name lives through the call.
        let font = unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                u32::from(DEFAULT_CHARSET),
                u32::from(OUT_TT_PRECIS),
                u32::from(CLIP_DEFAULT_PRECIS),
                u32::from(ANTIALIASED_QUALITY),
                u32::from(DEFAULT_PITCH),
                face.as_ptr(),
            )
        };
        self.fonts.push(font);
        font
    }

    fn extent(&self, font: HFONT, wide: &[u16]) -> Option<(u32, u32)> {
        let mut size = SIZE { cx: 0, cy: 0 };
        // SAFETY: our context and font; the text lives through the call.
        let ok = unsafe {
            SelectObject(self.dc, font);
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut size)
        };
        (ok != 0 && size.cx > 0 && size.cy > 0).then_some((size.cx as u32, size.cy as u32))
    }

    /// The lines of `text` no wider than `width` pixels.
    fn wrap(&mut self, font: HFONT, text: &str, width: f32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        for word in text.split(' ') {
            let candidate = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
            let wide: Vec<u16> = candidate.encode_utf16().collect();
            let fits = self.extent(font, &wide).is_none_or(|(w, _)| w as f32 <= width);
            if fits || line.is_empty() {
                line = candidate;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_owned();
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
        lines
    }

    /// `text`'s coverage, a byte a pixel, the bitmap's size, and how far
    /// the text advances.
    fn render(&mut self, font: HFONT, text: &str) -> Option<(u32, u32, Vec<u8>, u32)> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let (advance, h) = self.extent(font, &wide)?;
        // Room for overhangs (the last letter's side).
        let w = advance + h / 4 + 2;
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..unsafe { std::mem::zeroed() }
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: a bitmap of our own in our context, read once GDI has
        // drawn into it, then freed.
        unsafe {
            let bitmap = CreateDIBSection(self.dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                return None;
            }
            let old = SelectObject(self.dc, bitmap);
            std::ptr::write_bytes(bits.cast::<u8>(), 0, (w * h * 4) as usize);
            SelectObject(self.dc, font);
            SetBkMode(self.dc, TRANSPARENT as i32);
            SetTextColor(self.dc, 0x00ff_ffff);
            TextOutW(self.dc, 1, 0, wide.as_ptr(), wide.len() as i32);
            GdiFlush();
            let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize);
            let coverage = pixels.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).collect();
            SelectObject(self.dc, old);
            DeleteObject(bitmap);
            Some((w, h, coverage, advance))
        }
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        // SAFETY: our own objects, no longer selected once the context goes.
        unsafe {
            DeleteDC(self.dc);
            for font in &self.fonts {
                DeleteObject(*font);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_has_a_row_and_the_mouse_comes_last() {
        let c = controls::defaults();
        let r = rows(&c);
        assert_eq!(r.len(), c.entries.len() + 1 + 2);
        assert_eq!(r[0], ("GÉNÉRAL", Row::Action(0)));
        assert_eq!(r.iter().filter(|(_, r)| *r == Row::Look).count(), 1);
        assert_eq!(r[r.len() - 1].1, Row::Invert);
        assert!(r.iter().filter(|(g, _)| *g == "MENUS").count() == 2);
    }

    #[test]
    fn sections_follow_one_another_in_one_list() {
        let r = rows(&controls::defaults());
        let items = layout(&r);
        let headings: Vec<&str> = items.iter().filter(|i| i.row.is_none()).map(|i| i.heading).collect();
        assert_eq!(headings.len(), 11);
        assert_eq!((headings[0], headings[1], headings[9], headings[10]), ("GÉNÉRAL", "À PIED", "MENUS", "SOURIS"));
        assert_eq!(items.iter().filter(|i| i.row.is_some()).count(), r.len());
        assert_eq!(items[1].top, HEADING);
        let second = items.iter().position(|i| i.heading == "À PIED").unwrap();
        assert_eq!(items[second].top, items[second - 1].top + ROW + HEADING_GAP);
    }

    #[test]
    fn blending_is_premultiplied() {
        let mut c = Canvas::new(4, 2);
        c.blend(0, 0, [255, 255, 255], 0.5);
        assert_eq!(&c.pixels[..4], &[128, 128, 128, 128]);
        c.blend(0, 0, [0, 0, 0], 1.0);
        assert_eq!(&c.pixels[..4], &[0, 0, 0, 255]);
        assert_eq!(c.device_box([0.0, 0.0, 1920.0, 1080.0]), [0, 0, 4, 2]);
    }
}
