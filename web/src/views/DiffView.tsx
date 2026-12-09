import { useEffect, useState } from "react"
import { api, type DiffReport, formatNum } from "../api"
import { useRunsStore } from "../store"

interface DiffViewProps {
  selectedIds: string[]
}

export function DiffView({ selectedIds }: DiffViewProps) {
  const { runs } = useRunsStore()
  const [runA, setRunA] = useState<string>("")
  const [runB, setRunB] = useState<string>("")
  const [stepStr, setStepStr] = useState<string>("")
  const [report, setReport] = useState<DiffReport | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)

  useEffect(() => {
    if (!runA && selectedIds[0]) setRunA(selectedIds[0])
    if (!runB && selectedIds[1]) setRunB(selectedIds[1])
    else if (!runB && runs.length >= 2) {
      const second = runs.find((r) => r.id !== (runA || selectedIds[0]))
      if (second) setRunB(second.id)
    }
  }, [selectedIds, runs, runA, runB])

  useEffect(() => {
    if (!runA || !runB) return
    let cancelled = false
    setLoading(true)
    setError(null)
    const step = stepStr.trim() ? Number(stepStr.trim()) : null
    api
      .diff(runA, runB, Number.isFinite(step) ? step : null)
      .then((rep) => {
        if (!cancelled) setReport(rep)
      })
      .catch((e) => {
        if (!cancelled) setError(String(e))
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [runA, runB, stepStr])

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <div
        className="flex flex-wrap items-center gap-2 border-b bg-[var(--surface)] px-3 py-2 text-[12px]"
        style={{ borderColor: "var(--border)" }}
      >
        <span className="font-mono-num text-[11px] text-[var(--ink-muted)]">A</span>
        <select
          value={runA}
          onChange={(e) => setRunA(e.target.value)}
          className="rounded-[3px] border bg-[var(--canvas)] px-2 py-1 font-mono-num text-[11px] text-[var(--ink)]"
          style={{ borderColor: "var(--border)" }}
        >
          {runs.map((r) => (
            <option key={r.id} value={r.id}>
              {r.id}
            </option>
          ))}
        </select>

        <span className="font-mono-num text-[11px] text-[var(--ink-muted)]">vs B</span>
        <select
          value={runB}
          onChange={(e) => setRunB(e.target.value)}
          className="rounded-[3px] border bg-[var(--canvas)] px-2 py-1 font-mono-num text-[11px] text-[var(--ink)]"
          style={{ borderColor: "var(--border)" }}
        >
          {runs.map((r) => (
            <option key={r.id} value={r.id}>
              {r.id}
            </option>
          ))}
        </select>

        <label className="ml-auto flex items-center gap-1.5 text-[11px] text-[var(--ink-secondary)]">
          <span>at step</span>
          <input
            type="text"
            value={stepStr}
            onChange={(e) => setStepStr(e.target.value)}
            placeholder="latest"
            className="w-20 rounded-[3px] border bg-[var(--canvas)] px-2 py-0.5 font-mono-num text-[11px] text-[var(--ink)] outline-none"
            style={{ borderColor: "var(--border)" }}
          />
        </label>
      </div>

      <div className="flex-1 overflow-y-auto p-4 space-y-6">
        {error && <div className="text-[12px] text-[var(--status-crit)]">{error}</div>}
        {loading && !report && <div className="text-[12px] text-[var(--ink-muted)]">computing diff…</div>}

        {report && (
          <>
            <section>
              <h2 className="mb-2 text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                config differences ({report.config_diffs.length})
              </h2>
              {report.config_diffs.length === 0 ? (
                <div className="text-[12px] text-[var(--ink-muted)]">configs are identical</div>
              ) : (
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
                        <th className="px-3 py-1.5 font-medium">key</th>
                        <th className="px-3 py-1.5 font-medium">{report.run_a}</th>
                        <th className="px-3 py-1.5 font-medium">{report.run_b}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {report.config_diffs.map((row) => (
                        <tr
                          key={row.key}
                          className="border-b last:border-b-0"
                          style={{ borderColor: "var(--rule)" }}
                        >
                          <td className="px-3 py-1.5 text-[var(--ink)]">{row.key}</td>
                          <td className="px-3 py-1.5 text-[var(--ink-secondary)]">
                            {row.a !== undefined ? JSON.stringify(row.a) : "—"}
                          </td>
                          <td className="px-3 py-1.5 text-[var(--accent)]">
                            {row.b !== undefined ? JSON.stringify(row.b) : "—"}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </section>

            <section>
              <h2 className="mb-2 text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                metrics ({report.metric_diffs.length})
              </h2>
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
                      <th className="px-3 py-1.5 font-medium">metric</th>
                      <th className="px-3 py-1.5 text-right font-medium">A</th>
                      <th className="px-3 py-1.5 text-right font-medium">B</th>
                      <th className="px-3 py-1.5 text-right font-medium">delta (B − A)</th>
                    </tr>
                  </thead>
                  <tbody>
                    {report.metric_diffs.map((m) => (
                      <tr
                        key={m.metric}
                        className="border-b last:border-b-0 hover:bg-[var(--surface-hover)]"
                        style={{ borderColor: "var(--rule)" }}
                      >
                        <td className="px-3 py-1.5 text-[var(--ink)]">{m.metric}</td>
                        <td className="px-3 py-1.5 text-right text-[var(--ink-secondary)]">
                          {formatNum(m.val_a)}
                        </td>
                        <td className="px-3 py-1.5 text-right text-[var(--ink)]">{formatNum(m.val_b)}</td>
                        <td
                          className="px-3 py-1.5 text-right"
                          style={{
                            color:
                              m.delta === null || m.delta === undefined || Math.abs(m.delta) < 1e-12
                                ? "var(--ink-muted)"
                                : m.delta > 0
                                  ? "var(--status-running)"
                                  : "var(--accent)",
                          }}
                        >
                          {m.delta !== null && m.delta !== undefined
                            ? `${m.delta > 0 ? "+" : ""}${formatNum(m.delta)}`
                            : "—"}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </section>
          </>
        )}
      </div>
    </div>
  )
}
