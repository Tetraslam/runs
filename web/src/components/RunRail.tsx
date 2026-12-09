import { Check, MagnifyingGlass, X } from "@phosphor-icons/react"
import { useEffect, useMemo, useRef } from "react"
import { formatAge, type RunRecord } from "../api"
import { useRunsStore } from "../store"

interface RunRailProps {
  selectedIds: string[]
  onSelectIds: (ids: string[]) => void
  search: string
  onSearch: (q: string) => void
  sourceFilter: string
  onSourceFilter: (s: string) => void
  statusFilter: string
  onStatusFilter: (s: string) => void
  width: number
  onResize: (w: number) => void
  mobileOpen: boolean
  onMobileClose: () => void
}

export const SERIES_VARS = [
  "--series-0",
  "--series-1",
  "--series-2",
  "--series-3",
  "--series-4",
  "--series-5",
]

export function RunRail({
  selectedIds,
  onSelectIds,
  search,
  onSearch,
  sourceFilter,
  onSourceFilter,
  statusFilter,
  onStatusFilter,
  width,
  onResize,
  mobileOpen,
  onMobileClose,
}: RunRailProps) {
  const { runs, sources, ensureSeries, ensureDetail } = useRunsStore()
  const lastClickedIdx = useRef<number | null>(null)
  const listRef = useRef<HTMLDivElement | null>(null)
  const hoverTimerRef = useRef<number | null>(null)

  useEffect(() => {
    return () => {
      if (hoverTimerRef.current !== null) window.clearTimeout(hoverTimerRef.current)
    }
  }, [])

  const primarySelectedId = selectedIds[0] ?? null
  useEffect(() => {
    if (!primarySelectedId || !listRef.current) return
    const el = listRef.current.querySelector<HTMLElement>(`[data-run-id="${CSS.escape(primarySelectedId)}"]`)
    el?.scrollIntoView({ block: "nearest" })
  }, [primarySelectedId])

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase()
    return runs.filter((r) => {
      if (sourceFilter && r.source !== sourceFilter) return false
      if (statusFilter && r.status !== statusFilter) return false
      if (!q) return true
      return (
        r.id.toLowerCase().includes(q) ||
        r.name.toLowerCase().includes(q) ||
        r.source.toLowerCase().includes(q)
      )
    })
  }, [runs, search, sourceFilter, statusFilter])

  const handleRowClick = (run: RunRecord, idx: number, e: React.MouseEvent) => {
    if (e.shiftKey && lastClickedIdx.current !== null) {
      const lo = Math.min(lastClickedIdx.current, idx)
      const hi = Math.max(lastClickedIdx.current, idx)
      const slice = filtered.slice(lo, hi + 1).map((r) => r.id)
      const merged = Array.from(new Set([...selectedIds, ...slice])).slice(0, 6)
      onSelectIds(merged)
      return
    }
    lastClickedIdx.current = idx
    if (selectedIds.includes(run.id)) {
      if (selectedIds.length > 1) {
        onSelectIds(selectedIds.filter((id) => id !== run.id))
      }
    } else {
      const next = [...selectedIds, run.id].slice(-6)
      onSelectIds(next)
    }
  }

  const startResize = (e: React.MouseEvent) => {
    e.preventDefault()
    const startX = e.clientX
    const startW = width
    const onMove = (ev: MouseEvent) => {
      const next = Math.max(200, Math.min(420, startW + (ev.clientX - startX)))
      onResize(next)
    }
    const onUp = () => {
      window.removeEventListener("mousemove", onMove)
      window.removeEventListener("mouseup", onUp)
    }
    window.addEventListener("mousemove", onMove)
    window.addEventListener("mouseup", onUp)
  }

  const railBody = (
    <aside
      className="flex h-full flex-col border-r bg-[var(--rail)] select-none"
      style={{ borderColor: "var(--border)", width }}
    >
      {/* Search input */}
      <div className="border-b p-2" style={{ borderColor: "var(--border)" }}>
        <div
          className="flex items-center gap-1.5 rounded-[3px] border bg-[var(--surface)] px-2 py-1"
          style={{ borderColor: "var(--border)" }}
        >
          <MagnifyingGlass size={13} className="shrink-0 text-[var(--ink-muted)]" />
          <input
            data-runs-search="runs"
            type="text"
            value={search}
            onChange={(e) => onSearch(e.target.value)}
            placeholder="filter runs… (/)"
            className="w-full bg-transparent text-[12px] text-[var(--ink)] outline-none placeholder:text-[var(--ink-muted)]"
          />
          {search && (
            <button
              type="button"
              onClick={() => onSearch("")}
              className="relative hitbox hitbox-1 text-[var(--ink-muted)] hover:text-[var(--ink)]"
              aria-label="Clear search"
            >
              <X size={12} />
            </button>
          )}
        </div>

        {/* Source & status filter chips */}
        <div className="mt-1.5 flex flex-wrap gap-1">
          <button
            type="button"
            onClick={() => onSourceFilter("")}
            className={`rounded-[2px] px-1.5 py-0.5 text-[11px] transition-colors ${
              sourceFilter === ""
                ? "bg-[var(--ink)] text-[var(--canvas)]"
                : "text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)]"
            }`}
          >
            all ({runs.length})
          </button>
          {sources.map((s) => (
            <button
              key={s.name}
              type="button"
              onClick={() => onSourceFilter(sourceFilter === s.name ? "" : s.name)}
              className={`rounded-[2px] px-1.5 py-0.5 text-[11px] transition-colors ${
                sourceFilter === s.name
                  ? "bg-[var(--ink)] text-[var(--canvas)]"
                  : "text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)]"
              }`}
            >
              {s.name}
            </button>
          ))}
          <button
            type="button"
            onClick={() => onStatusFilter(statusFilter === "running" ? "" : "running")}
            className={`rounded-[2px] px-1.5 py-0.5 text-[11px] ${
              statusFilter === "running"
                ? "bg-[var(--accent)] text-white"
                : "text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)]"
            }`}
          >
            live
          </button>
        </div>
      </div>

      {/* Selected summary bar */}
      <div
        className="flex items-center justify-between border-b px-2.5 py-1 text-[11px] text-[var(--ink-muted)]"
        style={{ borderColor: "var(--rule)" }}
      >
        <span>{selectedIds.length} overlaid · shift+click range</span>
        {selectedIds.length > 1 && (
          <button
            type="button"
            onClick={() => onSelectIds(selectedIds.slice(0, 1))}
            className="text-[var(--ink-secondary)] hover:text-[var(--ink)]"
          >
            solo first
          </button>
        )}
      </div>

      {/* Run list */}
      <div ref={listRef} className="flex-1 overflow-y-auto py-1">
        {filtered.length === 0 ? (
          <div className="px-3 py-6 text-center text-[12px] text-[var(--ink-muted)]">no matching runs</div>
        ) : (
          filtered.map((run, idx) => {
            const selIdx = selectedIds.indexOf(run.id)
            const selected = selIdx !== -1
            const colorVar = selected ? SERIES_VARS[selIdx % SERIES_VARS.length] : null

            return (
              <div
                key={run.id}
                data-run-id={run.id}
                role="option"
                aria-selected={selected}
                tabIndex={0}
                onMouseEnter={() => {
                  if (hoverTimerRef.current !== null) window.clearTimeout(hoverTimerRef.current)
                  hoverTimerRef.current = window.setTimeout(() => {
                    ensureSeries(run.id)
                    ensureDetail(run.id)
                  }, 160)
                }}
                onMouseLeave={() => {
                  if (hoverTimerRef.current !== null) {
                    window.clearTimeout(hoverTimerRef.current)
                    hoverTimerRef.current = null
                  }
                }}
                onClick={(e) => handleRowClick(run, idx, e)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault()
                    handleRowClick(run, idx, e as unknown as React.MouseEvent)
                  }
                }}
                className={`group grid cursor-pointer grid-cols-[14px_minmax(0,1fr)_auto] gap-x-2 gap-y-0.5 px-2.5 py-1.5 ${
                  selected ? "bg-[var(--surface)]" : "hover:bg-[var(--surface-hover)]"
                }`}
              >
                {/* Row 1, Col 1: checkbox aligned squarely with run name */}
                <span
                  className="mt-[2px] flex h-3.5 w-3.5 items-center justify-center rounded-[2px] border"
                  style={{
                    borderColor: colorVar ? `var(${colorVar})` : "var(--border)",
                    background: colorVar ? `var(${colorVar})` : "transparent",
                  }}
                >
                  {selected && <Check size={10} weight="bold" color="#fff" />}
                </span>

                {/* Row 1, Col 2: run name (+ honest status label only when running/failed) */}
                <div className="flex min-w-0 items-baseline gap-1.5">
                  <span className="truncate font-medium text-[12px] text-[var(--ink)]">{run.name}</span>
                  {run.status === "running" && (
                    <span className="shrink-0 font-mono-num text-[10px] font-semibold text-[var(--accent)]">
                      live
                    </span>
                  )}
                  {run.status === "failed" && (
                    <span className="shrink-0 font-mono-num text-[10px] font-semibold text-[var(--status-crit)]">
                      err
                    </span>
                  )}
                </div>

                {/* Row 1, Col 3: right-aligned step count (or 'only' solo action on hover) */}
                <div className="flex items-baseline justify-end font-mono-num text-[10px] text-[var(--ink-secondary)]">
                  <span className="group-hover:hidden">
                    {run.last_step !== null && run.last_step !== undefined ? Math.round(run.last_step) : "—"}
                  </span>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation()
                      onSelectIds([run.id])
                    }}
                    className="hidden rounded-[2px] bg-[var(--surface-hover)] px-1 text-[10px] text-[var(--ink)] group-hover:inline-block"
                    title="Solo this run"
                  >
                    only
                  </button>
                </div>

                {/* Row 2, Col 1: empty spacer keeping strict grid */}
                <span />

                {/* Row 2, Col 2: source aligned cleanly under run name */}
                <span className="truncate font-mono-num text-[10px] text-[var(--ink-muted)]">
                  {run.source}
                </span>

                {/* Row 2, Col 3: age aligned cleanly under step */}
                <span className="text-right font-mono-num text-[10px] text-[var(--ink-muted)]">
                  {run.updated_at ? formatAge(run.updated_at) : "—"}
                </span>
              </div>
            )
          })
        )}
      </div>
    </aside>
  )

  return (
    <>
      {/* Desktop resizable rail */}
      <div className="relative hidden h-full shrink-0 md:flex">
        {railBody}
        <button
          type="button"
          aria-label="Resize run rail"
          onMouseDown={startResize}
          className="absolute top-0 right-0 h-full w-1.5 cursor-col-resize border-0 bg-transparent p-0 hover:bg-[var(--accent)]/30"
        />
      </div>

      {/* Mobile slide-over rail (phone over Tailscale) */}
      {mobileOpen && (
        <div className="fixed inset-0 z-40 flex md:hidden">
          <div className="relative z-10 h-full shadow-xl">{railBody}</div>
          <button
            type="button"
            aria-label="Close run list"
            onClick={onMobileClose}
            className="flex-1 bg-black/40"
          />
        </div>
      )}
    </>
  )
}
