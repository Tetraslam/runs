import { ArrowsCounterClockwise, MagnifyingGlass, X } from "@phosphor-icons/react"
import { Slider, SliderControl, SliderIndicator, SliderThumb, SliderTrack } from "@ui-sdk/react/slider"
import { Switch, SwitchThumb } from "@ui-sdk/react/switch"
import { useEffect, useMemo, useRef, useState } from "react"
import { sortMetrics } from "../api"
import { MetricPlot, type OverlayRun } from "../components/MetricPlot"
import { SERIES_VARS } from "../components/RunRail"
import { useRunsStore } from "../store"

interface ChartsViewProps {
  selectedIds: string[]
  metricQuery: string
  onMetricQuery: (q: string) => void
  ema: number
  onEma: (v: number) => void
  logScale: boolean
  onLogScale: (v: boolean) => void
  cols: number
  onCols: (n: number) => void
  dark: boolean
  zoomResetKey: number
  onZoomReset: () => void
}

export function ChartsView({
  selectedIds,
  metricQuery,
  onMetricQuery,
  ema,
  onEma,
  logScale,
  onLogScale,
  cols,
  onCols,
  dark,
  zoomResetKey,
  onZoomReset,
}: ChartsViewProps) {
  const { runs, seriesCache, sysCache, ensureSeries } = useRunsStore()
  const [showAllMetrics, setShowAllMetrics] = useState(false)

  useEffect(() => {
    for (const id of selectedIds) {
      ensureSeries(id)
    }
  }, [selectedIds, ensureSeries])

  // Key only on the selected runs' actual payload versions so prefetching an unselected run
  // on hover NEVER rebuilds any uPlot instance.
  const seriesRef = useRef(seriesCache)
  seriesRef.current = seriesCache
  const selectedPayloadsKey = selectedIds.map((id) => `${id}:${seriesCache[id]?.total_rows ?? -1}`).join("|")
  const overlayRuns = useMemo<OverlayRun[]>(() => {
    void selectedPayloadsKey
    const out: OverlayRun[] = []
    for (let idx = 0; idx < selectedIds.length; idx++) {
      const id = selectedIds[idx]
      const rec = runs.find((r) => r.id === id)
      if (!rec) continue
      out.push({
        id: rec.id,
        name: rec.name,
        colorVar: SERIES_VARS[idx % SERIES_VARS.length],
        payload: seriesRef.current[rec.id],
      })
    }
    return out
  }, [selectedPayloadsKey, selectedIds, runs])

  const sysRef = useRef(sysCache)
  sysRef.current = sysCache
  const selectedSysKey = selectedIds.map((id) => `${id}:${sysCache[id]?.total_rows ?? -1}`).join("|")
  const sysOverlayRuns = useMemo<OverlayRun[]>(() => {
    void selectedSysKey
    const out: OverlayRun[] = []
    for (let idx = 0; idx < selectedIds.length; idx++) {
      const id = selectedIds[idx]
      const payload = sysRef.current[id]
      const rec = runs.find((r) => r.id === id)
      if (!rec || !payload || payload.total_rows === 0) continue
      out.push({
        id: rec.id,
        name: rec.name,
        colorVar: SERIES_VARS[idx % SERIES_VARS.length],
        payload,
      })
    }
    return out
  }, [selectedSysKey, selectedIds, runs])

  const sysMetrics = useMemo(() => {
    const s = new Set<string>()
    for (const r of sysOverlayRuns) {
      for (const k of Object.keys(r.payload?.series ?? {})) s.add(k)
    }
    return Array.from(s).sort()
  }, [sysOverlayRuns])

  const allMetrics = useMemo(() => {
    const names = new Set<string>()
    for (const id of selectedIds) {
      const rec = runs.find((r) => r.id === id)
      if (rec) {
        for (const k of Object.keys(rec.latest_metrics)) names.add(k)
      }
      const payload = seriesCache[id]
      if (payload) {
        for (const k of Object.keys(payload.series)) names.add(k)
      }
    }
    return sortMetrics(Array.from(names))
  }, [selectedIds, runs, seriesCache])

  const filteredMetrics = useMemo(() => {
    const q = metricQuery.trim().toLowerCase()
    if (!q) return allMetrics
    const terms = q.split(/\s+/).filter(Boolean)
    return allMetrics.filter((m) => {
      const low = m.toLowerCase()
      return terms.every((t) => low.includes(t))
    })
  }, [allMetrics, metricQuery])

  const visibleMetrics = showAllMetrics || metricQuery.trim() ? filteredMetrics : filteredMetrics.slice(0, 18)

  if (overlayRuns.length === 0) {
    return (
      <div className="flex h-full items-center justify-center p-8 text-[13px] text-[var(--ink-muted)]">
        select one or more runs from the left rail to inspect curves
      </div>
    )
  }

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* Inline Tufte control strip directly above the small-multiples grid */}
      <div
        className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-b bg-[var(--surface)] px-3 py-2"
        style={{ borderColor: "var(--border)" }}
      >
        {/* Selected run chips */}
        <div className="flex flex-wrap items-center gap-2">
          {overlayRuns.map((r) => (
            <span
              key={r.id}
              className="inline-flex items-center gap-1.5 rounded-[2px] border px-1.5 py-0.5 font-mono-num text-[11px]"
              style={{ borderColor: "var(--border)" }}
            >
              <span
                className="inline-block h-2 w-2 rounded-full"
                style={{ background: `var(${r.colorVar})` }}
              />
              <span className="text-[var(--ink)]">{r.name}</span>
            </span>
          ))}
        </div>

        {/* Inline controls: metric filter, EMA smoothing (UI SDK Slider), Log (UI SDK Switch), cols, reset */}
        <div className="flex flex-wrap items-center gap-3 text-[12px]">
          <div
            className="flex items-center gap-1.5 rounded-[3px] border bg-[var(--canvas)] px-2 py-0.5"
            style={{ borderColor: "var(--border)" }}
          >
            <MagnifyingGlass size={12} className="text-[var(--ink-muted)]" />
            <input
              data-runs-search="metrics"
              type="text"
              value={metricQuery}
              onChange={(e) => onMetricQuery(e.target.value)}
              placeholder={`filter ${allMetrics.length} metrics… (f)`}
              className="w-40 bg-transparent text-[12px] text-[var(--ink)] outline-none placeholder:text-[var(--ink-muted)]"
            />
            {metricQuery && (
              <button
                type="button"
                onClick={() => onMetricQuery("")}
                className="relative hitbox hitbox-1 text-[var(--ink-muted)] hover:text-[var(--ink)]"
                aria-label="Clear metric filter"
              >
                <X size={11} />
              </button>
            )}
          </div>

          {/* EMA smoothing slider using Vercel UI SDK */}
          <div className="flex items-center gap-2">
            <span className="font-mono-num text-[11px] text-[var(--ink-secondary)]">
              ema {ema.toFixed(2)}
            </span>
            <Slider
              value={ema}
              min={0}
              max={0.95}
              step={0.05}
              onValueChange={(v) => onEma(typeof v === "number" ? v : (v[0] ?? 0))}
              className="w-20"
            >
              <SliderControl className="relative flex h-5 w-full cursor-pointer items-center touch-none">
                <SliderTrack className="relative h-1 w-full rounded-full bg-[var(--border)]">
                  <SliderIndicator className="absolute h-full rounded-full bg-[var(--accent)]" />
                  <SliderThumb
                    aria-label="EMA smoothing"
                    className="block h-3 w-3 rounded-full border bg-[var(--surface)] shadow-xs"
                    style={{ borderColor: "var(--ink)" }}
                  />
                </SliderTrack>
              </SliderControl>
            </Slider>
          </div>

          {/* Log scale toggle using Vercel UI SDK Switch */}
          <div className="flex items-center gap-1.5 text-[11px] text-[var(--ink-secondary)]">
            <span>log</span>
            <Switch
              aria-label="Logarithmic Y axis"
              checked={logScale}
              onCheckedChange={(checked) => onLogScale(checked)}
              className="relative inline-flex h-4 w-7 cursor-pointer items-center rounded-full border transition-colors"
              style={{
                borderColor: logScale ? "var(--accent)" : "var(--border)",
                background: logScale ? "var(--accent)" : "var(--canvas)",
              }}
            >
              <SwitchThumb
                className="block h-2.5 w-2.5 rounded-full transition-transform"
                style={{
                  background: logScale ? "#ffffff" : "var(--ink-muted)",
                  transform: logScale ? "translateX(13px)" : "translateX(2px)",
                }}
              />
            </Switch>
          </div>

          {/* Column density selector */}
          <div
            className="hidden items-center overflow-hidden rounded-[3px] border sm:inline-flex"
            style={{ borderColor: "var(--border)" }}
          >
            {[2, 3].map((n) => (
              <button
                key={n}
                type="button"
                onClick={() => onCols(n)}
                className={`px-1.5 py-0.5 font-mono-num text-[11px] ${
                  cols === n
                    ? "bg-[var(--ink)] text-[var(--canvas)]"
                    : "text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)]"
                }`}
              >
                {n}c
              </button>
            ))}
          </div>

          <button
            type="button"
            onClick={onZoomReset}
            className="relative hitbox hitbox-1 inline-flex items-center gap-1 rounded-[3px] border px-2 py-0.5 text-[11px] text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)]"
            style={{ borderColor: "var(--border)" }}
            title="Reset drag zoom across all charts (r)"
          >
            <ArrowsCounterClockwise size={11} />
            <span>reset</span>
          </button>
        </div>
      </div>

      {/* Small-multiples grid */}
      <div className="flex-1 overflow-y-auto p-3">
        {visibleMetrics.length === 0 ? (
          <div className="py-12 text-center text-[12px] text-[var(--ink-muted)]">
            no metrics match &ldquo;{metricQuery}&rdquo;
          </div>
        ) : (
          <>
            <div
              className={`grid gap-3 ${
                cols === 3 ? "grid-cols-1 lg:grid-cols-2 xl:grid-cols-3" : "grid-cols-1 lg:grid-cols-2"
              }`}
            >
              {visibleMetrics.map((m) => (
                <MetricPlot
                  key={m}
                  metric={m}
                  runs={overlayRuns}
                  ema={ema}
                  logScale={logScale}
                  dark={dark}
                  zoomResetKey={zoomResetKey}
                />
              ))}
            </div>

            {filteredMetrics.length > visibleMetrics.length && (
              <div className="mt-4 flex justify-center">
                <button
                  type="button"
                  onClick={() => setShowAllMetrics(true)}
                  className="rounded-[3px] border bg-[var(--surface)] px-3 py-1 font-mono-num text-[11px] text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)]"
                  style={{ borderColor: "var(--border)" }}
                >
                  show all {filteredMetrics.length} metrics ({filteredMetrics.length - visibleMetrics.length}{" "}
                  more)
                </button>
              </div>
            )}

            {sysMetrics.length > 0 && (
              <section className="mt-6">
                <h2 className="mb-2 text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                  system telemetry (sys.jsonl · elapsed seconds)
                </h2>
                <div
                  className={`grid gap-3 ${
                    cols === 3 ? "grid-cols-1 lg:grid-cols-2 xl:grid-cols-3" : "grid-cols-1 lg:grid-cols-2"
                  }`}
                >
                  {sysMetrics.map((m) => (
                    <MetricPlot
                      key={`sys:${m}`}
                      metric={m}
                      runs={sysOverlayRuns}
                      ema={0}
                      logScale={false}
                      dark={dark}
                      height={150}
                      zoomResetKey={zoomResetKey}
                    />
                  ))}
                </div>
              </section>
            )}
          </>
        )}
      </div>
    </div>
  )
}
