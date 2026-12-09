use flate2::Compression;
use flate2::write::ZlibEncoder;
use runs_core::model::{RestartMarker, SeriesPayload};
use std::collections::BTreeSet;
use std::io::Write;

#[derive(Clone, Copy)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

pub const DARK_SERIES: [Rgba; 6] = [
    Rgba::new(96, 165, 250, 255),  // cobalt
    Rgba::new(251, 146, 60, 255),  // vermilion
    Rgba::new(74, 222, 128, 255),  // forest
    Rgba::new(192, 132, 252, 255), // plum
    Rgba::new(250, 204, 21, 255),  // ochre
    Rgba::new(45, 212, 191, 255),  // teal
];

pub const LIGHT_SERIES: [Rgba; 6] = [
    Rgba::new(29, 78, 216, 255),  // cobalt
    Rgba::new(194, 65, 12, 255),  // vermilion
    Rgba::new(21, 128, 61, 255),  // forest
    Rgba::new(126, 34, 206, 255), // plum
    Rgba::new(161, 98, 7, 255),   // ochre
    Rgba::new(15, 118, 110, 255), // teal
];

pub const SERIES_HEX_DARK: [&str; 6] = [
    "#60a5fa", "#fb923c", "#4ade80", "#c084fc", "#facc15", "#2dd4bf",
];

pub const SERIES_HEX_LIGHT: [&str; 6] = [
    "#1d4ed8", "#c2410c", "#15803d", "#7e22ce", "#a16207", "#0f766e",
];

pub struct OverlaySeries<'a> {
    pub color_idx: usize,
    pub payload: &'a SeriesPayload,
}

pub fn format_num(v: Option<f64>) -> String {
    let Some(v) = v.filter(|x| x.is_finite()) else {
        return "—".to_string();
    };
    let abs = v.abs();
    if abs >= 1e9 {
        format!("{:.2}B", v / 1e9)
    } else if abs >= 1e6 {
        format!("{:.2}M", v / 1e6)
    } else if abs >= 1e4 {
        format!("{:.1}k", v / 1e3)
    } else if abs >= 100.0 {
        format!("{v:.1}")
    } else if abs >= 1.0 {
        format!("{v:.3}")
    } else if abs >= 0.001 || abs == 0.0 {
        format!("{v:.4}")
    } else {
        format!("{v:.2e}")
    }
}

pub fn sort_metrics(names: impl IntoIterator<Item = String>) -> Vec<String> {
    const LOW: &[&str] = &[
        "decisions",
        "minutes",
        "elapsed_s",
        "per_second",
        "lr",
        "kl",
        "hints",
        "steps_per_sec",
    ];
    const HIGH: &[&str] = &[
        "loss",
        "reward",
        "hits_per_point",
        "acc",
        "eval",
        "score",
        "rating",
        "elo",
        "spread",
        "fault",
        "end_",
        "vs_ghost:",
    ];
    let rank = |name: &str| -> usize {
        let lower = name.to_ascii_lowercase();
        if LOW.contains(&lower.as_str()) {
            return 100;
        }
        for (i, p) in HIGH.iter().enumerate() {
            if lower == *p || lower.starts_with(p) || lower.contains(&format!("/{p}")) {
                return i;
            }
        }
        50
    };
    let mut set: BTreeSet<String> = names.into_iter().collect();
    let mut out: Vec<String> = std::mem::take(&mut set).into_iter().collect();
    out.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    out
}

fn apply_ema(pts: &[(f64, Option<f64>)], alpha: f64) -> Vec<(f64, Option<f64>)> {
    if alpha <= 0.001 {
        return pts.to_vec();
    }
    let keep = alpha.clamp(0.0, 0.98);
    let mut acc: Option<f64> = None;
    pts.iter()
        .map(|&(s, v)| {
            let Some(val) = v.filter(|x| x.is_finite()) else {
                return (s, None);
            };
            let next = match acc {
                None => val,
                Some(prev) => keep * prev + (1.0 - keep) * val,
            };
            acc = Some(next);
            (s, Some(next))
        })
        .collect()
}

struct PreparedSeries {
    color: Rgba,
    raw: Vec<(f64, Option<f64>)>,
    smooth: Vec<(f64, Option<f64>)>,
    nans: Vec<f64>,
}

/// Render a high-DPI antialiased multi-run overlay chart as a standard RGBA PNG (`Vec<u8>`)
/// suitable for OpenTUI's `ImageView::load` (Kitty graphics in Ghostty, Sixel/blocks elsewhere).
pub fn render_overlay_png(
    metric: &str,
    overlays: &[OverlaySeries<'_>],
    width: usize,
    height: usize,
    ema: f64,
    log_scale: bool,
    dark: bool,
) -> Vec<u8> {
    let w = width.max(96);
    let h = height.max(48);
    let mut buf = vec![0u8; w * h * 4];

    let bg = if dark {
        Rgba::new(22, 24, 30, 255)
    } else {
        Rgba::new(255, 255, 255, 255)
    };
    let border = if dark {
        Rgba::new(45, 49, 60, 255)
    } else {
        Rgba::new(226, 226, 220, 255)
    };
    let grid = if dark {
        Rgba::new(140, 148, 170, 36)
    } else {
        Rgba::new(120, 124, 134, 42)
    };
    let warn = Rgba::new(245, 180, 65, 165);
    let crit = Rgba::new(240, 82, 82, 225);
    let colors = if dark { &DARK_SERIES } else { &LIGHT_SERIES };

    for px in buf.as_chunks_mut::<4>().0 {
        px[0] = bg.r;
        px[1] = bg.g;
        px[2] = bg.b;
        px[3] = bg.a;
    }

    let blend = |buf: &mut [u8], x: isize, y: isize, c: Rgba, scale: f64| {
        if x < 0 || y < 0 || (x as usize) >= w || (y as usize) >= h {
            return;
        }
        let sa = (c.a as f64 / 255.0) * scale.clamp(0.0, 1.0);
        if sa <= 0.0 {
            return;
        }
        let idx = ((y as usize) * w + (x as usize)) * 4;
        let da = buf[idx + 3] as f64 / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 0.0 {
            return;
        }
        buf[idx] = ((c.r as f64 * sa + buf[idx] as f64 * da * (1.0 - sa)) / out_a).round() as u8;
        buf[idx + 1] =
            ((c.g as f64 * sa + buf[idx + 1] as f64 * da * (1.0 - sa)) / out_a).round() as u8;
        buf[idx + 2] =
            ((c.b as f64 * sa + buf[idx + 2] as f64 * da * (1.0 - sa)) / out_a).round() as u8;
        buf[idx + 3] = (out_a * 255.0).round() as u8;
    };

    for x in 0..w as isize {
        blend(&mut buf, x, 0, border, 1.0);
        blend(&mut buf, x, h as isize - 1, border, 1.0);
    }
    for y in 0..h as isize {
        blend(&mut buf, 0, y, border, 1.0);
        blend(&mut buf, w as isize - 1, y, border, 1.0);
    }

    let pad_l = 10.0;
    let pad_r = 12.0;
    let pad_t = 10.0;
    let pad_b = 10.0;
    let plot_w = (w as f64 - pad_l - pad_r).max(10.0);
    let plot_h = (h as f64 - pad_t - pad_b).max(10.0);

    for frac in [0.0, 0.5, 1.0] {
        let gy = (pad_t + frac * plot_h).round() as isize;
        let mut x = pad_l as isize;
        while x < (w as f64 - pad_r) as isize {
            blend(&mut buf, x, gy, grid, 1.0);
            blend(&mut buf, x + 1, gy, grid, 1.0);
            x += 6;
        }
    }

    // Collect raw + smoothed points and compute global bounds across all overlaid runs.
    let mut series_data: Vec<PreparedSeries> = Vec::new();
    let mut restarts: Vec<RestartMarker> = Vec::new();
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for ov in overlays {
        restarts.extend(ov.payload.restarts.iter().cloned());
        let Some(pairs) = ov.payload.series.get(metric) else {
            continue;
        };
        let mut raw = Vec::with_capacity(pairs.len());
        let mut nans = Vec::new();
        for [s_opt, v_opt] in pairs {
            let Some(s) = s_opt.filter(|x| x.is_finite()) else {
                continue;
            };
            min_x = min_x.min(s);
            max_x = max_x.max(s);
            match v_opt.filter(|x| x.is_finite()) {
                Some(v) => {
                    let mapped = if log_scale {
                        if v > 0.0 { Some(v.log10()) } else { None }
                    } else {
                        Some(v)
                    };
                    if let Some(mv) = mapped {
                        min_y = min_y.min(mv);
                        max_y = max_y.max(mv);
                    }
                    raw.push((s, mapped));
                }
                None => {
                    nans.push(s);
                    raw.push((s, None));
                }
            }
        }
        let smooth = apply_ema(&raw, ema);
        for &(_, v) in &smooth {
            if let Some(mv) = v {
                min_y = min_y.min(mv);
                max_y = max_y.max(mv);
            }
        }
        series_data.push(PreparedSeries {
            color: colors[ov.color_idx % colors.len()],
            raw,
            smooth,
            nans,
        });
    }

    if !min_x.is_finite() || !max_x.is_finite() || !min_y.is_finite() || !max_y.is_finite() {
        return encode_png(w, h, &buf);
    }
    if (max_x - min_x).abs() < 1e-12 {
        max_x = min_x + 1.0;
    }
    if (max_y - min_y).abs() < 1e-12 {
        let pad = if min_y.abs() > 1e-6 {
            min_y.abs() * 0.1
        } else {
            0.5
        };
        min_y -= pad;
        max_y += pad;
    }

    let map_x = |s: f64| pad_l + ((s - min_x) / (max_x - min_x)) * (plot_w - 1.0);
    let map_y = |v: f64| pad_t + (1.0 - (v - min_y) / (max_y - min_y)) * (plot_h - 1.0);

    // Faint zero hairline when linear series crosses zero.
    if !log_scale && min_y < 0.0 && max_y > 0.0 {
        let zy = map_y(0.0).round() as isize;
        for x in (pad_l as isize)..((w as f64 - pad_r) as isize) {
            blend(&mut buf, x, zy, grid, 1.8);
        }
    }

    // Restart markers.
    for rs in &restarts {
        if rs.next_step >= min_x && rs.next_step <= max_x {
            let rx = map_x(rs.next_step).round() as isize;
            let mut y = pad_t as isize;
            while y <= (pad_t + plot_h) as isize {
                blend(&mut buf, rx, y, warn, 1.0);
                y += 4;
            }
        }
    }

    let hidpi = w >= 900;
    let draw_aa = |buf: &mut [u8],
                   x0: f64,
                   y0: f64,
                   x1: f64,
                   y1: f64,
                   c: Rgba,
                   thick: bool,
                   alpha_mul: f64| {
        let steep = (y1 - y0).abs() > (x1 - x0).abs();
        let (mut ax, mut ay, mut bx, mut by) = if steep {
            (y0, x0, y1, x1)
        } else {
            (x0, y0, x1, y1)
        };
        if ax > bx {
            std::mem::swap(&mut ax, &mut bx);
            std::mem::swap(&mut ay, &mut by);
        }
        let dx = bx - ax;
        let dy = by - ay;
        let grad = if dx.abs() < 1e-9 { 1.0 } else { dy / dx };
        let x_start = ax.round() as isize;
        let x_end = bx.round() as isize;
        let mut intery = ay + grad * (x_start as f64 - ax);

        for x in x_start..=x_end {
            let fy = intery.floor() as isize;
            let frac = intery - fy as f64;
            let mut plot = |px: isize, py: isize, a: f64| {
                let aa = a * alpha_mul;
                let mut put = |u: isize, v: isize, wa: f64| {
                    if steep {
                        blend(buf, v, u, c, wa);
                    } else {
                        blend(buf, u, v, c, wa);
                    }
                };
                put(px, py, aa);
                if thick {
                    put(px, py + 1, aa * 0.85);
                    put(px, py - 1, aa * 0.55);
                    if hidpi {
                        put(px, py + 2, aa * 0.4);
                        put(px, py - 2, aa * 0.25);
                    }
                }
            };
            plot(x, fy, 1.0 - frac);
            plot(x, fy + 1, frac);
            intery += grad;
        }
    };

    let base_y = (pad_t + plot_h - 1.0) as isize;
    let single_run = series_data.len() == 1;

    for PreparedSeries {
        color,
        raw,
        smooth,
        nans,
    } in &series_data
    {
        // NaN vertical indicators.
        for &ns in nans {
            let ix = map_x(ns).round() as isize;
            let mut y = pad_t as isize;
            while y <= base_y {
                blend(&mut buf, ix, y, crit, 0.85);
                y += 2;
            }
        }

        // Faint raw ghost when EMA > 0.
        if ema > 0.01 {
            let mut prev: Option<(f64, f64)> = None;
            for &(s, v) in raw {
                if let Some(val) = v {
                    let p = (map_x(s), map_y(val));
                    if let Some((px, py)) = prev {
                        draw_aa(&mut buf, px, py, p.0, p.1, *color, false, 0.25);
                    }
                    prev = Some(p);
                } else {
                    prev = None;
                }
            }
        }

        // Single-pass translucent area fill when only 1 run is plotted (keeps multi-run overlays crisp).
        if single_run {
            let mut col_top = vec![f64::INFINITY; w];
            let mut prev: Option<(f64, f64)> = None;
            for &(s, v) in smooth {
                if let Some(val) = v {
                    let p = (map_x(s), map_y(val));
                    if let Some((px, py)) = prev {
                        let x0 = px.min(p.0).floor().max(pad_l) as usize;
                        let x1 = px.max(p.0).ceil().min(w as f64 - pad_r - 1.0) as usize;
                        let span_x = (p.0 - px).abs().max(1e-6);
                        for (x, slot) in col_top.iter_mut().enumerate().take(x1 + 1).skip(x0) {
                            let t = ((x as f64 - px) / span_x).clamp(0.0, 1.0);
                            let ty = py + t * (p.1 - py);
                            if ty < *slot {
                                *slot = ty;
                            }
                        }
                    }
                    prev = Some(p);
                } else {
                    prev = None;
                }
            }
            let fill = Rgba::new(color.r, color.g, color.b, if dark { 46 } else { 32 });
            for (x, &top) in col_top.iter().enumerate() {
                if !top.is_finite() {
                    continue;
                }
                let ty = top.round() as isize;
                let span_y = (base_y - ty + 8).max(1) as f64;
                for y in (ty + 1)..=base_y {
                    let fade = 1.0 - (y - ty) as f64 / span_y;
                    blend(&mut buf, x as isize, y, fill, fade * fade);
                }
            }
        }

        // Main antialiased curve + endpoint dot.
        let mut prev: Option<(f64, f64)> = None;
        let mut last: Option<(f64, f64)> = None;
        for &(s, v) in smooth {
            if let Some(val) = v {
                let p = (map_x(s), map_y(val));
                if let Some((px, py)) = prev {
                    draw_aa(&mut buf, px, py, p.0, p.1, *color, true, 1.0);
                }
                prev = Some(p);
                last = Some(p);
            } else {
                prev = None;
            }
        }
        if let Some((lx, ly)) = last {
            let dot = Rgba::new(
                color.r.saturating_add(45),
                color.g.saturating_add(45),
                color.b.saturating_add(45),
                255,
            );
            let rad = if hidpi { 5.5_f64 } else { 3.6_f64 };
            let span = rad.ceil() as isize;
            for dy in -span..=span {
                for dx in -span..=span {
                    let d = ((dx * dx + dy * dy) as f64).sqrt();
                    if d <= rad {
                        let a = if d <= rad - 1.2 { 1.0 } else { (rad - d) / 1.2 };
                        blend(
                            &mut buf,
                            lx.round() as isize + dx,
                            ly.round() as isize + dy,
                            dot,
                            a,
                        );
                    }
                }
            }
        }
    }

    encode_png(w, h, &buf)
}

/// Multi-row Unicode Braille renderer (fallback / toggleable mode for SSH or low-graphics terminals).
pub fn render_braille(
    metric: &str,
    overlays: &[OverlaySeries<'_>],
    cols: usize,
    rows: usize,
    ema: f64,
    log_scale: bool,
) -> Vec<String> {
    const BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
    let c = cols.max(12);
    let r = rows.max(3);
    let px_w = c * 2;
    let px_h = r * 4;
    let mut grid = vec![0u8; c * r];

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut curves: Vec<Vec<(f64, Option<f64>)>> = Vec::new();

    for ov in overlays {
        let Some(pairs) = ov.payload.series.get(metric) else {
            continue;
        };
        let raw: Vec<(f64, Option<f64>)> = pairs
            .iter()
            .filter_map(|[s, v]| {
                let step = (*s)?.is_finite().then_some((*s)?)?;
                min_x = min_x.min(step);
                max_x = max_x.max(step);
                let val = v.filter(|x| x.is_finite()).and_then(|x| {
                    if log_scale {
                        (x > 0.0).then(|| x.log10())
                    } else {
                        Some(x)
                    }
                });
                Some((step, val))
            })
            .collect();
        let smooth = apply_ema(&raw, ema);
        for &(_, v) in &smooth {
            if let Some(val) = v {
                min_y = min_y.min(val);
                max_y = max_y.max(val);
            }
        }
        curves.push(smooth);
    }

    if !min_x.is_finite() || !min_y.is_finite() {
        return vec!["⠀".repeat(c); r];
    }
    if (max_x - min_x).abs() < 1e-12 {
        max_x = min_x + 1.0;
    }
    if (max_y - min_y).abs() < 1e-12 {
        min_y -= 0.5;
        max_y += 0.5;
    }

    let mut set_dot = |x: f64, y: f64| {
        let ix = (x.round() as isize).clamp(0, px_w as isize - 1) as usize;
        let iy = (y.round() as isize).clamp(0, px_h as isize - 1) as usize;
        grid[(iy >> 2) * c + (ix >> 1)] |= BITS[iy & 3][ix & 1];
    };

    for curve in &curves {
        let mut prev: Option<(f64, f64)> = None;
        for &(s, v) in curve {
            if let Some(val) = v {
                let x = ((s - min_x) / (max_x - min_x)) * (px_w - 1) as f64;
                let y = (1.0 - (val - min_y) / (max_y - min_y)) * (px_h - 1) as f64;
                if let Some((px, py)) = prev {
                    let steps = ((x - px).abs().max((y - py).abs())).ceil().max(1.0) as usize;
                    for i in 0..=steps {
                        let t = i as f64 / steps as f64;
                        set_dot(px + (x - px) * t, py + (y - py) * t);
                    }
                } else {
                    set_dot(x, y);
                }
                prev = Some((x, y));
            } else {
                prev = None;
            }
        }
    }

    (0..r)
        .map(|row| {
            (0..c)
                .map(|col| char::from_u32(0x2800 + grid[row * c + col] as u32).unwrap_or('⠀'))
                .collect()
        })
        .collect()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut c: u32 = 0xffff_ffff;
    for &b in bytes {
        c ^= b as u32;
        for _ in 0..8 {
            c = if (c & 1) != 0 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn png_chunk(kind: &[u8; 4], data: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn encode_png(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    let stride = width * 4;
    let mut raw = Vec::with_capacity(height * (1 + stride));
    for y in 0..height {
        raw.push(0);
        raw.extend_from_slice(&rgba[y * stride..(y + 1) * stride]);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    let _ = enc.write_all(&raw);
    let compressed = enc.finish().unwrap_or_default();

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&(width as u32).to_be_bytes());
    ihdr[4..8].copy_from_slice(&(height as u32).to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6; // RGBA

    let mut out = Vec::with_capacity(64 + compressed.len());
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    png_chunk(b"IHDR", &ihdr, &mut out);
    png_chunk(b"IDAT", &compressed, &mut out);
    png_chunk(b"IEND", &[], &mut out);
    out
}

/// Pick the best matching artifact index in `candidates` for a given `target` filename
/// (e.g. matching `-self.mp4` or `-pusher.mp4` across two runs with different step numbers).
pub fn best_matching_artifact(target: &str, candidates: &[String]) -> usize {
    if candidates.is_empty() {
        return 0;
    }
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_ascii_digit())
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let t_norm = norm(target);
    let t_tail = target
        .rsplit(['-', '_'])
        .next()
        .unwrap_or(target)
        .to_ascii_lowercase();
    let mut best_i = 0;
    let mut best_score = 0usize;
    for (i, c) in candidates.iter().enumerate() {
        let mut score = 0;
        if c == target {
            score += 100;
        }
        if norm(c) == t_norm {
            score += 50;
        }
        if c.rsplit(['-', '_'])
            .next()
            .unwrap_or(c)
            .to_ascii_lowercase()
            == t_tail
        {
            score += 20;
        }
        if score > best_score {
            best_score = score;
            best_i = i;
        }
    }
    best_i
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn renders_valid_multi_run_overlay_png_and_braille() {
        let mut s1 = BTreeMap::new();
        s1.insert(
            "loss".to_string(),
            (0..60)
                .map(|i| {
                    [
                        Some(i as f64),
                        if i == 30 {
                            None
                        } else {
                            Some(2.0 / (i as f64 + 1.0))
                        },
                    ]
                })
                .collect(),
        );
        let p1 = SeriesPayload {
            run_id: "r1".into(),
            step_col: "step".into(),
            total_rows: 60,
            restarts: vec![RestartMarker {
                line_no: 20,
                prev_step: 20.0,
                next_step: 15.0,
            }],
            series: s1,
        };
        let ov = [OverlaySeries {
            color_idx: 0,
            payload: &p1,
        }];
        let png = render_overlay_png("loss", &ov, 360, 140, 0.35, false, true);
        assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 360);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 140);

        let lines = render_braille("loss", &ov, 30, 6, 0.35, false);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[0].chars().count(), 30);
    }
}
