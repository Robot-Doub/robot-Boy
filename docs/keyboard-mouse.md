# Keyboard and mouse: how it works

The title (retail 1.0.2.1) was built for a pad. It still carries a keyboard and
mouse device of its own, mouse axes and a settings tab name for it, but on this
build nothing turns them on: keys reach no one, the mouse's movement is
multiplied by zero, and no binding holds a key. robot-Boy turns them on with a
few small patches at load and a GameInput of ours that feeds them. Nothing goes
through a pretend pad: a key is a key to the title, the mouse is its mouse.

Everything here is about `game_scarlett_master.exe` 1.0.2.1. Offsets are image
offsets (base 0x140000000). Every patch compares the title's bytes first and
leaves a place alone, and says so in the log, when they are not the expected
ones (another build).

## Turning it on

```powershell
scripts\play.ps1 -Exe <path> -More @{VICTORY_KBM_LISTEN='1'; VICTORY_KBM_TAB='1'; VICTORY_KEYBOARD_PAD='0'; VICTORY_MOUSE_CAPTURE='1'}
```

or `scripts\robot-boy.ps1 -Exe <path>` (the settings of [robot-boy.md](robot-boy.md)).

| Switch | Default | What it does |
|---|---|---|
| `VICTORY_KBM_LISTEN` | off | `1`: the keys and the mouse are the title's own (every patch below but the tab's) |
| `VICTORY_KBM_TAB` | off | `1`: the Clavier et souris tab in the title's Settings, before the pad's |
| `VICTORY_KEYBOARD_PAD` | on | `0`: keys no longer drive the stand-in pad (it stays, idle, so the title has a player pad) |
| `VICTORY_MOUSE_CAPTURE` | on | the cursor held and hidden while the camera is the mouse's |
| `VICTORY_MOUSE_NATIVE` | on | `0`: the mouse stays on the stand-in pad's right stick |
| `VICTORY_MOUSE_NATIVE_SCALE` | 0.25 | the mouse's value per count at sensitivity 1 |
| `VICTORY_MOUSE_NATIVE_FLIP_Y` | off | `1`: up and down the other way (on top of the tab's inverted look) |
| `VICTORY_KBM_AS_PAD` | on | `0`: the keyboard and mouse device keeps its own device number (see below; keys then lose their sign) |
| `VICTORY_KBM_KEEP_DEVICES` | on | `0`: binding sets grow their per-entry devices to their whole list |
| `VICTORY_CURSOR_AUTO` | on | `0`: the cursor is always held (except on our page) |
| `VICTORY_CONTROLS` | | another place for `controles.toml` |
| `VICTORY_INPUT_PROBE` | off | `1`: the input probe (see The probe) |
| `VICTORY_INPUT_ANY_FOCUS` | off | `1`: keys are read even without the window's focus (for tests driven from outside) |

## Using it

**The tab.** Settings, Clavier et souris (first tab). Every action of the
title's controls overview, by its sections (general, on foot, aiming, melee,
land and water vehicles, aircraft, bicycle, swimming, parachute), then the
menus' keys, then the mouse's sensitivity and inverted look. Up and down or the
mouse choose a row; Enter or a click waits for the next key or mouse button;
Escape gives up; Delete leaves the action without a key. A key another action
had goes to that action in exchange. The wheel scrolls the page.

**`controles.toml`** beside the port (or `VICTORY_CONTROLS`), written with the
defaults on the first run and at every change in the tab:

```toml
version = 4

[general]
avancer = Z                                 # Avancer
tirer = CLIC_GAUCHE                         # Tirer
...
[souris]
sensibilite = 0.08   # the camera's turn per mouse count (0: the mouse off)
inverser_y = non     # oui: pushing the mouse forward looks down
```

A key is the letter printed on it (the layout's, AZERTY too), `0`-`9`,
`F1`-`F24`, a name (`ESPACE`, `SHIFT`, `CTRL`, `ALT`, `TAB`, `ENTREE`, `RETOUR`,
`ECHAP`, `HAUT`, `BAS`, `GAUCHE`, `DROITE`, `CLIC_GAUCHE`, `CLIC_DROIT`,
`CLIC_MILIEU`, `SOURIS4`, `SOURIS5`, `PAVE_0`...), `VK_xx` (a Windows virtual
key in hex) or `AUCUNE`. The section and action names are the title's French
labels, as the tab shows them.

Defaults: Z/Q/S/D move, mouse looks, left click fires, right click aims,
Space A, Ctrl B, R X, E Y, Tab LB, A RB, Shift L3, C R3, the arrows the cross,
M the map, Escape the pause menu; in menus Enter accepts, Backspace goes back.

**The cursor** is hidden and held at the window's centre while the camera is the
mouse's, shown in menus, on the first screens and on our page.

## What is patched

### 1. The input manager listens to the keyboard and mouse (`input_sites.rs`)

The keyboard and mouse device is a static object (+0x9ab1bc0, table +0x65f2100)
that reads GameInput every frame (+0x5457890) and sends an event per change.
+0x2232bb0 makes the input manager (+0xab77b90) listen to the player's pad
(+0x41c9310) and never to this device. The call at +0x2232c25 goes to a stub
that makes it for the pad, then for the keyboard and mouse device.

### 2. Keys in the bindings (`binding_sites.rs`)

The manager's commands (pointer at +0xab77bd8, 0x160 bytes each; handles by
command number at +0xab7a320) each hold binding sets. +0x1405630 makes a set
from a list `{+4 count, +8 entries of 12 bytes: source, second source (0xf000:
none), kind}` shared by every command on the same pad input. Sources: keys are
Windows virtual keys, mouse buttons 0x1000-0x100b, mouse axes 0x2000 (across)
and 0x2001 (down), pad 0x3000-0x3013 (0x3000 up, 0x3001 right, 0x3002 down,
0x3003 left, 0x3004 Y, 0x3005 B, 0x3006 A, 0x3007 X, 0x3008 LB, 0x3009 LT,
0x300a L3, 0x300b RB, 0x300c RT, 0x300d R3, 0x300e View, 0x300f Menu, 0x3010 LX,
0x3011 LY, 0x3012 RX, 0x3013 RY).

The first 9 bytes of +0x1405630 become a jump to a stub that hands the list to
our editor (`gameinput::listeners::edit_list`) before the set is made. A key is
only heard if it is in the list when the set is made, so this is the only time
to add it. The editor makes a private copy of the list (the title's own
allocator, +0x4d9c140) with, for each key of `controles.toml` whose action
stands on a pad input of the list, an entry `(key, 0xf000, kind of the pad's
entry)`; an axis's two keys go in one entry `(minus key, plus key, kind)`.
The mouse's axes go beside the right stick: 0x2000 beside 0x3012, 0x2001
beside 0x3013.

Three findings make it work:

- **Our entries come first.** A set keeps the last event and value of its
  entries (+0x1441c2690, at set+0x30) only for the first ones, as many as its
  per-entry devices (set+0x2c, the pad's count). Past them a key still sets the
  command off, but with no value of its own: Z and S both gave 1.0, the mouse
  turned the camera one way only.
- **The per-entry devices stay at the pad's count** (`made_with_keys`): grown,
  the command's value records grow too and the menus no longer took a key
  (Enter set the profile screen's command off and nothing moved).
- **The device counts as the pad.** An event's key is `source << 8 | device`
  (the device number from +0x54579f0), and the title acts only on its player's
  device (+0xab778d0 +0x3810: 1, the pad). The device's two calls to
  +0x54579f0, in its axes' writer (+0xa75aad) and its keys' (+0x43a18e4), both
  reached only from its update, become `mov al, 1`.

An axis entry with two keys: the first counts down, the second up
(+0x1441c26d0). The vertical axes' up is the other way, so their pair is given
the other way round (Z forward, S back).

### 3. The mouse's movement (`mouse_sites.rs`)

The device's update writes its mouse axes through +0xa75a50 as `0 * constant`.
At +0x54578ed, `vxorps xmm6; vmulss xmm0, xmm6, [..]` (12 bytes) become
`mov rax, stub; call rax`: the stub asks `gameinput::native_mouse_axes` and
returns across in `xmm0` and down in `xmm6`; at +0x545791f the second multiply
becomes `vmovaps xmm0, xmm6`. The value is the movement since the last frame
(GameInput's mouse position) times the tab's sensitivity times
`VICTORY_MOUSE_NATIVE_SCALE`, 0 while our page is shown. The mouse's buttons
are keys 0x01, 0x02, 0x04, 0x05, 0x06.

### 4. The tab (`settings_tab.rs`, `gameinput/page.rs`, `victory-gpu/src/overlay.rs`)

+0x23a5590 makes the settings menu's tabs through +0x23a5790. The call that
makes the pad's tab (+0x23a55f7) makes ours first, under the hash of the
title's own text `mo_mouse_keyboard_controls` (0x88c15863, "Clavier et
souris" in every language the title has). The title has no page for it: while
the menu (+0x78aef40) shows our tab (menu+0x1234), the page is drawn by us over
the picture (an RGBA layer drawn before each present), with a box that wipes
the title's empty page text under it.

### 5. The pause menu's rows (`gameinput/menus.rs`)

The title says nowhere which row is chosen, it shows it in white. A column of
the presented picture is read back (x 380 at 1080p, y 160-680; a few frames
late), the bright row is the chosen one; to reach the row under the cursor the
pad's cross is pressed up or down on the stand-in pad, then A for a click.

### 6. The cursor (`gameinput/page.rs`, `camera_active`)

In play (cursor held) when MOVE_UD (command 66) and LOOK_LR (6) are active
(+0x115) and the game is not paused; the game's pause is a byte of its timers'
update (+0xabbe2e0, or +0x7446278), which stops game time while the pause menu
is open (story mode). The first screens look like play, so play begins only
after a world loaded once: every command inactive at once, or LOOK_LR's sets
all out of service (the first load).

## The probe

`VICTORY_INPUT_PROBE=1`:

- **F12**: every command with its sets' sources, their owners and states.
- **F9**: the commands in service and active now (a snapshot of where the
  player is).
- **F10, or Z/Q/S/D held, or the mouse moving**: LOOK_LR, LOOK_UD, MOVE_LR and
  MOVE_UD, their entries, per-entry states and values, every 0.3 s.
- Every 0.25 s, which commands changed state, and the game's pause.

Lines worth searching the log for: `native keys: a binding set made with keys`,
`native mouse:`, `keyboard and mouse: its events count as the pad's device`,
`pause menu: seen`, `cursor:`.

Command numbers are indices of the title's table of command name hashes
(+0x6191240, Jenkins one-at-a-time of the names). Most match the names of the
same engine's earlier titles (`INPUT_MOVE_UD`, `INPUT_VEH_ACCELERATE`...);
about 550 of 858 were found that way.

## Not there yet

- **One key per action.** A key is added beside a pad input, so it moves every
  command on that input (Fire on foot and Accelerate in a vehicle share it).
  The set's maker gets the command's handle, so a key can go to the sets of
  chosen commands only; what is missing is the table from the tab's actions to
  the commands, by place (on foot, vehicle, aircraft...), which the commands'
  names give for most of them.
- A key changed in the tab applies to the sets the title makes afterwards.
- The wheel: the device writes its sources 0x1008-0x100b as 0.
- Keyboard icons in place of the pad's, the labels in other languages, the
  mouse in menus other than the pause menu.
- A real pad used at the same time loses its sticks' direction (our entries
  take the places the set keeps values for).

## Taking it into another VIctory fork

The keyboard and mouse are one commit, "Keyboard and mouse as the title's own
input": `git cherry-pick` it, then resolve `host.rs` (the overlay's three
lines in the presenter) and `run.rs` (the patches' calls) if they moved. Outside
VIctory the patches and the findings above still hold for this build, but the
GameInput side (keys, mouse, the overlay) has to be the other project's own.
