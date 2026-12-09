use crate::jsonl::MetricTable;
use crate::model::{ConfigDiffRow, DiffReport, MetricDiffRow, encode_opt_f64};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub fn compute_diff(
    run_a: &str,
    cfg_a: &BTreeMap<String, Value>,
    table_a: &MetricTable,
    run_b: &str,
    cfg_b: &BTreeMap<String, Value>,
    table_b: &MetricTable,
    target_step: Option<f64>,
) -> DiffReport {
    let mut all_cfg_keys: BTreeSet<&String> = BTreeSet::new();
    all_cfg_keys.extend(cfg_a.keys());
    all_cfg_keys.extend(cfg_b.keys());

    let mut config_diffs = Vec::new();
    for k in all_cfg_keys {
        let va = cfg_a.get(k);
        let vb = cfg_b.get(k);
        if va != vb {
            config_diffs.push(ConfigDiffRow {
                key: k.clone(),
                a: va.cloned(),
                b: vb.cloned(),
            });
        }
    }

    let row_a = table_a.row_at(target_step);
    let row_b = table_b.row_at(target_step);

    let mut all_metrics: BTreeSet<String> = BTreeSet::new();
    if let Some(ra) = row_a {
        all_metrics.extend(ra.metrics.keys().cloned());
    }
    if let Some(rb) = row_b {
        all_metrics.extend(rb.metrics.keys().cloned());
    }

    let mut metric_diffs = Vec::new();
    for m in all_metrics {
        let va = row_a
            .and_then(|r| r.metrics.get(&m).copied())
            .and_then(encode_opt_f64);
        let vb = row_b
            .and_then(|r| r.metrics.get(&m).copied())
            .and_then(encode_opt_f64);
        let delta = match (va, vb) {
            (Some(a), Some(b)) => Some(b - a),
            _ => None,
        };
        metric_diffs.push(MetricDiffRow {
            metric: m,
            step_a: row_a.map(|r| r.step),
            val_a: va,
            step_b: row_b.map(|r| r.step),
            val_b: vb,
            delta,
        });
    }

    DiffReport {
        run_a: run_a.to_string(),
        run_b: run_b.to_string(),
        target_step,
        config_diffs,
        metric_diffs,
    }
}
