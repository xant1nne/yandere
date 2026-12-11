// Config: up to MAX_MOVEMENT_TRAJECTORY_STEPS simulation samples, 64 wire events.
// Offsets: command/PB aliases come from usercmd; no payload RVAs are called.
// Command reconstruction follows the dump's separation of directional edges,
// analog movement and view events. Quantized input uses actual button edges.
use super::*;

#[derive(Clone, Copy, Debug)]
struct Edge {
    when: f32,
    button: u64,
    pressed: bool,
}

pub fn digital_movement_axes(forward: f32, side: f32) -> (f32, f32) {
    if !forward.is_finite() || !side.is_finite() || forward.hypot(side) < MOVEMENT_EPSILON {
        return (0.0, 0.0);
    }
    let mut best = (0.0, 0.0);
    let mut score = f32::NEG_INFINITY;
    for (f, s) in [
        (1.0, 0.0),
        (1.0, 1.0),
        (0.0, 1.0),
        (-1.0, 1.0),
        (-1.0, 0.0),
        (-1.0, -1.0),
        (0.0, -1.0),
        (1.0, -1.0),
    ] {
        let weight = if f != 0.0 && s != 0.0 {
            std::f32::consts::FRAC_1_SQRT_2
        } else {
            1.0
        };
        let candidate = (forward * f + side * s) * weight;
        if candidate > score {
            score = candidate;
            best = (f, s);
        }
    }
    best
}

fn direction_edges(moves: &[(f32, f32)], initial: (f32, f32)) -> Vec<Edge> {
    let initial = digital_movement_axes(initial.0, initial.1);
    let mut held = movement_buttons(0, initial.0, initial.1);
    let mut edges = Vec::new();
    for (i, &(f, s)) in moves.iter().enumerate() {
        let axes = digital_movement_axes(f, s);
        let next = movement_buttons(0, axes.0, axes.1);
        for button in [IN_FORWARD, IN_BACK, IN_MOVELEFT, IN_MOVERIGHT] {
            if (held ^ next) & button != 0 {
                edges.push(Edge {
                    when: i as f32 / moves.len() as f32,
                    button,
                    pressed: next & button != 0,
                });
            }
        }
        held = next;
    }
    edges
}

impl UserCmd {
    /// Quantized movement in the command's already selected angle frame.
    /// Never synthesizes view-angle deltas or changes base/history angles.
    pub fn directional_trajectory(self, moves: &[(f32, f32)], initial: (f32, f32)) -> bool {
        let indexed_attack = unsafe {
            let flags = read_command::<u32>(self.address + CMD_MESSAGE + PB_HAS_BITS).unwrap_or(0);
            (flags & 0x20 != 0
                && read_command::<i32>(self.address + CMD_ATTACK1_HISTORY).is_some_and(|i| i >= 0))
                || (flags & 0x40 != 0
                    && read_command::<i32>(self.address + CMD_ATTACK2_HISTORY)
                        .is_some_and(|i| i >= 0))
        };
        if indexed_attack
            || moves.is_empty()
            || moves.len() > MAX_MOVEMENT_TRAJECTORY_STEPS
            || self.buttons() & (IN_ATTACK | IN_ATTACK2) != 0
            || ![initial.0, initial.1].iter().all(|v| v.is_finite())
            || moves.iter().any(|(f, s)| !f.is_finite() || !s.is_finite())
        {
            return false;
        }
        let edges = direction_edges(moves, initial);
        let final_axes = digital_movement_axes(moves.last().unwrap().0, moves.last().unwrap().1);
        unsafe {
            let field = self.base() + BASE_SUBTICK_FIELD;
            let count = read_command::<i32>(field + REPEATED_COUNT).unwrap_or(-1);
            if !(0..=MAX_SUBTICK_STEPS).contains(&count) {
                return false;
            }
            let rep = read_command_ptr(field + REPEATED_REP);
            let mut retained = Vec::new();
            let mut reusable = Vec::new();
            for i in 0..count as usize {
                let Some(p) = rep.and_then(|r| read_command_ptr(r + REPEATED_ELEMENTS + i * 8))
                else {
                    return false;
                };
                let Some(flags) = read_command::<u32>(p + PB_HAS_BITS) else {
                    return false;
                };
                let button = read_command::<u64>(p + SUBTICK_BUTTON).unwrap_or(0);
                if button & !MOVEMENT_DIRECTION_MASK != 0 || flags & !0x1f != 0 {
                    retained.push(p);
                } else {
                    reusable.push(p);
                }
            }
            if retained.len() + edges.len() > MAX_SUBTICK_STEPS as usize {
                return false;
            }
            let needed = edges.len().saturating_sub(reusable.len());
            for _ in 0..needed {
                if !self.push_subtick_button(0, 0.0, false) {
                    guarded_write(field + REPEATED_COUNT, count);
                    return false;
                }
            }
            let rep = read_command_ptr(field + REPEATED_REP);
            for i in 0..needed {
                let Some(p) = rep.and_then(|r| {
                    read_command_ptr(r + REPEATED_ELEMENTS + (count as usize + i) * 8)
                }) else {
                    guarded_write(field + REPEATED_COUNT, count);
                    return false;
                };
                reusable.push(p);
            }
            // Only after capacity is secured, replace movement fields. Real view
            // samples and combined action events remain in the active timeline.
            for &p in &retained {
                let flags = read_command::<u32>(p + PB_HAS_BITS).unwrap_or(0);
                let button =
                    read_command::<u64>(p + SUBTICK_BUTTON).unwrap_or(0) & !MOVEMENT_DIRECTION_MASK;
                if !guarded_write(p + SUBTICK_BUTTON, button)
                    || !guarded_write(p + SUBTICK_ANALOG_FORWARD, [0.0f32; 2])
                    || !guarded_write(
                        p + PB_HAS_BITS,
                        (flags & !0x18) & if button == 0 { !3 } else { u32::MAX },
                    )
                    || !guarded_write(p + PB_CACHED_BITS, 0u32)
                {
                    return false;
                }
            }
            for (edge, &p) in edges.iter().zip(&reusable) {
                if !guarded_write(p + SUBTICK_BUTTON, edge.button)
                    || !guarded_write(p + SUBTICK_PRESSED, edge.pressed)
                    || !guarded_write(p + SUBTICK_WHEN, edge.when)
                    || !guarded_write(p + SUBTICK_ANALOG_FORWARD, [0.0f32; 2])
                    || !guarded_write(p + SUBTICK_YAW_DELTA, 0.0f32)
                    || !guarded_write(p + PB_HAS_BITS, SUBTICK_BUTTON_BITS)
                    || !guarded_write(p + PB_CACHED_BITS, 0u32)
                {
                    return false;
                }
            }
            retained.extend_from_slice(&reusable[..edges.len()]);
            retained.sort_by(|a, b| {
                read_command::<f32>(*a + SUBTICK_WHEN)
                    .unwrap_or(0.0)
                    .total_cmp(&read_command::<f32>(*b + SUBTICK_WHEN).unwrap_or(0.0))
            });
            let active = retained.len();
            retained.extend_from_slice(&reusable[edges.len()..]);
            if let Some(rep) = rep {
                for (i, p) in retained.into_iter().enumerate() {
                    if !guarded_write(rep + REPEATED_ELEMENTS + i * 8, p) {
                        return false;
                    }
                }
            } else if active != 0 {
                return false;
            }
            guarded_write(field + REPEATED_COUNT, active as i32)
                && self.set_forward_move(final_axes.0)
                && self.set_side_move(final_axes.1)
                && self.sync_movement_buttons()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_backends_preserve_view_and_action_events_during_replay() {
        let _lock = crate::mutation::TEST_MUTATION_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for digital in [false, true] {
            let mut command = [0u64; 32];
            let mut base = [0u64; 32];
            let mut angles = [0u64; 8];
            let mut buttons = [0u64; 8];
            let mut steps = [[0u64; 8]; MAX_MOVEMENT_TRAJECTORY_STEPS + 3];
            let mut rep = vec![steps.len()];
            rep.extend(steps.iter_mut().map(|p| p.as_mut_ptr() as usize));
            let address = command.as_mut_ptr() as usize;
            let b = base.as_mut_ptr() as usize;
            let view_event = rep[2];
            let jump_event = rep[1];
            let use_event = rep[3];
            unsafe {
                memory::write(address + CMD_BASE_CMD, b);
                memory::write(b + BASE_BUTTON_STATE, buttons.as_mut_ptr() as usize);
                memory::write(b + BASE_VIEW_ANGLES, angles.as_mut_ptr() as usize);
                memory::write(
                    angles.as_mut_ptr() as usize + PB_ANGLE_VALUE,
                    [89.0f32, 180.0, 0.0],
                );
                memory::write(b + BASE_SUBTICK_FIELD + REPEATED_COUNT, steps.len() as i32);
                memory::write(
                    b + BASE_SUBTICK_FIELD + REPEATED_REP,
                    rep.as_mut_ptr() as usize,
                );
                memory::write(jump_event + PB_HAS_BITS, 7u32);
                memory::write(jump_event + SUBTICK_BUTTON, IN_JUMP);
                memory::write(jump_event + SUBTICK_PRESSED, true);
                memory::write(jump_event + SUBTICK_WHEN, 0.5f32);
                memory::write(view_event + PB_HAS_BITS, 0x64u32);
                memory::write(view_event + SUBTICK_PITCH_DELTA, 3.0f32);
                memory::write(view_event + SUBTICK_YAW_DELTA, 12.0f32);
                memory::write(view_event + SUBTICK_WHEN, 0.25f32);
                memory::write(use_event + PB_HAS_BITS, 7u32);
                memory::write(use_event + SUBTICK_BUTTON, IN_USE);
                memory::write(use_event + SUBTICK_PRESSED, true);
                let moves = std::array::from_fn::<_, MAX_MOVEMENT_TRAJECTORY_STEPS, _>(|i| {
                    [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)][i / 8]
                });
                struct Reset;
                impl Drop for Reset {
                    fn drop(&mut self) {
                        crate::mutation::set_allowed(false);
                    }
                }
                crate::mutation::set_allowed(true);
                let _reset = Reset;
                let cmd = UserCmd::from_raw(address).unwrap();
                memory::write(address + CMD_MESSAGE + PB_HAS_BITS, 0x20u32);
                memory::write(address + CMD_ATTACK1_HISTORY, 0i32);
                let no_move = [(0.0, 0.0)];
                assert!(!cmd.directional_trajectory(&no_move, (0.0, 0.0)));
                assert!(!cmd.movement_trajectory(&no_move, (0.0, 0.0)));
                assert_eq!(
                    memory::read::<i32>(b + BASE_SUBTICK_FIELD + REPEATED_COUNT),
                    Some(steps.len() as i32)
                );
                memory::write(address + CMD_MESSAGE + PB_HAS_BITS, 0u32);
                memory::write(address + CMD_ATTACK1_HISTORY, -1i32);
                if digital {
                    let burst = std::array::from_fn::<_, MAX_MOVEMENT_TRAJECTORY_STEPS, _>(|i| {
                        if i % 2 == 0 {
                            (1.0, 0.0)
                        } else {
                            (-1.0, 0.0)
                        }
                    });
                    assert!(!cmd.directional_trajectory(&burst, (0.0, 0.0)));
                    assert_eq!(
                        memory::read::<i32>(b + BASE_SUBTICK_FIELD + REPEATED_COUNT),
                        Some(steps.len() as i32)
                    );
                }
                let expected_count = if digital {
                    direction_edges(&moves, (0.0, 0.0)).len() + 3
                } else {
                    moves.len() + 3
                };
                for _ in 0..20 {
                    assert!(if digital {
                        cmd.directional_trajectory(&moves, (0.0, 0.0))
                    } else {
                        cmd.movement_trajectory(&moves, (0.0, 0.0))
                    });
                    assert_eq!(cmd.view_angles(), Some(QAngle::new(89.0, 180.0, 0.0)));
                    assert_eq!(memory::read::<u32>(view_event + PB_HAS_BITS), Some(0x64));
                    assert_eq!(
                        memory::read::<f32>(view_event + SUBTICK_PITCH_DELTA),
                        Some(3.0)
                    );
                    assert_eq!(
                        memory::read::<f32>(view_event + SUBTICK_YAW_DELTA),
                        Some(12.0)
                    );
                    assert_eq!(
                        memory::read::<u64>(jump_event + SUBTICK_BUTTON),
                        Some(IN_JUMP)
                    );
                    assert_eq!(
                        memory::read::<u64>(use_event + SUBTICK_BUTTON),
                        Some(IN_USE)
                    );
                    let count = memory::read::<i32>(b + BASE_SUBTICK_FIELD + REPEATED_COUNT)
                        .unwrap() as usize;
                    assert_eq!(count, expected_count);
                    let mut pointers = rep[1..=count].to_vec();
                    pointers.sort_unstable();
                    pointers.dedup();
                    assert_eq!(pointers.len(), count);
                    for &p in &rep[1..=count] {
                        if p != view_event {
                            assert_eq!(memory::read::<u32>(p + PB_HAS_BITS).unwrap() & 0x60, 0);
                        }
                        if digital && p != view_event && p != jump_event && p != use_event {
                            assert_eq!(
                                memory::read::<u64>(p + SUBTICK_BUTTON)
                                    .unwrap()
                                    .count_ones(),
                                1
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn digital_edges_replay_each_sample_without_view_rotation() {
        let moves = [(1.0, 0.0), (0.7, 0.7), (-1.0, 0.0), (0.0, -1.0), (0.0, 0.0)];
        let edges = direction_edges(&moves, (0.0, 0.0));
        let mut held = 0;
        for (i, axes) in moves.iter().enumerate() {
            for e in edges
                .iter()
                .filter(|e| e.when == i as f32 / moves.len() as f32)
            {
                assert_eq!(e.button.count_ones(), 1);
                assert_eq!(e.button & !MOVEMENT_DIRECTION_MASK, 0);
                if e.pressed {
                    held |= e.button;
                } else {
                    held &= !e.button;
                }
            }
            let expected = digital_movement_axes(axes.0, axes.1);
            assert_eq!(held, movement_buttons(0, expected.0, expected.1));
        }
        assert_eq!(held, 0);
        assert!(edges.iter().all(|e| (0.0..1.0).contains(&e.when)));
    }
}
