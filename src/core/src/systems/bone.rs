// Config block: PAWN_SCENE_NODE=0x330, SCENE_NODE_MODEL_STATE=0x140, MODEL_STATE_BONE_ARRAY=0x80, BONE_STRIDE=0x20.
// IDA: CalculateWorldSpaceBones читает *(scene_node + 0x1C0), каждая кость — CTransform 0x20:
//   +0x00 VectorAligned xyz(+w), +0x10 Quaternion (x,y,z,w).
use crate::{math::Mat3x4, memory};
use yandere_config::constants::BONE_STRIDE;
use yandere_config::offsets::{MODEL_STATE_BONE_ARRAY, PAWN_SCENE_NODE, SCENE_NODE_MODEL_STATE};

/// CS2 player skeleton indices, 1:1 with the verified C++ reference
/// (`utilities/cstypes.hpp` → `cstypes::bone_ids`). All player/agent models in
/// CS2 share this layout, so skeleton drawing never has to call the slow game
/// `GetBonePositionByName` resolver (that call takes an engine lock and cost
/// ~1 ms per bone in the first playtest).
pub mod ids {
    pub const PELVIS: usize = 1;
    /// CS2 names them spine_0..spine_3; the reference numbers them 1..4 because
    /// it starts counting after `spine_0`.
    pub const SPINE_0: usize = 2;
    pub const SPINE_1: usize = 3;
    pub const SPINE_2: usize = 4;
    pub const NECK: usize = 6;
    pub const HEAD: usize = 7;
    pub const LEFT_SHOULDER: usize = 9;
    pub const LEFT_ELBOW: usize = 10;
    pub const LEFT_HAND: usize = 11;
    pub const RIGHT_SHOULDER: usize = 13;
    pub const RIGHT_ELBOW: usize = 14;
    pub const RIGHT_HAND: usize = 15;
    pub const LEFT_HIP: usize = 17;
    pub const LEFT_KNEE: usize = 18;
    pub const LEFT_FOOT: usize = 19;
    pub const RIGHT_HIP: usize = 20;
    pub const RIGHT_KNEE: usize = 21;
    pub const RIGHT_FOOT: usize = 22;
    /// spine_3 in CS2 naming lives at index 23 (after both arms).
    pub const SPINE_3: usize = 23;
}

/// Skeleton segments, 1:1 with Celerity `draw_skeleton` bone pairs.
pub const SKELETON_PAIRS: [(usize, usize); 18] = [
    (ids::HEAD, ids::NECK),
    (ids::NECK, ids::SPINE_3),
    (ids::SPINE_3, ids::SPINE_2),
    (ids::SPINE_2, ids::SPINE_1),
    (ids::SPINE_1, ids::SPINE_0),
    (ids::SPINE_0, ids::PELVIS),
    (ids::SPINE_3, ids::LEFT_SHOULDER),
    (ids::LEFT_SHOULDER, ids::LEFT_ELBOW),
    (ids::LEFT_ELBOW, ids::LEFT_HAND),
    (ids::SPINE_3, ids::RIGHT_SHOULDER),
    (ids::RIGHT_SHOULDER, ids::RIGHT_ELBOW),
    (ids::RIGHT_ELBOW, ids::RIGHT_HAND),
    (ids::PELVIS, ids::LEFT_HIP),
    (ids::LEFT_HIP, ids::LEFT_KNEE),
    (ids::LEFT_KNEE, ids::LEFT_FOOT),
    (ids::PELVIS, ids::RIGHT_HIP),
    (ids::RIGHT_HIP, ids::RIGHT_KNEE),
    (ids::RIGHT_KNEE, ids::RIGHT_FOOT),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct BoneArray {
    base: usize,
}

impl BoneArray {
    #[inline]
    pub unsafe fn from_pawn(pawn: usize) -> Option<Self> {
        let scene_node = memory::read_ptr(pawn + PAWN_SCENE_NODE)?;
        let model_state = scene_node + SCENE_NODE_MODEL_STATE;
        let base = memory::read_ptr(model_state + MODEL_STATE_BONE_ARRAY)?;
        Some(Self { base })
    }

    #[inline]
    pub fn is_valid(self) -> bool {
        self.base != 0
    }

    /// CTransform -> Mat3x4 (row-major): поворот из quaternion, позиция в 4-й колонке.
    #[inline]
    pub unsafe fn bone(self, index: usize) -> Option<Mat3x4> {
        if self.base == 0 {
            return None;
        }
        let raw = memory::read::<[f32; 8]>(self.base + index * BONE_STRIDE)?;
        let (x, y, z) = (raw[0], raw[1], raw[2]);
        let (qx, qy, qz, qw) = (raw[4], raw[5], raw[6], raw[7]);
        let r00 = 1.0 - 2.0 * (qy * qy + qz * qz);
        let r01 = 2.0 * (qx * qy - qz * qw);
        let r02 = 2.0 * (qx * qz + qy * qw);
        let r10 = 2.0 * (qx * qy + qz * qw);
        let r11 = 1.0 - 2.0 * (qx * qx + qz * qz);
        let r12 = 2.0 * (qy * qz - qx * qw);
        let r20 = 2.0 * (qx * qz - qy * qw);
        let r21 = 2.0 * (qy * qz + qx * qw);
        let r22 = 1.0 - 2.0 * (qx * qx + qy * qy);
        Some(Mat3x4::from_raw(&[
            r00, r01, r02, x, r10, r11, r12, y, r20, r21, r22, z,
        ]))
    }

    #[inline]
    pub unsafe fn position(self, index: usize) -> Option<crate::math::Vec3> {
        if self.base == 0 {
            return None;
        }
        let raw = memory::read::<[f32; 3]>(self.base + index * BONE_STRIDE)?;
        Some(crate::math::Vec3::new(raw[0], raw[1], raw[2]))
    }

    /// Reads `N` bone positions with a single `VirtualQuery` range check instead
    /// of one syscall per bone (24x fewer kernel transitions per player in ESP).
    #[inline]
    pub unsafe fn read_positions<const N: usize>(self) -> [Option<crate::math::Vec3>; N] {
        let mut out = [None; N];
        if self.base == 0 || N == 0 {
            return out;
        }
        let Some(total_bytes) = N.checked_mul(BONE_STRIDE) else {
            return out;
        };
        let Some(bytes) = memory::read_bytes(self.base, total_bytes) else {
            return out;
        };
        for (index, slot) in out.iter_mut().enumerate() {
            let start = index * BONE_STRIDE;
            let mut raw = [0.0f32; 3];
            for axis in 0..3 {
                raw[axis] = f32::from_le_bytes(
                    bytes[start + axis * 4..start + axis * 4 + 4]
                        .try_into()
                        .unwrap(),
                );
            }
            if raw.iter().all(|v| v.is_finite()) {
                *slot = Some(crate::math::Vec3::new(raw[0], raw[1], raw[2]));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_read_positions_matches_stride_and_rejects_non_finite() {
        let mut buf = [0u8; BONE_STRIDE * 4];
        unsafe {
            let base = buf.as_mut_ptr() as usize;
            std::ptr::write_unaligned(base as *mut [f32; 3], [1.0, 2.0, 3.0]);
            std::ptr::write_unaligned((base + BONE_STRIDE) as *mut [f32; 3], [f32::NAN, 0.0, 0.0]);
            std::ptr::write_unaligned((base + BONE_STRIDE * 2) as *mut [f32; 3], [4.0, 5.0, 6.0]);
            let array = BoneArray { base };
            let positions = array.read_positions::<3>();
            assert_eq!(positions[0], Some(crate::math::Vec3::new(1.0, 2.0, 3.0)));
            assert_eq!(positions[1], None);
            assert_eq!(positions[2], Some(crate::math::Vec3::new(4.0, 5.0, 6.0)));
        }
    }
}
