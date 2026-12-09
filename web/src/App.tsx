import {
  ArrowsClockwise,
  Bell,
  ChartLine,
  Command as CommandIcon,
  Database,
  FilmStrip,
  GitDiff,
  List,
  Moon,
  Question,
  SidebarSimple,
  Sun,
} from "@phosphor-icons/react"
import { Tabs, TabsList, TabsTab } from "@ui-sdk/react/tabs"
import {
  parseAsArrayOf,
  parseAsBoolean,
  parseAsFloat,
  parseAsInteger,
  parseAsString,
  parseAsStringLiteral,
  useQueryState,
} from "nuqs"
import { useCallback, useEffect, useState } from "react"
import { Toaster } from "sonner"
import { formatAge } from "./api"
import { CommandPalette } from "./components/CommandPalette"
import { RunRail } from "./components/RunRail"
import { useRunsStore } from "./store"
import { ChartsView } from "./views/ChartsView"
import { DiffView } from "./views/DiffView"
import { MediaView } from "./views/MediaView"
import { SourcesAlertsView } from "./views/SourcesAlertsView"
import { SqlView } from "./views/SqlView"

const TABS = ["charts", "diff", "media", "sql", "sources"] as const
type TabName = (typeof TABS)[number]

function isEditableTarget(el: EventTarget | null): boolean {
  if (!(el instanceof HTMLElement)) return false
  const tag = el.tagName
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || el.isContentEditable
}

export function App() {
  const { runs, alerts, online, syncing, lastSyncedAt, triggerSync } = useRunsStore()

  // Typesafe URL state via nuqs: survives reloads and Tailscale phone link sharing.
  const [tab, setTab] = useQueryState("tab", parseAsStringLiteral(TABS).withDefault("charts"))
  const [selectedIds, setSelectedIds] = useQueryState("runs", parseAsArrayOf(parseAsString).withDefault([]))
  const [search, setSearch] = useQueryState("q", parseAsString.withDefault(""))
  const [sourceFilter, setSourceFilter] = useQueryState("source", parseAsString.withDefault(""))
  const [statusFilter, setStatusFilter] = useQueryState("status", parseAsString.withDefault(""))
  const [metricQuery, setMetricQuery] = useQueryState("mq", parseAsString.withDefault(""))
  const [ema, setEma] = useQueryState("ema", parseAsFloat.withDefault(0))
  const [logScale, setLogScale] = useQueryState("log", parseAsBoolean.withDefault(false))
  const [cols, setCols] = useQueryState("cols", parseAsInteger.withDefault(2))

  const [railWidth, setRailWidth] = useState(268)
  const [railHidden, setRailHidden] = useState(false)
  const [mobileRailOpen, setMobileRailOpen] = useState(false)
  const [cmdOpen, setCmdOpen] = useState(false)
  const [helpOpen, setHelpOpen] = useState(false)
  const [zoomResetKey, setZoomResetKey] = useState(0)
  const [visitedTabs, setVisitedTabs] = useState<Set<TabName>>(() => new Set<TabName>(["charts", tab]))
  const [dark, setDark] = useState(() => document.documentElement.classList.contains("dark"))

  // Track visited tabs so once mounted they stay mounted (0 ms instant switch back to Charts!)
  useEffect(() => {
    setVisitedTabs((prev) => {
      if (prev.has(tab)) return prev
      const next = new Set(prev)
      next.add(tab)
      return next
    })
  }, [tab])

  // Auto-select the live run (or top 2 recent runs) on first load if URL has no ?runs=
  useEffect(() => {
    if (selectedIds.length === 0 && runs.length > 0) {
      const live = runs.filter((r) => r.status === "running").slice(0, 2)
      const initial = live.length > 0 ? live.map((r) => r.id) : runs.slice(0, 2).map((r) => r.id)
      void setSelectedIds(initial)
    }
  }, [runs, selectedIds.length, setSelectedIds])

  const toggleDark = useCallback(() => {
    setDark((cur) => {
      const next = !cur
      document.documentElement.classList.toggle("dark", next)
      localStorage.setItem("runs-theme", next ? "dark" : "light")
      return next
    })
  }, [])

  // Keyboard-first single-key navigation (when not typing in an input)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey) return
      if (e.key === "Escape") {
        if (helpOpen) {
          setHelpOpen(false)
          return
        }
        if (isEditableTarget(e.target) && e.target instanceof HTMLElement) {
          e.target.blur()
        }
        return
      }
      if (isEditableTarget(e.target) || cmdOpen) return

      switch (e.key) {
        case "1":
          void setTab("charts")
          break
        case "2":
          void setTab("diff")
          break
        case "3":
          void setTab("media")
          break
        case "4":
          void setTab("sql")
          break
        case "5":
          void setTab("sources")
          break
        case "/": {
          e.preventDefault()
          setRailHidden(false)
          const el = document.querySelector<HTMLInputElement>('input[data-runs-search="runs"]')
          el?.focus()
          break
        }
        case "f": {
          e.preventDefault()
          void setTab("charts")
          requestAnimationFrame(() => {
            const el = document.querySelector<HTMLInputElement>('input[data-runs-search="metrics"]')
            el?.focus()
          })
          break
        }
        case "j":
        case "k": {
          if (runs.length === 0) break
          const delta = e.key === "j" ? 1 : -1
          const curIdx = selectedIds[0] ? runs.findIndex((r) => r.id === selectedIds[0]) : 0
          const nextIdx = (Math.max(0, curIdx) + delta + runs.length) % runs.length
          void setSelectedIds([runs[nextIdx].id])
          break
        }
        case "l":
          void setLogScale(!logScale)
          break
        case "r":
          setZoomResetKey((k) => k + 1)
          break
        case "R":
          void triggerSync("all")
          break
        case "t":
          toggleDark()
          break
        case "[":
          setRailHidden((v) => !v)
          break
        case "?":
          e.preventDefault()
          setHelpOpen((v) => !v)
          break
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [
    cmdOpen,
    helpOpen,
    runs,
    selectedIds,
    logScale,
    setTab,
    setSelectedIds,
    setLogScale,
    triggerSync,
    toggleDark,
  ])

  const openAlerts = alerts.filter((a) => !a.acked).length
  const liveCount = runs.filter((r) => r.status === "running").length

  return (
    <div className="flex h-full flex-col overflow-hidden bg-[var(--canvas)] text-[var(--ink)]">
      {/* Slim 40px instrument top bar */}
      <header
        className="flex h-10 shrink-0 items-center justify-between gap-2 border-b bg-[var(--surface)] px-3"
        style={{ borderColor: "var(--border)" }}
      >
        <div className="flex min-w-0 items-center gap-2.5">
          <button
            type="button"
            onClick={() => setMobileRailOpen(true)}
            className="relative hitbox hitbox-1 text-[var(--ink-secondary)] md:hidden"
            aria-label="Open run list"
          >
            <List size={16} />
          </button>

          <button
            type="button"
            onClick={() => setRailHidden((v) => !v)}
            className="relative hitbox hitbox-1 hidden rounded-[3px] p-1 text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)] md:inline-flex"
            title="Toggle run rail ([)"
            aria-label="Toggle run rail"
          >
            <SidebarSimple size={14} weight={railHidden ? "regular" : "fill"} />
          </button>

          <span className="font-mono-num text-[13px] font-semibold tracking-tight text-[var(--ink)]">
            runs
          </span>

          {/* Navigation tabs using Vercel UI SDK */}
          <Tabs
            value={tab}
            onValueChange={(v) => {
              if (v && (TABS as readonly string[]).includes(v)) {
                void setTab(v as TabName)
              }
            }}
          >
            <TabsList aria-label="Views" className="flex items-center gap-0.5">
              {[
                { id: "charts", keyHint: "1", label: "charts", Icon: ChartLine },
                { id: "diff", keyHint: "2", label: "diff", Icon: GitDiff },
                { id: "media", keyHint: "3", label: "media", Icon: FilmStrip },
                { id: "sql", keyHint: "4", label: "sql", Icon: Database },
                { id: "sources", keyHint: "5", label: "sources", Icon: Bell, badge: openAlerts },
              ].map(({ id, keyHint, label, Icon, badge }) => {
                const active = tab === id
                return (
                  <TabsTab
                    key={id}
                    value={id}
                    title={`${label} (${keyHint})`}
                    className={`inline-flex cursor-pointer items-center gap-1.5 rounded-[3px] px-2 py-1 text-[12px] ${
                      active
                        ? "bg-[var(--surface-hover)] font-medium text-[var(--ink)]"
                        : "text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)]"
                    }`}
                  >
                    <Icon size={13} weight={active ? "fill" : "regular"} />
                    <span className="hidden sm:inline">{label}</span>
                    {badge !== undefined && badge > 0 && (
                      <span
                        className="rounded-full px-1 font-mono-num text-[10px] text-white"
                        style={{ background: "var(--status-crit)" }}
                      >
                        {badge}
                      </span>
                    )}
                  </TabsTab>
                )
              })}
            </TabsList>
          </Tabs>
        </div>

        {/* Right instrument telemetry: honest plain text, zero decorative status dots */}
        <div className="flex items-center gap-1.5">
          <span
            className="hidden pr-1 font-mono-num text-[11px] lg:inline"
            style={{ color: online ? "var(--ink-muted)" : "var(--status-crit)" }}
          >
            {online
              ? `${runs.length} runs${liveCount > 0 ? ` · ${liveCount} live` : ""} · ${formatAge(lastSyncedAt)}`
              : "runsd offline"}
          </span>

          <button
            type="button"
            onClick={() => setCmdOpen(true)}
            className="inline-flex items-center gap-1 rounded-[3px] border px-2 py-0.5 font-mono-num text-[11px] text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)]"
            style={{ borderColor: "var(--border)" }}
            title="Command palette (Ctrl+K)"
          >
            <CommandIcon size={11} />
            <span>K</span>
          </button>

          <button
            type="button"
            onClick={() => setHelpOpen((v) => !v)}
            className="relative hitbox hitbox-1 rounded-[3px] p-1 text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)]"
            title="Keyboard shortcuts (?)"
            aria-label="Keyboard shortcuts"
          >
            <Question size={14} />
          </button>

          <button
            type="button"
            disabled={syncing}
            onClick={() => void triggerSync("all")}
            className="relative hitbox hitbox-1 rounded-[3px] p-1 text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)] disabled:opacity-50"
            title="Sync all sources (Shift+R)"
            aria-label="Sync all sources"
          >
            <ArrowsClockwise size={14} className={syncing ? "animate-spin" : ""} />
          </button>

          <button
            type="button"
            onClick={toggleDark}
            className="relative hitbox hitbox-1 rounded-[3px] p-1 text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)]"
            title={`Switch to ${dark ? "light" : "dark"} mode (t)`}
            aria-label="Toggle theme"
          >
            {dark ? <Sun size={14} /> : <Moon size={14} />}
          </button>
        </div>
      </header>

      {/* Main split workspace: keep visited tabs mounted for 0ms instant switching */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {!railHidden && (
          <RunRail
            selectedIds={selectedIds}
            onSelectIds={(ids) => void setSelectedIds(ids)}
            search={search}
            onSearch={(q) => void setSearch(q)}
            sourceFilter={sourceFilter}
            onSourceFilter={(s) => void setSourceFilter(s)}
            statusFilter={statusFilter}
            onStatusFilter={(s) => void setStatusFilter(s)}
            width={railWidth}
            onResize={setRailWidth}
            mobileOpen={mobileRailOpen}
            onMobileClose={() => setMobileRailOpen(false)}
          />
        )}

        <main className="min-w-0 flex-1 overflow-hidden">
          <div className={tab === "charts" ? "h-full" : "hidden"}>
            <ChartsView
              selectedIds={selectedIds}
              metricQuery={metricQuery}
              onMetricQuery={(q) => void setMetricQuery(q)}
              ema={ema}
              onEma={(v) => void setEma(v)}
              logScale={logScale}
              onLogScale={(v) => void setLogScale(v)}
              cols={cols}
              onCols={(n) => void setCols(n)}
              dark={dark}
              zoomResetKey={zoomResetKey}
              onZoomReset={() => setZoomResetKey((k) => k + 1)}
            />
          </div>
          {visitedTabs.has("diff") && (
            <div className={tab === "diff" ? "h-full" : "hidden"}>
              <DiffView selectedIds={selectedIds} />
            </div>
          )}
          {visitedTabs.has("media") && (
            <div className={tab === "media" ? "h-full" : "hidden"}>
              <MediaView selectedIds={selectedIds} />
            </div>
          )}
          {visitedTabs.has("sql") && (
            <div className={tab === "sql" ? "h-full" : "hidden"}>
              <SqlView />
            </div>
          )}
          {visitedTabs.has("sources") && (
            <div className={tab === "sources" ? "h-full" : "hidden"}>
              <SourcesAlertsView />
            </div>
          )}
        </main>
      </div>

      {/* Keyboard shortcuts modal (?) */}
      {helpOpen && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label="Keyboard shortcuts"
          className="fixed inset-0 z-50 flex items-start justify-center bg-black/40 px-4 pt-[16vh]"
          onMouseDown={(e) => {
            if (e.target === e.currentTarget) setHelpOpen(false)
          }}
        >
          <div
            className="w-full max-w-[420px] rounded-[4px] border bg-[var(--surface)] p-4 shadow-xl"
            style={{ borderColor: "var(--border)" }}
          >
            <div className="mb-3 flex items-center justify-between">
              <span className="font-medium text-[13px] text-[var(--ink)]">keyboard shortcuts</span>
              <span className="font-mono-num text-[11px] text-[var(--ink-muted)]">esc to close</span>
            </div>
            <div className="grid grid-cols-[96px_1fr] gap-y-1.5 font-mono-num text-[12px]">
              {[
                ["1 .. 5", "switch view (charts / diff / media / sql / sources)"],
                ["/", "focus run search"],
                ["f", "focus metric filter"],
                ["j / k", "next / previous run"],
                ["shift+click", "range-select runs in rail"],
                ["[", "toggle run rail"],
                ["l", "toggle log scale"],
                ["r / R", "reset zoom / sync all sources"],
                ["t", "toggle light / dark theme"],
                ["⌘K / Ctrl+K", "command palette"],
                ["?", "this dialog"],
              ].map(([key, desc]) => (
                <div key={key} className="contents">
                  <span className="text-[var(--accent)]">{key}</span>
                  <span className="font-sans text-[12px] text-[var(--ink-secondary)]">{desc}</span>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}

      <CommandPalette
        open={cmdOpen}
        onOpenChange={setCmdOpen}
        selectedIds={selectedIds}
        onSelectIds={(ids) => void setSelectedIds(ids)}
        onTab={(t) => void setTab(t as TabName)}
        dark={dark}
        onToggleDark={toggleDark}
      />
      <Toaster position="bottom-right" theme={dark ? "dark" : "light"} />
    </div>
  )
}
