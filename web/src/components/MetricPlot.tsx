import { memo, useEffect, useMemo, useRef, useState } from "react"
import uPlot from "uplot"
import { formatNum, type RestartMarker, type SeriesPayload } from "../api"

export interface OverlayRun {
  id: string
  name: string
  colorVar: string
  payload?: SeriesPayload
}

interface MetricPlotProps {
  metric: string
  runs: OverlayRun[]
  ema: number
  logScale: boolean
  dark: boolean
  height?: number
  zoomResetKey: number
}

const SYNC_KEY = uPlot.sync("runs-metrics-grid")

function readCssColor(varName: string, fallback: string): string {
  const val = getComputedStyle(document.documentElement).getPropertyValue(varName).trim()
  return val || fallback
}

function applyEma(vals: Array<number | null>, alpha: number): Array<number | null> {
  if (alpha <= 0.001) return vals
  const keep = Math.min(0.98, Math.max(0, alpha))
  const out: Array<number | null> = Array.from({ length: vals.length }, () => null)
  let acc: number | null = null
  for (let i = 0; i < vals.length; i++) {
    const v = vals[i]
    if (v === null || !Number.isFinite(v)) {
      out[i] = null
      continue
    }
    acc = acc === null ? v : keep * acc + (1 - keep) * v
    out[i] = acc
  }
  return out
}

export const MetricPlot = memo(function MetricPlot({
  metric,
  runs,
  ema,
  logScale,
  dark,
  height = 178,
  zoomResetKey,
}: MetricPlotProps) {
  const hostRef = useRef<HTMLDivElement | null>(null)
  const plotRef = useRef<uPlot | null>(null)
  const [hoverIdx, setHoverIdx] = useState<number | null>(null)

  // Merge all selected runs onto one sorted union step axis for synced uPlot overlay.
  const prepared = useMemo(() => {
    const stepSet = new Set<number>()
    const perRun = runs.map((r) => {
      const raw = r.payload?.series[metric] ?? []
      const map = new Map<number, number | null>()
      const nans: number[] = []
      for (const [s, v] of raw) {
        if (s === null || !Number.isFinite(s)) continue
        stepSet.add(s)
        if (v === null || !Number.isFinite(v)) {
          map.set(s, null)
          nans.push(s)
        } else if (logScale && v <= 0) {
          map.set(s, null)
        } else {
          map.set(s, v)
        }
      }
      return {
        run: r,
        map,
        nans,
        restarts: (r.payload?.restarts ?? []) as RestartMarker[],
      }
    })

    const steps = Array.from(stepSet).sort((a, b) => a - b)
    const seriesArrays: Array<Array<number | null>> = []
    const rawArrays: Array<Array<number | null>> = []
    const latestVals: Array<number | null> = []

    for (const entry of perRun) {
      const rawVals = steps.map((s) => (entry.map.has(s) ? (entry.map.get(s) ?? null) : null))
      const smoothVals = applyEma(rawVals, ema)
      rawArrays.push(rawVals)
      seriesArrays.push(smoothVals)
      let last: number | null = null
      for (let i = rawVals.length - 1; i >= 0; i--) {
        if (rawVals[i] !== null) {
          last = rawVals[i]
          break
        }
      }
      latestVals.push(last)
    }

    const allRestarts = perRun.flatMap((p) => p.restarts.map((rs) => rs.next_step))
    const allNans = perRun.flatMap((p) => p.nans)
    const hasAnyFinite = seriesArrays.some((arr) => arr.some((v) => v !== null))

    return { steps, seriesArrays, rawArrays, latestVals, allRestarts, allNans, hasAnyFinite }
  }, [runs, metric, ema, logScale])

  useEffect(() => {
    void zoomResetKey
    const host = hostRef.current
    if (!host) return

    if (plotRef.current) {
      plotRef.current.destroy()
      plotRef.current = null
    }
    if (prepared.steps.length === 0 || !prepared.hasAnyFinite) return

    const inkMuted = readCssColor("--ink-muted", dark ? "#6d7280" : "#7b7f88")
    const rule = readCssColor("--rule", dark ? "#202229" : "#ecece7")
    const warn = readCssColor("--status-warn", "#b45309")
    const crit = readCssColor("--status-crit", "#dc2626")
    const showGhost = ema > 0.01

    const data: uPlot.AlignedData = [prepared.steps]
    const seriesCfg: uPlot.Series[] = [{ label: "step" }]

    runs.forEach((r, i) => {
      const stroke = readCssColor(r.colorVar, "#1d4ed8")
      if (showGhost) {
        data.push(prepared.rawArrays[i])
        seriesCfg.push({
          label: `${r.name} (raw)`,
          stroke: `${stroke}38`,
          width: 1,
          points: { show: false },
          spanGaps: true,
        })
      }
      data.push(prepared.seriesArrays[i])
      seriesCfg.push({
        label: r.name,
        stroke,
        width: 1.75,
        points: { show: false },
        spanGaps: true,
      })
    })

    const width = Math.max(220, Math.floor(host.clientWidth))
    const opts: uPlot.Options = {
      width,
      height,
      padding: [10, 18, 2, 0],
      cursor: {
        drag: { x: true, y: false, uni: 30 },
        sync: {
          key: SYNC_KEY.key,
          setSeries: false,
        },
      },
      scales: {
        x: { time: false },
        y: logScale ? { distr: 3 } : { distr: 1 },
      },
      axes: [
        {
          stroke: inkMuted,
          grid: { show: false },
          ticks: { stroke: rule, size: 4 },
          font: "10px 'Commit Mono', monospace",
          size: 22,
          values: (_u, ticks) =>
            ticks.map((t) => (t >= 1000 ? `${(t / 1000).toFixed(1)}k` : String(Math.round(t)))),
        },
        {
          stroke: inkMuted,
          grid: { stroke: rule, width: 1, dash: [2, 3] },
          ticks: { show: false },
          font: "10px 'Commit Mono', monospace",
          size: 52,
          values: (_u, ticks) => ticks.map((t) => formatNum(t)),
        },
      ],
      series: seriesCfg,
      hooks: {
        setCursor: [
          (u) => {
            const idx = u.cursor.idx
            setHoverIdx(idx === undefined || idx === null ? null : idx)
          },
        ],
        draw: [
          (u) => {
            const ctx = u.ctx
            const { top, height: bh } = u.bbox
            ctx.save()
            if (prepared.allRestarts.length > 0) {
              ctx.strokeStyle = warn
              ctx.globalAlpha = 0.55
              ctx.lineWidth = 1
              ctx.setLineDash([3, 3])
              for (const rs of prepared.allRestarts) {
                const x = u.valToPos(rs, "x", true)
                if (x >= u.bbox.left && x <= u.bbox.left + u.bbox.width) {
                  ctx.beginPath()
                  ctx.moveTo(x, top)
                  ctx.lineTo(x, top + bh)
                  ctx.stroke()
                }
              }
            }
            if (prepared.allNans.length > 0) {
              ctx.strokeStyle = crit
              ctx.globalAlpha = 0.75
              ctx.lineWidth = 1.5
              ctx.setLineDash([])
              for (const ns of prepared.allNans) {
                const x = u.valToPos(ns, "x", true)
                if (x >= u.bbox.left && x <= u.bbox.left + u.bbox.width) {
                  ctx.beginPath()
                  ctx.moveTo(x, top)
                  ctx.lineTo(x, top + bh)
                  ctx.stroke()
                }
              }
            }
            ctx.restore()
          },
        ],
      },
    }

    const chart = new uPlot(opts, data, host)
    plotRef.current = chart

    const ro = new ResizeObserver((entries) => {
      const w = Math.floor(entries[0]?.contentRect.width ?? 0)
      if (w > 80 && plotRef.current) {
        plotRef.current.setSize({ width: w, height })
      }
    })
    ro.observe(host)

    return () => {
      ro.disconnect()
      chart.destroy()
      plotRef.current = null
    }
  }, [prepared, runs, ema, logScale, dark, height, zoomResetKey])

  const hoveredStep = hoverIdx !== null ? prepared.steps[hoverIdx] : null

  return (
    <div
      className="flex flex-col rounded-[3px] border bg-[var(--surface)]"
      style={{ borderColor: "var(--border)" }}
    >
      {/* Tufte inline header: metric name left, live/hovered run readouts right */}
      <div
        className="flex flex-wrap items-baseline justify-between gap-x-2 gap-y-0.5 border-b px-2.5 py-1.5"
        style={{ borderColor: "var(--rule)" }}
      >
        <div className="flex items-baseline gap-1.5 min-w-0">
          <span className="truncate font-medium text-[12px] text-[var(--ink)]">{metric}</span>
          {hoveredStep !== null && (
            <span className="font-mono-num text-[10px] text-[var(--ink-muted)]">
              @{Math.round(hoveredStep)}
            </span>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-2 font-mono-num text-[11px]">
          {runs.map((r, i) => {
            const val =
              hoverIdx !== null ? (prepared.seriesArrays[i]?.[hoverIdx] ?? null) : prepared.latestVals[i]
            return (
              <span key={r.id} className="inline-flex items-center gap-1">
                <span
                  className="inline-block h-1.5 w-1.5 rounded-full"
                  style={{ background: `var(${r.colorVar})` }}
                />
                <span className="text-[var(--ink-secondary)]">{formatNum(val)}</span>
              </span>
            )
          })}
        </div>
      </div>

      {/* Fixed-height canvas host (zero layout shift) */}
      <div ref={hostRef} className="w-full" style={{ height }}>
        {!prepared.hasAnyFinite && (
          <div className="flex h-full items-center justify-center font-mono-num text-[11px] text-[var(--ink-muted)]">
            {logScale ? "no positive values for log scale" : "no points"}
          </div>
        )}
      </div>
    </div>
  )
})
