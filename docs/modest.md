# The modest preset (12 GB card, six cores, 16 GB of RAM)

`scripts\play-modest.ps1` starts the title with the switches the fork was
measured with, plus the memory budgets of a smaller card and less RAM. Every
value is filled only if it is not already set, so anything you name yourself
wins; `VICTORY_PRESET=modest16` does the same without the script.

## Where a frame goes

On the 24 GB machine the thread that prepares submissions takes about 42-48 ms
of a frame and the card about 36-41 ms; a frame also writes down 36,000 list
calls, 230 ms of work spread over eight threads. None of that leaves room in
33 ms, so this preset creates no margin: it only removes the walls that memory
puts up on a smaller PC and keeps the gains already measured (the steps of a
submission, the lists translated on our threads, the relay).

## What it sets

| Switch | Why |
|---|---|
| `VICTORY_THIN=1` | list calls are written down, then translated by our threads |
| `VICTORY_JOIN_PARTS=8` | a prepared submission is joined in eight parts |
| `VICTORY_UPLOAD_AHEAD=1` | textures are read, detiled and copies queued ahead by our threads |
| `VICTORY_CARD_STEPS=2` | fills that need bytes still on the card are done on the card |
| `VICTORY_TEXTURE_NO_WAIT=1` | the textures' pass does not wait |
| `VICTORY_RELAY=2` | what shaders wrote comes back beside the write guards |
| `VICTORY_RELAY_COPY=1` | the relay copies instead of handing the work back |
| `VICTORY_JOIN_COPIES=1` | a submission's copies are joined |
| `VICTORY_INDIRECT_WINDOW=1` | indirect calls read a window instead of everything |
| `VICTORY_INDIRECT_BATCH=2` | the clampings of indirect calls' arguments are grouped |
| `VICTORY_MAP_THREADS=1` | pages are not mapped by threads on the side |
| `VICTORY_TITLE_PRIORITIES=0` | the title's thread priorities stay the title's |
| `VICTORY_CARD_AWAKE=1` | the card stays awake |
| `VICTORY_WIDE_BACK=1` | wide returns into the title's memory |
| `VICTORY_CARD_REHASH_RUNS=1` | ranges sent to the card are joined into one pass |
| `VICTORY_SHOW_AFTER=1` | a slot shows a texture only after its upload (else a device loss every ~16 min) |
| `VICTORY_AMBIENT=0.8` | level of the ambient light stand-in, for interiors too dark |
| `VICTORY_PORT_CONSTANTS=1` | the 174 MB constant heap is read by the card where the title writes it |
| `VICTORY_PORT_DESCRIPTORS=1` | descriptor table stores are patched to say which slots were written |
| `VICTORY_PORT_CBV=1` | translated shaders read constant buffers in place (-4.7 ms) |
| `VICTORY_PORT_GUARD=1` | the write guards' lock is shared (-2 ms of waits) |
| `VICTORY_OUTPUT=1920x1080` | the title's output size |

`modest16` (16 GB of RAM, 12 GB of VRAM) adds:

| Switch | Why |
|---|---|
| `VICTORY_RESIDENCY=1` | the host's memory admission, system RAM read once a second |
| `VICTORY_RESIDENCY_LIMITED=1` | a smaller PC's budgets even above 32 GB |
| `VICTORY_WINDOW_KB=256` | 256 KiB windows instead of 4 MiB (803 windows held 3.3 GB for 1.6 GB never asked for) |
| `VICTORY_WINDOW_BUDGET_MB=1536` | ceiling for the copies of loose windows (the Watch and High bands) |
| `VICTORY_MEMORY_CARD_MB=3072` | the most copies per address kept on the card (4096 MB by default, 12 GB of VRAM here) |
| `VICTORY_RIPE_BLOCKS=6` | blocks of the texture pool kept ready (12 by default) |
| `VICTORY_PIPELINE_WORKERS=4` | fewer pipeline workers, leaving one core to the submission thread |

`modest32` (32 GB of RAM) adds the same admission in a looser size:

| Switch | Why |
|---|---|
| `VICTORY_RESIDENCY=1` | the host's memory admission, system RAM read once a second |
| `VICTORY_WINDOW_KB=1024` | 1 MiB windows instead of 4 MiB |
| `VICTORY_WINDOW_BUDGET_MB=3072` | ceiling for the copies of loose windows |
| `VICTORY_MEMORY_CARD_MB=4096` | the most copies per address kept on the card (4096 MB, the default) |
| `VICTORY_RIPE_BLOCKS=8` | blocks of the texture pool kept ready |
| `VICTORY_PIPELINE_WORKERS=6` | fewer pipeline workers, leaving one core to the submission thread |

`modest16-lean` (a six-core CPU, 16 GB of RAM) tightens all of that: one physical
core kept for the thread that submits, 6 threads instead of 8 to translate the
lists, 4 instead of 6 to land and 4 instead of 4 for views, barriers joined, the
finest window grid (64 KiB) with its tails, a 768 MB window ceiling, a 128 MB
snapshot reserve and 256 idle lists kept instead of 512. It also turns on
`VICTORY_HEAP_WAITING_ASIDE` (a bet: the heap thread does what the submitting
thread used to do after the round, unhooks neither lock nor deadline).

## What it does not set

- `--console series-s` is a command-line choice only; the script passes it.
- `VICTORY_RENDER_SCALE` is left alone: the title's own upscaler renders two
  thirds of the output (1280x720 for a 1080p output) and scales it up.
  `VICTORY_RENDER_SCALE=1.0` makes it render 1080p natively, for a PC with the
  room to spare (the constant's other end: see `crates/victory-loader/src/resolution.rs`).
- `VICTORY_UPSCALER=7` (FidelityFX) is left alone: at a scale of 0.5 the title
  crashed (see `resolution.rs`).
- `VICTORY_THIN_THREADS` is 8 by default; `modest16-lean` sets 6, which is what
  six physical cores hold alongside `victory-submit`, `victory-wide` and
  `victory-relay`.

## How to run it

```powershell
cargo build --locked --profile diag -p victory --features diagnostics
scripts\play-modest.ps1 -Exe <path of your copy's executable>
```

The script reads the installed RAM and picks `modest16` up to 20 GiB, else
`modest32`; `-Preset modest` (or `modest16`/`modest32`) chooses explicitly.
Without the script, the same preset applies from the environment:

```powershell
$env:VICTORY_PRESET = 'modest16'
target\diag\victory.exe run <exe> --execute
```

## How to measure

1. Run the same 60 s path twice: once `scripts\play-modest.ps1 -Exe <exe> -Measure`,
   once `scripts\play.ps1 -Exe <exe>`; `-Measure` is for finding where a frame
   goes, not for comparing frame rates: `VICTORY_GPU_TIMING` forces
   `late_stage()` to 0, so it turns off the relay, the early present and the
   lane core. Frame rates are compared with PresentMon alone, on runs started
   without `-Measure`.
   The memory side has its own view: `VICTORY_MEMORY_MAP=1` lists what holds the
   private memory (the lists' allocators, the windows, the upload buffers) every
   frame, and `VICTORY_MEMORY_MAP=8` every eighth. `-Measure` sets that too.
2. In the log, read the lines `the card's time by what ran` and `the card's time
   by command (timing run)`.
3. Record the frame times with PresentMon:
   `presentmon --process_name <exe> --output_file run.csv`, then compare the
   average frame time, the p95 and the 1 % low.
4. Read differences under about 5 % as nothing: scenes are not the same from
   one run to the next.

## What to expect

12 GB of VRAM and 16 GB of RAM are below what this layer asks for: 30-46 GB of
private memory and 10.5 GB of VRAM were measured. On 16 GB the page file will
be used and frame times will be uneven; a steady 30 fps is not promised. Going
to 32 GB of RAM is the change that buys the most.

## Undoing it

Name the variable yourself in the shell, or pass it with `-More`, and the preset
leaves it as it is. `VICTORY_PRESET=none` (or `off`) turns the preset off.
