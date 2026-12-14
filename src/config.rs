//! Saved settings, automatic device selection and presets.
use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::engine::*;
use crate::eq::{Band, BANDS, DEFAULT_BANDS};

pub const SLOTS: usize = INPUTS + OUTPUTS;

/// The state of the mixer that the user saved under their own name.
///
/// A file written by version 0.3 keeps only the routing: the other fields are
/// then absent, and the preset does not touch them.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct Preset {
    pub name: String,
    pub routes: Routes,
    #[serde(default)]
    pub devices: Option<[Option<String>; SLOTS]>,
    #[serde(default)]
    pub gain_db: Option<[f32; SLOTS]>,
    #[serde(default)]
    pub muted: Option<[bool; SLOTS]>,
    #[serde(default)]
    pub pan: Option<[f32; SLOTS]>,
    #[serde(default)]
    pub solo: Option<[bool; SLOTS]>,
    #[serde(default)]
    pub eq: Option<[[Band; BANDS]; SLOTS]>,
}

/// True when `saved` is absent, or holds the same value as `now`.
fn same<T: PartialEq>(saved: &Option<T>, now: &T) -> bool {
    saved.as_ref().is_none_or(|v| v == now)
}

impl Preset {
    /// A copy of every mixer setting under `name`.
    pub fn capture(name: String, s: &Settings) -> Self {
        Self {
            name,
            routes: s.routes,
            devices: Some(s.devices.clone()),
            gain_db: Some(s.gain_db),
            muted: Some(s.muted),
            pan: Some(s.pan),
            solo: Some(s.solo),
            eq: Some(s.eq),
        }
    }

    /// True when `s` shows exactly what this preset holds.
    pub fn matches(&self, s: &Settings) -> bool {
        self.routes == s.routes
            && same(&self.devices, &s.devices)
            && same(&self.gain_db, &s.gain_db)
            && same(&self.muted, &s.muted)
            && same(&self.pan, &s.pan)
            && same(&self.solo, &s.solo)
            && same(&self.eq, &s.eq)
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Indexed by slot. None = never chosen; "" = none. The soundboard has no device.
    pub devices: [Option<String>; SLOTS],
    pub gain_db: [f32; SLOTS],
    pub muted: [bool; SLOTS],
    /// Balance per slot: -1 left, +1 right.
    pub pan: [f32; SLOTS],
    /// Solo per slot. While one input is soloed, the others are silent.
    pub solo: [bool; SLOTS],
    /// The seven EQ bands of each slot. A missing field comes from `default()`,
    /// which keeps the default band layout.
    #[serde(deserialize_with = "eq_bands")]
    pub eq: [[Band; BANDS]; SLOTS],
    pub routes: Routes,
    /// Presets the user saved: a name and a set of routing buttons.
    pub presets: Vec<Preset>,
    /// Files on the soundboard.
    pub sounds: Vec<String>,
    /// Key of each soundboard file, by path. The name is one of the keys in `main::KEYS`.
    pub sound_keys: BTreeMap<String, String>,
    /// Key that stops every sound. None = no key.
    pub stop_key: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        // First run: others hear the mic.
        let mut routes = Routes::default();
        routes[MIC][VIRTUAL_MIC] = true;
        Self {
            devices: Default::default(),
            gain_db: [0.0; SLOTS],
            muted: [false; SLOTS],
            pan: [0.0; SLOTS],
            solo: [false; SLOTS],
            eq: [DEFAULT_BANDS; SLOTS],
            routes,
            presets: Vec::new(),
            sounds: Vec::new(),
            sound_keys: BTreeMap::new(),
            stop_key: None,
        }
    }
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("audioM").join("config.json"))
}

pub fn load() -> Settings {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(settings: &Settings) -> std::io::Result<()> {
    let Some(path) = path() else { return Ok(()) };
    std::fs::create_dir_all(path.parent().expect("has a parent"))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(settings)?)?;
    std::fs::rename(tmp, path)
}

/// The end of a virtual cable that audioM writes into.
pub fn is_virtual_output(name: &str) -> bool {
    let n = name.to_lowercase();
    ["cable input", "cable in ", "vb-audio", "voicemeeter", "virtual audio cable"]
        .iter()
        .any(|m| n.contains(m))
}

/// (name, is loopback, is the Windows default)
pub type Info<'a> = (&'a str, bool, bool);

fn preferred<'a>(list: impl Iterator<Item = Info<'a>> + Clone) -> Option<Info<'a>> {
    list.clone().find(|d| d.2).or_else(|| list.clone().next())
}

/// Initial choice (device key) for a slot.
pub fn pick_default(slot: usize, inputs: &[Info], outputs: &[Info]) -> Option<String> {
    let speakers = preferred(outputs.iter().copied().filter(|d| !is_virtual_output(d.0)));
    match slot {
        MIC => preferred(
            inputs.iter().copied().filter(|d| !d.1 && !d.0.to_lowercase().contains("cable output")),
        )
        .map(|d| d.0.to_string()),
        PC => {
            let speakers = speakers?.0;
            inputs.iter().find(|d| d.1 && d.0 == speakers).map(|d| format!("loop:{}", d.0))
        }
        s if s == INPUTS + MONITOR => speakers.map(|d| d.0.to_string()),
        // plain "CABLE Input" first: VB-CABLE also lists a 16-channel variant
        s if s == INPUTS + VIRTUAL_MIC => outputs
            .iter()
            .find(|d| d.0.to_lowercase().contains("cable input"))
            .or_else(|| outputs.iter().find(|d| is_virtual_output(d.0)))
            .map(|d| d.0.to_string()),
        _ => None,
    }
}

/// The EQ of every channel, in the current format or in the first one.
#[derive(Deserialize)]
#[serde(untagged)]
enum EqFile {
    Bands([[Band; BANDS]; SLOTS]),
    /// The first version kept three gains per channel: low, mid and high.
    Three([[f32; 3]; SLOTS]),
}

/// Reads both EQ formats. The old three gains become the matching bands.
fn eq_bands<'de, D: serde::Deserializer<'de>>(de: D) -> Result<[[Band; BANDS]; SLOTS], D::Error> {
    Ok(match EqFile::deserialize(de)? {
        EqFile::Bands(bands) => bands,
        EqFile::Three(old) => std::array::from_fn(|slot| {
            let mut bands = DEFAULT_BANDS;
            bands[1].db = old[slot][0];
            bands[3].db = old[slot][1];
            bands[5].db = old[slot][2];
            bands
        }),
    })
}

/// Routes that would capture their own output again (endless echo).
pub fn feedback_routes(inputs: [Option<Info>; INPUTS], outputs: [Option<Info>; OUTPUTS]) -> Routes {
    let mut blocked = Routes::default();
    for (i, input) in inputs.iter().enumerate() {
        for (o, output) in outputs.iter().enumerate() {
            let (Some(input), Some(output)) = (input, output) else { continue };
            let same_loopback = input.1 && input.0 == output.0;
            let same_cable = input.0.to_lowercase().starts_with("cable output")
                && output.0.to_lowercase().starts_with("cable input");
            blocked[i][o] = same_loopback || same_cable;
        }
    }
    blocked
}

#[cfg(test)]
mod tests {
    use super::*;

    const IN: [Info; 3] = [
        ("USB Mic", false, true),
        ("CABLE Output (VB-Audio)", false, false),
        ("Headphones", true, true),
    ];
    const OUT: [Info; 2] = [("CABLE Input (VB-Audio)", false, false), ("Headphones", false, true)];

    #[test]
    fn picks_sensible_devices() {
        assert_eq!(pick_default(MIC, &IN, &OUT).as_deref(), Some("USB Mic"));
        assert_eq!(pick_default(PC, &IN, &OUT).as_deref(), Some("loop:Headphones"));
        assert_eq!(pick_default(AUX, &IN, &OUT), None);
        assert_eq!(pick_default(SOUNDBOARD, &IN, &OUT), None);
        assert_eq!(pick_default(INPUTS + MONITOR, &IN, &OUT).as_deref(), Some("Headphones"));
        assert_eq!(
            pick_default(INPUTS + VIRTUAL_MIC, &IN, &OUT).as_deref(),
            Some("CABLE Input (VB-Audio)")
        );
    }

    #[test]
    fn prefers_cable_input_over_the_16_channel_one() {
        let outputs = [
            ("CABLE In 16ch (VB-Audio Virtual Cable)", false, true),
            ("Speakers", false, false),
            ("CABLE Input (VB-Audio Virtual Cable)", false, false),
        ];
        assert_eq!(pick_default(INPUTS + VIRTUAL_MIC, &[], &outputs), Some(outputs[2].0.into()));
        assert_eq!(pick_default(INPUTS + MONITOR, &[], &outputs), Some("Speakers".into()));
    }

    #[test]
    fn blocks_echo_loops() {
        let blocked = feedback_routes(
            [Some(IN[0]), Some(IN[2]), Some(IN[1]), None],
            [Some(OUT[1]), Some(OUT[0])],
        );
        assert_eq!(blocked, [[false, false], [true, false], [false, true], [false, false]]);
    }

    #[test]
    fn partial_or_outdated_config_still_loads() {
        let s: Settings = serde_json::from_str(r#"{"sounds":["a.mp3"],"volume":[1]}"#).unwrap();
        assert_eq!(s.sounds, ["a.mp3"]);
        assert_eq!(s.gain_db, [0.0; SLOTS]);
        assert_eq!(s.pan, [0.0; SLOTS]);
        assert_eq!(s.eq, [DEFAULT_BANDS; SLOTS]);
    }

    #[test]
    fn old_three_band_eq_becomes_bands_of_the_new_eq() {
        let mut old = String::from(r#"{"eq":["#);
        for slot in 0..SLOTS {
            old += if slot == 0 { "[-6,0,3]" } else { "[0,0,0]" };
            old += if slot + 1 < SLOTS { "," } else { "]}" };
        }
        let s: Settings = serde_json::from_str(&old).unwrap();
        assert_eq!(s.eq[0][1].db, -6.0);
        assert_eq!(s.eq[0][3].db, 0.0);
        assert_eq!(s.eq[0][5].db, 3.0);
        assert_eq!(s.eq[1], DEFAULT_BANDS);
    }

    #[test]
    fn user_presets_survive_a_save_and_a_load() {
        let mut s = Settings::default();
        assert!(s.presets.is_empty());
        s.presets.push(Preset::capture("My call".into(), &s));
        let text = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.presets, s.presets);
    }

    #[test]
    fn a_preset_matches_only_while_the_mixer_shows_it() {
        let mut s = Settings::default();
        s.routes[MIC][MONITOR] = true;
        s.gain_db[MIC] = -6.0;
        let preset = Preset::capture("Call".into(), &s);
        assert!(preset.matches(&s));
        s.gain_db[MIC] = -3.0;
        assert!(!preset.matches(&s));
        s.gain_db[MIC] = -6.0;
        s.routes[MIC][MONITOR] = false;
        assert!(!preset.matches(&s));
    }

    #[test]
    fn a_routing_only_preset_ignores_what_it_does_not_keep() {
        let mut s = Settings::default();
        let old: Preset = serde_json::from_str(r#"{"name":"Call","routes":[[false,true],[false,false],[false,false],[false,false]]}"#)
            .unwrap();
        assert!(old.gain_db.is_none());
        s.routes[MIC][VIRTUAL_MIC] = true;
        assert!(old.matches(&s));
        s.gain_db[MIC] = -12.0;
        assert!(old.matches(&s));
        s.routes[MIC][VIRTUAL_MIC] = false;
        assert!(!old.matches(&s));
    }

    #[test]
    fn sound_keys_survive_a_save_and_a_load() {
        let mut s = Settings::default();
        s.sounds.push("a.mp3".into());
        s.sound_keys.insert("a.mp3".into(), "F1".into());
        s.stop_key = Some("F12".into());
        let text = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.sound_keys, s.sound_keys);
        assert_eq!(back.stop_key, s.stop_key);
    }

    #[test]
    fn eq_survives_a_save_and_a_load() {
        let mut s = Settings::default();
        s.eq[2][4].kind = crate::eq::Kind::Bell;
        s.eq[2][4].hz = 2_500.0;
        s.eq[2][4].db = 4.5;
        let text = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.eq, s.eq);
    }
}
