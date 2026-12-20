// 3D volumetric ground snow heightfield generator.
// Traces sky-exposed visible world brushes (`MASK_GROUND`) in 512u tiles on
// the game thread, stitches 3x3 neighbor borders seamlessly, and publishes
// smooth 3D drift meshes to `yandere_render::deep_snow`.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use yandere_core::math::Vec3;
use yandere_core::state::GameState;
use yandere_core::{engine, pawn::Pawn, trace};
use yandere_render::deep_snow::{SnowTileMesh, SnowVertex};

const CELL: f32 = 16.0;
const N: usize = 32; // 32x32 cells = 512x512 world units per tile
const PAD: usize = 1; // 1-cell neighbor border on each side for seamless 3x3 stitching
const PN: usize = N + PAD * 2;
const SAMPLES: usize = N * N;
const TILE_SIZE: f32 = CELL * N as f32;
const MAX_TILES: usize = 160;
const MAX_RADIUS: i32 = 12;
const TILE_GRID: usize = (2 * MAX_RADIUS + 1) as usize;
const CONN_STEP: f32 = 18.0;
const TRACE_BUDGET: Duration = Duration::from_micros(1200);
const TRACE_CEILING_OFFSET: f32 = 1800.0;
const TRACE_SPAN: f32 = 3600.0;
// CS2 trace masks are layer bits: `CONTENTS_BLOCKLOS` (0x40) is only the
// AI-visibility layer and misses ordinary `CONTENTS_SOLID` world brushes, so
// tracing with it hits nothing. `MASK_SOLID` also includes `PLAYERCLIP` and
// `MONSTER` (players/clip volumes), which can occlude ground or bake floating
// snow; use world-visible layers only: SOLID | WINDOW | MOVEABLE (0x4003).
const MASK_GROUND: u64 = 0x4003;

#[derive(Clone, Copy, PartialEq)]
struct SnowParams {
    depth: f32,
    ground: f32,
    drifts: f32,
    distance: f32,
}

impl SnowParams {
    fn shape_eq(self, other: Self) -> bool {
        (self.depth - other.depth).abs() <= 0.05
            && (self.ground - other.ground).abs() <= 0.05
            && (self.drifts - other.drifts).abs() <= 0.01
    }
}

struct Tile {
    tx: i32,
    ty: i32,
    traced: usize,
    done: bool,
    any_hit: bool,
    h: Vec<f32>,  // NaN = no hit
    nz: Vec<f32>, // surface normal.z
    built_rev: u64,
    built_neighbors: u8,
}

impl Tile {
    fn new(tx: i32, ty: i32) -> Self {
        Self {
            tx,
            ty,
            traced: 0,
            done: false,
            any_hit: false,
            h: vec![f32::NAN; SAMPLES],
            nz: vec![0.0; SAMPLES],
            built_rev: 0,
            built_neighbors: 0,
        }
    }
}

struct State {
    tiles: HashMap<u64, Tile>,
    params: SnowParams,
    shape_rev: u64,
    was_enabled: bool,
    footprint: Option<(i32, i32, u32)>,
}

impl State {
    fn new() -> Self {
        Self {
            tiles: HashMap::new(),
            params: SnowParams {
                depth: 7.0,
                ground: 2.2,
                drifts: 0.65,
                distance: 2560.0,
            },
            shape_rev: 1,
            was_enabled: false,
            footprint: None,
        }
    }

    fn reset(&mut self) {
        self.tiles.clear();
        self.was_enabled = false;
        self.footprint = None;
        yandere_render::deep_snow::clear_tiles();
    }
}

static STATE: std::sync::LazyLock<Mutex<State>> =
    std::sync::LazyLock::new(|| Mutex::new(State::new()));

fn tile_key(tx: i32, ty: i32) -> u64 {
    ((tx as u32 as u64) << 32) | (ty as u32 as u64)
}

fn hash2(x: i32, y: i32) -> f32 {
    let mut h = (x as u32)
        .wrapping_mul(374_761_393)
        .wrapping_add((y as u32).wrapping_mul(668_265_263));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0x00FF_FFFF) as f32 / 16_777_215.0
}

fn vnoise(x: f32, y: f32, scale: f32) -> f32 {
    let fx = x / scale;
    let fy = y / scale;
    let ix = fx.floor();
    let iy = fy.floor();
    let ux = fx - ix;
    let uy = fy - iy;
    let sx = ux * ux * (3.0 - 2.0 * ux);
    let sy = uy * uy * (3.0 - 2.0 * uy);
    let xi = ix as i32;
    let yi = iy as i32;
    let a = hash2(xi, yi);
    let b = hash2(xi + 1, yi);
    let c = hash2(xi, yi + 1);
    let d = hash2(xi + 1, yi + 1);
    (a + (b - a) * sx) + ((c + (d - c) * sx) - (a + (b - a) * sx)) * sy
}

fn encode_snorm8(v: f32) -> i8 {
    (v.clamp(-1.0, 1.0) * 127.0).round() as i8
}

fn encode_unorm8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

const NEIGHBOR_DIRS: [(i32, i32); 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (-1, 0),
    (1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

fn neighbor_mask(tiles: &HashMap<u64, Tile>, tx: i32, ty: i32) -> u8 {
    let mut mask = 0u8;
    for (bit, &(dx, dy)) in NEIGHBOR_DIRS.iter().enumerate() {
        if tiles
            .get(&tile_key(tx + dx, ty + dy))
            .is_some_and(|t| t.done)
        {
            mask |= 1 << bit;
        }
    }
    mask
}

/// Samples `(h, nz)` from the 3x3 neighborhood of tile `(tx, ty)` at padded coordinates `px, py in 0..PN`.
fn sample_padded_raw(
    tiles: &HashMap<u64, Tile>,
    tx: i32,
    ty: i32,
    px: usize,
    py: usize,
) -> (f32, f32) {
    let lx = px as i32 - PAD as i32;
    let ly = py as i32 - PAD as i32;
    let ox = lx.div_euclid(N as i32);
    let oy = ly.div_euclid(N as i32);
    let cx = lx.rem_euclid(N as i32) as usize;
    let cy = ly.rem_euclid(N as i32) as usize;
    let Some(t) = tiles.get(&tile_key(tx + ox, ty + oy)) else {
        return (f32::NAN, 0.0);
    };
    if !t.done {
        return (f32::NAN, 0.0);
    }
    let idx = cy * N + cx;
    (t.h[idx], t.nz[idx])
}

fn build_tile_mesh(
    tiles: &HashMap<u64, Tile>,
    tx: i32,
    ty: i32,
    p: SnowParams,
) -> Option<SnowTileMesh> {
    let tile = tiles.get(&tile_key(tx, ty))?;
    if !tile.any_hit {
        return None;
    }

    let base_x = tx as f32 * TILE_SIZE;
    let base_y = ty as f32 * TILE_SIZE;

    // Populate padded (N+2)x(N+2) grid from this tile + its 8 neighbors.
    let mut raw_h = vec![f32::NAN; PN * PN];
    let mut raw_nz = vec![0.0f32; PN * PN];
    for py in 0..PN {
        for px in 0..PN {
            let (h, nz) = sample_padded_raw(tiles, tx, ty, px, py);
            raw_h[py * PN + px] = h;
            raw_nz[py * PN + px] = nz;
        }
    }

    // Step 1: compute per-cell snow thickness and top elevation on the padded grid.
    let mut top = vec![f32::NAN; PN * PN];
    let mut thick = vec![0.0f32; PN * PN];
    let mut ao = vec![1.0f32; PN * PN];

    for py in 0..PN {
        for px in 0..PN {
            let idx = py * PN + px;
            let h0 = raw_h[idx];
            if !h0.is_finite() {
                continue;
            }
            let wx = base_x + (px as f32 - PAD as f32 + 0.5) * CELL;
            let wy = base_y + (py as f32 - PAD as f32 + 0.5) * CELL;

            let mut wall_adj = 0.0f32;
            let mut ledge_adj = 0.0f32;
            for (dx, dy) in [(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
                let nx = px as i32 + dx;
                let ny = py as i32 + dy;
                if nx < 0 || ny < 0 || nx >= PN as i32 || ny >= PN as i32 {
                    continue;
                }
                let nh = raw_h[ny as usize * PN + nx as usize];
                if !nh.is_finite() {
                    continue;
                }
                let dh = nh - h0;
                if dh > 16.0 {
                    wall_adj = wall_adj.max((dh / 64.0).clamp(0.0, 1.0));
                } else if dh < -16.0 {
                    ledge_adj = ledge_adj.max((-dh / 48.0).clamp(0.0, 1.0));
                }
            }

            let wave = vnoise(wx, wy, 140.0) * 0.65 + vnoise(wx + 37.0, wy - 19.0, 52.0) * 0.35;
            let slope_factor = ((raw_nz[idx] - 0.35) / 0.65).clamp(0.0, 1.0);

            let mut t = p.ground * (0.65 + 0.7 * wave);
            t += p.drifts * p.depth * (wall_adj * 0.60 + ledge_adj * 0.45 + wave * 0.25);
            t = (t * slope_factor).clamp(0.15, p.depth.max(p.ground).min(31.5));

            thick[idx] = t;
            top[idx] = h0 + t;
            ao[idx] = (1.0 - wall_adj * 0.22).clamp(0.70, 1.0);
        }
    }

    // Step 2: two passes of connected-neighbor smoothing across the padded 3x3 region.
    let mut smooth_top = top.clone();
    for _ in 0..2 {
        for py in 0..PN {
            for px in 0..PN {
                let idx = py * PN + px;
                let z0 = top[idx];
                if !z0.is_finite() {
                    continue;
                }
                let mut sum = z0 * 2.0;
                let mut wsum = 2.0;
                for (dx, dy) in [(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = px as i32 + dx;
                    let ny = py as i32 + dy;
                    if nx < 0 || ny < 0 || nx >= PN as i32 || ny >= PN as i32 {
                        continue;
                    }
                    let nz = top[ny as usize * PN + nx as usize];
                    if nz.is_finite() && (nz - z0).abs() < CONN_STEP {
                        sum += nz;
                        wsum += 1.0;
                    }
                }
                smooth_top[idx] = sum / wsum;
            }
        }
        std::mem::swap(&mut top, &mut smooth_top);
    }

    // Step 3: emit top quads + rounded edge skirts on step-downs for inner NxN cells.
    let mut vertices = Vec::with_capacity(SAMPLES * 4);
    let mut indices = Vec::with_capacity(SAMPLES * 6);
    let mut bounds_min = [f32::INFINITY; 3];
    let mut bounds_max = [f32::NEG_INFINITY; 3];

    let sample_top = |px: i32, py: i32| -> Option<f32> {
        if px < 0 || py < 0 || px >= PN as i32 || py >= PN as i32 {
            return None;
        }
        let v = top[py as usize * PN + px as usize];
        v.is_finite().then_some(v)
    };

    let corner_z = |px: usize, py: usize, ox: i32, oy: i32, z0: f32| -> f32 {
        let mut sum = z0;
        let mut cnt = 1.0;
        for &(dx, dy) in &[(ox, 0), (0, oy), (ox, oy)] {
            if let Some(nz) = sample_top(px as i32 + dx, py as i32 + dy) {
                if (nz - z0).abs() < CONN_STEP {
                    sum += nz;
                    cnt += 1.0;
                }
            }
        }
        sum / cnt
    };

    let mut push_vert =
        |pos: [f32; 3], nrm: [f32; 3], ao_v: f32, t_v: f32, lip: f32, seed: f32| -> u32 {
            for k in 0..3 {
                bounds_min[k] = bounds_min[k].min(pos[k]);
                bounds_max[k] = bounds_max[k].max(pos[k]);
            }
            let len = (nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2])
                .sqrt()
                .max(1e-5);
            let idx = vertices.len() as u32;
            vertices.push(SnowVertex {
                pos,
                nrm: [
                    encode_snorm8(nrm[0] / len),
                    encode_snorm8(nrm[1] / len),
                    encode_snorm8(nrm[2] / len),
                    0,
                ],
                dat: [
                    encode_unorm8(ao_v),
                    encode_unorm8(t_v / 32.0),
                    encode_unorm8(lip),
                    encode_unorm8(seed),
                ],
            });
            idx
        };

    for cy in 0..N {
        for cx in 0..N {
            let px = cx + PAD;
            let py = cy + PAD;
            let idx = py * PN + px;
            let z0 = top[idx];
            if !z0.is_finite() {
                continue;
            }
            let x0 = base_x + cx as f32 * CELL;
            let y0 = base_y + cy as f32 * CELL;
            let x1 = x0 + CELL;
            let y1 = y0 + CELL;

            let z00 = corner_z(px, py, -1, -1, z0);
            let z10 = corner_z(px, py, 1, -1, z0);
            let z11 = corner_z(px, py, 1, 1, z0);
            let z01 = corner_z(px, py, -1, 1, z0);

            let dzdx = ((z10 + z11) - (z00 + z01)) * 0.5 / CELL;
            let dzdy = ((z01 + z11) - (z00 + z10)) * 0.5 / CELL;
            let nrm = [-dzdx, -dzdy, 1.0];

            let ao_v = ao[idx];
            let t_v = thick[idx];
            let seed = hash2(tx * N as i32 + cx as i32, ty * N as i32 + cy as i32);

            let v0 = push_vert([x0, y0, z00], nrm, ao_v, t_v, 0.0, seed);
            let v1 = push_vert([x1, y0, z10], nrm, ao_v, t_v, 0.0, seed);
            let v2 = push_vert([x1, y1, z11], nrm, ao_v, t_v, 0.0, seed);
            let v3 = push_vert([x0, y1, z01], nrm, ao_v, t_v, 0.0, seed);

            indices.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);

            // Emit rounded snow skirt/lip on exposed step-downs (stitched seamlessly across tile borders).
            let drop_h = t_v.min(12.0);
            let edges: [((i32, i32), [f32; 3], [f32; 3], [f32; 3]); 4] = [
                ((0, -1), [x0, y0, z00], [x1, y0, z10], [0.0, -1.0, 0.25]),
                ((1, 0), [x1, y0, z10], [x1, y1, z11], [1.0, 0.0, 0.25]),
                ((0, 1), [x1, y1, z11], [x0, y1, z01], [0.0, 1.0, 0.25]),
                ((-1, 0), [x0, y1, z01], [x0, y0, z00], [-1.0, 0.0, 0.25]),
            ];
            for ((dx, dy), a, b, enrm) in edges {
                let connected = sample_top(px as i32 + dx, py as i32 + dy)
                    .is_some_and(|nz| (nz - z0).abs() < CONN_STEP);
                if !connected {
                    let s0 = push_vert(a, enrm, ao_v * 0.92, t_v, 1.0, seed);
                    let s1 = push_vert(b, enrm, ao_v * 0.92, t_v, 1.0, seed);
                    let s2 = push_vert(
                        [b[0], b[1], b[2] - drop_h],
                        enrm,
                        ao_v * 0.78,
                        t_v * 0.4,
                        1.0,
                        seed,
                    );
                    let s3 = push_vert(
                        [a[0], a[1], a[2] - drop_h],
                        enrm,
                        ao_v * 0.78,
                        t_v * 0.4,
                        1.0,
                        seed,
                    );
                    indices.extend_from_slice(&[s0, s1, s2, s0, s2, s3]);
                }
            }
        }
    }

    if vertices.is_empty() || indices.is_empty() {
        return None;
    }

    Some(SnowTileMesh {
        key: tile_key(tx, ty),
        vertices,
        indices,
        bounds_min,
        bounds_max,
    })
}

/// Live tile/params counters for the periodic runtime diagnostic log.
pub fn diag_summary() -> String {
    let Some(st) = STATE.try_lock() else {
        return "state=busy".to_string();
    };
    let tiles = st.tiles.len();
    let done = st.tiles.values().filter(|t| t.done).count();
    let hit = st.tiles.values().filter(|t| t.done && t.any_hit).count();
    let built = st
        .tiles
        .values()
        .filter(|t| t.built_rev == st.shape_rev && t.built_rev != 0)
        .count();
    let built_traced = st.tiles.values().map(|t| t.traced).sum::<usize>();
    format!(
        "on={} params=(depth={:.1},ground={:.1},drifts={:.2},dist={:.0}) tiles={} done={} hit={} built={} traced={}",
        st.was_enabled,
        st.params.depth,
        st.params.ground,
        st.params.drifts,
        st.params.distance,
        tiles,
        done,
        hit,
        built,
        built_traced
    )
}

// A large view radius covers more than MAX_TILES. Rank by distance from the
// camera tile so crossing a tile boundary only changes the outer fringe.
fn tile_offsets(distance: f32) -> impl Iterator<Item = (i32, i32)> {
    let mut offsets = [(0, 0); TILE_GRID * TILE_GRID];
    let radius = distance / TILE_SIZE + std::f32::consts::FRAC_1_SQRT_2;
    let mut count = 0;
    for y in -MAX_RADIUS..=MAX_RADIUS {
        for x in -MAX_RADIUS..=MAX_RADIUS {
            if ((x * x + y * y) as f32) <= radius * radius {
                offsets[count] = (x, y);
                count += 1;
            }
        }
    }
    if count > MAX_TILES {
        offsets[..count].select_nth_unstable_by_key(MAX_TILES, |&(x, y)| (x * x + y * y, x, y));
    }
    offsets.into_iter().take(count.min(MAX_TILES))
}

/// Runs on the game thread from `FrameStageNotify` (`FRAME_STAGE_NET_UPDATE_END`).
pub fn on_frame(state: &GameState) {
    let Some(settings) = state.try_settings() else {
        return;
    };
    let amb = &settings.visual.ambience;
    let enabled = amb.deep_snow;
    let params = SnowParams {
        depth: amb.deep_snow_depth.clamp(0.5, 24.0),
        ground: amb.deep_snow_ground.clamp(0.0, 8.0),
        drifts: amb.deep_snow_drifts.clamp(0.0, 1.0),
        distance: amb.deep_snow_distance.clamp(1024.0, 6144.0),
    };
    drop(settings);

    let mut st = STATE.lock();
    if !enabled || !engine::is_in_map() {
        if st.was_enabled || !st.tiles.is_empty() {
            st.reset();
        }
        return;
    }

    if !trace::available() {
        return;
    }

    let Some(local_pawn) = (unsafe { Pawn::local() }) else {
        return;
    };
    let Some(cam_pos) = local_pawn.eye_position() else {
        return;
    };
    if ![cam_pos.x, cam_pos.y, cam_pos.z]
        .iter()
        .all(|v| v.is_finite())
    {
        return;
    }

    st.was_enabled = true;
    if !st.params.shape_eq(params) {
        st.shape_rev = st.shape_rev.wrapping_add(1).max(1);
    }
    st.params = params;

    let cam_tx = (cam_pos.x / TILE_SIZE).floor() as i32;
    let cam_ty = (cam_pos.y / TILE_SIZE).floor() as i32;
    let footprint = Some((cam_tx, cam_ty, params.distance.to_bits()));
    if st.footprint != footprint {
        let mut keep = [[false; TILE_GRID]; TILE_GRID];
        for (dx, dy) in tile_offsets(params.distance) {
            keep[(dy + MAX_RADIUS) as usize][(dx + MAX_RADIUS) as usize] = true;
            let (tx, ty) = (cam_tx + dx, cam_ty + dy);
            st.tiles
                .entry(tile_key(tx, ty))
                .or_insert_with(|| Tile::new(tx, ty));
        }
        st.tiles.retain(|&key, tile| {
            let x = (tile.tx - cam_tx + MAX_RADIUS) as usize;
            let y = (tile.ty - cam_ty + MAX_RADIUS) as usize;
            if y < TILE_GRID && x < TILE_GRID && keep[y][x] {
                return true;
            }
            yandere_render::deep_snow::remove_tile(key);
            false
        });
        st.footprint = footprint;
    }

    // Pick nearest unfinished tile and trace visible world surfaces (`MASK_GROUND`) within budget.
    let started = Instant::now();
    let skip_pawn = local_pawn.address;
    let trace_top_z = cam_pos.z + TRACE_CEILING_OFFSET;

    while started.elapsed() < TRACE_BUDGET {
        let next_key = st
            .tiles
            .iter()
            .filter(|(_, t)| !t.done)
            .min_by(|(_, a), (_, b)| {
                let da = (a.tx - cam_tx).pow(2) + (a.ty - cam_ty).pow(2);
                let db = (b.tx - cam_tx).pow(2) + (b.ty - cam_ty).pow(2);
                da.cmp(&db)
            })
            .map(|(&k, _)| k);

        let Some(key) = next_key else {
            break;
        };
        let Some(tile) = st.tiles.get_mut(&key) else {
            break;
        };
        let base_x = tile.tx as f32 * TILE_SIZE;
        let base_y = tile.ty as f32 * TILE_SIZE;

        while tile.traced < SAMPLES && started.elapsed() < TRACE_BUDGET {
            let idx = tile.traced;
            let cx = idx % N;
            let cy = idx / N;
            let wx = base_x + (cx as f32 + 0.5) * CELL;
            let wy = base_y + (cy as f32 + 0.5) * CELL;
            let from = Vec3::new(wx, wy, trace_top_z);
            let delta = Vec3::new(0.0, 0.0, -TRACE_SPAN);
            // Trace against world-visible layers so snow rests on visible world surfaces.
            if let Some(res) = trace::trace_checked(from, delta, skip_pawn, MASK_GROUND) {
                let hit_z = from.z + delta.z * res.fraction;
                if res.fraction > 0.001
                    && res.fraction < 0.999
                    && res.normal.z > 0.35
                    && hit_z.is_finite()
                {
                    tile.h[idx] = hit_z;
                    tile.nz[idx] = res.normal.z;
                    tile.any_hit = true;
                }
            }
            tile.traced += 1;
        }
        if tile.traced >= SAMPLES {
            tile.done = true;
        }
    }

    // Build up to 2 ready meshes per frame whose shape revision or neighbor stitch mask changed.
    let shape_rev = st.shape_rev;
    let candidates: Vec<(u64, i32, i32, u8)> = st
        .tiles
        .iter()
        .filter_map(|(&key, tile)| {
            if !tile.done {
                return None;
            }
            let nmask = neighbor_mask(&st.tiles, tile.tx, tile.ty);
            if tile.built_rev != shape_rev || tile.built_neighbors != nmask {
                Some((key, tile.tx, tile.ty, nmask))
            } else {
                None
            }
        })
        .take(2)
        .collect();

    for (key, tx, ty, nmask) in candidates {
        let mesh = build_tile_mesh(&st.tiles, tx, ty, params);
        if let Some(tile) = st.tiles.get_mut(&key) {
            tile.built_rev = shape_rev;
            tile.built_neighbors = nmask;
        }
        if let Some(mesh) = mesh {
            yandere_render::deep_snow::push_tile(mesh);
        } else {
            yandere_render::deep_snow::remove_tile(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximum_snow_distance_keeps_the_entire_camera_neighborhood() {
        let offsets: Vec<_> = tile_offsets(6144.0).collect();
        assert_eq!(offsets.len(), MAX_TILES);
        for x in -4..=4 {
            for y in -4..=4 {
                assert!(offsets.contains(&(x, y)));
            }
        }
    }

    #[test]
    fn builds_valid_mesh_and_stitches_adjacent_tiles_without_border_skirts() {
        let mut tiles = HashMap::new();
        for tx in 0..=1 {
            let mut tile = Tile::new(tx, 0);
            tile.done = true;
            tile.any_hit = true;
            for cy in 0..N {
                for cx in 0..N {
                    let idx = cy * N + cx;
                    tile.h[idx] = 0.0;
                    tile.nz[idx] = 1.0;
                }
            }
            tiles.insert(tile_key(tx, 0), tile);
        }
        let params = SnowParams {
            depth: 8.0,
            ground: 2.0,
            drifts: 0.65,
            distance: 2048.0,
        };
        let mesh_stitched = build_tile_mesh(&tiles, 0, 0, params).expect("expected stitched mesh");
        assert!(!mesh_stitched.vertices.is_empty());
        assert_eq!(mesh_stitched.indices.len() % 3, 0);
        assert!(mesh_stitched
            .vertices
            .iter()
            .all(|v| v.pos.iter().all(|c| c.is_finite())));

        // Remove the eastern neighbor and verify the border now emits extra skirt vertices.
        tiles.remove(&tile_key(1, 0));
        let mesh_unstitched =
            build_tile_mesh(&tiles, 0, 0, params).expect("expected unstitched mesh");
        assert!(mesh_unstitched.vertices.len() > mesh_stitched.vertices.len());
    }
}
