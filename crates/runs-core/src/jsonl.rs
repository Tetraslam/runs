use crate::model::{MetricPoint, MetricSummary, RestartMarker};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const SENTINEL_NAN: &str = "__runs_nan__";
const SENTINEL_INF: &str = "__runs_inf__";
const SENTINEL_NEG_INF: &str = "__runs_neg_inf__";

const STEP_CANDIDATES: &[&str] = &[
    "step",
    "update",
    "epoch",
    "iter",
    "iteration",
    "global_step",
];

#[derive(Debug, Clone)]
pub struct ParsedRow {
    pub line_no: usize,
    pub step: f64,
    pub metrics: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Default)]
pub struct MetricTable {
    pub step_col: String,
    pub raw_line_count: usize,
    /// Deduplicated rows ordered by ascending `step` (last-write-wins per step).
    pub rows: Vec<ParsedRow>,
    pub restarts: Vec<RestartMarker>,
    pub summaries: BTreeMap<String, MetricSummary>,
}

impl MetricTable {
    pub fn series(&self, metric: &str, from: Option<f64>, to: Option<f64>) -> Vec<MetricPoint> {
        let mut out = Vec::new();
        for row in &self.rows {
            if let Some(lo) = from
                && row.step < lo
            {
                continue;
            }
            if let Some(hi) = to
                && row.step > hi
            {
                continue;
            }
            if let Some(&val) = row.metrics.get(metric) {
                out.push(MetricPoint {
                    step: row.step,
                    value: val,
                });
            }
        }
        out
    }

    pub fn last_step(&self) -> Option<f64> {
        self.rows.last().map(|r| r.step)
    }

    pub fn metric_names(&self) -> Vec<String> {
        self.summaries.keys().cloned().collect()
    }

    /// Return the row at or immediately before `target_step`, or the last row if `target_step` is None.
    pub fn row_at(&self, target_step: Option<f64>) -> Option<&ParsedRow> {
        let Some(target) = target_step else {
            return self.rows.last();
        };
        let idx = self.rows.partition_point(|r| r.step <= target);
        if idx == 0 {
            None
        } else {
            Some(&self.rows[idx - 1])
        }
    }
}

/// Replace Python's non-standard JSON bare tokens (`NaN`, `Infinity`, `-Infinity`) outside of
/// string literals with sentinel strings so `serde_json` parses them without failing.
pub fn sanitize_python_json(line: &str) -> String {
    if !line.contains("NaN") && !line.contains("Infinity") {
        return line.to_string();
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len() + 32);
    let mut i = 0;
    let mut in_str = false;
    let mut escape = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            out.push(b as char);
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            out.push('"');
            i += 1;
            continue;
        }
        let rest = &line[i..];
        let prev_ok = i == 0
            || matches!(
                bytes[i - 1],
                b':' | b',' | b'[' | b' ' | b'\t' | b'\r' | b'\n'
            );
        if prev_ok {
            if let Some(after) = rest.strip_prefix("-Infinity")
                && next_delim(after)
            {
                out.push('"');
                out.push_str(SENTINEL_NEG_INF);
                out.push('"');
                i += 9;
                continue;
            }
            if let Some(after) = rest.strip_prefix("Infinity")
                && next_delim(after)
            {
                out.push('"');
                out.push_str(SENTINEL_INF);
                out.push('"');
                i += 8;
                continue;
            }
            if let Some(after) = rest.strip_prefix("NaN")
                && next_delim(after)
            {
                out.push('"');
                out.push_str(SENTINEL_NAN);
                out.push('"');
                i += 3;
                continue;
            }
        }
        // Preserve multi-byte UTF-8 characters safely.
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn next_delim(s: &str) -> bool {
    matches!(
        s.as_bytes().first(),
        None | Some(b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
    )
}

fn value_to_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if s == SENTINEL_NAN => Some(f64::NAN),
        Value::String(s) if s == SENTINEL_INF => Some(f64::INFINITY),
        Value::String(s) if s == SENTINEL_NEG_INF => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

fn extract_numeric_metrics(prefix: &str, v: &Value, out: &mut BTreeMap<String, f64>) {
    if let Some(num) = value_to_f64(v) {
        if !prefix.is_empty() {
            out.insert(prefix.to_string(), num);
        }
        return;
    }
    if let Value::Object(map) = v {
        for (k, child) in map {
            let key = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            extract_numeric_metrics(&key, child, out);
        }
    }
}

pub fn parse_jsonl_bytes(bytes: &[u8], step_col_override: Option<&str>) -> MetricTable {
    let text = String::from_utf8_lossy(bytes);
    let mut detected_step_col: Option<String> = step_col_override.map(ToOwned::to_owned);
    let mut raw_rows: Vec<ParsedRow> = Vec::new();

    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }
        let sanitized = sanitize_python_json(trimmed);
        let Ok(val) = serde_json::from_str::<Value>(&sanitized) else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };

        if detected_step_col.is_none() {
            for &cand in STEP_CANDIDATES {
                if obj.get(cand).and_then(value_to_f64).is_some() {
                    detected_step_col = Some(cand.to_string());
                    break;
                }
            }
        }

        let step = if let Some(col) = &detected_step_col {
            obj.get(col)
                .and_then(value_to_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(idx as f64)
        } else {
            idx as f64
        };

        let mut metrics = BTreeMap::new();
        for (k, v) in obj {
            if detected_step_col.as_deref() == Some(k.as_str()) {
                continue;
            }
            extract_numeric_metrics(k, v, &mut metrics);
        }

        raw_rows.push(ParsedRow {
            line_no: idx + 1,
            step,
            metrics,
        });
    }

    let step_col = detected_step_col.unwrap_or_else(|| "row".to_string());
    build_metric_table(step_col, raw_rows)
}

pub fn parse_jsonl_file(path: &Path, step_col_override: Option<&str>) -> Result<MetricTable> {
    let bytes = std::fs::read(path).with_context(|| format!("reading jsonl {}", path.display()))?;
    Ok(parse_jsonl_bytes(&bytes, step_col_override))
}

pub fn build_metric_table(step_col: String, raw_rows: Vec<ParsedRow>) -> MetricTable {
    let raw_line_count = raw_rows.len();
    let mut restarts = Vec::new();
    let mut prev_step: Option<f64> = None;

    // Last-write-wins keyed by bit-normalized step (using 1e6 fixed-point bucket or f64 bits).
    let mut by_step: HashMap<u64, ParsedRow> = HashMap::with_capacity(raw_rows.len());
    for row in raw_rows {
        if let Some(prev) = prev_step
            && row.step <= prev
        {
            restarts.push(RestartMarker {
                line_no: row.line_no,
                prev_step: prev,
                next_step: row.step,
            });
        }
        prev_step = Some(row.step);
        let key = if row.step == 0.0 {
            0.0_f64.to_bits()
        } else {
            row.step.to_bits()
        };
        by_step.insert(key, row);
    }

    let mut rows: Vec<ParsedRow> = by_step.into_values().collect();
    rows.sort_by(|a, b| a.step.total_cmp(&b.step));

    let summaries = summarize_rows(&rows);

    MetricTable {
        step_col,
        raw_line_count,
        rows,
        restarts,
        summaries,
    }
}

pub fn summarize_rows(rows: &[ParsedRow]) -> BTreeMap<String, MetricSummary> {
    let mut summaries: BTreeMap<String, MetricSummary> = BTreeMap::new();
    let alpha = 0.1;

    for row in rows {
        for (metric, &val) in &row.metrics {
            let is_bad = !val.is_finite();
            let entry = summaries
                .entry(metric.clone())
                .or_insert_with(|| MetricSummary {
                    metric: metric.clone(),
                    last_step: row.step,
                    last_val: val,
                    min_val: if is_bad { f64::INFINITY } else { val },
                    max_val: if is_bad { f64::NEG_INFINITY } else { val },
                    ema_val: if is_bad { 0.0 } else { val },
                    has_nan: is_bad,
                    count: 0,
                });
            entry.count += 1;
            entry.last_step = row.step;
            entry.last_val = val;
            if is_bad {
                entry.has_nan = true;
            } else {
                if val < entry.min_val {
                    entry.min_val = val;
                }
                if val > entry.max_val {
                    entry.max_val = val;
                }
                if entry.count == 1 || !entry.ema_val.is_finite() {
                    entry.ema_val = val;
                } else {
                    entry.ema_val = alpha * val + (1.0 - alpha) * entry.ema_val;
                }
            }
        }
    }

    for s in summaries.values_mut() {
        if !s.min_val.is_finite() {
            s.min_val = f64::NAN;
        }
        if !s.max_val.is_finite() {
            s.max_val = f64::NAN;
        }
    }

    summaries
}

/// Parse JSON, YAML, or TOML config bytes and flatten nested objects to dot-separated keys.
pub fn parse_and_flatten_config(filename: &str, bytes: &[u8]) -> Result<BTreeMap<String, Value>> {
    let text = String::from_utf8_lossy(bytes);
    let lower = filename.to_ascii_lowercase();
    let val: Value = if lower.ends_with(".toml") {
        let t: toml::Value = toml::from_str(&text).context("parsing toml config")?;
        serde_json::to_value(t)?
    } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        serde_yaml_ng::from_str(&text).context("parsing yaml config")?
    } else {
        let sanitized = sanitize_python_json(&text);
        serde_json::from_str(&sanitized).context("parsing json config")?
    };

    let mut out = BTreeMap::new();
    flatten_value("", &val, &mut out);
    Ok(out)
}

fn flatten_value(prefix: &str, val: &Value, out: &mut BTreeMap<String, Value>) {
    match val {
        Value::Object(map) if !map.is_empty() => {
            for (k, v) in map {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_value(&key, v, out);
            }
        }
        other => {
            if !prefix.is_empty() {
                out.insert(prefix.to_string(), other.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_restarted_steps_and_detects_restarts() {
        let data = r#"
{"update": 1, "loss": 1.0, "acc": 0.1}
{"update": 2, "loss": 0.9, "acc": 0.2}
{"update": 1, "loss": 0.5, "acc": 0.4}
{"update": 2, "loss": 0.4, "acc": 0.5}
{"update": 3, "loss": 0.3, "acc": 0.6}
"#;
        let table = parse_jsonl_bytes(data.as_bytes(), None);
        assert_eq!(table.step_col, "update");
        assert_eq!(table.raw_line_count, 5);
        assert_eq!(table.rows.len(), 3);
        assert_eq!(table.restarts.len(), 1);
        assert_eq!(table.restarts[0].prev_step, 2.0);
        assert_eq!(table.restarts[0].next_step, 1.0);
        // Last-write-wins: update 1 has loss 0.5, not 1.0
        assert!((table.rows[0].metrics["loss"] - 0.5).abs() < 1e-9);
        assert!((table.rows[2].metrics["loss"] - 0.3).abs() < 1e-9);
    }

    #[test]
    fn handles_python_nan_and_infinity_tokens() {
        let data = r#"
{"step": 1, "loss": 0.5, "note": "not NaN inside string"}
{"step": 2, "loss": NaN, "grad": Infinity, "neg": -Infinity}
"#;
        let table = parse_jsonl_bytes(data.as_bytes(), None);
        assert_eq!(table.rows.len(), 2);
        assert!(table.rows[1].metrics["loss"].is_nan());
        assert!(table.rows[1].metrics["grad"].is_infinite());
        assert!(table.rows[1].metrics["neg"].is_sign_negative());
        assert!(table.summaries["loss"].has_nan);
    }

    #[test]
    fn flattens_nested_json_and_toml_configs() {
        let cfg = parse_and_flatten_config(
            "config.json",
            br#"{"train": {"lr": 0.0003, "nested": {"x": 1}}, "name": "test"}"#,
        )
        .unwrap();
        assert_eq!(cfg.get("train.lr").unwrap().as_f64().unwrap(), 0.0003);
        assert_eq!(cfg.get("train.nested.x").unwrap().as_i64().unwrap(), 1);
        assert_eq!(cfg.get("name").unwrap().as_str().unwrap(), "test");
    }
}
