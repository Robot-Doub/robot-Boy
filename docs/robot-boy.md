# robot-Boy: the machine, the settings and what they measured

robot-Boy is VIctory-7900XTX with the title's own keyboard and mouse, played on
a smaller PC than the 7900 XTX one the fork was measured on. This page says
which PC, with which settings, and what came out, so a run can be repeated as
it was.

## The machine

| | |
|---|---|
| Graphics card | AMD Radeon RX 7700 XT, 12 GB (the log: `vram_mb=12080`) |
| RAM | 16 GB |
| CPU | six cores |
| Title | the retail 1.0.2.1 build, Series S profile (`--console series-s`) |
| Keyboard | AZERTY (the default keys are Z/Q/S/D; keys go by the layout) |

## The settings

```powershell
cargo build --locked --profile diag -p victory --features diagnostics
scripts\robot-boy.ps1 -Exe <path of your copy's executable>
```

`scripts\robot-boy.ps1` starts `scripts\play-modest.ps1 -Lean`, so on 16 GB of
RAM the `modest16-lean` preset of [modest.md](modest.md), with on top:

| Switch | Value | Why |
|---|---|---|
| `VICTORY_KBM_LISTEN` | 1 | the keys and the mouse are the title's own (README, "Keyboard and mouse") |
| `VICTORY_KBM_TAB` | 1 | the Clavier et souris tab in the title's Settings |
| `VICTORY_KEYBOARD_PAD` | 0 | keys no longer drive a stand-in pad |
| `VICTORY_MOUSE_CAPTURE` | 1 | the cursor held and hidden while the camera is the mouse's |
| `VICTORY_FRAME_INTERVAL_MS` | 0 | no frame clock wait |
| `VICTORY_OUTPUT`, `VICTORY_DISPLAY_MODE` | 1920x1080 | 1080p out, drawn at the title's own 2/3 |
| `VICTORY_WINDOWS_BAR_MB` | 4096 | |
| `VICTORY_CARD_BUFFERS_MIN_MB` | 1 | the shaders' writes compared on the card (230 MB to 29 MB compared by the CPU) |
| `VICTORY_PANEL` | 1 | the frame-rate panel (F3) |

Options of the script: `-NoPort` (without the renderer patches),
`-Native1080` (`VICTORY_RENDER_SCALE=1.0`), `-NoCardBuffers`, `-NoPanel`,
`-PadKeys`, `-FreeCursor`, `-ImportedSave` (a `VICTORY_PATCH` byte patch that
lets the title take a save imported from another console), `-Probe` (the input
probe in the log). The log goes to `%LOCALAPPDATA%\victory\robot-boy.log`.

## What it measured (2026-11-27)

The frame-rate line of the log (`victory_gpu::host: N fps, M ms/frame`), every
5 s, median of the lines with more than 300 draws a frame (the world shown;
menus over it count). Six runs of the keyboard and mouse work, playing on foot in the city (the
pause menu's time included):

| Run | Lines | ms a frame | fps | preparing (submitting thread) | copies to the card | copying back | draws a frame |
|---|---|---|---|---|---|---|---|
| 1 | 38 | 86 | 11.7 | 74 ms | 25 ms, 83 MB | 25 ms, 31 MB | 3292 |
| 2 | 7 | 88 | 11.3 | 75 ms | 22 ms, 81 MB | 24 ms, 31 MB | 3505 |
| 3 | 29 | 87 | 11.5 | 73 ms | 26 ms, 81 MB | 25 ms, 29 MB | 2615 |
| 4 | 21 | 102 | 9.8 | 78 ms | 26 ms, 85 MB | 23 ms, 30 MB | 3059 |
| 5 | 10 | 111 | 9.1 | 90 ms | 34 ms, 81 MB | 25 ms, 29 MB | 4759 |
| 6 | 19 | 86 | 11.7 | 76 ms | 27 ms, 77 MB | 22 ms, 29 MB | 3683 |

So about **86-110 ms a frame (9-12 fps)** by the log's medians, most of it on
the submitting thread; while playing, **10-15 fps** is what is seen, never more. Earlier the same day, two runs in different scenes, the first without these
settings and the second with them, gave: preparing 132 to 69 ms, copying back
62 to 21 ms, the write guards' lock waits 75 to 5 ms (`VICTORY_PORT_GUARD`),
descriptor pages read again 123 to 16 a frame (`VICTORY_PORT_DESCRIPTORS`).
The scenes differ, so only the parts the settings act on are compared.

### Why it is slow here: the RAM

| | |
|---|---|
| the port's private memory | 22-23 GB on a 16 GB PC |
| of which in RAM | 3.6-7.0 GB |
| free RAM | 378-673 MB |
| page faults a frame (median) | 10,000-21,000 |
| card memory in use | 8.9-9.0 of 10.6 GB |
| card busy | 12-23 % of a frame |

The rest of the port's memory is in the page file: every copy and every one of
the title's threads waits on the disk. The card waits too; lowering the
picture's quality buys almost nothing, using less memory does. On the 64 GB
machine the same scene runs at about 22 fps ([modest.md](modest.md):
"Going to 32 GB of RAM is the change that buys the most").

Without buying RAM: close what takes RAM beside the title (the script lists
it), and give the page file a fixed size (32 GB, say) on the fastest SSD.

## The keyboard and mouse, tested

Walking with Z/Q/S/D, the camera with the mouse (all four directions), the
start and profile screens with Enter, the cursor hidden in play and shown in menus and on the first screens.
What is not there yet is in the README, "Keyboard and mouse".
