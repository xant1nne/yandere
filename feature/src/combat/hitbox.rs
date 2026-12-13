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
// Command pipeline: model -> render mesh -> CHitBox set/remap.
const MODEL_HANDLES: [usize; 2] = [0x1e0, 0x210];
const MODEL_MESH_ARRAY: usize = 0x78;
const MESH_SET_FLAGS: usize = 0x164;
const MESH_SET_STORAGE: usize = 0x168;
const MESH_SET_COUNT: usize = 0x174;
const MESH_OLD_SET: usize = 0x150;
const SET_COUNT: usize = 0x28;
const SET_ARRAY: usize = 0x30;
const MODEL_REMAP_COUNT: usize = 0x220;
const MODEL_REMAP_TABLE: usize = 0x228;
const MODEL_MESH_A: usize = 0x240;
const MODEL_MESH_B: usize = 0x2f0;
const HITBOX_STRIDE: usize = 0x70;
const HITBOX_MIN: usize = 0x18;
const HITBOX_MAX: usize = 0x24;
const HITBOX_RADIUS: usize = 0x30;
const HITBOX_GROUP: usize = 0x38;
const HITBOX_TRANSLATION_ONLY: usize = 0x3d;
const HITBOX_REMAP_INDEX: usize = 0x48;
const MAX_MODEL_HITBOXES: i32 = 20;
const MAX_REMAP_ENTRIES: i32 = 4096;
const MAX_BONE_INDEX: i16 = 255;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Capsule {
    pub start: Vec3,
    pub end: Vec3,
    pub radius: f32,
    pub group: super::math::HitGroup,
}
impl Capsule {
    /// First contact on the finite shot ray, including cylindrical body and caps.
    pub fn ray_entry(self, origin: Vec3, direction: Vec3, range: f32) -> Option<f32> {
        if !super::math::finite(origin)
            || !super::math::finite(direction)
            || !super::math::finite(self.start)
            || !super::math::finite(self.end)
            || !self.radius.is_finite()
            || self.radius <= 0.0
            || !range.is_finite()
            || range <= 0.0
            || direction.length_sqr() < 1e-8
        {
            return None;
        }
        let direction = direction.normalized();
        let axis = self.end.sub(self.start);
        let offset = origin.sub(self.start);
        let length_sq = axis.length_sqr();
        let along = if length_sq > 1e-8 {
            (offset.dot(axis) / length_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if origin.sub(self.start.add(axis.scale(along))).length_sqr() <= self.radius * self.radius {
            return Some(0.0);
        }
        let mut nearest = f32::INFINITY;
        for center in [self.start, self.end] {
            let delta = origin.sub(center);
            let b = delta.dot(direction);
            let h = b * b - delta.length_sqr() + self.radius * self.radius;
            if h >= 0.0 {
                let t = -b - h.sqrt();
                if t >= 0.0 && t <= range {
                    nearest = nearest.min(t);
                }
            }
        }
        let ad = axis.dot(direction);
        let ao = axis.dot(offset);
        let a = length_sq - ad * ad;
        let b = length_sq * direction.dot(offset) - ao * ad;
        let c = length_sq * offset.length_sqr() - ao * ao - self.radius * self.radius * length_sq;
        let h = b * b - a * c;
        if a > 1e-8 && h >= 0.0 {
            for t in [(-b - h.sqrt()) / a, (-b + h.sqrt()) / a] {
                let y = ao + t * ad;
                if t >= 0.0 && t <= range && y >= 0.0 && y <= length_sq {
                    nearest = nearest.min(t);
                }
            }
        }
        nearest.is_finite().then_some(nearest)
    }
}

pub(crate) fn capsules(pawn: usize, selected: &[bool; 5]) -> Vec<Capsule> {
    use super::math::HitGroup;
    use yandere_core::memory;
    let query = || unsafe {
        let scene = memory::read_ptr(pawn.checked_add(yandere_config::offsets::PAWN_SCENE_NODE)?)?;
        let handle = MODEL_HANDLES
            .iter()
            .find_map(|offset| memory::read_ptr(scene + offset))?;
        let model = memory::read_ptr(handle)?;
        let meshes = memory::read_ptr(memory::read_ptr(model + MODEL_MESH_ARRAY)?)?;
        let set_count = memory::read::<i32>(meshes + MESH_SET_COUNT)?;
        let set = if (1..=32).contains(&set_count) {
            let flags = memory::read::<u32>(meshes + MESH_SET_FLAGS)?;
            if flags & 0x7fff_ffff != 0 {
                memory::read_ptr(meshes + MESH_SET_STORAGE)
            } else {
                Some(meshes + MESH_SET_STORAGE)
            }
        } else {
            None
        }
        .or_else(|| memory::read_ptr(meshes + MESH_OLD_SET))?;
        let count = memory::read::<i32>(set + SET_COUNT)?;
        if !(1..=MAX_MODEL_HITBOXES).contains(&count) {
            return None;
        }
        let array = memory::read_ptr(set + SET_ARRAY)?;
        let remap_count = memory::read::<i32>(model + MODEL_REMAP_COUNT)?;
        if !(1..=MAX_REMAP_ENTRIES).contains(&remap_count) {
            return None;
        }
        let remap = memory::read_ptr(model + MODEL_REMAP_TABLE)?;
        let mesh_a = memory::read_ptr(model + MODEL_MESH_A)?;
        let mesh_b = memory::read_ptr(model + MODEL_MESH_B)?;
        let remap_base =
            memory::read::<u16>(mesh_a)? as usize + memory::read::<u16>(mesh_b)? as usize;
        let bones = BoneArray::from_pawn(pawn)?;
        let mut result = Vec::with_capacity(count as usize);
        for index in 0..count as usize {
            let at = array + index * HITBOX_STRIDE;
            let (slot, group) = match memory::read::<i32>(at + HITBOX_GROUP) {
                Some(1) => (0, HitGroup::Head),
                Some(2) => (1, HitGroup::Chest),
                Some(3) => (2, HitGroup::Stomach),
                Some(4 | 5) => (3, HitGroup::Arm),
                Some(6 | 7) => (4, HitGroup::Leg),
                _ => continue,
            };
            if !selected[slot] {
                continue;
            }
            let mapped = memory::read::<u16>(at + HITBOX_REMAP_INDEX)? as usize + remap_base;
            if mapped >= remap_count as usize {
                continue;
            }
            let bone = memory::read::<i16>(remap + mapped * 2)?;
            if !(0..=MAX_BONE_INDEX).contains(&bone) {
                continue;
            }
            let transform = bones.bone(bone as usize)?;
            let mins = memory::read::<Vec3>(at + HITBOX_MIN)?;
            let maxs = memory::read::<Vec3>(at + HITBOX_MAX)?;
            let radius = memory::read::<f32>(at + HITBOX_RADIUS)?;
            if !radius.is_finite()
                || !(0.0..=100.0).contains(&radius)
                || !super::math::finite(mins)
                || !super::math::finite(maxs)
                || transform.rows.iter().flatten().any(|v| !v.is_finite())
            {
                continue;
            }
            let translation = memory::read::<u8>(at + HITBOX_TRANSLATION_ONLY)? != 0;
            let point = |p| {
                if translation {
                    transform.position().add(p)
                } else {
                    transform.transform_point(p)
                }
            };
            result.push(Capsule {
                start: point(mins),
                end: point(maxs),
                radius: if radius > 0.0 { radius } else { 1.8 },
                group,
            });
        }
        Some(result)
    };
    if pawn == 0 || !selected.iter().any(|v| *v) {
        return Vec::new();
    }
    query().unwrap_or_default()
}

/// Fallback hit capsules constructed directly from the verified `BoneArray`
/// skeleton when the internal `CModel`/`CHitBoxSet` layout is unavailable.
pub(crate) fn bone_capsules(pawn: usize, selected: &[bool; 5]) -> Vec<Capsule> {
    let Some(bones) = (unsafe { BoneArray::from_pawn(pawn) }) else {
        return Vec::new();
    };
    let positions = unsafe { bones.read_positions::<{ ids::SPINE_3 + 1 }>() };
    capsules_from_positions(selected, |bone| positions.get(bone).copied().flatten())
}

fn capsules_from_positions(
    selected: &[bool; 5],
    mut read: impl FnMut(usize) -> Option<Vec3>,
) -> Vec<Capsule> {
    use super::math::HitGroup;
    // Standard CS2 player capsule segments mapped to the 5 legitbot hitbox slots:
    // 0=Head, 1=Chest, 2=Stomach, 3=Arms, 4=Legs.
    const SEGMENTS: [(usize, HitGroup, usize, usize, f32); 13] = [
        (0, HitGroup::Head, ids::HEAD, ids::NECK, 4.3),
        (1, HitGroup::Chest, ids::SPINE_2, ids::SPINE_3, 6.2),
        (1, HitGroup::Chest, ids::SPINE_3, ids::NECK, 5.2),
        (2, HitGroup::Stomach, ids::PELVIS, ids::SPINE_1, 6.5),
        (2, HitGroup::Stomach, ids::SPINE_1, ids::SPINE_2, 6.2),
        (3, HitGroup::Arm, ids::LEFT_SHOULDER, ids::LEFT_ELBOW, 3.3),
        (3, HitGroup::Arm, ids::LEFT_ELBOW, ids::LEFT_HAND, 2.8),
        (3, HitGroup::Arm, ids::RIGHT_SHOULDER, ids::RIGHT_ELBOW, 3.3),
        (3, HitGroup::Arm, ids::RIGHT_ELBOW, ids::RIGHT_HAND, 2.8),
        (4, HitGroup::Leg, ids::LEFT_HIP, ids::LEFT_KNEE, 4.2),
        (4, HitGroup::Leg, ids::LEFT_KNEE, ids::LEFT_FOOT, 3.5),
        (4, HitGroup::Leg, ids::RIGHT_HIP, ids::RIGHT_KNEE, 4.2),
        (4, HitGroup::Leg, ids::RIGHT_KNEE, ids::RIGHT_FOOT, 3.5),
    ];
    let mut out = Vec::with_capacity(SEGMENTS.len());
    for (slot, group, a, b, radius) in SEGMENTS {
        if !selected[slot] {
            continue;
        }
        let (Some(start), Some(end)) = (read(a), read(b)) else {
            continue;
        };
        if !super::math::finite(start)
            || !super::math::finite(end)
            || start.sub(end).length_sqr() < 1.0
        {
            continue;
        }
        let (start, end) = if slot == 0 {
            let dir = start.sub(end);
            let len = dir.length_sqr().sqrt();
            if len > 0.5 && len < 20.0 {
                let top = start.add(dir.scale(2.5 / len));
                (start.sub(dir.scale(1.5 / len)), top)
            } else {
                (start, start.add(Vec3::new(0.0, 0.0, 2.5)))
            }
        } else {
            (start, end)
        };
        out.push(Capsule {
            start,
            end,
            radius,
            group,
        });
    }
    out
}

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
    fn capsule_contacts_body_caps_and_parallel_rays_without_bone_center_approximation() {
        let capsule = Capsule {
            start: Vec3::new(10.0, 0.0, -4.0),
            end: Vec3::new(10.0, 0.0, 4.0),
            radius: 1.0,
            group: super::super::math::HitGroup::Chest,
        };
        let origin = Vec3::default();
        let forward = Vec3::new(1.0, 0.0, 0.0);
        assert!((capsule.ray_entry(origin, forward, 100.0).unwrap() - 9.0).abs() < 0.001);
        assert!(capsule.ray_entry(origin, forward, 8.99).is_none());
        assert!(capsule
            .ray_entry(Vec3::new(0.0, 1.01, 0.0), forward, 100.0)
            .is_none());
        assert!(
            (capsule
                .ray_entry(Vec3::new(10.0, 0.0, -10.0), Vec3::new(0.0, 0.0, 1.0), 100.0)
                .unwrap()
                - 5.0)
                .abs()
                < 0.001
        );
        assert_eq!(
            capsule.ray_entry(Vec3::new(10.0, 0.0, 0.0), forward, 100.0),
            Some(0.0)
        );
        let sphere = Capsule {
            end: capsule.start,
            ..capsule
        };
        assert!(sphere.ray_entry(origin, forward, 100.0).is_none());
        assert!(capsule.ray_entry(origin, Vec3::default(), 100.0).is_none());
        assert!(capsule.ray_entry(origin, forward, f32::NAN).is_none());
    }
    #[test]
    fn model_capsules_follow_remap_quaternion_and_translation_only_flag() {
        use yandere_config::offsets::{
            MODEL_STATE_BONE_ARRAY, PAWN_SCENE_NODE, SCENE_NODE_MODEL_STATE,
        };
        use yandere_core::memory;
        let mut pawn = [0u8; 0x1000];
        let mut scene = [0u8; 0x300];
        let mut handle = [0usize; 1];
        let mut model = [0u8; 0x310];
        let mut mesh_array = [0usize; 1];
        let mut mesh = [0u8; 0x180];
        let mut set = [0u8; 0x40];
        let mut hitbox = [0u8; HITBOX_STRIDE];
        let remap = [7i16];
        let mesh_a = [0u16];
        let mesh_b = [0u16];
        let mut bones = [[0.0f32; 8]; 8];
        // 90-degree Y rotation; model's local z-axis becomes world x-axis.
        bones[7] = [
            10.0,
            0.0,
            4.0,
            1.0,
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
        ];
        unsafe {
            let p = pawn.as_mut_ptr() as usize;
            let s = scene.as_mut_ptr() as usize;
            let m = model.as_mut_ptr() as usize;
            let render_mesh = mesh.as_mut_ptr() as usize;
            let hs = set.as_mut_ptr() as usize;
            let hb = hitbox.as_mut_ptr() as usize;
            memory::write(p + PAWN_SCENE_NODE, s);
            memory::write(s + MODEL_HANDLES[0], handle.as_mut_ptr() as usize);
            handle[0] = m;
            memory::write(
                s + SCENE_NODE_MODEL_STATE + MODEL_STATE_BONE_ARRAY,
                bones.as_ptr() as usize,
            );
            memory::write(m + MODEL_MESH_ARRAY, mesh_array.as_mut_ptr() as usize);
            mesh_array[0] = render_mesh;
            memory::write(render_mesh + MESH_SET_COUNT, 1i32);
            memory::write(render_mesh + MESH_SET_FLAGS, 1u32);
            memory::write(render_mesh + MESH_SET_STORAGE, hs);
            memory::write(hs + SET_COUNT, 1i32);
            memory::write(hs + SET_ARRAY, hb);
            memory::write(m + MODEL_REMAP_COUNT, 1i32);
            memory::write(m + MODEL_REMAP_TABLE, remap.as_ptr() as usize);
            memory::write(m + MODEL_MESH_A, mesh_a.as_ptr() as usize);
            memory::write(m + MODEL_MESH_B, mesh_b.as_ptr() as usize);
            memory::write(hb + HITBOX_GROUP, 1i32);
            memory::write(hb + HITBOX_MIN, Vec3::new(0.0, 0.0, -4.0));
            memory::write(hb + HITBOX_MAX, Vec3::new(0.0, 0.0, 4.0));
            memory::write(hb + HITBOX_RADIUS, 1.0f32);
            let rotated = capsules(p, &[true, false, false, false, false]);
            assert_eq!(rotated.len(), 1);
            assert!((rotated[0].start.x - 6.0).abs() < 0.001);
            assert!((rotated[0].end.x - 14.0).abs() < 0.001);
            memory::write(hb + HITBOX_TRANSLATION_ONLY, 1u8);
            let translated = capsules(p, &[true, false, false, false, false]);
            assert_eq!(translated[0].start, Vec3::new(10.0, 0.0, 0.0));
            assert_eq!(translated[0].end, Vec3::new(10.0, 0.0, 8.0));
            assert!(capsules(p, &[false, true, false, false, false]).is_empty());
            memory::write(hs + SET_COUNT, MAX_MODEL_HITBOXES + 1);
            assert!(capsules(p, &[true; 5]).is_empty());
        }
    }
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

    #[test]
    fn bone_capsule_fallback_produces_ray_hittable_capsules_for_selected_groups() {
        let mut pts = [Vec3::default(); ids::SPINE_3 + 1];
        pts[ids::PELVIS] = Vec3::new(0.0, 0.0, 38.0);
        pts[ids::SPINE_1] = Vec3::new(0.0, 0.0, 46.0);
        pts[ids::SPINE_2] = Vec3::new(0.0, 0.0, 52.0);
        pts[ids::SPINE_3] = Vec3::new(0.0, 0.0, 58.0);
        pts[ids::NECK] = Vec3::new(0.0, 0.0, 62.0);
        pts[ids::HEAD] = Vec3::new(0.0, 0.0, 66.0);
        let caps =
            capsules_from_positions(&[true, true, false, false, false], |i| pts.get(i).copied());
        assert_eq!(caps.len(), 3);
        let head_hit = caps
            .iter()
            .find(|c| matches!(c.group, super::super::math::HitGroup::Head))
            .and_then(|c| {
                c.ray_entry(Vec3::new(-50.0, 0.0, 66.0), Vec3::new(1.0, 0.0, 0.0), 200.0)
            });
        assert!(head_hit.is_some());
    }
}
