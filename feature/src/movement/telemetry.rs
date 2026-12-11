// Config: bounded 512-command queue, drained by the existing background owner.
// Offsets: UserCmd/Pawn accessors own all build/schema aliases.
// Observed client positions are not server acknowledgements or correction events.
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use yandere_core::{
    math::{QAngle, Vec3},
    pawn::Pawn,
    usercmd::UserCmd,
};

const MAX_SAMPLES: usize = 512;
static SAMPLES: Mutex<VecDeque<Record>> = Mutex::new(VecDeque::new());
static DROPPED: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    command: i64,
    tick: i32,
    pawn: usize,
    origin: Option<Vec3>,
    velocity: Option<Vec3>,
    flags: Option<u32>,
    view: Option<QAngle>,
    history_view: Option<QAngle>,
    buttons: u64,
    axes: (f32, f32),
}

impl Sample {
    pub fn capture(cmd: UserCmd) -> Self {
        let pawn = unsafe { Pawn::local() };
        Self {
            command: cmd.command_number(),
            tick: cmd.client_tick(),
            pawn: pawn.map_or(0, |p| p.address),
            origin: pawn.and_then(|p| p.origin()),
            velocity: pawn.and_then(|p| p.abs_velocity()),
            flags: pawn.and_then(|p| p.flags()),
            view: cmd.view_angles(),
            history_view: cmd.last_history_view(),
            buttons: cmd.buttons(),
            axes: (cmd.forward_move(), cmd.side_move()),
        }
    }
}

struct Record {
    at: Instant,
    elapsed_us: u64,
    before: Sample,
    after: Sample,
    finalized: Sample,
}

pub fn record(start: Instant, before: Sample, after: Sample, finalized: Sample) {
    let Some(mut samples) = SAMPLES.try_lock() else {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    };
    if samples.len() == MAX_SAMPLES {
        samples.pop_front();
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
    samples.push_back(Record {
        at: start,
        elapsed_us: start.elapsed().as_micros() as u64,
        before,
        after,
        finalized,
    });
}

pub fn drain() -> Vec<String> {
    let records = {
        let mut queue = SAMPLES.lock();
        std::mem::take(&mut *queue)
    };
    let now = Instant::now();
    let mut lines = Vec::with_capacity(records.len() + 1);
    let dropped = DROPPED.swap(0, Ordering::Relaxed);
    if dropped != 0 {
        lines.push(format!("cmd_trace dropped={dropped}"));
    }
    for record in records {
        let a = record.before;
        let b = record.after;
        let f = record.finalized;
        lines.push(format!(
            "cmd_trace age_us={} ready_us={} command={} tick={} pawn=0x{:x} origin={:?} velocity={:?} flags={:?} view_in={:?} view_out={:?} axes_in={:?} axes_out={:?} buttons_in={} buttons_out={} command_after={} tick_after={} view_final={:?} history_out={:?} history_final={:?} axes_final={:?} native_changed={} ack=unavailable",
            now.saturating_duration_since(record.at).as_micros(), record.elapsed_us,
            a.command, a.tick, a.pawn, a.origin, a.velocity, a.flags,
            a.view, b.view, a.axes, b.axes, a.buttons, b.buttons, b.command, b.tick,
            f.view, b.history_view, f.history_view, f.axes,
            b.command != f.command || b.tick != f.tick || b.view != f.view || b.history_view != f.history_view || b.axes != f.axes || b.buttons != f.buttons
        ));
    }
    lines
}
