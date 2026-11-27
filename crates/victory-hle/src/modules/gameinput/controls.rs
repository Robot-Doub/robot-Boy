//! The player's keys and mouse settings: `controles.toml` (in the folder
//! the port runs from, or `VICTORY_CONTROLS`). One line per action of the
//! title's controls, by section as the title lists them (Settings,
//! Controls, Overview), `action = TOUCHE  # libellé`; then the menus' keys
//! and the mouse. The settings page (`super::page`) changes it while the
//! title runs, and every change is written back at once. Keys are Windows
//! virtual keys, so they go by the layout: AZERTY's Z is the key printed Z.
//!
//! The aim is the title's own keyboard (each action its key). Until it
//! answers keys, the keys drive the stand-in pad ([`pad`]): each action
//! stands on the pad input the title gives it ([`ACTIONS`]), so actions on
//! one input share their key ([`assign`] keeps them so).
//!
//! An older file is read and written again in this format: the second
//! (`TOUCHE = BOUTON` by page section) keeps its keys, the first (native
//! keys only) is kept as `controles.toml.bak` and only its mouse settings
//! are.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, PoisonError, RwLock, RwLockReadGuard};

use super::{A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, RIGHT, RIGHT_SHOULDER, RIGHT_STICK, UP, VIEW, X, Y};

/// The file's format now.
const VERSION: u32 = 4;

/// What a key does on the stand-in pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A pad button (its bit).
    Button(u32),
    /// The left (false) or right (true) trigger.
    Trigger(bool),
    /// Half an axis: 0 LX, 1 LY, 2 RX, 3 RY; its plus side or its minus side.
    Half(u8, bool),
}

/// The buttons by name, and their pad sources in the title's input
/// manager (+0x65efe60's PAD_* codes) for the native keys.
const BUTTONS: [(&str, Target, u32); 16] = [
    ("A", Target::Button(A), 0x3006),
    ("B", Target::Button(B), 0x3005),
    ("X", Target::Button(X), 0x3007),
    ("Y", Target::Button(Y), 0x3004),
    ("LB", Target::Button(LEFT_SHOULDER), 0x3008),
    ("RB", Target::Button(RIGHT_SHOULDER), 0x300b),
    ("LT", Target::Trigger(false), 0x3009),
    ("RT", Target::Trigger(true), 0x300c),
    ("L3", Target::Button(LEFT_STICK), 0x300a),
    ("R3", Target::Button(RIGHT_STICK), 0x300d),
    ("HAUT", Target::Button(UP), 0x3000),
    ("BAS", Target::Button(DOWN), 0x3002),
    ("GAUCHE", Target::Button(LEFT), 0x3003),
    ("DROITE", Target::Button(RIGHT), 0x3001),
    ("MENU", Target::Button(MENU), 0x300f),
    ("VUE", Target::Button(VIEW), 0x300e),
];
const AXES: [&str; 4] = ["LX", "LY", "RX", "RY"];

impl Target {
    pub(crate) fn parse(name: &str) -> Option<Target> {
        let name = name.trim().to_ascii_uppercase();
        if let Some(&(_, target, _)) = BUTTONS.iter().find(|(n, _, _)| *n == name) {
            return Some(target);
        }
        let (axis, sign) = name.split_at_checked(2)?;
        let axis = AXES.iter().position(|a| *a == axis)? as u8;
        match sign {
            "+" => Some(Target::Half(axis, true)),
            "-" => Some(Target::Half(axis, false)),
            _ => None,
        }
    }

    /// Its name in the file and on the page.
    pub(crate) fn name(self) -> String {
        match self {
            Target::Half(axis, plus) => format!("{}{}", AXES[usize::from(axis) & 3], if plus { '+' } else { '-' }),
            _ => BUTTONS.iter().find(|(_, t, _)| *t == self).map_or("?", |(n, _, _)| n).to_owned(),
        }
    }

    /// The pad source of the title's input manager (an axis: its whole axis).
    fn source(self) -> u32 {
        match self {
            Target::Half(axis, _) => 0x3010 + u32::from(axis),
            _ => BUTTONS.iter().find(|(_, t, _)| *t == self).map_or(0, |(_, _, s)| *s),
        }
    }
}

/// The sections: the actions found in several of the title's, then the
/// title's (as it lists them) with their own actions, then the menus':
/// their title and their name in the file.
pub(crate) const SECTIONS: [(&str, &str); 10] = [
    ("GÉNÉRAL", "general"),
    ("À PIED", "a_pied"),
    ("VISÉE", "visee"),
    ("CORPS À CORPS", "corps_a_corps"),
    ("VÉHICULES TERRESTRES ET NAUTIQUES", "vehicules"),
    ("APPAREILS AÉRIENS", "appareils_aeriens"),
    ("VÉLO", "velo"),
    ("NAGE", "nage"),
    ("PARACHUTE", "parachute"),
    ("MENUS", "menus"),
];
/// The section of the actions found in several of the title's.
pub(crate) const GENERAL: usize = 0;
/// The menus' section.
pub(crate) const MENUS: usize = 9;

/// The title's actions (preset "Par défaut", 1.0.2.1), each of its
/// sections' (0 to 7: [`SECTIONS`] from 1) in its order: its label and the
/// pad input it is on. A stick's action is one line per direction.
#[rustfmt::skip]
pub(crate) const ACTIONS: &[(usize, &str, &str)] = &[
    (0, "Carte", "VUE"), (0, "Inventaire", "LB"), (0, "Viser / interagir", "LT"),
    (0, "Application Waink", "HAUT"), (0, "Menu radio", "GAUCHE"), (0, "Navigation rapide", "BAS"),
    (0, "Menu partenaire", "DROITE"), (0, "Courir", "L3"),
    (0, "Avancer", "LY+"), (0, "Reculer", "LY-"), (0, "Aller à gauche", "LX-"), (0, "Aller à droite", "LX+"),
    (0, "Pause", "MENU"), (0, "Se mettre à couvert", "RB"), (0, "Tirer", "RT"), (0, "Interagir", "Y"),
    (0, "Corps à corps", "X"), (0, "Pose relax", "B"), (0, "Sauter / grimper", "A"),
    (0, "Regarder en arrière", "R3"),

    (1, "Carte", "VUE"), (1, "Rengainer", "LB"), (1, "Viser / interagir", "LT"),
    (1, "Zoom avant", "HAUT"), (1, "Changer d'épaule", "GAUCHE"), (1, "Zoom arrière", "BAS"),
    (1, "Déclencher les explosifs", "DROITE"), (1, "Courir", "L3"),
    (1, "Avancer", "LY+"), (1, "Reculer", "LY-"), (1, "Aller à gauche", "LX-"), (1, "Aller à droite", "LX+"),
    (1, "Pause", "MENU"), (1, "Se mettre à couvert", "RB"), (1, "Tirer", "RT"),
    (1, "Changement d'arme rapide", "Y"), (1, "Corps à corps", "X"), (1, "S'accroupir", "B"),
    (1, "Zoom / trajectoire de la grenade", "R3"),

    (2, "Carte", "VUE"), (2, "Verrouiller / se décaler", "LT"),
    (2, "Avancer", "LY+"), (2, "Reculer", "LY-"), (2, "Aller à gauche", "LX-"), (2, "Aller à droite", "LX+"),
    (2, "Pause", "MENU"), (2, "Empoigner", "RT"), (2, "Coup de poing / coup de pied", "X"),
    (2, "Bloquer / esquiver", "A"),

    (3, "Carte", "VUE"), (3, "Rengainer", "LB"), (3, "Freiner / reculer", "LT"),
    (3, "Téléphone", "HAUT"), (3, "Clignotant gauche", "GAUCHE"), (3, "Objectif / mini-carte", "BAS"),
    (3, "Clignotant droite", "DROITE"), (3, "Klaxonner / nitro", "L3"),
    (3, "Tourner à gauche", "LX-"), (3, "Tourner à droite", "LX+"),
    (3, "Pause", "MENU"), (3, "Tirer", "RB"), (3, "Accélérer", "RT"), (3, "Descendre du véhicule", "Y"),
    (3, "Corps à corps", "X"), (3, "Phares", "B"), (3, "Frein à main", "A"),
    (3, "Regarder en arrière", "R3"),

    (4, "Carte", "VUE"), (4, "Rengainer", "LB"), (4, "Décélérer", "LT"),
    (4, "Téléphone", "HAUT"), (4, "Commandes radio", "GAUCHE"), (4, "Objectif / mini-carte", "BAS"),
    (4, "Menu partenaire", "DROITE"), (4, "Train d'atterrissage", "L3"),
    (4, "Piquer", "LY+"), (4, "Cabrer", "LY-"), (4, "Roulis à gauche", "LX-"), (4, "Roulis à droite", "LX+"),
    (4, "Pause", "MENU"), (4, "Tirer", "RB"), (4, "Accélérer", "RT"), (4, "Descendre du véhicule", "Y"),
    (4, "Lacet à gauche", "X"), (4, "Lacet à droite", "B"),
    (4, "Regarder en arrière", "R3"),

    (5, "Carte", "VUE"), (5, "Rengainer", "LB"), (5, "Freiner / reculer", "LT"),
    (5, "Téléphone", "HAUT"), (5, "Objectif / mini-carte", "BAS"), (5, "Menu partenaire", "DROITE"),
    (5, "Sonnette", "L3"),
    (5, "Tourner à gauche", "LX-"), (5, "Tourner à droite", "LX+"),
    (5, "Se pencher en avant", "LY+"), (5, "Se pencher en arrière", "LY-"),
    (5, "Pause", "MENU"), (5, "Tirer", "RB"), (5, "Pédaler / avancer", "RT"), (5, "Descendre", "Y"),
    (5, "Corps à corps", "X"), (5, "Bunny hop", "B"), (5, "Sprinter", "A"),
    (5, "Regarder en arrière", "R3"),

    (6, "Carte", "VUE"), (6, "Rengainer", "LB"), (6, "Viser / se décaler", "LT"),
    (6, "Commandes radio", "GAUCHE"), (6, "Objectif / mini-carte", "BAS"), (6, "Menu partenaire", "DROITE"),
    (6, "Nager plus vite", "L3"),
    (6, "Avancer", "LY+"), (6, "Reculer", "LY-"), (6, "Aller à gauche", "LX-"), (6, "Aller à droite", "LX+"),
    (6, "Pause", "MENU"), (6, "Plonger", "RB"), (6, "Tirer", "RT"), (6, "Corps à corps", "X"),
    (6, "Refaire surface", "A"), (6, "Regarder en arrière", "R3"),

    (7, "Carte", "VUE"), (7, "Rengainer", "LB"), (7, "Freiner à gauche", "LT"),
    (7, "Téléphone", "HAUT"), (7, "Commandes radio", "GAUCHE"), (7, "Objectif / mini-carte", "BAS"),
    (7, "Menu partenaire", "DROITE"),
    (7, "Tourner à gauche", "LX-"), (7, "Tourner à droite", "LX+"),
    (7, "Pause", "MENU"), (7, "Tirer", "RB"), (7, "Freiner à droite", "RT"),
    (7, "Détacher le parachute", "Y"), (7, "Ouvrir le parachute", "A"),
    (7, "Regarder en arrière", "R3"),

    (8, "Valider", "A"), (8, "Retour", "B"),
];

/// Labels the title gives one action differently, or two actions alike.
fn renamed(label: &'static str, target: &str) -> &'static str {
    match (label, target) {
        ("Descendre", "Y") => "Descendre du véhicule",
        ("Tirer", "RB") => "Tirer en véhicule",
        _ => label,
    }
}

/// Each pad input's key by default (the menus' own below).
#[rustfmt::skip]
const DEFAULT_KEYS: [(&str, &str); 20] = [
    ("A", "ESPACE"), ("B", "CTRL"), ("X", "R"), ("Y", "E"), ("LB", "TAB"), ("RB", "A"),
    ("LT", "CLIC_DROIT"), ("RT", "CLIC_GAUCHE"), ("L3", "SHIFT"), ("R3", "C"),
    ("HAUT", "HAUT"), ("GAUCHE", "GAUCHE"), ("BAS", "BAS"), ("DROITE", "DROITE"), ("VUE", "M"), ("MENU", "ECHAP"),
    ("LY+", "Z"), ("LY-", "S"), ("LX-", "Q"), ("LX+", "D"),
];
const MENU_KEYS: [(&str, &str); 2] = [("Valider", "ENTREE"), ("Retour", "RETOUR")];

/// One action of the table.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub(crate) key: Option<u32>,
    pub(crate) target: Target,
    pub(crate) label: String,
    /// Its section ([`SECTIONS`]).
    pub(crate) section: usize,
    /// Its name in the file.
    pub(crate) id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Controls {
    pub(crate) entries: Vec<Entry>,
    /// The right stick's deflection per mouse count in one poll (0: off).
    pub(crate) mouse_gain: f32,
    pub(crate) invert_y: bool,
}

/// The highest mouse sensitivity the page offers.
pub(crate) const GAIN_MAX: f32 = 0.30;

/// A label as a name for the file: lower case, no accents, `_` between
/// words.
fn slug(label: &str) -> String {
    let mut out = String::new();
    for c in label.chars().flat_map(char::to_lowercase) {
        let plain = match c {
            'à' | 'â' | 'ä' => "a",
            'é' | 'è' | 'ê' | 'ë' => "e",
            'î' | 'ï' => "i",
            'ô' | 'ö' => "o",
            'ù' | 'û' | 'ü' => "u",
            'ç' => "c",
            'œ' => "oe",
            c if c.is_ascii_alphanumeric() => {
                out.push(c);
                continue;
            }
            _ => "_",
        };
        if plain == "_" {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
        } else {
            out.push_str(plain);
        }
    }
    out.trim_end_matches('_').to_owned()
}

pub(crate) fn defaults() -> Controls {
    let key_of = |target: &str| DEFAULT_KEYS.iter().find(|(t, _)| *t == target).and_then(|(_, k)| key_code(k));
    // An action in several of the title's sections goes to the general one,
    // once, where it first comes.
    let sections_of = |label: &str, target: &str| {
        let mut found: Vec<usize> = Vec::new();
        for &(s, l, t) in ACTIONS.iter().filter(|a| a.0 < 8) {
            if renamed(l, t) == label && t == target && !found.contains(&s) {
                found.push(s);
            }
        }
        found.len()
    };
    let entry = |section: usize, label: &'static str, target: &str| {
        let key = if section == MENUS { MENU_KEYS.iter().find(|(l, _)| *l == label).and_then(|(_, k)| key_code(k)) } else { key_of(target) };
        Some(Entry { key, target: Target::parse(target)?, label: label.to_owned(), section, id: slug(label) })
    };
    let mut entries: Vec<Entry> = Vec::new();
    for &(_, label, target) in ACTIONS.iter().filter(|a| a.0 < 8) {
        let label = renamed(label, target);
        let input = Target::parse(target);
        if sections_of(label, target) > 1 && !entries.iter().any(|e| e.label == label && Some(e.target) == input) {
            entries.extend(entry(GENERAL, label, target));
        }
    }
    // In the order a player looks for them: moving, fighting, driving,
    // then the phone and the menus.
    const ORDER: [&str; 22] = [
        "Avancer", "Reculer", "Aller à gauche", "Aller à droite", "Courir", "Tourner à gauche", "Tourner à droite",
        "Viser / interagir", "Tirer", "Tirer en véhicule", "Corps à corps", "Se mettre à couvert", "Rengainer",
        "Regarder en arrière", "Accélérer", "Freiner / reculer", "Descendre du véhicule", "Téléphone",
        "Commandes radio", "Objectif / mini-carte", "Menu partenaire", "Carte",
    ];
    entries.sort_by_key(|e| ORDER.iter().position(|l| *l == e.label).unwrap_or(ORDER.len()));
    for &(s, label, target) in ACTIONS.iter() {
        let label = renamed(label, target);
        if s == 8 {
            entries.extend(entry(MENUS, label, target));
        } else if sections_of(label, target) == 1 {
            entries.extend(entry(s + 1, label, target));
        }
    }
    Controls { entries, mouse_gain: 0.08, invert_y: false }
}

/// The actions sharing `at`'s pad input with it (the menus' keys stand
/// alone), itself among them.
pub(crate) fn linked(controls: &Controls, at: usize) -> Vec<usize> {
    let e = &controls.entries[at];
    if e.section == MENUS {
        return vec![at];
    }
    (0..controls.entries.len()).filter(|&j| controls.entries[j].section != MENUS && controls.entries[j].target == e.target).collect()
}

/// `key` on the action `at` (and the actions sharing its pad input, until
/// the title's own keyboard answers); an action that had that key takes
/// `at`'s old one in exchange. The actions that took it.
pub(crate) fn assign(controls: &mut Controls, at: usize, key: Option<u32>) -> Vec<usize> {
    let old = controls.entries[at].key;
    let mine = linked(controls, at);
    let mut exchanged = Vec::new();
    if let Some(k) = key
        && let Some(j) = (0..controls.entries.len()).find(|j| !mine.contains(j) && controls.entries[*j].key == Some(k))
    {
        for o in linked(controls, j) {
            controls.entries[o].key = old;
        }
        exchanged.push(j);
    }
    for i in mine {
        controls.entries[i].key = key;
    }
    exchanged
}

/// The table with every action's key taken from its pad input's (for the
/// second format) or from the first action of its input that has one.
fn by_input(mut controls: Controls, key_of: impl Fn(Target) -> Option<Option<u32>>) -> Controls {
    for e in controls.entries.iter_mut().filter(|e| e.section != MENUS) {
        if let Some(key) = key_of(e.target) {
            e.key = key;
        }
    }
    controls
}

/// Keys with a name of their own: the file's name, then the page's.
#[rustfmt::skip]
const NAMED: [(u32, &str, &str); 39] = [
    (0x01, "CLIC_GAUCHE", "Clic gauche"), (0x02, "CLIC_DROIT", "Clic droit"), (0x04, "CLIC_MILIEU", "Clic milieu"),
    (0x05, "SOURIS4", "Souris 4"), (0x06, "SOURIS5", "Souris 5"),
    (0x08, "RETOUR", "Retour arrière"), (0x09, "TAB", "Tab"), (0x0d, "ENTREE", "Entrée"), (0x13, "PAUSE", "Pause"),
    (0x14, "VERR_MAJ", "Verr. maj"), (0x1b, "ECHAP", "Échap"), (0x20, "ESPACE", "Espace"),
    (0x21, "PAGE_HAUT", "Page préc."), (0x22, "PAGE_BAS", "Page suiv."), (0x23, "FIN", "Fin"), (0x24, "DEBUT", "Début"),
    (0x25, "GAUCHE", "Flèche gauche"), (0x26, "HAUT", "Flèche haut"), (0x27, "DROITE", "Flèche droite"), (0x28, "BAS", "Flèche bas"),
    (0x2d, "INSER", "Inser"), (0x2e, "SUPPR", "Suppr"),
    (0x6a, "PAVE_FOIS", "Pavé *"), (0x6b, "PAVE_PLUS", "Pavé +"), (0x6d, "PAVE_MOINS", "Pavé -"), (0x6e, "PAVE_POINT", "Pavé ."),
    (0x6f, "PAVE_DIVISE", "Pavé /"),
    (0xa0, "SHIFT", "Maj gauche"), (0xa1, "SHIFT_DROIT", "Maj droite"), (0xa2, "CTRL", "Ctrl gauche"), (0xa3, "CTRL_DROIT", "Ctrl droit"),
    (0xa4, "ALT", "Alt"), (0xa5, "ALT_GR", "Alt Gr"), (0x5b, "WINDOWS", "Windows"), (0x5d, "MENU_CONTEXTUEL", "Menu"),
    (0x90, "VERR_NUM", "Verr. num"), (0x91, "ARRET_DEFIL", "Arrêt défil."), (0x2c, "IMPR_ECRAN", "Impr. écran"), (0x0c, "PAVE_5_SANS_VERR", "Pavé 5"),
];

/// A key's code from its name in the file; `Some(None)`: no key (`AUCUNE`).
fn key_name(name: &str) -> Option<Option<u32>> {
    let name = name.trim().to_ascii_uppercase();
    if name == "AUCUNE" || name == "-" {
        return Some(None);
    }
    let bytes = name.as_bytes();
    if bytes.len() == 1 && (bytes[0].is_ascii_uppercase() || bytes[0].is_ascii_digit()) {
        return Some(Some(u32::from(bytes[0])));
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&n)
    {
        return Some(Some(0x6f + n));
    }
    if let Some(n) = name.strip_prefix("PAVE_").and_then(|n| n.parse::<u32>().ok())
        && n <= 9
    {
        return Some(Some(0x60 + n));
    }
    if let Some(hex) = name.strip_prefix("VK_") {
        return u32::from_str_radix(hex, 16).ok().filter(|v| (1..=0xfe).contains(v)).map(Some);
    }
    // The first format's names too.
    let alias = match name.as_str() {
        "SPACE" => "ESPACE",
        "SHIFT_GAUCHE" => "SHIFT",
        "CTRL_GAUCHE" => "CTRL",
        "ENTER" => "ENTREE",
        "BACKSPACE" => "RETOUR",
        "ESC" => "ECHAP",
        other => other,
    };
    NAMED.iter().find(|(_, n, _)| *n == alias).map(|(code, _, _)| Some(*code))
}

fn key_code(name: &str) -> Option<u32> {
    key_name(name).flatten()
}

/// A key's name in the file.
pub(crate) fn file_name(key: Option<u32>) -> String {
    let Some(key) = key else { return "AUCUNE".to_owned() };
    if let Some((_, name, _)) = NAMED.iter().find(|(code, _, _)| *code == key) {
        return (*name).to_owned();
    }
    match key {
        0x30..=0x39 | 0x41..=0x5a => char::from(key as u8).to_string(),
        0x60..=0x69 => format!("PAVE_{}", key - 0x60),
        0x70..=0x87 => format!("F{}", key - 0x6f),
        _ => format!("VK_{key:02X}"),
    }
}

/// A key's name on the page, when it has one of ours (others: the
/// layout's, from Windows).
pub(crate) fn shown_name(key: u32) -> Option<String> {
    if let Some((_, _, name)) = NAMED.iter().find(|(code, _, _)| *code == key) {
        return Some((*name).to_owned());
    }
    match key {
        0x30..=0x39 | 0x41..=0x5a => Some(char::from(key as u8).to_string()),
        0x60..=0x69 => Some(format!("Pavé {}", key - 0x60)),
        0x70..=0x87 => Some(format!("F{}", key - 0x6f)),
        _ => None,
    }
}

/// What a file holds: the table and the format it was in.
pub(crate) fn parse(text: &str, errors: &mut Vec<String>) -> (Controls, u32) {
    let mut out = defaults();
    let mut version = 1;
    let mut section = String::new();
    // The older formats: keys by pad input, and the menus' by input.
    let mut by_input_read: Vec<(Target, Option<u32>)> = Vec::new();
    let mut menus_read: Vec<(Target, Option<u32>)> = Vec::new();
    let mut mouse = (0.08, false);
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((left, right)) = line.split_once('=') else {
            errors.push(format!("ligne {}: pas de = ({raw})", n + 1));
            continue;
        };
        let (left, right) = (left.trim(), right.trim());
        let bad = |errors: &mut Vec<String>, what: &str| errors.push(format!("ligne {}: {what} ({raw})", n + 1));
        if section.is_empty() {
            match (left.eq_ignore_ascii_case("version"), right.parse()) {
                (true, Ok(v)) => version = v,
                _ => bad(errors, "hors des sections"),
            }
            continue;
        }
        if section == "souris" {
            match left.to_ascii_lowercase().as_str() {
                "sensibilite" => match right.parse::<f32>() {
                    Ok(v) if (0.0..=10.0).contains(&v) => mouse.0 = v,
                    _ => bad(errors, "sensibilite entre 0 et 10"),
                },
                "inverser_y" => mouse.1 = matches!(right.to_ascii_lowercase().as_str(), "oui" | "yes" | "1" | "true"),
                _ => bad(errors, "reglage inconnu"),
            }
            continue;
        }
        if version == 3 {
            // The third format (every section's actions, no general one):
            // its keys by pad input, through the actions' names.
            match (out.entries.iter().find(|e| e.id == left.to_ascii_lowercase()), key_name(right)) {
                (Some(e), Some(key)) if !by_input_read.iter().any(|(t, _)| *t == e.target) => by_input_read.push((e.target, key)),
                (Some(_), Some(_)) => {}
                _ => bad(errors, "action ou touche inconnue"),
            }
            continue;
        }
        if version >= 4 {
            let Some(s) = SECTIONS.iter().position(|(_, name)| *name == section) else {
                bad(errors, "section inconnue");
                continue;
            };
            let (Some(at), Some(key)) = (out.entries.iter().position(|e| e.section == s && e.id == left.to_ascii_lowercase()), key_name(right)) else {
                bad(errors, "action ou touche inconnue");
                continue;
            };
            out.entries[at].key = key;
            continue;
        }
        // The second format (`TOUCHE = BOUTON` under a_pied, deplacement,
        // menus) and the first (`[touches]`, an axis as two keys).
        let keys: Vec<Option<Option<u32>>> = left.split_whitespace().map(key_name).collect();
        let axis = AXES.iter().position(|a| a.eq_ignore_ascii_case(right)).map(|a| a as u8);
        let into = if section == "menus" { &mut menus_read } else { &mut by_input_read };
        match (keys.as_slice(), Target::parse(right), axis) {
            ([Some(key)], Some(target), _) => into.push((target, *key)),
            ([Some(Some(minus)), Some(Some(plus))], None, Some(axis)) => {
                into.push((Target::Half(axis, false), Some(*minus)));
                into.push((Target::Half(axis, true), Some(*plus)));
            }
            _ => bad(errors, "touche ou bouton inconnu"),
        }
    }
    if version == 2 || version == 3 {
        out = by_input(out, |t| by_input_read.iter().find(|(r, _)| *r == t).map(|(_, k)| *k));
        for e in out.entries.iter_mut().filter(|e| e.section == MENUS) {
            if let Some((_, key)) = menus_read.iter().find(|(t, _)| *t == e.target) {
                e.key = *key;
            }
        }
    }
    (out_with_mouse(out, mouse), version)
}

fn out_with_mouse(controls: Controls, (mouse_gain, invert_y): (f32, bool)) -> Controls {
    Controls { mouse_gain, invert_y, ..controls }
}

/// The file for `controls`.
pub(crate) fn render(controls: &Controls) -> String {
    let mut text = String::from(
        "# Touches de Victory (GTA6). Modifiables aussi dans le jeu : Parametres > Clavier et souris\n\
         # (chaque changement y est ecrit ici aussitot ; un changement fait ici compte au prochain lancement).\n\
         #\n\
         # Une ligne par action, par section comme dans le jeu : action = TOUCHE  # libelle.\n\
         # TOUCHE : la lettre imprimee sur la touche (A a Z, AZERTY compris), 0 a 9, F1 a F24, ESPACE, SHIFT,\n\
         #   SHIFT_DROIT, CTRL, CTRL_DROIT, ALT, ALT_GR, TAB, ENTREE, RETOUR, ECHAP, HAUT, BAS, GAUCHE, DROITE,\n\
         #   INSER, SUPPR, DEBUT, FIN, PAGE_HAUT, PAGE_BAS, PAVE_0 a PAVE_9, CLIC_GAUCHE, CLIC_DROIT, CLIC_MILIEU,\n\
         #   SOURIS4, SOURIS5, VK_xx (code de touche Windows en hexadecimal), AUCUNE.\n\
         # En attendant le clavier natif du jeu, des actions de sections differentes partagent leur touche\n\
         #   (Tirer a pied et Accelerer en vehicule, par exemple) : changer l'une change les autres.\n",
    );
    text.push_str(&format!("version = {VERSION}\n"));
    for (s, (_, name)) in SECTIONS.iter().enumerate() {
        text.push_str(&format!("\n[{name}]\n"));
        for e in controls.entries.iter().filter(|e| e.section == s) {
            let line = format!("{} = {}", e.id, file_name(e.key));
            text.push_str(&format!("{line:<44}# {}\n", e.label));
        }
    }
    text.push_str(&format!(
        "\n[souris]\nsensibilite = {:.2}   # deviation de la camera par point de souris (0 : souris coupee)\ninverser_y = {}     # oui : pousser la souris vers l'avant regarde vers le bas\n",
        controls.mouse_gain,
        if controls.invert_y { "oui" } else { "non" }
    ));
    text
}

fn path() -> PathBuf {
    std::env::var_os("VICTORY_CONTROLS").map_or_else(|| PathBuf::from("controles.toml"), PathBuf::from)
}

fn write(path: &Path, text: &str) {
    if let Err(e) = std::fs::write(path, text) {
        tracing::warn!(path = %path.display(), error = %e, "controls: the file could not be written");
    }
}

/// The table at start: the file's, made first if there is none, made again
/// from an older format.
fn load() -> Controls {
    if cfg!(test) {
        // Tests leave the files alone.
        return defaults();
    }
    let path = path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        let controls = defaults();
        write(&path, &render(&controls));
        tracing::info!(path = %path.display(), "controls: the file made with the defaults");
        return controls;
    };
    let mut errors = Vec::new();
    let (read, version) = parse(&text, &mut errors);
    for error in &errors {
        tracing::warn!(path = %path.display(), %error, "controls: a line left out");
    }
    let controls = if version < 2 {
        let mut bak = path.clone().into_os_string();
        bak.push(".bak");
        let kept = std::fs::write(&bak, &text).is_ok();
        tracing::info!(path = %path.display(), bak = %Path::new(&bak).display(), kept, "controls: the first format, kept beside, made again with the defaults");
        Controls { mouse_gain: read.mouse_gain, invert_y: read.invert_y, ..defaults() }
    } else {
        // Actions of one pad input with different keys (edited by hand):
        // the first one's for all.
        let first = read.clone();
        by_input(read, |t| first.entries.iter().find(|e| e.section != MENUS && e.target == t).map(|e| e.key))
    };
    let now = render(&controls);
    if now != text {
        write(&path, &now);
        tracing::info!(path = %path.display(), version, "controls: written again in this format");
    }
    tracing::info!(path = %path.display(), actions = controls.entries.len(), mouse = controls.mouse_gain, invert_y = controls.invert_y, "controls: read");
    controls
}

static LIVE: LazyLock<RwLock<Controls>> = LazyLock::new(|| RwLock::new(load()));

/// The table now.
pub(crate) fn get() -> RwLockReadGuard<'static, Controls> {
    LIVE.read().unwrap_or_else(PoisonError::into_inner)
}

/// Changes the table, then writes the file.
pub(crate) fn change(f: impl FnOnce(&mut Controls)) {
    let text = {
        let mut live = LIVE.write().unwrap_or_else(PoisonError::into_inner);
        let before = live.clone();
        f(&mut live);
        if *live == before {
            return;
        }
        render(&live)
    };
    if !cfg!(test) {
        write(&path(), &text);
    }
}

/// What the keys held make of the stand-in pad: every key's input, the
/// halves of an axis summed (actions sharing an input count once).
pub(super) fn pad(held: &[u32]) -> super::PadState {
    let controls = get();
    let mut pad = super::PadState::default();
    let mut halves: Vec<Target> = Vec::new();
    for e in controls.entries.iter().filter(|e| e.key.is_some_and(|k| held.contains(&k))) {
        match e.target {
            Target::Button(bit) => pad.buttons |= bit,
            Target::Trigger(false) => pad.left_trigger = 1.0,
            Target::Trigger(true) => pad.right_trigger = 1.0,
            half @ Target::Half(..) if !halves.contains(&half) => halves.push(half),
            Target::Half(..) => {}
        }
    }
    let mut axes = [0.0f32; 4];
    for half in halves {
        if let Target::Half(axis, plus) = half {
            axes[usize::from(axis) & 3] += if plus { 1.0 } else { -1.0 };
        }
    }
    (pad.left_x, pad.left_y, pad.right_x, pad.right_y) = (axes[0], axes[1], axes[2], axes[3]);
    pad
}

/// A key beside a pad source of the title's input manager (an axis: the
/// minus key, then the plus one), for the native keys (`super::listeners`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Binding {
    pub(crate) pad: u32,
    pub(crate) key: u32,
    pub(crate) second: Option<u32>,
    pub(crate) what: String,
}

/// The table as the native keys take it: keyboard keys only, by pad input
/// once, an axis's halves paired.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn bindings() -> Vec<Binding> {
    let controls = get();
    let mut seen: Vec<(Target, u32)> = Vec::new();
    for e in controls.entries.iter() {
        if let Some(key) = e.key.filter(|&k| k >= 0x08 || matches!(k, 0x01 | 0x02 | 0x04 | 0x05 | 0x06))
            && !seen.contains(&(e.target, key))
        {
            seen.push((e.target, key));
        }
    }
    let mut out = Vec::new();
    for &(target, key) in &seen {
        match target {
            Target::Half(axis, true) => {
                if let Some(&(_, minus)) = seen.iter().find(|(t, _)| *t == Target::Half(axis, false)) {
                    out.push(Binding { pad: target.source(), key: minus, second: Some(key), what: format!("{} {} = {}", file_name(Some(minus)), file_name(Some(key)), AXES[usize::from(axis) & 3]) });
                }
            }
            Target::Half(_, false) => {}
            _ => out.push(Binding { pad: target.source(), key, second: None, what: format!("{} = {}", file_name(Some(key)), target.name()) }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_found_twice_are_general_once() {
        let d = defaults();
        let in_section = |s: usize| d.entries.iter().filter(|e| e.section == s).map(|e| e.label.as_str()).collect::<Vec<_>>();
        let general = in_section(GENERAL);
        for label in ["Carte", "Pause", "Tirer", "Tirer en véhicule", "Rengainer", "Avancer", "Regarder en arrière", "Descendre du véhicule"] {
            assert_eq!(general.iter().filter(|l| **l == label).count(), 1, "{label}");
        }
        assert_eq!(in_section(1), ["Inventaire", "Application Waink", "Menu radio", "Navigation rapide", "Interagir", "Pose relax", "Sauter / grimper"]);
        assert!(!in_section(6).contains(&"Descendre"));
        for s in 1..=8 {
            assert!(!in_section(s).is_empty(), "{}", SECTIONS[s].0);
            assert!(in_section(s).iter().all(|l| !general.contains(l)), "{}", SECTIONS[s].0);
        }
        assert_eq!(in_section(MENUS), ["Valider", "Retour"]);
    }

    #[test]
    fn the_third_format_keeps_its_keys() {
        let old = "version = 3\n[a_pied]\ntirer = SUPPR\nsauter_grimper = F\n[vehicules]\nphares = P\n";
        let mut errors = Vec::new();
        let (c, version) = parse(old, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(version, 3);
        let key = |s: usize, l: &str| c.entries.iter().find(|e| e.section == s && e.label == l).unwrap().key;
        assert_eq!((key(GENERAL, "Tirer"), key(1, "Sauter / grimper"), key(4, "Phares")), (Some(0x2e), Some(u32::from(b'F')), Some(u32::from(b'P'))));
    }

    #[test]
    fn the_defaults_go_round_the_file() {
        let d = defaults();
        let mut errors = Vec::new();
        let (back, version) = parse(&render(&d), &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(version, VERSION);
        assert_eq!(back, d);
    }

    #[test]
    fn names_in_a_section_differ() {
        let d = defaults();
        for (i, a) in d.entries.iter().enumerate() {
            assert!(!a.id.is_empty() && a.id.is_ascii(), "{}", a.label);
            assert!(d.entries[..i].iter().all(|b| b.section != a.section || b.id != a.id), "{}", a.id);
        }
        assert_eq!(slug("Changer d'épaule"), "changer_d_epaule");
        assert_eq!(slug("Coup de poing / coup de pied"), "coup_de_poing_coup_de_pied");
    }

    #[test]
    fn an_action_changes_with_those_on_its_input_and_exchanges() {
        let mut c = defaults();
        let at = |c: &Controls, s: usize, l: &str| c.entries.iter().position(|e| e.section == s && e.label == l).unwrap();
        let (fire, accelerate, jump) = (at(&c, GENERAL, "Tirer"), at(&c, GENERAL, "Accélérer"), at(&c, 1, "Sauter / grimper"));
        let exchanged = assign(&mut c, fire, Some(0x20));
        assert_eq!(c.entries[accelerate].key, Some(0x20));
        // Space was jumping's: it takes the left click, with every action of its input.
        assert_eq!(c.entries[jump].key, Some(0x01));
        assert_eq!(c.entries[at(&c, 4, "Frein à main")].key, Some(0x01));
        assert_eq!(exchanged.len(), 1);
        // The menus' Enter is left alone.
        assert_eq!(c.entries[at(&c, MENUS, "Valider")].key, Some(0x0d));
    }

    #[test]
    fn the_second_format_keeps_its_keys() {
        let old = "version = 2\n[a_pied]\nF = Y  # Interagir\nESPACE = A\n[deplacement]\nW = LY+\n[menus]\nENTREE = A  # Valider\nSUPPR = B\n[souris]\nsensibilite = 0.12\n";
        let mut errors = Vec::new();
        let (c, version) = parse(old, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(version, 2);
        let key = |s: usize, l: &str| c.entries.iter().find(|e| e.section == s && e.label == l).unwrap().key;
        assert_eq!(key(1, "Interagir"), Some(u32::from(b'F')));
        assert_eq!(key(GENERAL, "Descendre du véhicule"), Some(u32::from(b'F')));
        assert_eq!(key(GENERAL, "Avancer"), Some(u32::from(b'W')));
        assert_eq!(key(1, "Pose relax"), Some(0xa2));
        assert_eq!(key(MENUS, "Retour"), Some(0x2e));
        assert_eq!(c.mouse_gain, 0.12);
    }

    #[test]
    fn the_first_format_reads_its_mouse() {
        let old = "[touches]\nESPACE = A        # sauter\nQ D = LX\nZZZ = A\n\n[souris]\nsensibilite = 0.12\ninverser_y = oui\n";
        let mut errors = Vec::new();
        let (c, version) = parse(old, &mut errors);
        assert_eq!(version, 1);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!((c.mouse_gain, c.invert_y), (0.12, true));
    }

    #[test]
    fn names_go_both_ways() {
        for key in 1..=0xfe {
            let name = file_name(Some(key));
            assert_eq!(key_name(&name), Some(Some(key)), "{name}");
        }
        assert_eq!(key_name("aucune"), Some(None));
        assert_eq!(key_name("VK_DE"), Some(Some(0xde)));
        assert_eq!(key_name("VK_FF"), None);
        assert_eq!(Target::parse("ly+"), Some(Target::Half(1, true)));
        assert_eq!(Target::parse("LZ+"), None);
        assert_eq!(Target::Half(2, false).name(), "RX-");
    }

    #[test]
    fn the_pad_follows_the_table() {
        let pad = pad(&[u32::from(b'Z'), 0x20, 0x02, u32::from(b'Q'), u32::from(b'D')]);
        assert_eq!(pad.buttons, A);
        assert_eq!((pad.left_y, pad.left_x, pad.left_trigger), (1.0, 0.0, 1.0));
    }

    #[test]
    fn native_bindings_pair_the_axes_and_leave_the_mouse() {
        let b = bindings();
        assert!(b.iter().any(|b| b.pad == 0x3006 && b.key == 0x20));
        assert!(b.iter().any(|b| b.pad == 0x3011 && b.key == u32::from(b'S') && b.second == Some(u32::from(b'Z'))));
        assert!(b.iter().all(|b| b.key >= 0x08 || matches!(b.key, 0x01 | 0x02 | 0x04 | 0x05 | 0x06)));
    }
}
