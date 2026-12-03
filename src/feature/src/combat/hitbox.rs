// Config block: индексы костей и hitbox-групп фиксируются в config::offsets после дампа.
use yandere_core::{bone::BoneArray, math::Vec3};

pub const HEAD: usize = 6;
pub const CHEST: usize = 4;
pub const STOMACH: usize = 3;
pub const ARMS: usize = 9;
pub const LEGS: usize = 14;
pub const FEET: usize = 16;

pub const ALL: [usize; 6] = [HEAD, CHEST, STOMACH, ARMS, LEGS, FEET];

#[derive(Clone, Copy, Debug)]
pub struct HitPoint {
    pub position: Vec3,
    pub group: super::math::HitGroup,
}

/// Keep hitgroup identity even when an earlier selected bone cannot be read.
pub fn extract(pawn: usize, selected: &[bool; 6]) -> Vec<HitPoint> {
    let out = Vec::new();
    if pawn == 0 {
        return out;
    }
    let Some(bones) = (unsafe { BoneArray::from_pawn(pawn) }) else {
        return out;
    };
    selected_points(selected, |bone| unsafe { bones.position(bone) })
}

fn selected_points(
    selected: &[bool; 6],
    mut read: impl FnMut(usize) -> Option<Vec3>,
) -> Vec<HitPoint> {
    use super::math::HitGroup;
    const GROUPS: [HitGroup; 6] = [
        HitGroup::Head,
        HitGroup::Chest,
        HitGroup::Stomach,
        HitGroup::Arm,
        HitGroup::Leg,
        HitGroup::Leg,
    ];
    let mut out = Vec::with_capacity(6);
    for (index, bone) in ALL.iter().enumerate() {
        if !selected[index] {
            continue;
        }
        if let Some(point) = read(*bone).filter(|p| super::math::finite(*p)) {
            out.push(HitPoint {
                position: point,
                group: GROUPS[index],
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_head_does_not_turn_chest_damage_into_head_damage() {
        let selected = [true, true, false, false, false, false];
        let points = selected_points(&selected, |bone| {
            (bone == CHEST).then_some(Vec3::new(10.0, 20.0, 50.0))
        });
        assert_eq!(points.len(), 1);
        assert!(matches!(
            points[0].group,
            super::super::math::HitGroup::Chest
        ));
        let invalid = selected_points(&selected, |_| Some(Vec3::new(f32::NAN, 0.0, 0.0)));
        assert!(invalid.is_empty());
    }
}
