// Lag compensation & backtrack history + tick extrapolation.
// Tracks per-player snapshots (origin, velocity, bounds, key hitboxes) across
// recent ticks, invalidating on slot reuse, teleport (>64u), or tick rollback.
use parking_lot::Mutex;
use std::collections::VecDeque;
use yandere_core::math::Vec3;
use yandere_core::state::PlayerSnapshot;

/// Maximum lag compensation window in 64-tick server ticks (~187.5 ms).
pub const MAX_LAG_TICKS: u32 = 12;
const MAX_RECORDS_PER_PLAYER: usize = 16;
const MAX_TRACKED_PLAYERS: usize = 64;
const TELEPORT_DIST_SQ: f32 = 64.0 * 64.0;
const CLIENT_TICK_INTERVAL: f32 = 1.0 / 64.0;

#[derive(Clone, Copy, Debug)]
pub struct LagRecord {
    pub tick: u32,
    pub origin: Vec3,
    pub velocity: Vec3,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
}

struct PlayerTrack {
    index: usize,
    address: usize,
    records: VecDeque<LagRecord>,
}

pub struct LagComp {
    tracks: Vec<PlayerTrack>,
}

impl LagComp {
    pub const fn new() -> Self {
        Self { tracks: Vec::new() }
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
    }

    pub fn record(&mut self, player: &PlayerSnapshot, tick: u32) {
        if !player.alive || player.address == 0 {
            return;
        }
        if ![
            player.origin.x,
            player.origin.y,
            player.origin.z,
            player.velocity.x,
            player.velocity.y,
            player.velocity.z,
        ]
        .iter()
        .all(|v| v.is_finite())
        {
            return;
        }
        let rec = LagRecord {
            tick,
            origin: player.origin,
            velocity: player.velocity,
            bounds_min: player.bounds_min,
            bounds_max: player.bounds_max,
        };
        if let Some(track) = self.tracks.iter_mut().find(|t| t.index == player.index) {
            if track.address != player.address {
                track.address = player.address;
                track.records.clear();
            } else if let Some(last) = track.records.back() {
                if tick < last.tick {
                    track.records.clear();
                } else if tick == last.tick {
                    *track.records.back_mut().unwrap() = rec;
                    return;
                } else if player.origin.sub(last.origin).length_sqr() > TELEPORT_DIST_SQ {
                    track.records.clear();
                }
            }
            if track.records.len() >= MAX_RECORDS_PER_PLAYER {
                track.records.pop_front();
            }
            track.records.push_back(rec);
            return;
        }
        if self.tracks.len() >= MAX_TRACKED_PLAYERS {
            self.tracks.remove(0);
        }
        let mut records = VecDeque::with_capacity(MAX_RECORDS_PER_PLAYER);
        records.push_back(rec);
        self.tracks.push(PlayerTrack {
            index: player.index,
            address: player.address,
            records,
        });
    }

    /// Returns valid historical records for `(index, address)` within `max_lag_ticks`,
    /// ordered from newest to oldest.
    pub fn valid_records(
        &self,
        index: usize,
        address: usize,
        current_tick: u32,
        max_lag_ticks: u32,
    ) -> Vec<LagRecord> {
        let cap = max_lag_ticks.min(MAX_LAG_TICKS);
        let Some(track) = self
            .tracks
            .iter()
            .find(|t| t.index == index && t.address == address)
        else {
            return Vec::new();
        };
        track
            .records
            .iter()
            .rev()
            .copied()
            .filter(|r| current_tick >= r.tick && current_tick - r.tick <= cap)
            .collect()
    }

    /// Returns the oldest valid backtrack record (furthest in the past within `max_lag_ticks`).
    pub fn oldest_valid(
        &self,
        index: usize,
        address: usize,
        current_tick: u32,
        max_lag_ticks: u32,
    ) -> Option<LagRecord> {
        let cap = max_lag_ticks.min(MAX_LAG_TICKS);
        let track = self
            .tracks
            .iter()
            .find(|t| t.index == index && t.address == address)?;
        track
            .records
            .iter()
            .copied()
            .find(|r| current_tick >= r.tick && current_tick - r.tick <= cap)
    }

    /// Extrapolates `player.origin` forward by `ticks` using current velocity.
    pub fn extrapolate_origin(player: &PlayerSnapshot, ticks: usize) -> Vec3 {
        if ticks == 0 {
            return player.origin;
        }
        let dt = ticks.min(12) as f32 * CLIENT_TICK_INTERVAL;
        player.origin.add(player.velocity.scale(dt))
    }

    /// Internal interpolation between the two most recent valid ticks (no menu UI).
    /// Smooths sub-tick position jitter on moving targets when extrapolation is off.
    pub fn interpolated_origin(&self, index: usize, address: usize, fallback: Vec3) -> Vec3 {
        let Some(track) = self
            .tracks
            .iter()
            .find(|t| t.index == index && t.address == address)
        else {
            return fallback;
        };
        let len = track.records.len();
        if len < 2 {
            return fallback;
        }
        let prev = track.records[len - 2];
        let curr = track.records[len - 1];
        if curr.tick.saturating_sub(prev.tick) != 1 {
            return fallback;
        }
        prev.origin.add(curr.origin.sub(prev.origin).scale(0.5))
    }
}

static LAGCOMP: Mutex<LagComp> = Mutex::new(LagComp::new());

pub fn clear() {
    LAGCOMP.lock().clear();
}

pub fn record_enemies(enemies: &[&PlayerSnapshot], tick: u32) {
    let mut lc = LAGCOMP.lock();
    for p in enemies {
        lc.record(p, tick);
    }
}

pub fn valid_records(
    index: usize,
    address: usize,
    current_tick: u32,
    max_lag_ticks: u32,
) -> Vec<LagRecord> {
    LAGCOMP
        .lock()
        .valid_records(index, address, current_tick, max_lag_ticks)
}

pub fn interpolated_origin(index: usize, address: usize, fallback: Vec3) -> Vec3 {
    LAGCOMP.lock().interpolated_origin(index, address, fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_player(index: usize, address: usize, x: f32) -> PlayerSnapshot {
        PlayerSnapshot {
            index,
            address,
            alive: true,
            enemy: true,
            origin: Vec3::new(x, 0.0, 0.0),
            velocity: Vec3::new(250.0, 0.0, 0.0),
            ..Default::default()
        }
    }

    #[test]
    fn tracks_records_and_invalidates_on_teleport_or_slot_reuse() {
        let mut lc = LagComp::new();
        for t in 100..=105 {
            lc.record(&mock_player(1, 0x1000, (t - 100) as f32 * 4.0), t);
        }
        let valid = lc.valid_records(1, 0x1000, 105, MAX_LAG_TICKS);
        assert_eq!(valid.len(), 6);
        assert_eq!(valid[0].tick, 105);
        assert_eq!(lc.oldest_valid(1, 0x1000, 105, MAX_LAG_TICKS).unwrap().tick, 100);

        // Teleport > 64u clears stale history.
        lc.record(&mock_player(1, 0x1000, 500.0), 106);
        assert_eq!(lc.valid_records(1, 0x1000, 106, MAX_LAG_TICKS).len(), 1);

        // Slot reuse with new address clears history.
        lc.record(&mock_player(1, 0x2000, 502.0), 107);
        assert!(lc.valid_records(1, 0x1000, 107, MAX_LAG_TICKS).is_empty());
        assert_eq!(lc.valid_records(1, 0x2000, 107, MAX_LAG_TICKS).len(), 1);
    }

    #[test]
    fn enforces_max_lag_window() {
        let mut lc = LagComp::new();
        for t in 10..=30 {
            lc.record(&mock_player(2, 0x3000, (t - 10) as f32 * 2.0), t);
        }
        let valid = lc.valid_records(2, 0x3000, 30, 8);
        assert_eq!(valid.len(), 9); // ticks 22..=30
        assert_eq!(valid.last().unwrap().tick, 22);
    }
}
