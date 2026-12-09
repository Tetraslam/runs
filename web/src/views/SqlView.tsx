import { Play } from "@phosphor-icons/react"
import { useCallback, useEffect, useState } from "react"
import { api, type SqlResult } from "../api"

const PRESETS: Array<{ label: string; sql: string }> = [
  {
    label: "runs by source",
    sql: "SELECT source, COUNT(*) AS runs, SUM(row_count) AS rows FROM runs GROUP BY source ORDER BY source",
  },
  {
    label: "latest steps",
    sql: "SELECT id, status, step_col, last_step, row_count FROM runs ORDER BY last_step DESC LIMIT 30",
  },
  {
    label: "best metrics",
    sql: "SELECT run_id, metric, last_val, min_val, max_val, has_nan FROM latest_metrics WHERE metric IN ('hits_per_point','reward','loss','spread','end_let') ORDER BY metric, last_val DESC LIMIT 40",
  },
  {
    label: "checkpoints",
    sql: "SELECT run_id, relpath, inferred_step, size FROM artifacts WHERE kind = 'checkpoint' ORDER BY size DESC LIMIT 30",
  },
  {
    label: "alerts",
    sql: "SELECT id, run_id, watcher, severity, message, acked, created_at FROM alerts ORDER BY id DESC LIMIT 30",
  },
]

export function SqlView() {
  const [query, setQuery] = useState(PRESETS[0].sql)
  const [result, setResult] = useState<SqlResult | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [elapsedMs, setElapsedMs] = useState<number | null>(null)

  const execute = useCallback(async (sql: string) => {
    setError(null)
    const t0 = performance.now()
    try {
      const res = await api.runSql(sql)
      setResult(res)
      setElapsedMs(Math.round(performance.now() - t0))
    } catch (e) {
      setError(String(e))
    }
  }, [])

  useEffect(() => {
    void execute(PRESETS[0].sql)
  }, [execute])

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <div className="border-b bg-[var(--surface)] p-3 space-y-2" style={{ borderColor: "var(--border)" }}>
        <div className="flex flex-wrap items-center gap-1.5">
          {PRESETS.map((p) => (
            <button
              key={p.label}
              type="button"
              onClick={() => {
                setQuery(p.sql)
                void execute(p.sql)
              }}
              className="rounded-[2px] border px-2 py-0.5 text-[11px] text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)]"
              style={{ borderColor: "var(--border)" }}
            >
              {p.label}
            </button>
          ))}
        </div>

        <div className="flex gap-2">
          <textarea
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                e.preventDefault()
                void execute(query)
              }
            }}
            rows={2}
            className="flex-1 resize-none rounded-[3px] border bg-[var(--canvas)] px-2.5 py-1.5 font-mono-num text-[12px] text-[var(--ink)] outline-none focus:border-[var(--accent)]"
            style={{ borderColor: "var(--border)" }}
          />
          <button
            type="button"
            onClick={() => void execute(query)}
            className="inline-flex shrink-0 items-center gap-1.5 self-start rounded-[3px] bg-[var(--ink)] px-3 py-1.5 text-[12px] text-[var(--canvas)] hover:opacity-90"
          >
            <Play size={12} weight="fill" />
            <span>run</span>
          </button>
        </div>
      </div>

      <div className="flex-1 overflow-auto p-3">
        {error && (
          <div
            className="rounded-[3px] border px-3 py-2 font-mono-num text-[12px] text-[var(--status-crit)]"
            style={{ borderColor: "var(--status-crit)" }}
          >
            {error}
          </div>
        )}
        {result && (
          <div className="space-y-1.5">
            <div className="font-mono-num text-[11px] text-[var(--ink-muted)]">
              {result.rows.length} rows {elapsedMs !== null ? `· ${elapsedMs} ms` : ""} · read-only SQLite
            </div>
            <div
              className="overflow-x-auto rounded-[3px] border bg-[var(--surface)]"
              style={{ borderColor: "var(--border)" }}
            >
              <table className="w-full border-collapse text-left font-mono-num text-[12px]">
                <thead>
                  <tr
                    className="border-b text-[11px] text-[var(--ink-muted)]"
                    style={{ borderColor: "var(--border)" }}
                  >
                    {result.columns.map((c) => (
                      <th key={c} className="px-3 py-1.5 font-medium">
                        {c}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {result.rows.map((row) => {
                    const rowKey = JSON.stringify(row)
                    return (
                      <tr
                        key={rowKey}
                        className="border-b last:border-b-0 hover:bg-[var(--surface-hover)]"
                        style={{ borderColor: "var(--rule)" }}
                      >
                        {result.columns.map((col, cIdx) => {
                          const cell = row[cIdx]
                          return (
                            <td key={`${rowKey}:${col}`} className="px-3 py-1.5 text-[var(--ink)]">
                              {cell === null || cell === undefined ? "—" : String(cell)}
                            </td>
                          )
                        })}
                      </tr>
                    )
                  })}
                </tbody>
              </table>
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
