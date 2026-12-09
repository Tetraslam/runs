use crate::model::MetricPoint;

/// Largest-Triangle-Three-Buckets (LTTB) downsampling for fast, visually faithful plots.
/// Always preserves the first point, the last point, and any non-finite (NaN/Inf) anomaly points
/// so failures never get smoothed away.
pub fn lttb(points: &[MetricPoint], threshold: usize) -> Vec<MetricPoint> {
    let n = points.len();
    if threshold == 0 || n <= threshold || threshold < 3 {
        return points.to_vec();
    }

    let mut sampled = Vec::with_capacity(threshold);
    sampled.push(points[0].clone());

    let bucket_size = (n - 2) as f64 / (threshold - 2) as f64;
    let mut a_idx: usize = 0;

    for i in 0..(threshold - 2) {
        let range_start = ((i as f64) * bucket_size).floor() as usize + 1;
        let range_end = (((i + 1) as f64) * bucket_size).floor() as usize + 1;
        let range_end = range_end.min(n - 1);

        // Compute average of next bucket (finite values only).
        let avg_start = range_end;
        let avg_end = ((((i + 2) as f64) * bucket_size).floor() as usize + 1).min(n);
        let (mut avg_x, mut avg_y, mut avg_cnt) = (0.0, 0.0, 0usize);
        for p in &points[avg_start..avg_end] {
            if p.step.is_finite() && p.value.is_finite() {
                avg_x += p.step;
                avg_y += p.value;
                avg_cnt += 1;
            }
        }
        if avg_cnt > 0 {
            avg_x /= avg_cnt as f64;
            avg_y /= avg_cnt as f64;
        } else {
            avg_x = points[avg_start.min(n - 1)].step;
            avg_y = 0.0;
        }

        let a = &points[a_idx];
        let ax = a.step;
        let ay = if a.value.is_finite() { a.value } else { 0.0 };

        let mut max_area = -1.0_f64;
        let mut best_idx = range_start.min(n - 2);
        let mut anomaly_idx: Option<usize> = None;

        for (offset, p) in points[range_start..range_end].iter().enumerate() {
            let idx = range_start + offset;
            if !p.value.is_finite() {
                anomaly_idx = Some(idx);
                break;
            }
            let area = ((ax - avg_x) * (p.value - ay) - (ax - p.step) * (avg_y - ay)).abs() * 0.5;
            if area > max_area {
                max_area = area;
                best_idx = idx;
            }
        }

        let chosen = anomaly_idx.unwrap_or(best_idx);
        sampled.push(points[chosen].clone());
        a_idx = chosen;
    }

    sampled.push(points[n - 1].clone());
    sampled
}

/// Render a compact Unicode sparkline (`▁▂▃▄▅▆▇█`) for terminal / agent output.
pub fn sparkline(points: &[MetricPoint], width: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if points.is_empty() || width == 0 {
        return String::new();
    }
    let pts = lttb(points, width);
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for p in &pts {
        if p.value.is_finite() {
            if p.value < lo {
                lo = p.value;
            }
            if p.value > hi {
                hi = p.value;
            }
        }
    }
    let span = (hi - lo).abs();
    pts.iter()
        .map(|p| {
            if !p.value.is_finite() {
                '!'
            } else if span < 1e-12 {
                BARS[3]
            } else {
                let norm = ((p.value - lo) / span).clamp(0.0, 1.0);
                let idx = (norm * 7.0).round() as usize;
                BARS[idx.min(7)]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lttb_preserves_endpoints_and_nan() {
        let mut pts: Vec<MetricPoint> = (0..1000)
            .map(|i| MetricPoint {
                step: i as f64,
                value: (i as f64 * 0.05).sin(),
            })
            .collect();
        pts[500].value = f64::NAN;
        let out = lttb(&pts, 50);
        assert_eq!(out.len(), 50);
        assert_eq!(out.first().unwrap().step, 0.0);
        assert_eq!(out.last().unwrap().step, 999.0);
        assert!(out.iter().any(|p| p.value.is_nan()));
    }

    #[test]
    fn sparkline_renders_cleanly() {
        let pts: Vec<MetricPoint> = (0..20)
            .map(|i| MetricPoint {
                step: i as f64,
                value: i as f64,
            })
            .collect();
        let s = sparkline(&pts, 10);
        assert_eq!(s.chars().count(), 10);
        assert_eq!(s.chars().next().unwrap(), '▁');
        assert_eq!(s.chars().last().unwrap(), '█');
    }
}
