//! Trend analysis over metric curves: is each metric still moving, in which direction, how noisy,
//! and (given a target or a configured step budget) roughly when will it get there.
//!
//! Everything here is a pure function of plain `(step, value)` series plus the flattened config, so
//! it works identically on local run directories and on series fetched from `runsd`.

use crate::downsample::sparkline;
use crate::model::MetricPoint;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Columns treated as wall-clock time (seconds) rather than as metrics.
pub const TIME_COLUMNS: &[&str] = &[
    "elapsed_s",
    "elapsed",
    "time_s",
    "wall_time",
    "walltime",
    "_runtime",
    "runtime",
    "time",
    "timestamp",
    "_timestamp",
];

const LOWER_IS_BETTER: &[&str] = &[
    "loss",
    "error",
    "err",
    "perplexity",
    "ppl",
    "mse",
    "mae",
    "rmse",
    "nll",
    "regret",
    "cost",
    "wer",
    "cer",
    "bpb",
    "bpc",
];
const HIGHER_IS_BETTER: &[&str] = &[
    "reward",
    "return",
    "acc",
    "accuracy",
    "score",
    "win",
    "elo",
    "rating",
    "f1",
    "auc",
    "bleu",
    "rouge",
    "precision",
    "recall",
    "success",
    "pass",
    "map",
    "iou",
    "ret",
];

/// Config keys (last dotted segment) that name a step budget, keyed by step-column family.
const STEP_BUDGET_KEYS: &[&str] = &[
    "total_steps",
    "max_steps",
    "num_steps",
    "train_steps",
    "num_train_steps",
    "total_timesteps",
    "max_iters",
    "max_iter",
    "num_iterations",
    "iterations",
    "total_iters",
];
const UPDATE_BUDGET_KEYS: &[&str] = &["num_updates", "total_updates", "max_updates", "updates"];
const EPOCH_BUDGET_KEYS: &[&str] = &["epochs", "num_epochs", "max_epochs", "n_epochs"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Goal {
    Min,
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrendState {
    /// Moving in the goal direction.
    Improving,
    /// Moving against the goal direction.
    Worsening,
    /// No statistically or practically meaningful movement in the window.
    Plateau,
    /// Moving up, goal unknown.
    Rising,
    /// Moving down, goal unknown.
    Falling,
    /// Latest value is NaN/Inf.
    Diverged,
    /// Too few finite points in the window to say anything.
    Insufficient,
}

impl TrendState {
    pub fn as_str(&self) -> &'static str {
        match self {
            TrendState::Improving => "improving",
            TrendState::Worsening => "worsening",
            TrendState::Plateau => "plateau",
            TrendState::Rising => "rising",
            TrendState::Falling => "falling",
            TrendState::Diverged => "diverged",
            TrendState::Insufficient => "insufficient",
        }
    }
}

/// `loss<0.1`, `reward>=200`: a level a metric should cross.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub metric: String,
    pub goal: Goal,
    pub value: f64,
}

impl Target {
    pub fn parse(s: &str) -> Result<Self> {
        for (op, goal) in [
            ("<=", Goal::Min),
            (">=", Goal::Max),
            ("<", Goal::Min),
            (">", Goal::Max),
        ] {
            if let Some((m, v)) = s.split_once(op) {
                let metric = m.trim().to_string();
                let value: f64 = v
                    .trim()
                    .parse()
                    .map_err(|_| anyhow::anyhow!("bad target value in '{s}'"))?;
                if metric.is_empty() || !value.is_finite() {
                    bail!("bad target '{s}' (expected e.g. loss<0.1 or reward>200)");
                }
                return Ok(Target {
                    metric,
                    goal,
                    value,
                });
            }
        }
        bail!("bad target '{s}' (expected e.g. loss<0.1 or reward>200)")
    }

    fn met_by(&self, v: f64) -> bool {
        match self.goal {
            Goal::Min => v <= self.value,
            Goal::Max => v >= self.value,
        }
    }
}

/// Parse `loss=min` / `reward=max`.
pub fn parse_goal(s: &str) -> Result<(String, Goal)> {
    let Some((m, g)) = s.split_once('=') else {
        bail!("bad goal '{s}' (expected metric=min or metric=max)");
    };
    let goal = match g.trim() {
        "min" | "lower" | "down" => Goal::Min,
        "max" | "higher" | "up" => Goal::Max,
        other => bail!("bad goal direction '{other}' (expected min or max)"),
    };
    Ok((m.trim().to_string(), goal))
}

/// Guess whether lower or higher is better from the metric name (`train/loss` -> min).
pub fn infer_goal(metric: &str) -> Option<Goal> {
    let lower = metric.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let has = |set: &[&str]| {
        tokens.iter().any(|t| {
            set.iter()
                .any(|w| t == w || (w.len() >= 4 && t.ends_with(w)))
        })
    };
    if has(LOWER_IS_BETTER) {
        Some(Goal::Min)
    } else if has(HIGHER_IS_BETTER) {
        Some(Goal::Max)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct TrendOptions {
    /// Fraction of the run's step span (ending at the last step) used for the recent-trend fit.
    pub window_frac: f64,
    /// Never fit on fewer than this many points if the series has them.
    pub min_window_points: usize,
    pub goals: BTreeMap<String, Goal>,
    pub targets: Vec<Target>,
    /// Override for the step budget (otherwise inferred from config).
    pub total_steps: Option<f64>,
    pub spark_width: usize,
}

impl Default for TrendOptions {
    fn default() -> Self {
        Self {
            window_frac: 0.25,
            min_window_points: 8,
            goals: BTreeMap::new(),
            targets: Vec::new(),
            total_steps: None,
            spark_width: 24,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetEta {
    pub goal: Goal,
    pub value: f64,
    pub reached: bool,
    /// First step at which the raw series met the target, if it ever did.
    pub first_reached_step: Option<f64>,
    /// Linear extrapolation of the recent window; `None` when moving away from the target or flat.
    pub eta_steps: Option<f64>,
    pub eta_secs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricTrend {
    pub metric: String,
    pub goal: Option<Goal>,
    pub state: TrendState,
    pub points: usize,
    pub nan_count: usize,
    pub last: f64,
    pub last_step: f64,
    pub best: Option<f64>,
    pub best_step: Option<f64>,
    pub window_from_step: f64,
    pub window_points: usize,
    /// OLS slope over the window, per step.
    pub slope_per_step: Option<f64>,
    /// Fitted change across the window (`slope * window span`).
    pub window_change: Option<f64>,
    /// `window_change` relative to the fitted value at the window start.
    pub window_change_pct: Option<f64>,
    /// Standard deviation of residuals around the window fit.
    pub noise: Option<f64>,
    /// |t| statistic of the slope.
    pub t_stat: Option<f64>,
    pub spark: String,
    pub target: Option<TargetEta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Throughput {
    pub time_col: String,
    pub steps_per_sec: f64,
    pub elapsed_secs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub total_steps: f64,
    /// `--total` or the config key the budget came from.
    pub source: String,
    pub frac: f64,
    pub eta_secs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrendReport {
    pub run_id: String,
    pub step_col: String,
    pub last_step: Option<f64>,
    pub window_frac: f64,
    pub throughput: Option<Throughput>,
    pub progress: Option<Progress>,
    pub metrics: Vec<MetricTrend>,
}

struct Fit {
    intercept: f64,
    slope: f64,
    noise: f64,
    t_stat: f64,
}

fn ols(pts: &[(f64, f64)]) -> Option<Fit> {
    let n = pts.len();
    if n < 3 {
        return None;
    }
    let nf = n as f64;
    let mx = pts.iter().map(|p| p.0).sum::<f64>() / nf;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / nf;
    let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
    if sxx <= 0.0 {
        return None;
    }
    let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let slope = sxy / sxx;
    let intercept = my - slope * mx;
    let sse: f64 = pts
        .iter()
        .map(|p| (p.1 - (intercept + slope * p.0)).powi(2))
        .sum();
    let noise = (sse / (nf - 2.0)).sqrt();
    let se = noise / sxx.sqrt();
    let t_stat = if se > 0.0 {
        (slope / se).abs()
    } else if slope != 0.0 {
        f64::INFINITY
    } else {
        0.0
    };
    Some(Fit {
        intercept,
        slope,
        noise,
        t_stat,
    })
}

/// Pick the recent window: the last `frac` of the step span, widened to at least `min_pts` points.
fn window_start(steps: &[f64], frac: f64, min_pts: usize) -> usize {
    let (Some(&first), Some(&last)) = (steps.first(), steps.last()) else {
        return 0;
    };
    let cut = last - (last - first) * frac.clamp(0.01, 1.0);
    let by_span = steps.partition_point(|&s| s < cut);
    let by_count = steps.len().saturating_sub(min_pts);
    by_span.min(by_count)
}

fn detect_time_col(series: &BTreeMap<String, Vec<MetricPoint>>) -> Option<&str> {
    TIME_COLUMNS
        .iter()
        .find(|c| series.get(**c).is_some_and(|s| s.len() >= 3))
        .copied()
}

fn throughput(
    time_col: &str,
    pts: &[MetricPoint],
    frac: f64,
    min_pts: usize,
) -> Option<Throughput> {
    let finite: Vec<&MetricPoint> = pts.iter().filter(|p| p.value.is_finite()).collect();
    let steps: Vec<f64> = finite.iter().map(|p| p.step).collect();
    let start = window_start(&steps, frac, min_pts.max(3));
    let xy: Vec<(f64, f64)> = finite[start..].iter().map(|p| (p.step, p.value)).collect();
    let fit = ols(&xy)?;
    // seconds per step must be positive (elapsed resets after restarts are filtered by the window).
    if !(fit.slope.is_finite() && fit.slope > 0.0) {
        return None;
    }
    Some(Throughput {
        time_col: time_col.to_string(),
        steps_per_sec: 1.0 / fit.slope,
        elapsed_secs: finite.last().map(|p| p.value),
    })
}

fn budget_from_config(config: &BTreeMap<String, Value>, step_col: &str) -> Option<(f64, String)> {
    let keys: Vec<&[&str]> = match step_col {
        "epoch" => vec![EPOCH_BUDGET_KEYS],
        "update" => vec![UPDATE_BUDGET_KEYS, STEP_BUDGET_KEYS],
        _ => vec![STEP_BUDGET_KEYS],
    };
    for set in keys {
        for want in set {
            // Prefer the shallowest key (e.g. `total_steps` over `sched.total_steps`).
            let mut hits: Vec<(&String, f64)> = config
                .iter()
                .filter(|(k, _)| k.rsplit('.').next() == Some(*want))
                .filter_map(|(k, v)| v.as_f64().filter(|x| *x > 0.0).map(|x| (k, x)))
                .collect();
            hits.sort_by_key(|(k, _)| k.matches('.').count());
            if let Some((k, v)) = hits.first() {
                return Some((*v, (*k).clone()));
            }
        }
    }
    None
}

/// Analyze every series (except wall-clock columns) for its recent trend.
pub fn analyze(
    run_id: &str,
    step_col: &str,
    series: &BTreeMap<String, Vec<MetricPoint>>,
    config: &BTreeMap<String, Value>,
    opts: &TrendOptions,
) -> TrendReport {
    let time_col = detect_time_col(series);
    let tp =
        time_col.and_then(|c| throughput(c, &series[c], opts.window_frac, opts.min_window_points));
    let sps = tp.as_ref().map(|t| t.steps_per_sec);

    let last_step = series
        .values()
        .filter_map(|s| s.last().map(|p| p.step))
        .fold(None, |acc: Option<f64>, s| {
            Some(acc.map_or(s, |a| a.max(s)))
        });

    let progress = opts
        .total_steps
        .map(|t| (t, "--total".to_string()))
        .or_else(|| budget_from_config(config, step_col))
        .and_then(|(total, source)| {
            let last = last_step?;
            let remaining = (total - last).max(0.0);
            Some(Progress {
                total_steps: total,
                source,
                frac: (last / total).clamp(0.0, 1.0),
                eta_secs: sps.map(|r| remaining / r),
            })
        });

    let mut metrics = Vec::new();
    for (name, pts) in series {
        if Some(name.as_str()) == time_col || TIME_COLUMNS.contains(&name.as_str()) {
            continue;
        }
        if pts.is_empty() {
            continue;
        }
        let target = opts.targets.iter().find(|t| &t.metric == name);
        let goal = opts
            .goals
            .get(name)
            .copied()
            .or(target.map(|t| t.goal))
            .or_else(|| infer_goal(name));
        metrics.push(analyze_metric(name, pts, goal, target, sps, opts));
    }

    TrendReport {
        run_id: run_id.to_string(),
        step_col: step_col.to_string(),
        last_step,
        window_frac: opts.window_frac,
        throughput: tp,
        progress,
        metrics,
    }
}

fn analyze_metric(
    name: &str,
    pts: &[MetricPoint],
    goal: Option<Goal>,
    target: Option<&Target>,
    steps_per_sec: Option<f64>,
    opts: &TrendOptions,
) -> MetricTrend {
    let last_pt = pts.last().expect("non-empty");
    let nan_count = pts.iter().filter(|p| !p.value.is_finite()).count();
    let finite: Vec<&MetricPoint> = pts.iter().filter(|p| p.value.is_finite()).collect();

    let best = match goal {
        Some(Goal::Min) => finite
            .iter()
            .min_by(|a, b| a.value.total_cmp(&b.value))
            .copied(),
        Some(Goal::Max) => finite
            .iter()
            .max_by(|a, b| a.value.total_cmp(&b.value))
            .copied(),
        None => None,
    };

    let steps: Vec<f64> = finite.iter().map(|p| p.step).collect();
    let start = window_start(&steps, opts.window_frac, opts.min_window_points);
    let window: Vec<(f64, f64)> = finite[start..].iter().map(|p| (p.step, p.value)).collect();
    let window_from_step = window.first().map(|p| p.0).unwrap_or(last_pt.step);
    let fit = ols(&window);

    let (lo, hi) = finite
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| {
            (l.min(p.value), h.max(p.value))
        });
    let full_range = if hi > lo { hi - lo } else { 0.0 };

    let mut slope_per_step = None;
    let mut window_change = None;
    let mut window_change_pct = None;
    let mut noise = None;
    let mut t_stat = None;
    let mut fitted_last = None;

    let state = if !last_pt.value.is_finite() {
        TrendState::Diverged
    } else if let Some(f) = &fit {
        let span = window.last().unwrap().0 - window.first().unwrap().0;
        let change = f.slope * span;
        let y0 = f.intercept + f.slope * window.first().unwrap().0;
        slope_per_step = Some(f.slope);
        window_change = Some(change);
        window_change_pct = (y0.abs() > 1e-12).then(|| change / y0.abs() * 100.0);
        noise = Some(f.noise);
        t_stat = Some(f.t_stat);
        fitted_last = Some(f.intercept + f.slope * last_pt.step);
        // Flat if the slope is indistinguishable from noise, or if the movement across the window is
        // under 2% of everything the metric has done this run.
        let practically_flat = full_range > 0.0 && change.abs() < 0.02 * full_range;
        if f.t_stat < 2.0 || practically_flat || change == 0.0 {
            TrendState::Plateau
        } else {
            match (goal, f.slope > 0.0) {
                (Some(Goal::Min), false) | (Some(Goal::Max), true) => TrendState::Improving,
                (Some(_), _) => TrendState::Worsening,
                (None, true) => TrendState::Rising,
                (None, false) => TrendState::Falling,
            }
        }
    } else {
        TrendState::Insufficient
    };

    let target_eta = target.map(|t| {
        let first_reached_step = finite.iter().find(|p| t.met_by(p.value)).map(|p| p.step);
        let current = fitted_last.unwrap_or(last_pt.value);
        let reached = last_pt.value.is_finite() && t.met_by(last_pt.value) && t.met_by(current);
        let eta_steps = match (reached, slope_per_step, state) {
            (false, Some(s), st) if st != TrendState::Plateau && s != 0.0 => {
                let need = (t.value - current) / s;
                (need > 0.0).then_some(need)
            }
            _ => None,
        };
        TargetEta {
            goal: t.goal,
            value: t.value,
            reached,
            first_reached_step,
            eta_steps,
            eta_secs: eta_steps.zip(steps_per_sec).map(|(n, r)| n / r),
        }
    });

    MetricTrend {
        metric: name.to_string(),
        goal,
        state,
        points: pts.len(),
        nan_count,
        last: last_pt.value,
        last_step: last_pt.step,
        best: best.map(|p| p.value),
        best_step: best.map(|p| p.step),
        window_from_step,
        window_points: window.len(),
        slope_per_step,
        window_change,
        window_change_pct,
        noise,
        t_stat,
        spark: sparkline(pts, opts.spark_width),
        target: target_eta,
    }
}

/// `95s` -> `1m35s`, `5400` -> `1h30m`, `200000` -> `2d7h`.
pub fn fmt_duration(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "-".into();
    }
    let s = secs.round() as u64;
    let (d, h, m, sec) = (s / 86400, (s % 86400) / 3600, (s % 3600) / 60, s % 60);
    if d > 0 {
        format!("{d}d{h}h")
    } else if h > 0 {
        format!("{h}h{m:02}m")
    } else if m > 0 {
        format!("{m}m{sec:02}s")
    } else {
        format!("{sec}s")
    }
}

/// Compact step counts: `950`, `12.4k`, `3.10M`.
pub fn fmt_steps(n: f64) -> String {
    let a = n.abs();
    if a >= 1e6 {
        format!("{:.2}M", n / 1e6)
    } else if a >= 1e4 {
        format!("{:.1}k", n / 1e3)
    } else {
        format!("{n:.0}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pts(f: impl Fn(f64) -> f64, n: usize) -> Vec<MetricPoint> {
        (0..n)
            .map(|i| MetricPoint {
                step: i as f64 * 10.0,
                value: f(i as f64 * 10.0),
            })
            .collect()
    }

    // Deterministic pseudo-noise in [-1, 1].
    fn jitter(x: f64) -> f64 {
        ((x * 12.9898).sin() * 43758.5453).fract() * 2.0 - 1.0
    }

    #[test]
    fn infers_goal_from_names() {
        assert_eq!(infer_goal("train/loss"), Some(Goal::Min));
        assert_eq!(infer_goal("val_loss"), Some(Goal::Min));
        assert_eq!(infer_goal("eval/accuracy"), Some(Goal::Max));
        assert_eq!(infer_goal("episode_reward"), Some(Goal::Max));
        assert_eq!(infer_goal("lr"), None);
        assert_eq!(infer_goal("grad_norm"), None);
    }

    #[test]
    fn parses_targets_and_goals() {
        let t = Target::parse("loss<0.1").unwrap();
        assert_eq!(
            (t.metric.as_str(), t.goal, t.value),
            ("loss", Goal::Min, 0.1)
        );
        let t = Target::parse("reward >= 200").unwrap();
        assert_eq!(
            (t.metric.as_str(), t.goal, t.value),
            ("reward", Goal::Max, 200.0)
        );
        assert!(Target::parse("loss=0.1").is_err());
        assert!(Target::parse("<3").is_err());
        assert_eq!(parse_goal("kl=min").unwrap(), ("kl".into(), Goal::Min));
        assert!(parse_goal("kl=sideways").is_err());
    }

    #[test]
    fn classifies_improving_plateau_worsening_and_diverged() {
        let mut series = BTreeMap::new();
        series.insert("loss".into(), pts(|x| 2.0 - x * 0.001, 200));
        // Decayed early, then pure noise around a constant for the recent window.
        series.insert(
            "val_loss".into(),
            pts(
                |x| {
                    if x < 1000.0 {
                        3.0 - x * 0.002
                    } else {
                        1.0 + 0.01 * jitter(x)
                    }
                },
                200,
            ),
        );
        series.insert("reward".into(), pts(|x| 100.0 - x * 0.05, 200));
        let mut grad = pts(|x| x, 200);
        grad.last_mut().unwrap().value = f64::NAN;
        series.insert("grad_norm".into(), grad);
        series.insert("lr".into(), pts(|x| 1e-3 + x * 1e-6, 200));

        let r = analyze(
            "r",
            "step",
            &series,
            &BTreeMap::new(),
            &TrendOptions::default(),
        );
        let by: BTreeMap<_, _> = r.metrics.iter().map(|m| (m.metric.as_str(), m)).collect();
        assert_eq!(by["loss"].state, TrendState::Improving);
        assert_eq!(by["val_loss"].state, TrendState::Plateau);
        assert_eq!(by["reward"].state, TrendState::Worsening);
        assert_eq!(by["grad_norm"].state, TrendState::Diverged);
        assert_eq!(by["grad_norm"].nan_count, 1);
        assert_eq!(by["lr"].state, TrendState::Rising);
        assert!((by["loss"].slope_per_step.unwrap() + 0.001).abs() < 1e-9);
        assert_eq!(by["loss"].best_step, Some(1990.0));
    }

    #[test]
    fn eta_to_target_and_progress_from_config_and_time() {
        let mut series = BTreeMap::new();
        // loss falls 0.001/step; at step 990 it is 1.01. Target 0.5 is ~510 steps away.
        series.insert("loss".into(), pts(|x| 2.0 - x * 0.001, 100));
        // 2 steps per second.
        series.insert("elapsed_s".into(), pts(|x| x * 0.5, 100));
        let mut config = BTreeMap::new();
        config.insert("train.total_steps".into(), Value::from(2000));
        let opts = TrendOptions {
            targets: vec![Target::parse("loss<0.5").unwrap()],
            ..Default::default()
        };
        let r = analyze("r", "step", &series, &config, &opts);
        assert_eq!(r.metrics.len(), 1, "time column must not be analyzed");
        let tp = r.throughput.as_ref().unwrap();
        assert!((tp.steps_per_sec - 2.0).abs() < 1e-9);
        let p = r.progress.as_ref().unwrap();
        assert_eq!(p.source, "train.total_steps");
        assert!((p.frac - 0.495).abs() < 1e-9);
        assert!((p.eta_secs.unwrap() - 505.0).abs() < 1e-6);
        let t = r.metrics[0].target.as_ref().unwrap();
        assert!(!t.reached);
        assert!((t.eta_steps.unwrap() - 510.0).abs() < 1e-6);
        assert!((t.eta_secs.unwrap() - 255.0).abs() < 1e-6);
    }

    #[test]
    fn target_already_reached_or_moving_away() {
        let mut series = BTreeMap::new();
        series.insert("loss".into(), pts(|x| 2.0 - x * 0.001, 100));
        let opts = TrendOptions {
            targets: vec![Target::parse("loss<1.5").unwrap()],
            ..Default::default()
        };
        let r = analyze("r", "step", &series, &BTreeMap::new(), &opts);
        let t = r.metrics[0].target.as_ref().unwrap();
        assert!(t.reached);
        assert_eq!(t.first_reached_step, Some(500.0));

        let opts = TrendOptions {
            targets: vec![Target::parse("loss>3").unwrap()],
            ..Default::default()
        };
        let r = analyze("r", "step", &series, &BTreeMap::new(), &opts);
        let m = &r.metrics[0];
        // Explicit target overrides the name heuristic, so falling loss is "worsening" here.
        assert_eq!(m.goal, Some(Goal::Max));
        assert_eq!(m.state, TrendState::Worsening);
        assert_eq!(m.target.as_ref().unwrap().eta_steps, None);
    }

    #[test]
    fn short_series_is_insufficient() {
        let mut series = BTreeMap::new();
        series.insert("loss".into(), pts(|x| x, 2));
        let r = analyze(
            "r",
            "step",
            &series,
            &BTreeMap::new(),
            &TrendOptions::default(),
        );
        assert_eq!(r.metrics[0].state, TrendState::Insufficient);
    }

    #[test]
    fn formats_durations_and_steps() {
        assert_eq!(fmt_duration(42.0), "42s");
        assert_eq!(fmt_duration(95.0), "1m35s");
        assert_eq!(fmt_duration(5400.0), "1h30m");
        assert_eq!(fmt_duration(200000.0), "2d7h");
        assert_eq!(fmt_steps(950.0), "950");
        assert_eq!(fmt_steps(12400.0), "12.4k");
        assert_eq!(fmt_steps(3_100_000.0), "3.10M");
    }
}
