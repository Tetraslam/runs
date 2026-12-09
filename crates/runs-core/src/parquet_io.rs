use crate::jsonl::{MetricTable, ParsedRow, build_metric_table};
use anyhow::{Context, Result};
use arrow_array::cast::AsArray;
use arrow_array::types::Float64Type;
use arrow_array::{Array, ArrayRef, Float64Array, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

/// Compact a deduplicated `MetricTable` to ZSTD-compressed Parquet (`step` + one nullable f64 column per metric).
/// Compatible with `polars` and `duckdb` directly.
pub fn write_metrics_parquet(table: &MetricTable, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let metric_cols: Vec<String> = table.summaries.keys().cloned().collect();
    let step_name = if table.step_col.is_empty() {
        "step".to_string()
    } else {
        table.step_col.clone()
    };

    let mut fields = Vec::with_capacity(1 + metric_cols.len());
    fields.push(Field::new(&step_name, DataType::Float64, false));
    for m in &metric_cols {
        fields.push(Field::new(m, DataType::Float64, true));
    }
    let schema = Arc::new(Schema::new(fields));

    let steps: Vec<f64> = table.rows.iter().map(|r| r.step).collect();
    let mut columns: Vec<ArrayRef> = Vec::with_capacity(1 + metric_cols.len());
    columns.push(Arc::new(Float64Array::from(steps)));

    for m in &metric_cols {
        let vals: Vec<Option<f64>> = table
            .rows
            .iter()
            .map(|r| r.metrics.get(m).copied())
            .collect();
        columns.push(Arc::new(Float64Array::from(vals)));
    }

    let batch = RecordBatch::try_new(schema.clone(), columns)?;
    let tmp = path.with_extension("parquet.tmp");
    let file = File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    let props = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::default()))
        .build();
    let mut writer = ArrowWriter::try_new(file, schema, Some(props))?;
    writer.write(&batch)?;
    writer.close()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Read a `metrics.parquet` file back into a `MetricTable`.
pub fn read_metrics_parquet(path: &Path, step_col_hint: Option<&str>) -> Result<MetricTable> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let schema = builder.schema().clone();
    let reader = builder.with_batch_size(8192).build()?;

    let field_names: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    let step_col = step_col_hint
        .and_then(|hint| field_names.iter().find(|n| n.as_str() == hint).cloned())
        .or_else(|| {
            ["step", "update", "epoch", "iter", "global_step", "row"]
                .iter()
                .find_map(|cand| field_names.iter().find(|n| n.as_str() == *cand).cloned())
        })
        .unwrap_or_else(|| {
            field_names
                .first()
                .cloned()
                .unwrap_or_else(|| "step".to_string())
        });

    let step_idx = field_names.iter().position(|n| n == &step_col);
    let mut raw_rows = Vec::new();
    let mut line_no = 0usize;

    for batch_res in reader {
        let batch = batch_res?;
        let n = batch.num_rows();
        for row_i in 0..n {
            line_no += 1;
            let step = step_idx
                .and_then(|ci| numeric_at(batch.column(ci).as_ref(), row_i))
                .unwrap_or((line_no - 1) as f64);

            let mut metrics = BTreeMap::new();
            for (ci, name) in field_names.iter().enumerate() {
                if Some(ci) == step_idx {
                    continue;
                }
                if let Some(v) = numeric_at(batch.column(ci).as_ref(), row_i) {
                    metrics.insert(name.clone(), v);
                }
            }
            raw_rows.push(ParsedRow {
                line_no,
                step,
                metrics,
            });
        }
    }

    Ok(build_metric_table(step_col, raw_rows))
}

fn numeric_at(col: &dyn Array, row: usize) -> Option<f64> {
    if col.is_null(row) {
        return None;
    }
    match col.data_type() {
        DataType::Float64 => Some(col.as_primitive::<Float64Type>().value(row)),
        DataType::Float32 => Some(
            col.as_primitive::<arrow_array::types::Float32Type>()
                .value(row) as f64,
        ),
        DataType::Int64 => Some(
            col.as_primitive::<arrow_array::types::Int64Type>()
                .value(row) as f64,
        ),
        DataType::Int32 => Some(
            col.as_primitive::<arrow_array::types::Int32Type>()
                .value(row) as f64,
        ),
        DataType::UInt64 => Some(
            col.as_primitive::<arrow_array::types::UInt64Type>()
                .value(row) as f64,
        ),
        DataType::UInt32 => Some(
            col.as_primitive::<arrow_array::types::UInt32Type>()
                .value(row) as f64,
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsonl::parse_jsonl_bytes;

    #[test]
    fn round_trips_metrics_parquet_including_nan_and_sparse_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metrics.parquet");
        let data = r#"
{"update": 1, "loss": 1.5, "acc": 0.2}
{"update": 2, "loss": 0.8}
{"update": 3, "loss": NaN, "acc": 0.9}
"#;
        let table = parse_jsonl_bytes(data.as_bytes(), None);
        write_metrics_parquet(&table, &path).unwrap();
        let back = read_metrics_parquet(&path, None).unwrap();
        assert_eq!(back.step_col, "update");
        assert_eq!(back.rows.len(), 3);
        assert!((back.rows[0].metrics["loss"] - 1.5).abs() < 1e-9);
        assert!(!back.rows[1].metrics.contains_key("acc"));
        assert!(back.rows[2].metrics["loss"].is_nan());
        assert!((back.rows[2].metrics["acc"] - 0.9).abs() < 1e-9);
    }
}
