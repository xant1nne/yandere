// Config block: индексы костей и hitbox-групп фиксируются в config::offsets после дампа.
use yandere_core::{
    bone::{ids, BoneArray},
    math::Vec3,
};

pub const HEAD: usize = ids::HEAD;
pub const CHEST: usize = ids::SPINE_2;
pub const STOMACH: usize = ids::SPINE_1;
pub const ARMS: usize = ids::LEFT_ELBOW;
pub const LEGS: usize = ids::LEFT_KNEE;
pub const FEET: usize = ids::LEFT_FOOT;

const GROUP_BONES: [&[usize]; 6] = [
    &[HEAD],
    &[CHEST],
    &[STOMACH],
    &[ARMS, ids::RIGHT_ELBOW],
    &[ids::LEFT_HIP, ids::RIGHT_HIP, LEGS, ids::RIGHT_KNEE],
    &[FEET, ids::RIGHT_FOOT],
];
const MAX_HIT_POINTS: usize = 11;
const REQUIRED_BONE_COUNT: usize = ids::RIGHT_FOOT + 1;

#[derive(Clone, Copy, Debug)]
pub struct HitPoint {
    pub position: Vec3,
    pub group: super::math::HitGroup,
}

/// Keep hitgroup identity even when an earlier selected bone cannot be read.
pub fn extract(pawn: usize, selected: &[bool; 6]) -> Vec<HitPoint> {
    let out = Vec::new();
    if pawn == 0 || !selected.iter().any(|&enabled| enabled) {
        return out;
    }
    let Some(bones) = (unsafe { BoneArray::from_pawn(pawn) }) else {
        return out;
    };
    let positions = unsafe { bones.read_positions::<REQUIRED_BONE_COUNT>() };
    selected_points(selected, |bone| positions.get(bone).copied().flatten())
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
    let mut out = Vec::with_capacity(MAX_HIT_POINTS);
    for (index, bones) in GROUP_BONES.iter().enumerate() {
        if !selected[index] {
            continue;
        }
        for &bone in *bones {
            if let Some(point) = read(bone).filter(|p| super::math::finite(*p)) {
                out.push(HitPoint {
                    position: point,
                    group: GROUPS[index],
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn head_and_limb_groups_follow_the_shared_skeleton_and_include_both_sides() {
        assert_eq!(HEAD, ids::HEAD);
        assert_ne!(HEAD, ids::NECK);
        let points = selected_points(&[false, false, false, true, true, true], |bone| {
            Some(Vec3::new(bone as f32, 0.0, 0.0))
        });
        assert_eq!(points.len(), 8);
        assert!(points
            .iter()
            .any(|p| p.position.x == ids::RIGHT_ELBOW as f32
                && matches!(p.group, super::super::math::HitGroup::Arm)));
        assert!(points.iter().any(|p| p.position.x == ids::RIGHT_KNEE as f32
            && matches!(p.group, super::super::math::HitGroup::Leg)));
        assert!(points
            .iter()
            .any(|p| p.position.x == ids::RIGHT_FOOT as f32));
    }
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
