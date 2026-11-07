//! Accent from the wallpaper (Seelen-style dynamic accent, native): the wallpaper's dominant
//! vivid colour, tuned to read as LiteShell's selection / bar edge / window border accent.
//! Decoding a 4K wallpaper takes tens of ms, so it runs on a thread of its own; the UI calls
//! `poll` on a wallpaper change (and its housekeeping minute) and repaints when a new colour
//! is ready (`bar_events::WALLPAPER`). `Settings::edge_accent_rgb`
//! (the user's own pick) is never overwritten — `effective` chooses between the two.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use crate::logutil;
use crate::settings::Settings;

struct State {
    /// The wallpaper last measured (or being measured) and its modification time.
    source: Option<(PathBuf, Option<SystemTime>)>,
    /// The colour for `source`; `None` until measured, or when the image has no vivid colour.
    rgb: Option<[u8; 3]>,
    /// A new colour came in since the last `poll`.
    fresh: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    source: None,
    rgb: None,
    fresh: false,
});

/// The accent colour to use: the wallpaper's when `accent_from_wallpaper` is on and measured,
/// else the user's `edge_accent_rgb`.
pub fn effective(settings: &Settings) -> [u8; 3] {
    if settings.accent_from_wallpaper {
        if let Some(rgb) = STATE.lock().ok().and_then(|s| s.rgb) {
            return rgb;
        }
    }
    settings.edge_accent_rgb
}

/// The measured wallpaper colour, if any (for the selection accent).
pub fn current() -> Option<[u8; 3]> {
    STATE.lock().ok().and_then(|s| s.rgb)
}

/// Start measuring when the wallpaper changed; `true` once a new colour is ready (repaint).
pub fn poll() -> bool {
    let path = crate::desktop::wallpaper_path();
    let modified = path
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok());
    let source = path.map(|p| (p, modified));
    let Ok(mut state) = STATE.lock() else {
        return false;
    };
    if state.source != source {
        state.source = source.clone();
        if let Some((path, _)) = source {
            std::thread::spawn(move || measure(path));
        } else {
            state.rgb = None;
            state.fresh = true;
        }
    }
    std::mem::take(&mut state.fresh)
}

fn measure(path: PathBuf) {
    let started = std::time::Instant::now();
    let rgb = image::open(&path).ok().and_then(|image| {
        let small = image.thumbnail(96, 96).to_rgba8();
        dominant_rgb(small.as_raw())
    });
    logutil::info(&format!(
        "wallpaper_accent: {} → {rgb:?} in {} ms",
        path.display(),
        started.elapsed().as_millis()
    ));
    if let Ok(mut state) = STATE.lock() {
        // A newer wallpaper may have been set meanwhile — keep only the current one's.
        if state.source.as_ref().is_some_and(|(p, _)| *p == path) {
            state.rgb = rgb;
            state.fresh = true;
        }
    }
    // The UI applies it now, not at its next check.
    crate::bar_events::mark(crate::bar_events::WALLPAPER);
}

/// The dominant vivid hue of RGBA pixels, as an accent: 36 hue bins weighted by saturation ×
/// value (greys, near-black and near-white count for nothing), the heaviest bin's mean hue,
/// then saturation / value set so it reads on the dark chrome like the default accent.
/// `None` when there is no colour to speak of (a grey wallpaper).
pub fn dominant_rgb(rgba: &[u8]) -> Option<[u8; 3]> {
    const BINS: usize = 36;
    let mut weight = [0f32; BINS];
    let mut hue_sum = [(0f32, 0f32); BINS];
    let mut sat_sum = [0f32; BINS];
    let mut total = 0f32;
    for px in rgba.chunks_exact(4) {
        if px[3] < 128 {
            continue;
        }
        let (h, s, v) = rgb_to_hsv(px[0], px[1], px[2]);
        total += 1.0;
        if s < 0.18 || v < 0.15 {
            continue;
        }
        let w = s * v;
        let bin = ((h / 360.0 * BINS as f32) as usize).min(BINS - 1);
        weight[bin] += w;
        let rad = h.to_radians();
        hue_sum[bin].0 += rad.cos() * w;
        hue_sum[bin].1 += rad.sin() * w;
        sat_sum[bin] += s * w;
    }
    // Neighbouring bins belong to the same colour: score a bin with its two neighbours.
    let score = |i: usize| weight[(i + BINS - 1) % BINS] + weight[i] + weight[(i + 1) % BINS];
    let best = (0..BINS).max_by(|&a, &b| score(a).total_cmp(&score(b)))?;
    // Under ~3 % of the picture in colour: no accent from it.
    if total == 0.0 || score(best) < total * 0.03 {
        return None;
    }
    // Mean hue / saturation over the same three bins the score counted (ties between
    // neighbours would otherwise pick an empty one).
    let trio = [(best + BINS - 1) % BINS, best, (best + 1) % BINS];
    let (x, y) = trio
        .iter()
        .fold((0.0, 0.0), |(x, y), &i| (x + hue_sum[i].0, y + hue_sum[i].1));
    let hue = y.atan2(x).to_degrees().rem_euclid(360.0);
    let sat = (trio.iter().map(|&i| sat_sum[i]).sum::<f32>() / score(best).max(f32::EPSILON))
        .clamp(0.40, 0.70);
    Some(hsv_to_rgb(hue, sat, 0.95))
}

fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |f: f32| ((f + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [to(r), to(g), to(b)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(pixels: &[([u8; 3], usize)]) -> Vec<u8> {
        pixels
            .iter()
            .flat_map(|(rgb, n)| std::iter::repeat_n([rgb[0], rgb[1], rgb[2], 255], *n).flatten())
            .collect()
    }

    #[test]
    fn grey_picture_has_no_accent() {
        assert_eq!(dominant_rgb(&image(&[([128, 128, 128], 500), ([10, 10, 10], 500)])), None);
    }

    #[test]
    fn dominant_hue_wins_over_a_small_one() {
        // Mostly orange with a little blue and lots of grey: the accent is orange-ish.
        let rgb = dominant_rgb(&image(&[
            ([230, 120, 20], 300),
            ([20, 60, 230], 60),
            ([90, 90, 90], 640),
        ]))
        .expect("accent");
        let (h, s, v) = rgb_to_hsv(rgb[0], rgb[1], rgb[2]);
        assert!((20.0..40.0).contains(&h), "hue {h}");
        assert!((0.39..=0.71).contains(&s) && v > 0.9, "s {s} v {v}");
    }

    #[test]
    fn hue_wraps_around_red() {
        // Reds on both sides of 0°: mean hue stays red, not cyan.
        let rgb = dominant_rgb(&image(&[([230, 20, 40], 300), ([230, 40, 20], 300)])).expect("accent");
        let (h, ..) = rgb_to_hsv(rgb[0], rgb[1], rgb[2]);
        assert!(!(30.0..330.0).contains(&h), "hue {h}");
    }
}

#[cfg(test)]
mod live {
    /// Live: the accent of the current wallpaper.
    #[test]
    #[ignore]
    fn current_wallpaper() {
        let path = crate::desktop::wallpaper_path().expect("wallpaper");
        let t = std::time::Instant::now();
        let image = image::open(&path).expect("decode");
        let rgb = super::dominant_rgb(image.thumbnail(96, 96).to_rgba8().as_raw());
        println!("{} → {rgb:?} in {} ms", path.display(), t.elapsed().as_millis());
    }
}
