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
import { useEffect, useState } from "react"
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

  const [railWidth, setRailWidth] = useState(264)
  const [mobileRailOpen, setMobileRailOpen] = useState(false)
  const [cmdOpen, setCmdOpen] = useState(false)
  const [dark, setDark] = useState(() => document.documentElement.classList.contains("dark"))

  // Auto-select the live run (or top 2 recent runs) on first load if URL has no ?runs=
  useEffect(() => {
    if (selectedIds.length === 0 && runs.length > 0) {
      const live = runs.filter((r) => r.status === "running").slice(0, 2)
      const initial = live.length > 0 ? live.map((r) => r.id) : runs.slice(0, 2).map((r) => r.id)
      void setSelectedIds(initial)
    }
  }, [runs, selectedIds.length, setSelectedIds])

  const toggleDark = () => {
    const next = !dark
    setDark(next)
    document.documentElement.classList.toggle("dark", next)
    localStorage.setItem("runs-theme", next ? "dark" : "light")
  }

  const openAlerts = alerts.filter((a) => !a.acked).length
  const liveCount = runs.filter((r) => r.status === "running").length

  return (
    <div className="flex h-full flex-col overflow-hidden bg-[var(--canvas)] text-[var(--ink)]">
      {/* Slim 40px instrument top bar */}
      <header
        className="flex h-10 shrink-0 items-center justify-between gap-2 border-b bg-[var(--surface)] px-3"
        style={{ borderColor: "var(--border)" }}
      >
        <div className="flex items-center gap-3 min-w-0">
          <button
            type="button"
            onClick={() => setMobileRailOpen(true)}
            className="relative hitbox hitbox-1 text-[var(--ink-secondary)] md:hidden"
            aria-label="Open run list"
          >
            <List size={16} />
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
                { id: "charts", label: "charts", Icon: ChartLine },
                { id: "diff", label: "diff", Icon: GitDiff },
                { id: "media", label: "media", Icon: FilmStrip },
                { id: "sql", label: "sql", Icon: Database },
                { id: "sources", label: "sources", Icon: Bell, badge: openAlerts },
              ].map(({ id, label, Icon, badge }) => {
                const active = tab === id
                return (
                  <TabsTab
                    key={id}
                    value={id}
                    className={`inline-flex cursor-pointer items-center gap-1.5 rounded-[3px] px-2 py-1 text-[12px] transition-colors ${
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

        {/* Right instrument telemetry: show the present (live status + age + cmdk + sync + theme) */}
        <div className="flex items-center gap-2">
          <div className="hidden items-center gap-1.5 font-mono-num text-[11px] text-[var(--ink-muted)] lg:flex">
            <span
              className="inline-block h-1.5 w-1.5 rounded-full"
              style={{ background: online ? "var(--status-running)" : "var(--status-crit)" }}
            />
            <span>
              {online
                ? `${runs.length} runs${liveCount > 0 ? ` · ${liveCount} live` : ""} · ${formatAge(lastSyncedAt)}`
                : "runsd offline"}
            </span>
          </div>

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
            disabled={syncing}
            onClick={() => void triggerSync("all")}
            className="relative hitbox hitbox-1 rounded-[3px] p-1 text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)] disabled:opacity-50"
            title="Sync all sources"
            aria-label="Sync all sources"
          >
            <ArrowsClockwise size={14} className={syncing ? "animate-spin" : ""} />
          </button>

          <button
            type="button"
            onClick={toggleDark}
            className="relative hitbox hitbox-1 rounded-[3px] p-1 text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)]"
            title={`Switch to ${dark ? "light" : "dark"} mode`}
            aria-label="Toggle theme"
          >
            {dark ? <Sun size={14} /> : <Moon size={14} />}
          </button>
        </div>
      </header>

      {/* Main split workspace */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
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

        <main className="min-w-0 flex-1 overflow-hidden">
          {tab === "charts" && (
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
            />
          )}
          {tab === "diff" && <DiffView selectedIds={selectedIds} />}
          {tab === "media" && <MediaView selectedIds={selectedIds} />}
          {tab === "sql" && <SqlView />}
          {tab === "sources" && <SourcesAlertsView />}
        </main>
      </div>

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
