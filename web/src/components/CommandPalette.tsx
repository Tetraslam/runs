import {
  ArrowsClockwise,
  ChartLine,
  Database,
  FilmStrip,
  GitDiff,
  Moon,
  Pulse,
  Sun,
} from "@phosphor-icons/react"
import { Command } from "cmdk"
import { useEffect } from "react"
import { useRunsStore } from "../store"

interface CommandPaletteProps {
  open: boolean
  onOpenChange: (v: boolean) => void
  selectedIds: string[]
  onSelectIds: (ids: string[]) => void
  onTab: (tab: string) => void
  dark: boolean
  onToggleDark: () => void
}

export function CommandPalette({
  open,
  onOpenChange,
  selectedIds,
  onSelectIds,
  onTab,
  dark,
  onToggleDark,
}: CommandPaletteProps) {
  const { runs, triggerSync } = useRunsStore()

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault()
        onOpenChange(!open)
      } else if (e.key === "Escape" && open) {
        onOpenChange(false)
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [open, onOpenChange])

  if (!open) return null

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Command palette"
      className="fixed inset-0 z-50 flex items-start justify-center bg-black/40 pt-[14vh] px-4"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onOpenChange(false)
      }}
    >
      <Command
        className="w-full max-w-[520px] overflow-hidden rounded-[4px] border bg-[var(--surface)] shadow-2xl"
        style={{ borderColor: "var(--border)" }}
      >
        <Command.Input
          autoFocus
          placeholder="jump to a run, switch view, or run an action…"
          className="w-full border-b bg-transparent px-3.5 py-2.5 text-[13px] text-[var(--ink)] outline-none placeholder:text-[var(--ink-muted)]"
          style={{ borderColor: "var(--border)" }}
        />
        <Command.List className="max-h-[340px] overflow-y-auto p-1.5">
          <Command.Empty className="py-6 text-center text-[12px] text-[var(--ink-muted)]">
            nothing matches
          </Command.Empty>

          <Command.Group
            heading="views"
            className="px-1 py-1 text-[10px] uppercase tracking-wider text-[var(--ink-muted)]"
          >
            {[
              { id: "charts", label: "Charts (small multiples)", Icon: ChartLine },
              { id: "diff", label: "Diff (config & metrics)", Icon: GitDiff },
              { id: "media", label: "Media (videos & contact sheets)", Icon: FilmStrip },
              { id: "sql", label: "SQL explorer (read-only)", Icon: Database },
              { id: "sources", label: "Sources & Alerts", Icon: Pulse },
            ].map(({ id, label, Icon }) => (
              <Command.Item
                key={id}
                value={`view ${label}`}
                onSelect={() => {
                  onTab(id)
                  onOpenChange(false)
                }}
                className="flex cursor-pointer items-center gap-2 rounded-[3px] px-2 py-1.5 text-[12px] normal-case tracking-normal text-[var(--ink)] aria-selected:bg-[var(--surface-hover)]"
              >
                <Icon size={14} className="text-[var(--ink-secondary)]" />
                <span>{label}</span>
              </Command.Item>
            ))}
          </Command.Group>

          <Command.Group
            heading="actions"
            className="px-1 py-1 text-[10px] uppercase tracking-wider text-[var(--ink-muted)]"
          >
            <Command.Item
              value="sync all sources"
              onSelect={() => {
                void triggerSync("all")
                onOpenChange(false)
              }}
              className="flex cursor-pointer items-center gap-2 rounded-[3px] px-2 py-1.5 text-[12px] normal-case tracking-normal text-[var(--ink)] aria-selected:bg-[var(--surface-hover)]"
            >
              <ArrowsClockwise size={14} className="text-[var(--ink-secondary)]" />
              <span>sync all sources now</span>
            </Command.Item>
            <Command.Item
              value="toggle light dark theme"
              onSelect={() => {
                onToggleDark()
                onOpenChange(false)
              }}
              className="flex cursor-pointer items-center gap-2 rounded-[3px] px-2 py-1.5 text-[12px] normal-case tracking-normal text-[var(--ink)] aria-selected:bg-[var(--surface-hover)]"
            >
              {dark ? <Sun size={14} /> : <Moon size={14} />}
              <span>switch to {dark ? "light" : "dark"} mode</span>
            </Command.Item>
          </Command.Group>

          <Command.Group
            heading="runs"
            className="px-1 py-1 text-[10px] uppercase tracking-wider text-[var(--ink-muted)]"
          >
            {runs.map((r) => {
              const isSelected = selectedIds.includes(r.id)
              return (
                <Command.Item
                  key={r.id}
                  value={`run ${r.id} ${r.source} ${r.status}`}
                  onSelect={() => {
                    onSelectIds([r.id])
                    onTab("charts")
                    onOpenChange(false)
                  }}
                  className="flex cursor-pointer items-center justify-between gap-2 rounded-[3px] px-2 py-1.5 text-[12px] normal-case tracking-normal text-[var(--ink)] aria-selected:bg-[var(--surface-hover)]"
                >
                  <span className="truncate">
                    {r.id}
                    {isSelected ? " (selected)" : ""}
                  </span>
                  <span className="font-mono-num text-[11px] text-[var(--ink-muted)]">
                    {r.step_col}{" "}
                    {r.last_step !== null && r.last_step !== undefined ? Math.round(r.last_step) : "—"}
                  </span>
                </Command.Item>
              )
            })}
          </Command.Group>
        </Command.List>
      </Command>
    </div>
  )
}
