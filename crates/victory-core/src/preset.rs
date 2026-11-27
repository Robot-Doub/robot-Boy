//! Named sets of switch defaults, so a small PC is not asked to type twenty.
//!
//! A preset fills `VICTORY_*` variables the user has not set: what the user
//! sets (on the command line, in the shell, or from the launcher) always wins,
//! so every value here can be undone by naming it explicitly. The values are
//! the ones measured on this fork's machine (`docs/findings.md`) plus the
//! memory budgets of a smaller card and less RAM; `docs/modest.md` says what
//! each one is for.
//!
//! `preset::apply` must run before anything reads a switch: at the top of
//! `main`, before any other thread exists.

/// The presets `apply` knows.
pub const NAMES: &[&str] = &["modest", "modest16", "modest32", "modest16-lean"];

/// What every preset sets: the switches measured on this fork's machine.
const MODEST: &[(&str, &str)] = &[
    // List calls are written down and translated by threads of ours.
    ("VICTORY_THIN", "1"),
    // A prepared submission is joined in eight parts.
    ("VICTORY_JOIN_PARTS", "8"),
    // Textures are read, detiled and copies queued ahead by our threads.
    ("VICTORY_UPLOAD_AHEAD", "1"),
    // Fills that need bytes still on the card are done on the card.
    ("VICTORY_CARD_STEPS", "2"),
    // The textures' pass does not wait.
    ("VICTORY_TEXTURE_NO_WAIT", "1"),
    // What shaders wrote comes back beside the write guards.
    ("VICTORY_RELAY", "2"),
    // The relay copies instead of handing the work back.
    ("VICTORY_RELAY_COPY", "1"),
    // A submission's copies are joined.
    ("VICTORY_JOIN_COPIES", "1"),
    // Indirect calls read a window instead of everything.
    ("VICTORY_INDIRECT_WINDOW", "1"),
    // The clampings of indirect calls' arguments are grouped.
    ("VICTORY_INDIRECT_BATCH", "2"),
    // Pages are not mapped by threads on the side (it made frames longer).
    ("VICTORY_MAP_THREADS", "1"),
    // The title's thread priorities stay the title's.
    ("VICTORY_TITLE_PRIORITIES", "0"),
    // The card stays awake.
    ("VICTORY_CARD_AWAKE", "1"),
    // Wide returns into the title's memory.
    ("VICTORY_WIDE_BACK", "1"),
    // Ranges sent to the card are joined into one pass.
    ("VICTORY_CARD_REHASH_RUNS", "1"),
    // A slot shows a texture only after its upload (else a device loss every ~16 min).
    ("VICTORY_SHOW_AFTER", "1"),
    // Level of the ambient light stand-in, for interiors too dark without rays.
    ("VICTORY_AMBIENT", "0.8"),
    // The 174 MB constant heap is read by the card where the title writes it.
    ("VICTORY_PORT_CONSTANTS", "1"),
    // Descriptor table stores are patched to say which slots were written.
    ("VICTORY_PORT_DESCRIPTORS", "1"),
    // Translated shaders read constant buffers in place (-4.7 ms).
    ("VICTORY_PORT_CBV", "1"),
    // The write guards' lock is shared (-2 ms of waits).
    ("VICTORY_PORT_GUARD", "1"),
    // The title's output size.
    ("VICTORY_OUTPUT", "1920x1080"),
];

/// Sets `key` in `entries`, replacing a value of the same name (a lean preset
/// tightens what a looser one sets).
fn put(entries: &mut Vec<(&'static str, &'static str)>, key: &'static str, value: &'static str) {
    match entries.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => entries.push((key, value)),
    }
}

/// The pairs of one preset, in the order they should be applied.
fn table(name: &str) -> Option<Vec<(&'static str, &'static str)>> {
    let mut entries = MODEST.to_vec();
    match name {
        "modest" => {}
        "modest16" | "modest16-lean" => {
            entries.extend([
                // The host's memory admission, with system RAM read once a second.
                ("VICTORY_RESIDENCY", "1"),
                // A smaller PC's budgets even above 32 GB.
                ("VICTORY_RESIDENCY_LIMITED", "1"),
                // 256 KiB windows instead of 4 MiB (803 windows held 3.3 GB for 1.6 GB never asked for).
                ("VICTORY_WINDOW_KB", "256"),
                // Ceiling for the copies of loose windows (the Watch and High bands).
                ("VICTORY_WINDOW_BUDGET_MB", "1536"),
                // The most copies per address kept on the card (4096 MB by default, 12 GB of VRAM here).
                ("VICTORY_MEMORY_CARD_MB", "3072"),
                // Blocks of the texture pool kept ready (12 by default).
                ("VICTORY_RIPE_BLOCKS", "6"),
                // Fewer pipeline workers, leaving one core to the submission thread.
                ("VICTORY_PIPELINE_WORKERS", "4"),
            ]);
            if name == "modest16-lean" {
                // The finest grid there is (803 windows of 4 MiB held 3.3 GB for 1.6 GB only asked for).
                put(&mut entries, "VICTORY_WINDOW_KB", "64");
                // Only the High band is capped, at half of it (384 MiB in all); an evicted copy is remade on the next read.
                put(&mut entries, "VICTORY_WINDOW_BUDGET_MB", "768");
                // Fewer blocks of textures kept ready (VRAM, not RAM).
                put(&mut entries, "VICTORY_RIPE_BLOCKS", "4");
                // On six cores three pipeline workers are enough; `warm` makes them ahead anyway.
                put(&mut entries, "VICTORY_PIPELINE_WORKERS", "3");
                // The submitting thread keeps a physical core (both its SMT threads) to itself; a no-op on homogeneous cores, the only scheduling lever on a 5600X.
                entries.push(("VICTORY_LANE_CORE", "1"));
                // Eight translating threads on six physical cores stole the cores `victory-submit`, `victory-wide` and `victory-relay` run on (27 runnable threads for 12 logical CPUs).
                entries.push(("VICTORY_THIN_THREADS", "6"));
                // Same reason, secondary pools.
                entries.push(("VICTORY_UNDER_THREADS", "4"));
                // Same reason.
                entries.push(("VICTORY_VIEW_THREADS", "4"));
                // A submission's barriers are joined (2.4 ms of a 79.5 ms frame, run replay5).
                entries.push(("VICTORY_JOIN_BARRIERS", "1"));
                // Windows of the asks without a length follow the fine grid too (513 windows were 2,052 MB, run 65).
                entries.push(("VICTORY_WINDOW_TAILS", "1"));
                // The snapshot reserve (512 MiB by default).
                entries.push(("VICTORY_SNAPSHOT_KEEP_MB", "128"));
                // Idle host lists kept (512 by default, 0.68 MiB each).
                entries.push(("VICTORY_IDLE_LISTS", "256"));
            }
        }
        "modest32" => entries.extend([
            // The host's memory admission, with system RAM read once a second.
            ("VICTORY_RESIDENCY", "1"),
            // 1 MiB windows instead of 4 MiB.
            ("VICTORY_WINDOW_KB", "1024"),
            // Ceiling for the copies of loose windows (the Watch and High bands).
            ("VICTORY_WINDOW_BUDGET_MB", "3072"),
            // The most copies per address kept on the card (4096 MB by default).
            ("VICTORY_MEMORY_CARD_MB", "4096"),
            // Blocks of the texture pool kept ready (12 by default).
            ("VICTORY_RIPE_BLOCKS", "8"),
            // Fewer pipeline workers, leaving one core to the submission thread.
            ("VICTORY_PIPELINE_WORKERS", "6"),
        ]),
        _ => return None,
    }
    Some(entries)
}

/// Fills the `VICTORY_*` switches of a named preset that are not set yet.
///
/// `requested` is the command line's `--preset`; without it, `VICTORY_PRESET`
/// is read. An empty name, `none` and `off` do nothing, and so does an unknown
/// name, after saying which ones exist.
///
/// Called once, at the top of `main`; every set switch of the user's wins.
pub fn apply(requested: Option<&str>) {
    let name = requested
        .map(str::to_owned)
        .or_else(|| std::env::var("VICTORY_PRESET").ok())
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if name.is_empty() || name == "none" || name == "off" {
        return;
    }
    let Some(entries) = table(&name) else {
        eprintln!(
            "VIctory: preset {name}: unknown; known presets are {}",
            NAMES.join(", ")
        );
        return;
    };
    let mut set = 0;
    let mut kept = Vec::new();
    for (key, value) in entries {
        if std::env::var_os(key).is_none() {
            // SAFETY: called once, at the very top of `main` (after `Cli::parse`, whose only
            // work is reading the process's arguments, before any other thread is started and
            // before any module reads its switch), so nothing else can be reading or writing
            // the environment at the same time.
            unsafe { std::env::set_var(key, value) };
            set += 1;
        } else {
            kept.push(key);
        }
    }
    let suffix = if kept.is_empty() {
        String::new()
    } else {
        format!(" ({})", kept.join(", "))
    };
    eprintln!(
        "VIctory: preset {name}: {set} set, {} left as they were{suffix}",
        kept.len()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_preset_has_unique_non_empty_entries() {
        for &name in NAMES {
            let entries = table(name).expect("a name in NAMES has a table");
            let mut seen = HashSet::new();
            for (key, value) in entries {
                assert!(key.starts_with("VICTORY_"), "{name}: {key}");
                assert!(!value.is_empty(), "{name}: {key} has no value");
                assert!(seen.insert(key), "{name}: {key} twice");
            }
        }
    }

    #[test]
    fn modest16_and_modest32_start_with_modest() {
        for name in ["modest16", "modest32"] {
            let entries = table(name).unwrap();
            assert_eq!(&entries[..MODEST.len()], MODEST, "{name}");
        }
    }

    #[test]
    fn lean_starts_with_modest16() {
        let full = table("modest16").unwrap();
        let lean = table("modest16-lean").unwrap();
        // The four values a lean preset rewrites with `put`.
        let tightened = [
            "VICTORY_WINDOW_KB",
            "VICTORY_WINDOW_BUDGET_MB",
            "VICTORY_RIPE_BLOCKS",
            "VICTORY_PIPELINE_WORKERS",
        ];
        for (key, value) in full {
            let found = lean.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
            if tightened.contains(&key) {
                assert!(found.is_some(), "modest16-lean: {key} missing");
            } else {
                assert_eq!(found, Some(value), "modest16-lean: {key}");
            }
        }
        let mut seen = HashSet::new();
        for (key, _) in lean {
            assert!(seen.insert(key), "modest16-lean: {key} twice");
        }
    }

    #[test]
    fn known_names_match_the_table() {
        for &name in NAMES {
            assert!(table(name).is_some(), "{name}");
        }
        assert!(table("large").is_none());
    }

    #[test]
    fn none_does_nothing() {
        // `apply(Some("none"))` returns before touching the environment, and a
        // test that checked that by reading variables would be at the mercy of
        // the other tests running at the same time. What can be checked purely
        // is that none of the names meaning "no preset" has a table.
        for name in ["", "none", "off"] {
            assert!(table(name.trim()).is_none(), "{name:?}");
        }
    }
}
