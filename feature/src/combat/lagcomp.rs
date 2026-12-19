// Config: immutable simulation samples, separate command history, budgeted hull forecasts.
// Dumped entity simulation fields do not establish a server rewind or bone-pose ABI.
// No server backtrack/prediction is implied by recording local observations.
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use yandere_core::math::{QAngle, Vec3};
use yandere_core::state::{GameState, PlayerSnapshot};

/// Maximum retained command-observation window; not negotiated server unlag.
pub const MAX_LAG_TICKS: u32 = 16;
const MAX_RECORDS_PER_PLAYER: usize = 20;
const MAX_TRACKED_PLAYERS: usize = 64;
const TELEPORT_DIST_SQ: f32 = 64.0 * 64.0;
const CLIENT_TICK_INTERVAL: f32 = 1.0 / 64.0;
const MIN_TICK_INTERVAL: f32 = 1.0 / 256.0;
const MAX_TICK_INTERVAL: f32 = 1.0 / 16.0;
const MAX_INTERVAL_SAMPLES: usize = 8;
const MAX_RECORD_AGE: Duration = Duration::from_millis(200);
const MAX_SELF_RECORDS: usize = 32;
const MAX_OBSERVED_STEP: f32 = 256.0;
const MAX_OBSERVED_ACCELERATION: f32 = 4096.0;
const MAX_ACCELERATION_TICK_GAP: u32 = 4;
const INTERVAL_RELATIVE_TOLERANCE: f32 = 0.1;
const STATE_POSITION_TOLERANCE_SQ: f32 = 0.125 * 0.125;
const STATE_VELOCITY_TOLERANCE_SQ: f32 = 1.0;
const MIN_ACCELERATION_SPEED_SQ: f32 = 1.0;

#[derive(Clone, Copy, Debug)]
pub struct LagRecord {
    pub flags: u32,
    pub tick: u32,
    pub simulation_time: f32,
    pub observed_at: Instant,
    pub origin: Vec3,
    pub velocity: Vec3,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
}

struct PlayerTrack {
    index: usize,
    address: usize,
    team: i32,
    records: VecDeque<LagRecord>,
}

pub struct LagComp {
    tracks: Vec<PlayerTrack>,
    self_records: VecDeque<SelfRecord>,
    last_tick: Option<u32>,
    last_observed_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug)]
pub struct SelfRecord {
    pub pawn: usize,
    pub command: i64,
    pub tick: u32,
    pub observed_at: Instant,
    pub state_observed_at: Instant,
    pub origin: Vec3,
    pub velocity: Vec3,
    pub view: QAngle,
    pub buttons: u64,
}

fn finite(value: Vec3) -> bool {
    [value.x, value.y, value.z].iter().all(|v| v.is_finite())
}

/// Scoreboard ping is RTT, not a measured outgoing channel delay. This is a
/// bounded forecast estimate only; it does not establish a server rewind.
/// Ping adaptation lives inside lag compensation as an autonomous part: the
/// live local ping always extends the horizon, without a separate toggle.
pub fn extrapolation_ticks(base: i32, ping_ms: u32) -> usize {
    base.max(ping_ticks(ping_ms) as i32).clamp(
        super::math::MIN_EXTRAPOLATION_TICKS,
        super::math::MAX_EXTRAPOLATION_TICKS,
    ) as usize
}

/// One-way network delay of the live scoreboard RTT in ticks (64 tick server),
/// capped at the retained observation window. Zero ping maps to zero ticks so
/// consumers fall back to the unmodified networked state.
pub fn ping_ticks(ping_ms: u32) -> usize {
    const TICKS_PER_SECOND: u64 = 64;
    const RTT_MILLISECONDS_PER_SECOND: u64 = 2000;
    (u64::from(ping_ms) * TICKS_PER_SECOND)
        .div_ceil(RTT_MILLISECONDS_PER_SECOND)
        .min(MAX_LAG_TICKS as u64) as usize
}

/// Local-player state the server will have when the command built right now is
/// executed: the live networked pawn integrated forward by the one-way delay.
/// Purely kinematic (current velocity + gravity, hull sweeps); queued input
/// such as a pending jump is not simulated.
#[derive(Clone, Copy, Debug)]
pub struct SelfForecast {
    pub origin: Vec3,
    pub velocity: Vec3,
    pub grounded: bool,
    pub ticks: usize,
}

static SELF_FC_HITS: AtomicU64 = AtomicU64::new(0);
static SELF_FC_REQS: AtomicU64 = AtomicU64::new(0);
static SELF_FC_TICKS: AtomicU64 = AtomicU64::new(0);

/// Shared sv_gravity / sv_stepsize resolution for both forecasters.
fn simulation_environment() -> (f32, f32) {
    let gravity = crate::cvar::read_command_number("sv_gravity")
        .filter(|v| v.is_finite() && (0.0..=4000.0).contains(v))
        .map_or(800.0, |v| v as f32);
    let step_size = crate::cvar::read_command_number("sv_stepsize")
        .filter(|v| v.is_finite() && (0.0..=36.0).contains(v))
        .map_or(18.0, |v| v as f32);
    (gravity, step_size)
}

/// Movement ping compensation: movement features gate ground/edge decisions on
/// the networked pawn state, which trails the server by the one-way delay. This
/// returns the state the server will actually apply to the current command, or
/// `None` when the ping is negligible or the state cannot be integrated.
pub fn self_forecast(state: &GameState) -> Option<SelfForecast> {
    SELF_FC_REQS.fetch_add(1, Ordering::Relaxed);
    let snapshot = state.snapshot();
    if !snapshot.valid || !snapshot.local_alive {
        return None;
    }
    let ticks = ping_ticks(snapshot.local_ping);
    if ticks == 0 {
        return None;
    }
    drop(snapshot);
    let pawn = unsafe { yandere_core::pawn::Pawn::local() }?;
    if !pawn.alive() || matches!(pawn.move_type(), None | Some(0 | 7 | 8 | 9)) {
        return None;
    }
    let origin = pawn.origin()?;
    let velocity = pawn.velocity()?;
    let grounded = pawn.flags()? & yandere_core::usercmd::FL_ONGROUND != 0;
    if !finite(origin) || !finite(velocity) {
        return None;
    }
    // m_vecMins/m_vecMaxs are origin-relative OBB bounds, exactly the hull the
    // forecaster sweeps.
    let (mins, maxs) = pawn.collision_bounds()?;
    let (gravity, step_size) = simulation_environment();
    let out = super::extrapolation::predict_motion(
        super::extrapolation::Motion {
            origin,
            velocity,
            mins,
            maxs,
            grounded,
        },
        ticks,
        super::extrapolation::Physics {
            interval: CLIENT_TICK_INTERVAL,
            gravity,
            acceleration: Vec3::default(),
            yaw_rate: 0.0,
            step_size,
        },
        |from, delta, mins, maxs| {
            yandere_core::trace::hull_trace_checked(
                from,
                delta,
                mins,
                maxs,
                pawn.address,
                yandere_core::trace::MASK_SOLID,
            )
        },
    )?;
    if !finite(out.origin) || !finite(out.velocity) {
        return None;
    }
    SELF_FC_HITS.fetch_add(1, Ordering::Relaxed);
    SELF_FC_TICKS.store(ticks as u64, Ordering::Relaxed);
    Some(SelfForecast {
        origin: out.origin,
        velocity: out.velocity,
        grounded: out.grounded,
        ticks,
    })
}

impl LagComp {
    pub const fn new() -> Self {
        Self {
            tracks: Vec::new(),
            self_records: VecDeque::new(),
            last_tick: None,
            last_observed_at: None,
        }
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
        self.self_records.clear();
        self.last_tick = None;
        self.last_observed_at = None;
    }

    fn begin_observation(&mut self, tick: u32, at: Instant) -> bool {
        if self.last_observed_at.is_some_and(|last| at < last) {
            return false;
        }
        if self.last_observed_at == Some(at) {
            return true;
        }
        if self.last_tick.is_some_and(|last| tick < last) {
            self.clear();
        }
        self.last_tick = Some(tick);
        self.last_observed_at = Some(at);
        true
    }

    #[cfg(test)]
    fn record(&mut self, player: &PlayerSnapshot, tick: u32) {
        let mut player = player.clone();
        player.simulation_tick = tick as i32;
        player.simulation_time = tick as f32 * CLIENT_TICK_INTERVAL;
        self.record_at(&player, tick, Instant::now());
    }

    fn record_at(&mut self, player: &PlayerSnapshot, tick: u32, observed_at: Instant) {
        if !self.begin_observation(tick, observed_at) {
            return;
        }
        if !player.alive
            || player.address == 0
            || !finite(player.origin)
            || player.simulation_tick <= 0
            || !player.simulation_time.is_finite()
            || player.simulation_time < 0.0
            || !finite(player.velocity)
            || !finite(player.bounds_min)
            || !finite(player.bounds_max)
            || !player.collision_valid
            || player.bounds_min.x >= player.bounds_max.x
            || player.bounds_min.y >= player.bounds_max.y
            || player.bounds_min.z >= player.bounds_max.z
        {
            self.tracks.retain(|track| track.index != player.index);
            return;
        }
        let rec = LagRecord {
            flags: player.flags,
            tick: player.simulation_tick as u32,
            simulation_time: player.simulation_time,
            observed_at,
            origin: player.origin,
            velocity: player.velocity,
            bounds_min: player.bounds_min,
            bounds_max: player.bounds_max,
        };
        if let Some(track) = self.tracks.iter_mut().find(|t| t.index == player.index) {
            if track.address != player.address || track.team != player.team {
                track.address = player.address;
                track.team = player.team;
                track.records.clear();
            } else if let Some(last) = track.records.back() {
                if observed_at < last.observed_at {
                    return;
                }
                let gap = rec.tick.saturating_sub(last.tick);
                let dt = (rec.simulation_time - last.simulation_time).max(0.0);
                let travel_limit = (last.velocity.length().max(rec.velocity.length()) * dt * 2.0
                    + 16.0)
                    .clamp(TELEPORT_DIST_SQ.sqrt(), MAX_OBSERVED_STEP);
                if rec.tick < last.tick
                    || rec.simulation_time < last.simulation_time
                    || gap > MAX_LAG_TICKS
                    || dt > MAX_RECORD_AGE.as_secs_f32()
                    || player.origin.sub(last.origin).length_sqr() > travel_limit * travel_limit
                    || (gap == 0 && rec.simulation_time != last.simulation_time)
                    || (gap > 0 && rec.simulation_time == last.simulation_time)
                {
                    track.records.clear();
                } else if rec.tick == last.tick && rec.simulation_time == last.simulation_time {
                    // A newer render observation is not a new simulation sample.
                    // Preserve first-seen age; choked/frozen states must expire.
                    return;
                }
            }
            while track.records.len() > 1
                && track.records.front().is_some_and(|r| {
                    observed_at
                        .checked_duration_since(r.observed_at)
                        .is_none_or(|age| age > MAX_RECORD_AGE)
                })
            {
                track.records.pop_front();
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
            team: player.team,
            records,
        });
    }

    /// Returns records for `(index, address)` within `max_lag_ticks` of the
    /// supplied entity simulation tick (not the local command tick),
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
            .filter(|r| {
                current_tick >= r.tick
                    && current_tick - r.tick <= cap
                    && Instant::now()
                        .checked_duration_since(r.observed_at)
                        .is_some_and(|age| age <= MAX_RECORD_AGE)
            })
            .collect()
    }

    /// Returns the oldest valid backtrack record (furthest in the past within `max_lag_ticks`).
    #[cfg(test)]
    fn oldest_valid(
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
        track.records.iter().copied().find(|r| {
            current_tick >= r.tick
                && current_tick - r.tick <= cap
                && Instant::now()
                    .checked_duration_since(r.observed_at)
                    .is_some_and(|age| age <= MAX_RECORD_AGE)
        })
    }

    /// Kinematic hull forecast; the callback can enforce the scanner's trace/time budget.
    pub fn extrapolate_origin(player: &PlayerSnapshot, ticks: usize) -> Option<Vec3> {
        Self::extrapolate_with_trace(player, ticks, |from, delta, mins, maxs| {
            yandere_core::trace::hull_trace_checked(
                from,
                delta,
                mins,
                maxs,
                player.address,
                yandere_core::trace::MASK_SOLID,
            )
        })
    }

    pub fn extrapolate_with_trace(
        player: &PlayerSnapshot,
        ticks: usize,
        sweep: impl FnMut(Vec3, Vec3, Vec3, Vec3) -> Option<yandere_core::trace::TraceResult>,
    ) -> Option<Vec3> {
        if !player.alive || !finite(player.origin) {
            return None;
        }
        if ticks == 0 {
            return Some(player.origin);
        }
        if ticks > MAX_LAG_TICKS as usize || !player.collision_valid {
            return None;
        }
        let (interval, acceleration, yaw_rate) = LAGCOMP.try_lock()?.forecast_context(player)?;
        if matches!(
            yandere_core::pawn::Pawn::new(player.address).move_type(),
            None | Some(0 | 7 | 8 | 9)
        ) {
            return None;
        }
        let (gravity, step_size) = simulation_environment();
        super::extrapolation::predict(
            super::extrapolation::Motion {
                origin: player.origin,
                velocity: player.velocity,
                mins: player.bounds_min.sub(player.origin),
                maxs: player.bounds_max.sub(player.origin),
                grounded: player.flags & yandere_core::usercmd::FL_ONGROUND != 0,
            },
            ticks,
            super::extrapolation::Physics {
                interval,
                gravity,
                acceleration,
                yaw_rate,
                step_size,
            },
            sweep,
        )
    }

    fn forecast_context(&self, player: &PlayerSnapshot) -> Option<(f32, Vec3, f32)> {
        let interval = self
            .tick_interval(player.index, player.address)
            .unwrap_or(1.0 / 64.0);
        let records = &self
            .tracks
            .iter()
            .find(|t| t.index == player.index && t.address == player.address)?
            .records;
        let latest = records.back()?;
        if Instant::now()
            .checked_duration_since(latest.observed_at)
            .is_none_or(|age| age > MAX_RECORD_AGE)
            || latest.tick != player.simulation_tick as u32
            || latest.simulation_time != player.simulation_time
            || latest.flags != player.flags
            || latest.origin.sub(player.origin).length_sqr() > STATE_POSITION_TOLERANCE_SQ
            || latest.velocity.sub(player.velocity).length_sqr() > STATE_VELOCITY_TOLERANCE_SQ
        {
            return None;
        }
        // Infer both linear horizontal acceleration and curved turn rate (yaw_rate)
        // within one movement mode for air-strafes and curved peeks.
        let mut acceleration = Vec3::default();
        let mut yaw_rate = 0.0f32;
        if records.len() >= 2
            && player.velocity.x * player.velocity.x + player.velocity.y * player.velocity.y
                > MIN_ACCELERATION_SPEED_SQ
        {
            let previous = records[records.len() - 2];
            let gap = latest.tick.checked_sub(previous.tick)?;
            let dt = latest.simulation_time - previous.simulation_time;
            if gap > 0
                && gap <= MAX_ACCELERATION_TICK_GAP
                && latest.flags == previous.flags
                && dt.is_finite()
                && dt > 0.0
                && (dt / gap as f32 - interval).abs() <= interval * INTERVAL_RELATIVE_TOLERANCE
            {
                let measured = latest.velocity.sub(previous.velocity).scale(1.0 / dt);
                let horizontal = Vec3::new(measured.x, measured.y, 0.0);
                if finite(horizontal)
                    && horizontal.length_sqr()
                        <= MAX_OBSERVED_ACCELERATION * MAX_OBSERVED_ACCELERATION
                {
                    acceleration = horizontal;
                }
                let prev_spd = previous.velocity.x.hypot(previous.velocity.y);
                let cur_spd = latest.velocity.x.hypot(latest.velocity.y);
                if prev_spd > 20.0 && cur_spd > 20.0 {
                    let prev_yaw = previous.velocity.y.atan2(previous.velocity.x);
                    let cur_yaw = latest.velocity.y.atan2(latest.velocity.x);
                    let mut dyaw = cur_yaw - prev_yaw;
                    if dyaw > std::f32::consts::PI {
                        dyaw -= std::f32::consts::TAU;
                    } else if dyaw < -std::f32::consts::PI {
                        dyaw += std::f32::consts::TAU;
                    }
                    let rate = dyaw / dt;
                    if rate.is_finite() {
                        yaw_rate = rate.clamp(-4.5, 4.5);
                        // Rotation already supplies lateral acceleration in the
                        // integrator. Adding the full velocity derivative as
                        // well doubles curvature and invents speed on circles.
                        let speed_acceleration = ((cur_spd - prev_spd) / dt)
                            .clamp(-MAX_OBSERVED_ACCELERATION, MAX_OBSERVED_ACCELERATION);
                        acceleration = Vec3::new(latest.velocity.x, latest.velocity.y, 0.0)
                            .scale(speed_acceleration / cur_spd);
                    }
                }
            }
        }
        Some((interval, acceleration, yaw_rate))
    }

    fn tick_interval(&self, index: usize, address: usize) -> Option<f32> {
        let records = &self
            .tracks
            .iter()
            .find(|track| track.index == index && track.address == address)?
            .records;
        let latest = records.back()?;
        if Instant::now()
            .checked_duration_since(latest.observed_at)
            .is_none_or(|age| age > MAX_RECORD_AGE)
        {
            return None;
        }
        let mut samples = [0.0f32; MAX_INTERVAL_SAMPLES];
        let mut count = 0;
        for i in (1..records.len()).rev() {
            let newer = records[i];
            let older = records[i - 1];
            if latest
                .observed_at
                .checked_duration_since(older.observed_at)
                .is_none_or(|age| age > MAX_RECORD_AGE)
            {
                continue;
            }
            let ticks = newer.tick.checked_sub(older.tick)?;
            if ticks == 0 || ticks > MAX_LAG_TICKS {
                continue;
            }
            let interval = (newer.simulation_time - older.simulation_time) / ticks as f32;
            if interval.is_finite() && (MIN_TICK_INTERVAL..=MAX_TICK_INTERVAL).contains(&interval) {
                samples[count] = interval;
                count += 1;
                if count == samples.len() {
                    break;
                }
            }
        }
        if count < 2 {
            return None;
        }
        samples[..count].sort_by(f32::total_cmp);
        let median = samples[count / 2];
        let consistent = samples[..count]
            .iter()
            .filter(|&&value| (value - median).abs() <= median * INTERVAL_RELATIVE_TOLERANCE)
            .count();
        (consistent >= 2 && consistent * 2 > count).then_some(median)
    }

    pub fn record_self(&mut self, rec: SelfRecord) {
        if rec.pawn == 0
            || rec.tick == 0
            || rec.command <= 0
            || !finite(rec.origin)
            || !finite(rec.velocity)
            || ![rec.view.pitch, rec.view.yaw, rec.view.roll]
                .iter()
                .all(|v| v.is_finite())
            || rec
                .observed_at
                .checked_duration_since(rec.state_observed_at)
                .is_none_or(|age| age > MAX_RECORD_AGE)
        {
            self.self_records.clear();
            return;
        }
        if self
            .self_records
            .back()
            .is_some_and(|last| rec.observed_at < last.observed_at)
        {
            return;
        }
        if self.self_records.back().is_some_and(|last| {
            last.pawn != rec.pawn || rec.origin.sub(last.origin).length_sqr() > TELEPORT_DIST_SQ
        }) {
            self.clear();
        } else if self
            .self_records
            .back()
            .is_some_and(|last| rec.observed_at.duration_since(last.observed_at) > MAX_RECORD_AGE)
        {
            self.self_records.clear();
        }
        // Rebuilt/predicted commands replace only the self timeline. A local
        // rollback must not erase independent enemy simulation observations.
        while self
            .self_records
            .back()
            .is_some_and(|last| last.command >= rec.command || last.tick > rec.tick)
        {
            self.self_records.pop_back();
        }
        if self.self_records.len() >= MAX_SELF_RECORDS {
            self.self_records.pop_front();
        }
        self.self_records.push_back(rec);
    }
}

static LAGCOMP: Mutex<LagComp> = Mutex::new(LagComp::new());

pub fn clear() {
    LAGCOMP.lock().clear();
}

pub fn record_enemies(enemies: &[&PlayerSnapshot], tick: u32, observed_at: Instant) {
    let Some(mut lc) = LAGCOMP.try_lock() else {
        return;
    };
    if !lc.begin_observation(tick, observed_at) {
        return;
    }
    lc.tracks.retain(|track| {
        enemies
            .iter()
            .any(|p| p.index == track.index && p.address == track.address && p.alive)
    });
    for p in enemies {
        lc.record_at(p, tick, observed_at);
    }
}

pub fn capture_self(cmd: yandere_core::usercmd::UserCmd, state: &yandere_core::state::GameState) {
    let Some(snapshot) = state.try_snapshot() else {
        return;
    };
    let Some(mut lc) = LAGCOMP.try_lock() else {
        return;
    };
    let now = Instant::now();
    let Some(at) = snapshot.observed_at.filter(|&at| {
        snapshot.valid
            && snapshot.local_alive
            && now
                .checked_duration_since(at)
                .is_some_and(|age| age <= MAX_RECORD_AGE)
    }) else {
        lc.clear();
        return;
    };
    if !lc.begin_observation(snapshot.client_tick, at) {
        return;
    }
    if let Some(view) = cmd.view_angles() {
        lc.record_self(SelfRecord {
            pawn: snapshot.local_address,
            command: cmd.command_number(),
            tick: cmd.client_tick().max(0) as u32,
            observed_at: now,
            state_observed_at: at,
            origin: snapshot.local_origin,
            velocity: snapshot.local_velocity,
            view,
            buttons: cmd.buttons(),
        });
    } else {
        lc.self_records.clear();
    }
    // Observation history warms up with movement/AA too, not only while an
    // aimbot scans. Use the snapshot clock, never a rebuilt command's tick.
    lc.tracks.retain(|track| {
        snapshot
            .players
            .iter()
            .any(|p| p.alive && p.enemy && p.index == track.index && p.address == track.address)
    });
    for player in snapshot.players.iter().filter(|p| p.alive && p.enemy) {
        lc.record_at(player, snapshot.client_tick, at);
    }
}

pub fn diagnostics() -> String {
    let Some(lc) = LAGCOMP.try_lock() else {
        return "history=busy".into();
    };
    let valid = lc
        .tracks
        .iter()
        .map(|track| {
            track.records.back().map_or(0, |last| {
                lc.valid_records(track.index, track.address, last.tick, MAX_LAG_TICKS)
                    .len()
            })
        })
        .sum::<usize>();
    let tracks = lc.tracks.len();
    let self_records = lc.self_records.len();
    let last = lc.self_records.back().copied();
    drop(lc);
    format!(
        "history tracks={tracks} fresh_records={valid} self_records={self_records} self_last={last:?} rewind=unavailable selffc={}/{} ticks={}",
        SELF_FC_HITS.swap(0, Ordering::Relaxed),
        SELF_FC_REQS.swap(0, Ordering::Relaxed),
        SELF_FC_TICKS.load(Ordering::Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_horizon_covers_one_way_delay_and_respects_bounds() {
        for ping in 0..=500u32 {
            let ticks = extrapolation_ticks(1, ping);
            assert!((1..=16).contains(&ticks));
            assert!(ticks as f64 / 64.0 >= f64::from(ping) / 2000.0);
        }
        assert_eq!(extrapolation_ticks(1, 40), 2);
        assert_eq!(extrapolation_ticks(1, 100), 4);
        assert_eq!(extrapolation_ticks(1, u32::MAX), 16);
        assert_eq!(extrapolation_ticks(5, 100), 5);
        assert_eq!(extrapolation_ticks(1, 0), 1);
        assert_eq!(extrapolation_ticks(0, 200), 7);
    }

    #[test]
    fn self_ping_ticks_round_trip_and_zero_ping_means_no_compensation() {
        assert_eq!(ping_ticks(0), 0);
        // 40 ms RTT -> one-way 20 ms -> ceil(1.28) = 2 ticks.
        assert_eq!(ping_ticks(40), 2);
        assert_eq!(ping_ticks(100), 4);
        assert_eq!(ping_ticks(200), 7);
        // Beyond the retained window it clamps instead of extrapolating further.
        assert_eq!(ping_ticks(1000), 16);
        assert_eq!(ping_ticks(u32::MAX), 16);
    }

    #[test]
    fn stale_or_mismatched_target_cannot_supply_a_forecast() {
        let mut lc = LagComp::new();
        let mut player = mock_player(1, 0x1000, 0.0);
        player.simulation_tick = 100;
        player.simulation_time = 100.0 * CLIENT_TICK_INTERVAL;
        lc.record_at(
            &player,
            100,
            Instant::now() - MAX_RECORD_AGE - Duration::from_millis(1),
        );
        assert!(lc.forecast_context(&player).is_none());
        // Seeing the same simulation again must not renew its first-seen age.
        lc.record_at(&player, 101, Instant::now());
        assert!(lc.forecast_context(&player).is_none());
        player.simulation_tick += 1;
        player.simulation_time += CLIENT_TICK_INTERVAL;
        lc.record_at(&player, 102, Instant::now());
        assert!(lc.forecast_context(&player).is_some());
        player.origin.x += 10.0;
        assert!(lc.forecast_context(&player).is_none());
    }

    #[test]
    fn distinct_simulation_samples_survive_observation_clock_resolution() {
        let mut lc = LagComp::new();
        let at = Instant::now();
        for tick in 100..=102 {
            let mut player = mock_player(1, 0x1000, (tick - 100) as f32);
            player.simulation_tick = tick;
            player.simulation_time = tick as f32 * CLIENT_TICK_INTERVAL;
            lc.record_at(&player, tick as u32, at);
        }
        assert_eq!(lc.valid_records(1, 0x1000, 102, MAX_LAG_TICKS).len(), 3);
    }

    #[test]
    fn repeated_simulation_sample_expires_instead_of_becoming_fresh_again() {
        let mut lc = LagComp::new();
        let mut player = mock_player(1, 0x1000, 0.0);
        player.simulation_tick = 100;
        player.simulation_time = 100.0 * CLIENT_TICK_INTERVAL;
        let first = Instant::now() - MAX_RECORD_AGE - Duration::from_millis(1);
        lc.record_at(&player, 100, first);
        lc.record_at(&player, 101, Instant::now());
        assert_eq!(lc.tracks[0].records.back().unwrap().observed_at, first);
        assert!(lc.valid_records(1, 0x1000, 100, MAX_LAG_TICKS).is_empty());
    }

    #[test]
    fn old_observation_and_rebuilt_local_command_preserve_enemy_history() {
        let mut lc = LagComp::new();
        let at = Instant::now() - Duration::from_millis(10);
        for tick in 100..=102 {
            let mut p = mock_player(1, 0x1000, (tick - 100) as f32);
            p.simulation_tick = tick as i32;
            p.simulation_time = tick as f32 * CLIENT_TICK_INTERVAL;
            lc.record_at(&p, tick, at + Duration::from_millis((tick - 100) as u64));
        }
        lc.record_at(&mock_player(1, 0x1000, 0.0), 90, at);
        assert_eq!(lc.tracks[0].records.len(), 3);
        let make = |command: i64| SelfRecord {
            pawn: 0x2000,
            command,
            tick: command as u32,
            observed_at: at + Duration::from_millis(3),
            state_observed_at: at,
            origin: Vec3::default(),
            velocity: Vec3::default(),
            view: QAngle::default(),
            buttons: 0,
        };
        for cmd in 10..=12 {
            lc.record_self(make(cmd));
        }
        lc.record_self(make(11));
        assert_eq!(lc.tracks[0].records.len(), 3);
        assert_eq!(lc.self_records.len(), 2);
        assert_eq!(lc.self_records.back().unwrap().command, 11);
    }

    #[test]
    fn interval_requires_a_majority_and_acceleration_resets_on_landing_state_change() {
        let mut lc = LagComp::new();
        let at = Instant::now() - Duration::from_millis(10);
        let mut time = 100.0 * CLIENT_TICK_INTERVAL;
        let mut player = mock_player(1, 0x1000, 0.0);
        for tick in 100..=103 {
            if tick > 100 {
                time += if tick == 102 {
                    1.0 / 128.0
                } else {
                    CLIENT_TICK_INTERVAL
                };
            }
            player.simulation_tick = tick;
            player.simulation_time = time;
            player.velocity.x = 100.0 + (tick - 100) as f32 * 10.0;
            lc.record_at(
                &player,
                tick as u32,
                at + Duration::from_millis((tick - 100) as u64),
            );
            if tick == 102 {
                assert!(lc.tick_interval(1, 0x1000).is_none());
            }
        }
        assert_eq!(lc.tick_interval(1, 0x1000), Some(CLIENT_TICK_INTERVAL));
        assert!(lc.forecast_context(&player).unwrap().1.x > 0.0);
        player.simulation_tick += 1;
        player.simulation_time += CLIENT_TICK_INTERVAL;
        player.flags = 0;
        lc.record_at(&player, 104, at + Duration::from_millis(4));
        assert_eq!(lc.forecast_context(&player).unwrap().1, Vec3::default());
    }

    #[test]
    fn constant_speed_turn_does_not_add_lateral_acceleration_twice() {
        let mut lc = LagComp::new();
        let at = Instant::now() - Duration::from_millis(20);
        let mut player = mock_player(1, 0x1000, 0.0);
        player.flags = 0;
        for i in 0..4 {
            let angle = i as f32 * 0.02;
            player.simulation_tick = 100 + i;
            player.simulation_time = (100 + i) as f32 * CLIENT_TICK_INTERVAL;
            player.velocity = Vec3::new(angle.cos() * 100.0, angle.sin() * 100.0, -50.0);
            lc.record_at(
                &player,
                (100 + i) as u32,
                at + Duration::from_millis(i as u64),
            );
        }
        let (_, acceleration, rate) = lc.forecast_context(&player).unwrap();
        assert!(
            acceleration.length() < 0.01,
            "acceleration={acceleration:?}"
        );
        assert!((rate - 0.02 / CLIENT_TICK_INTERVAL).abs() < 0.001);
    }

    fn mock_player(index: usize, address: usize, x: f32) -> PlayerSnapshot {
        PlayerSnapshot {
            index,
            address,
            alive: true,
            flags: yandere_core::usercmd::FL_ONGROUND,
            collision_valid: true,
            enemy: true,
            origin: Vec3::new(x, 0.0, 0.0),
            bounds_min: Vec3::new(x - 16.0, -16.0, 0.0),
            bounds_max: Vec3::new(x + 16.0, 16.0, 72.0),
            velocity: Vec3::new(250.0, 0.0, 0.0),
            ..Default::default()
        }
    }

    #[test]
    fn repeated_snapshot_does_not_invent_simulation_ticks_and_same_tick_teleport_resets() {
        let mut lc = LagComp::new();
        let at = Instant::now();
        let mut player = mock_player(1, 0x1000, 0.0);
        player.simulation_tick = 100;
        player.simulation_time = 100.0 * CLIENT_TICK_INTERVAL;
        lc.record_at(&player, 100, at);
        lc.record_at(&player, 101, at);
        assert_eq!(lc.valid_records(1, 0x1000, 100, MAX_LAG_TICKS).len(), 1);
        assert_eq!(lc.valid_records(1, 0x1000, 100, MAX_LAG_TICKS)[0].tick, 100);
        player.origin.x = 100.0;
        lc.record_at(&player, 101, at);
        let records = lc.valid_records(1, 0x1000, 100, MAX_LAG_TICKS);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].origin.x, 100.0);
    }

    #[test]
    fn history_expires_on_wall_clock_and_death_or_invalid_simulation_clears_it() {
        let mut lc = LagComp::new();
        let mut player = mock_player(1, 0x1000, 0.0);
        player.simulation_tick = 100;
        player.simulation_time = 100.0 * CLIENT_TICK_INTERVAL;
        lc.record_at(
            &player,
            100,
            Instant::now() - MAX_RECORD_AGE - Duration::from_millis(1),
        );
        assert!(lc.valid_records(1, 0x1000, 100, MAX_LAG_TICKS).is_empty());
        player.alive = false;
        lc.record_at(&player, 101, Instant::now());
        assert!(lc.tracks.is_empty());
        player.alive = true;
        player.simulation_time = f32::NAN;
        lc.record_at(&player, 102, Instant::now());
        assert!(lc.tracks.is_empty());
    }

    #[test]
    fn observation_clock_rollback_clears_other_players_too() {
        let mut lc = LagComp::new();
        lc.record(&mock_player(1, 0x1000, 0.0), 100);
        lc.record(&mock_player(2, 0x2000, 0.0), 100);
        lc.record(&mock_player(1, 0x1000, 1.0), 90);
        assert_eq!(lc.tracks.len(), 1);
        assert!(lc.valid_records(2, 0x2000, 100, MAX_LAG_TICKS).is_empty());
    }

    #[test]
    fn selftrack_is_bounded_replaces_rebuilt_commands_and_resets_on_respawn() {
        let mut lc = LagComp::new();
        let at = Instant::now() - Duration::from_millis(100);
        let make = |command: i64| SelfRecord {
            pawn: 0x1000,
            command,
            tick: command as u32,
            observed_at: at + Duration::from_micros(command as u64),
            state_observed_at: at,
            origin: Vec3::default(),
            velocity: Vec3::default(),
            view: QAngle::default(),
            buttons: 0,
        };
        for command in 1..=64 {
            lc.record_self(make(command));
        }
        assert_eq!(lc.self_records.len(), MAX_SELF_RECORDS);
        let mut rebuilt = make(64);
        rebuilt.buttons = 2;
        lc.record_self(rebuilt);
        assert_eq!(lc.self_records.len(), MAX_SELF_RECORDS);
        assert_eq!(lc.self_records.back().unwrap().buttons, 2);
        let mut respawned = make(65);
        respawned.pawn = 0x2000;
        lc.record_self(respawned);
        assert_eq!(lc.self_records.len(), 1);
        lc.record_self(make(1));
        assert_eq!(lc.self_records.len(), 1);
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
        assert_eq!(
            lc.oldest_valid(1, 0x1000, 105, MAX_LAG_TICKS).unwrap().tick,
            100
        );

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
