// Config: jitter arithmetic from second payload RVA 0x1a0af0 / 0x1a3c40.
// Offsets: none. Four-way weights read from image RVA 0x583278.
// Adaptation: command number supplies a replay-stable phase/random seed;
// foreign callback state and foreign pointers are not copied into our process.
const LIMIT: f32 = 180.0;
const FOUR_WAY: [f32; 4] = [-1.0, 0.0, 1.0, 0.0];
const RANDOM_SCALE: f32 = 65535.0;

pub(super) fn jitter(style: usize, range: f32, command: u32, blocked: bool) -> Option<f32> {
    if !range.is_finite() || style > 3 {
        return None;
    }
    if blocked {
        return Some(0.0);
    }
    let range = range.clamp(-LIMIT, LIMIT);
    Some(match style {
        0 => {
            if command & 1 == 0 {
                0.0
            } else {
                range
            }
        }
        1 => {
            if command & 1 == 0 {
                -range * 0.5
            } else {
                range * 0.5
            }
        }
        2 => {
            let mut random = command;
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            ((range * 2.0 * (random & 0xffff) as f32 / RANDOM_SCALE) - range) * 0.5
        }
        _ => range * FOUR_WAY[(command & 3) as usize],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovered_offset_center_and_four_way_sequences_match_table() {
        let sequence = |style| {
            (0..4)
                .map(|i| jitter(style, 60.0, i, false).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(sequence(0), [0.0, 60.0, 0.0, 60.0]);
        assert_eq!(sequence(1), [-30.0, 30.0, -30.0, 30.0]);
        assert_eq!(sequence(3), [-60.0, 0.0, 60.0, 0.0]);
    }
    #[test]
    fn replay_does_not_advance_random_or_periodic_phase() {
        for style in 0..4 {
            for command in [1, 32, 333, u32::MAX] {
                let value = jitter(style, 90.0, command, false).unwrap();
                for _ in 0..100 {
                    assert_eq!(jitter(style, 90.0, command, false), Some(value));
                }
                if style == 2 {
                    assert!(value.abs() <= 45.0);
                }
                assert_eq!(jitter(style, 90.0, command, true), Some(0.0));
            }
        }
        assert!(jitter(4, 90.0, 0, false).is_none());
        assert!(jitter(0, f32::NAN, 0, false).is_none());
    }
}
