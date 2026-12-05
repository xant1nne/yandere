// Config: native HUD follows the menu palette; no offsets or game writes.
use crate::{music::Track, ui::Style, Color, DrawList};

pub const MUSIC_WIDTH: f32 = 356.0;
pub const MUSIC_HEIGHT: f32 = 154.0;
pub const BINDS_WIDTH: f32 = 284.0;
pub const HEADER_HEIGHT: f32 = 34.0;
const ROW_HEIGHT: f32 = 30.0;
const PADDING: f32 = 16.0;
const ART_SIZE: f32 = 64.0;
const ROUNDING: f32 = 7.0;
pub type Rect = (f32, f32, f32, f32);

pub struct BindRow {
    pub name: &'static str,
    pub key: String,
    pub mode: &'static str,
    pub active: bool,
}

fn surface(dl: &mut DrawList, rect: Rect, label: &str, detail: &str, s: &Style) {
    let (x, y, w, h) = rect;
    dl.rect_rounded(x + 2.0, y + 3.0, w, h, ROUNDING, [0, 0, 0, 80]);
    dl.rect_rounded(x, y, w, h, ROUNDING, s.bg);
    dl.outline_rounded(x, y, w, h, ROUNDING, 1.0, s.border);
    dl.draw_yandere_logo(x + 12.0, y + 9.0, 16.0, 16.0);
    dl.text(x + 36.0, y + 10.0, label, s.text, 0.85);
    dl.text(
        x + w - PADDING - dl.text_width(detail, 0.72),
        y + 11.0,
        detail,
        s.text_dim,
        0.72,
    );
    dl.line(
        x + 1.0,
        y + HEADER_HEIGHT,
        x + w - 1.0,
        y + HEADER_HEIGHT,
        1.0,
        s.border,
    );
}

pub fn binds_height(rows: usize) -> f32 {
    HEADER_HEIGHT + rows.max(1) as f32 * ROW_HEIGHT + 10.0
}

pub fn draw_binds(dl: &mut DrawList, x: f32, y: f32, rows: &[BindRow], accent: Color) {
    let s = Style::new(accent);
    let w = BINDS_WIDTH;
    surface(
        dl,
        (x, y, w, binds_height(rows.len())),
        "hotkeys",
        &format!("{:02}", rows.len()),
        &s,
    );
    if rows.is_empty() {
        dl.text(
            x + PADDING,
            y + HEADER_HEIGHT + 10.0,
            "No active bindings",
            s.text_disabled,
            0.8,
        );
        return;
    }
    for (i, row) in rows.iter().enumerate() {
        let ry = y + HEADER_HEIGHT + 4.0 + i as f32 * ROW_HEIGHT;
        let text = if row.active { s.text } else { s.text_dim };
        dl.circle_filled(
            x + 16.0,
            ry + 14.0,
            2.5,
            if row.active {
                s.accent
            } else {
                s.text_disabled
            },
        );
        dl.text(x + 28.0, ry + 7.0, row.name, text, 0.85);
        let key = dl.truncate(&row.key, 56.0, 0.75);
        let kw = dl.text_width(&key, 0.75) + 14.0;
        let kx = x + w - PADDING - kw;
        dl.rect_rounded(kx, ry + 3.0, kw, 22.0, 4.0, s.elevated);
        dl.outline_rounded(kx, ry + 3.0, kw, 22.0, 4.0, 1.0, s.border);
        dl.text(
            kx + 7.0,
            ry + 7.0,
            &key,
            if row.active { s.accent } else { s.text_dim },
            0.75,
        );
        dl.text(
            kx - 10.0 - dl.text_width(row.mode, 0.7),
            ry + 8.0,
            row.mode,
            s.text_disabled,
            0.7,
        );
    }
}

pub fn music_art_rect(x: f32, y: f32) -> Rect {
    (x + PADDING, y + HEADER_HEIGHT + 14.0, ART_SIZE, ART_SIZE)
}

pub fn music_controls(x: f32, y: f32) -> [Rect; 3] {
    std::array::from_fn(|i| (x + 98.0 + i as f32 * 38.0, y + 88.0, 30.0, 26.0))
}

pub fn contains(rect: Rect, x: f32, y: f32) -> bool {
    x >= rect.0 && y >= rect.1 && x < rect.0 + rect.2 && y < rect.1 + rect.3
}

pub fn track_position(track: &Track) -> (f64, f64) {
    let duration = if track.duration.is_finite() {
        track.duration.max(0.0)
    } else {
        0.0
    };
    let position = if track.position.is_finite() {
        track.position
    } else {
        0.0
    };
    let elapsed = if track.playing {
        track.sampled.elapsed().as_secs_f64()
    } else {
        0.0
    };
    ((position + elapsed).clamp(0.0, duration), duration)
}

fn timestamp(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub fn draw_music(
    dl: &mut DrawList,
    x: f32,
    y: f32,
    track: Option<&Track>,
    accent: Color,
    hovered: Option<usize>,
) {
    let s = Style::new(accent);
    let playing = track.is_some_and(|track| track.playing);
    surface(
        dl,
        (x, y, MUSIC_WIDTH, MUSIC_HEIGHT),
        "now playing",
        "spotify",
        &s,
    );
    let art = music_art_rect(x, y);
    dl.rect_rounded(art.0, art.1, art.2, art.3, 4.0, s.elevated);
    dl.outline_rounded(art.0, art.1, art.2, art.3, 4.0, 1.0, s.border);
    // Native artwork is composited into this slot by the existing DX11 backend.
    dl.draw_yandere_logo(art.0 + 18.0, art.1 + 18.0, 28.0, 28.0);
    let title = track.map_or("Spotify is idle", |track| {
        if track.title.trim().is_empty() {
            "Untitled track"
        } else {
            &track.title
        }
    });
    let artist = track.map_or("Open Spotify to connect", |track| {
        if track.artist.trim().is_empty() {
            "Unknown artist"
        } else {
            &track.artist
        }
    });
    let title = dl.truncate(title, MUSIC_WIDTH - 116.0, 0.95);
    let artist = dl.truncate(artist, MUSIC_WIDTH - 116.0, 0.78);
    dl.text(x + 96.0, y + 47.0, &title, s.text, 0.95);
    dl.text(x + 96.0, y + 68.0, &artist, s.text_dim, 0.78);
    for (i, rect) in music_controls(x, y).iter().enumerate() {
        let (bx, by, bw, bh) = *rect;
        let cx = bx + bw * 0.5;
        let cy = by + bh * 0.5;
        let enabled = track.is_some();
        let color = if !enabled {
            s.text_disabled
        } else if i == 1 {
            s.bg
        } else {
            s.text
        };
        if i == 1 {
            dl.rect_rounded(
                bx,
                by,
                bw,
                bh,
                6.0,
                if enabled { s.accent } else { s.border },
            );
        } else if hovered == Some(i) && enabled {
            dl.rect_rounded(bx, by, bw, bh, 6.0, s.active);
        }
        match i {
            0 => {
                dl.rect(cx - 5.0, cy - 4.0, 1.5, 8.0, color);
                dl.convex_poly(
                    &[(cx + 4.0, cy - 4.0), (cx - 2.5, cy), (cx + 4.0, cy + 4.0)],
                    color,
                );
            }
            1 if playing => {
                dl.rect(cx - 4.0, cy - 4.5, 2.5, 9.0, color);
                dl.rect(cx + 1.5, cy - 4.5, 2.5, 9.0, color);
            }
            1 => dl.convex_poly(
                &[(cx - 3.0, cy - 5.0), (cx + 5.0, cy), (cx - 3.0, cy + 5.0)],
                color,
            ),
            _ => {
                dl.rect(cx + 4.0, cy - 4.0, 1.5, 8.0, color);
                dl.convex_poly(
                    &[(cx - 4.0, cy - 4.0), (cx + 2.5, cy), (cx - 4.0, cy + 4.0)],
                    color,
                );
            }
        }
    }
    let (position, duration) = track.map(track_position).unwrap_or((0.0, 0.0));
    let fraction = if duration > 0.0 {
        (position / duration) as f32
    } else {
        0.0
    };
    let py = y + 126.0;
    let pw = MUSIC_WIDTH - PADDING * 2.0;
    dl.rect_rounded(x + PADDING, py, pw, 3.0, 1.5, s.border);
    if fraction > 0.0 {
        dl.rect_rounded(x + PADDING, py, pw * fraction, 3.0, 1.5, s.accent);
    }
    dl.text(
        x + PADDING,
        y + 136.0,
        &timestamp(position),
        s.text_dim,
        0.65,
    );
    let end = timestamp(duration);
    dl.text(
        x + MUSIC_WIDTH - PADDING - dl.text_width(&end, 0.65),
        y + 136.0,
        &end,
        s.text_dim,
        0.65,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paused_and_unknown_timelines_never_run_on_or_generate_nan_geometry() {
        let track = Track {
            title: String::new(),
            artist: String::new(),
            playing: false,
            position: 92.0,
            duration: 90.0,
            sampled: std::time::Instant::now(),
            art: None,
            revision: 1,
        };
        assert_eq!(track_position(&track), (90.0, 90.0));
        assert_eq!(
            track_position(&Track {
                position: f64::NAN,
                duration: f64::NAN,
                ..track
            }),
            (0.0, 0.0)
        );
    }
}
