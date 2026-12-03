// Config: existing Hit/Miss toggles; only verified local weapon_fire/player_hurt events.
// Timeout is an unconfirmed shot, never an invented spread/resolver diagnosis.
use parking_lot::Mutex;
use std::{
    collections::VecDeque,
    sync::LazyLock,
    time::{Duration, Instant},
};
use yandere_core::{pawn::Pawn, state::GameState};
const MAX_PENDING: usize = 16;
const INTENT_TTL: Duration = Duration::from_millis(250);
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(1);
#[derive(Clone)]
struct Intent {
    controller: usize,
    name: String,
    at: Instant,
}
struct Shot {
    target: Option<Intent>,
    at: Instant,
}
#[derive(Default)]
struct FeedState {
    pending: VecDeque<Shot>,
    intent: Option<Intent>,
    local: usize,
}
impl FeedState {
    fn local(&mut self, local: usize) {
        if local != self.local {
            *self = Self {
                local,
                ..Self::default()
            };
        }
    }
    fn fire(&mut self, now: Instant) {
        let target = self
            .intent
            .take()
            .filter(|i| now.saturating_duration_since(i.at) <= INTENT_TTL);
        if self.pending.len() == MAX_PENDING {
            self.pending.pop_front();
        }
        self.pending.push_back(Shot { target, at: now });
    }
    fn hurt(&mut self, controller: usize) {
        let index = self
            .pending
            .iter()
            .position(|s| {
                s.target
                    .as_ref()
                    .is_some_and(|t| t.controller == controller)
            })
            .or_else(|| (!self.pending.is_empty()).then_some(0));
        if let Some(index) = index {
            self.pending.remove(index);
        }
    }
    fn expire(&mut self, now: Instant) -> Vec<String> {
        let mut names = Vec::new();
        while self
            .pending
            .front()
            .is_some_and(|s| now.saturating_duration_since(s.at) >= CONFIRM_TIMEOUT)
        {
            let shot = self.pending.pop_front().unwrap();
            names.push(
                shot.target
                    .map(|t| t.name)
                    .unwrap_or_else(|| "unknown target".into()),
            );
        }
        names
    }
}
static FEED: LazyLock<Mutex<FeedState>> = LazyLock::new(|| Mutex::new(FeedState::default()));

pub fn note_intent(pawn: usize) {
    let state = yandere_core::state();
    let settings = state.settings();
    if !settings.misc.hit_log && !settings.misc.miss_log {
        return;
    }
    drop(settings);
    let Some(controller) = (unsafe { Pawn::new(pawn).controller() }) else {
        return;
    };
    let name = Pawn::player_name(controller).unwrap_or_else(|| "target".into());
    let Some(local) = (unsafe { Pawn::local() }) else {
        return;
    };
    let mut feed = FEED.lock();
    feed.local(local.address);
    feed.intent = Some(Intent {
        controller,
        name,
        at: Instant::now(),
    });
}
pub fn observe_fire(local: usize) {
    let mut feed = FEED.lock();
    feed.local(local);
    feed.fire(Instant::now());
}
pub fn observe_hurt(
    local: usize,
    controller: usize,
    name: &str,
    group: i32,
    damage: i32,
    hp: i32,
    hit_on: bool,
) {
    if damage <= 0 || hp < 0 {
        return;
    }
    let mut feed = FEED.lock();
    feed.local(local);
    feed.hurt(controller);
    drop(feed);
    if hit_on {
        let group = match group {
            1 => "head",
            2 => "chest",
            3 => "stomach",
            4 => "left arm",
            5 => "right arm",
            6 => "left leg",
            7 => "right leg",
            8 => "neck",
            _ => "unknown",
        };
        yandere_core::event_log::push_hit(name, group, damage, hp);
    }
}
pub fn tick(state: &GameState) {
    let settings = state.settings();
    let enabled = settings.misc.hit_log || settings.misc.miss_log;
    let miss_on = settings.misc.miss_log;
    drop(settings);
    let snapshot = state.snapshot();
    let local = if enabled && snapshot.valid {
        snapshot.local_address
    } else {
        0
    };
    drop(snapshot);
    let mut feed = FEED.lock();
    feed.local(local);
    if local == 0 {
        return;
    }
    let expired = feed.expire(Instant::now());
    drop(feed);
    if miss_on {
        for name in expired {
            yandere_core::event_log::push_unconfirmed(&name);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmed_hit_removes_pending_shot_and_unknown_shot_is_not_called_spread() {
        let now = Instant::now();
        let mut feed = FeedState::default();
        feed.fire(now);
        feed.hurt(123);
        assert!(feed.expire(now + CONFIRM_TIMEOUT).is_empty());
        feed.fire(now);
        assert_eq!(feed.expire(now + CONFIRM_TIMEOUT), vec!["unknown target"]);
    }
    #[test]
    fn local_change_discards_old_shots_and_stale_intent() {
        let now = Instant::now();
        let mut feed = FeedState::default();
        feed.intent = Some(Intent {
            controller: 1,
            name: "old".into(),
            at: now,
        });
        feed.fire(now + INTENT_TTL + Duration::from_millis(1));
        assert!(feed.pending[0].target.is_none());
        feed.local(100);
        assert!(feed.pending.is_empty());
    }
}
