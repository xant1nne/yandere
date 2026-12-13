//! Grenade lineup data used by the nade helper.
//!
//! The accepted JSON is the lineup JSON layout: a top-level object keyed by
//! map name, each value a list of entries:
//! ```json
//! { "de_dust2": [ { "weapon": "weapon_hegrenade", "points": [[x,y,z], ...],
//!                   "viewangles": [pitch, yaw], "position": [x,y,z], "name": "Mid",
//!                   "grenade": { "delay": 15, "jump": true, "run": 25 },
//!                   "rviewangles": [pitch, yaw] } ] }
//! ```
//! Loading from disk lives in `yandere_feature::misc::nade_helper`; this module
//! only owns the types and the pure parser so it can be unit tested offline.

use serde::Deserialize;
use std::collections::BTreeMap;

/// Grenade family a lineup belongs to, derived from the raw weapon string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NadeKind {
    He,
    Flash,
    Smoke,
    Molotov,
    Decoy,
    Other,
}

impl NadeKind {
    /// Selectable families (excludes `Other`, which only appears in unknown data).
    pub const COUNT: usize = 5;
    pub const ALL: [NadeKind; Self::COUNT] = [
        NadeKind::He,
        NadeKind::Flash,
        NadeKind::Smoke,
        NadeKind::Molotov,
        NadeKind::Decoy,
    ];

    pub fn from_weapon(weapon: &str) -> Self {
        match weapon {
            "weapon_hegrenade" => NadeKind::He,
            "weapon_flashbang" => NadeKind::Flash,
            "weapon_smokegrenade" => NadeKind::Smoke,
            "weapon_molotov" | "weapon_incgrenade" => NadeKind::Molotov,
            "weapon_decoy" => NadeKind::Decoy,
            _ => NadeKind::Other,
        }
    }

    pub fn index(self) -> usize {
        match self {
            NadeKind::He => 0,
            NadeKind::Flash => 1,
            NadeKind::Smoke => 2,
            NadeKind::Molotov => 3,
            NadeKind::Decoy => 4,
            NadeKind::Other => Self::COUNT,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            NadeKind::He => "HE",
            NadeKind::Flash => "Flash",
            NadeKind::Smoke => "Smoke",
            NadeKind::Molotov => "Molotov",
            NadeKind::Decoy => "Decoy",
            NadeKind::Other => "Grenade",
        }
    }
}

/// One parsed throw: where to stand, where to look and the pre-computed flight path.
#[derive(Clone, Debug)]
pub struct Lineup {
    pub kind: NadeKind,
    pub weapon: String,
    pub name: String,
    /// Player world position to stand on ("stand here").
    pub stand: [f32; 3],
    /// View angles to throw with ("aim here").
    pub aim: [f32; 2],
    /// Secondary/release view angles when the data provides them.
    pub release: Option<[f32; 2]>,
    /// Simulated trajectory points from the stand position to detonation.
    pub points: Vec<[f32; 3]>,
    pub jump: bool,
    pub run: i32,
    pub delay: i32,
}

#[derive(Deserialize)]
struct RawEntry {
    #[serde(default)]
    weapon: String,
    #[serde(default)]
    points: Vec<[f32; 3]>,
    #[serde(default)]
    viewangles: Option<[f32; 2]>,
    #[serde(default)]
    position: Option<[f32; 3]>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    grenade: RawGrenade,
    #[serde(default)]
    rviewangles: Option<[f32; 2]>,
}

#[derive(Deserialize, Default)]
struct RawGrenade {
    #[serde(default)]
    delay: i32,
    #[serde(default)]
    jump: bool,
    #[serde(default)]
    run: i32,
}

/// Parses one lineup file into `map -> lineups`. Entries with fewer than two
/// trajectory points (unusable for drawing) are dropped; empty maps are omitted.
pub fn parse(json: &[u8]) -> Result<BTreeMap<String, Vec<Lineup>>, String> {
    let raw: BTreeMap<String, Vec<RawEntry>> =
        serde_json::from_slice(json).map_err(|err| err.to_string())?;
    let mut maps = BTreeMap::new();
    for (map, entries) in raw {
        let list: Vec<Lineup> = entries
            .into_iter()
            .filter(|entry| entry.points.len() >= 2)
            .map(|entry| Lineup {
                kind: NadeKind::from_weapon(&entry.weapon),
                weapon: entry.weapon,
                name: entry.name,
                stand: entry.position.unwrap_or([0.0; 3]),
                aim: entry.viewangles.unwrap_or([0.0; 2]),
                release: entry.rviewangles,
                points: entry.points,
                jump: entry.grenade.jump,
                run: entry.grenade.run,
                delay: entry.grenade.delay,
            })
            .collect();
        if !list.is_empty() {
            maps.insert(map, list);
        }
    }
    Ok(maps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_map_set_and_drops_unusable_entries() {
        let json = br#"{
            "de_test": [
                { "weapon": "weapon_hegrenade", "points": [[0,0,0],[1,1,1]],
                  "viewangles": [12.5, -40.0], "position": [10,20,30], "name": "A",
                  "grenade": { "delay": 15, "jump": true, "run": 25 },
                  "rviewangles": [10.0, -41.0] },
                { "weapon": "weapon_smokegrenade", "points": [[0,0,0]] },
                { "weapon": "weapon_molotov" }
            ],
            "de_empty": []
        }"#;
        let maps = parse(json).unwrap();
        assert_eq!(maps.len(), 1);
        let list = &maps["de_test"];
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].kind, NadeKind::He);
        assert_eq!(list[0].name, "A");
        assert_eq!(list[0].stand, [10.0, 20.0, 30.0]);
        assert_eq!(list[0].aim, [12.5, -40.0]);
        assert_eq!(list[0].release, Some([10.0, -41.0]));
        assert!(list[0].jump);
        assert_eq!(list[0].run, 25);
        assert_eq!(list[0].delay, 15);
    }

    #[test]
    fn weapon_names_map_to_families() {
        assert_eq!(NadeKind::from_weapon("weapon_hegrenade"), NadeKind::He);
        assert_eq!(
            NadeKind::from_weapon("weapon_incgrenade"),
            NadeKind::Molotov
        );
        assert_eq!(NadeKind::from_weapon("weapon_molotov"), NadeKind::Molotov);
        assert_eq!(NadeKind::from_weapon("weapon_decoy"), NadeKind::Decoy);
        assert_eq!(NadeKind::from_weapon("weapon_ak47"), NadeKind::Other);
        assert_eq!(NadeKind::Other.index(), NadeKind::COUNT);
    }
}
