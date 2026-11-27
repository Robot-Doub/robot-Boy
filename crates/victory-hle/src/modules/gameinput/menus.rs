//! The mouse on the title's pause menu (Map, Game, Store, Help, Photo
//! studio, Settings): the row under the cursor is chosen, a click picks it.
//! The title says nowhere which row is chosen; it shows it, white on the
//! left of the row: a column of the picture is read back
//! ([`victory_gpu::overlay::sample_column`]) and the chosen row is the
//! bright one. To reach the row under the cursor, the pad's cross is
//! pressed up or down as many times as needed, then A for a click, on the
//! stand-in pad ([`SYNTHETIC`]). Only while the title is in a menu, our
//! settings page is not shown, and the column looks like that menu (one
//! bright row of six, dark above and below); clicks there are the menu's.

use std::sync::atomic::Ordering;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::{A, DOWN, MouseState, SYNTHETIC, UP};

/// The menu's rows (1080p units): their centres' height, half their
/// height, their left and right; where the column is read (right of the
/// labels, inside the chosen row's white), and from where to where (a row
/// of margin above and below).
const CENTRES: [f32; 6] = [241.0, 311.0, 380.0, 450.0, 520.0, 590.0];
const HALF: f32 = 30.0;
const LEFT: f32 = 30.0;
const RIGHT: f32 = 510.0;
const COLUMN_X: f32 = 380.0;
const COLUMN_TOP: f32 = 160.0;
const COLUMN_BOTTOM: f32 = 680.0;
/// Brighter than this: the chosen row's white; darker: the panel.
const BRIGHT: u8 = 120;
const DARK: u8 = 80;

/// A press of the cross or of A, held this long, then this long released.
const PRESS: Duration = Duration::from_millis(50);
const GAP: Duration = Duration::from_millis(60);
/// After the presses, the picture takes this long to show the new choice.
const SETTLE: Duration = Duration::from_millis(250);

struct Menu {
    /// Presses still to make, the one held and until when, the time before
    /// the next.
    queue: Vec<u32>,
    held: Option<Instant>,
    next: Option<Instant>,
    /// The row wanted (under the cursor), whether it is to be picked, and
    /// the cursor's last place.
    wanted: Option<(usize, bool)>,
    pointer: Option<(f32, f32)>,
    left_down: bool,
    seen: bool,
}

static MENU: Mutex<Menu> = Mutex::new(Menu { queue: Vec::new(), held: None, next: None, wanted: None, pointer: None, left_down: false, seen: false });

/// The 1080p picture's units in pixels of the presented buffers.
fn device((width, height): (u32, u32), x: f32, y: f32) -> (u32, u32) {
    let scale = (width as f32 / 1920.0).min(height as f32 / 1080.0);
    let (left, top) = ((width as f32 - 1920.0 * scale) / 2.0, (height as f32 - 1080.0 * scale) / 2.0);
    ((left + x * scale).round().max(0.0) as u32, (top + y * scale).round().max(0.0) as u32)
}

/// The chosen row in the column read back, when it looks like the menu.
fn chosen(size: (u32, u32), column: &[u8]) -> Option<usize> {
    let (_, top) = device(size, COLUMN_X, COLUMN_TOP);
    let at = |y: f32| {
        let (_, row) = device(size, COLUMN_X, y);
        let row = row.checked_sub(top)? as usize;
        // The darkest of three pixels: a stray bright line counts for none.
        let around = column.get(row.saturating_sub(4)..(row + 5).min(column.len()))?;
        around.iter().copied().min()
    };
    let rows: Vec<u8> = CENTRES.iter().map(|&c| at(c)).collect::<Option<_>>()?;
    let bright: Vec<usize> = (0..rows.len()).filter(|&r| rows[r] > BRIGHT).collect();
    let dark = rows.iter().filter(|&&v| v < DARK).count();
    let outside = [at(COLUMN_TOP + 10.0)?, at(COLUMN_BOTTOM - 10.0)?];
    (bright.len() == 1 && dark == rows.len() - 1 && outside.iter().all(|&v| v < DARK)).then(|| bright[0])
}

/// Each poll: the column asked for while the title is in a menu, the row
/// under the cursor chosen and picked by presses of the stand-in pad.
/// `in_menu`: the title shows a menu and our page is not shown; `pointer`:
/// the cursor in 1080p units.
pub(super) fn filter(in_menu: bool, pointer: Option<(f32, f32)>, mouse: &mut Option<MouseState>) {
    let mut menu = MENU.lock().unwrap_or_else(PoisonError::into_inner);
    let size = victory_gpu::overlay::presented_size();
    if !in_menu {
        if menu.seen || menu.held.is_some() {
            victory_gpu::overlay::sample_column(None);
            SYNTHETIC.store(0, Ordering::Relaxed);
            *menu = Menu { queue: Vec::new(), held: None, next: None, wanted: None, pointer: None, left_down: false, seen: false };
        }
        return;
    }
    let (x, top) = device(size, COLUMN_X, COLUMN_TOP);
    let (_, bottom) = device(size, COLUMN_X, COLUMN_BOTTOM);
    victory_gpu::overlay::sample_column(Some((x, top, bottom)));
    let now = Instant::now();
    // The press held goes on, or is let go.
    if let Some(until) = menu.held {
        if now < until {
            return;
        }
        SYNTHETIC.store(0, Ordering::Relaxed);
        menu.held = None;
        menu.next = Some(now + if menu.queue.is_empty() { SETTLE } else { GAP });
    }
    let Some((_, column)) = victory_gpu::overlay::sampled() else { return };
    let Some(selected) = chosen(size, &column) else {
        if menu.seen {
            tracing::info!("pause menu: no longer seen");
        }
        menu.seen = false;
        return;
    };
    if !menu.seen {
        tracing::info!(selected, "pause menu: seen, its rows are clicked");
        menu.seen = true;
    }
    // The cursor: a row under it that moved or clicked is the one wanted.
    let left = mouse.is_some_and(|m| m.buttons & 0x1 != 0);
    let clicked = left && !menu.left_down;
    menu.left_down = left;
    if let Some(m) = mouse.as_mut() {
        // Clicks over the menu are the menu's (no shot behind it).
        m.buttons = 0;
    }
    if let Some((px, py)) = pointer {
        let moved = menu.pointer.is_none_or(|(ox, oy)| (ox - px).abs() + (oy - py).abs() > 0.5);
        menu.pointer = Some((px, py));
        let row = (LEFT..RIGHT).contains(&px).then(|| CENTRES.iter().position(|&c| (py - c).abs() <= HALF)).flatten();
        if let Some(row) = row
            && (moved || clicked)
        {
            let pick = clicked || menu.wanted.is_some_and(|(r, p)| r == row && p);
            menu.wanted = Some((row, pick));
        }
    }
    if menu.next.is_some_and(|t| now < t) {
        return;
    }
    menu.next = None;
    if menu.queue.is_empty() {
        let Some((row, pick)) = menu.wanted else { return };
        if row == selected {
            menu.wanted = None;
            if pick {
                menu.queue.push(A);
            }
        } else {
            let (button, count) = if row > selected { (DOWN, row - selected) } else { (UP, selected - row) };
            menu.queue.extend(std::iter::repeat_n(button, count));
        }
    }
    if !menu.queue.is_empty() {
        let button = menu.queue.remove(0);
        SYNTHETIC.store(button, Ordering::Relaxed);
        menu.held = Some(now + PRESS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(selected: usize) -> Vec<u8> {
        let size = (1920, 1080);
        let (_, top) = device(size, COLUMN_X, COLUMN_TOP);
        let (_, bottom) = device(size, COLUMN_X, COLUMN_BOTTOM);
        let mut c = vec![30u8; (bottom - top) as usize];
        let (_, y) = device(size, COLUMN_X, CENTRES[selected] - HALF);
        for v in &mut c[(y - top) as usize..(y - top) as usize + 58] {
            *v = 200;
        }
        c
    }

    #[test]
    fn the_bright_row_is_the_chosen_one() {
        for s in 0..6 {
            assert_eq!(chosen((1920, 1080), &column(s)), Some(s));
        }
        assert_eq!(chosen((1920, 1080), &vec![30; 520]), None);
        assert_eq!(chosen((1920, 1080), &vec![200; 520]), None);
    }
}
