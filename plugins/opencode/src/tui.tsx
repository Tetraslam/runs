/** @jsxImportSource @opentui/solid */
import { Plugin, usePlugin } from "@opencode/plugin/tui"
import { For, Show, createEffect, createMemo, createSignal, onCleanup } from "solid-js"
import {
  CHART_MODES,
  type ChartMode,
  defaultPalette,
  formatNum,
  renderBrailleChart,
  renderChartPng,
  renderSparkline,
  toPoints,
} from "./chart"
import {
  type ArtifactRecord,
  type RunDetail,
  type RunRecord,
  RunsClient,
  type SeriesPayload,
  sortMetrics,
} from "./client"

const PANEL_NAME = "runs.panel"

type SavedState = {
  sidebar: boolean
  collapsed: boolean
  mode: ChartMode
  pinnedRunId: string | null
  metricByRun: Record<string, string>
}

const MODE_BADGE: Record<ChartMode, string> = {
  pixel: "px",
  blocks: "blk",
  braille: "brl",
  spark: "spk",
}

function statusGlyph(status: RunRecord["status"]): string {
  switch (status) {
    case "running":
      return "●"
    case "failed":
      return "✕"
    default:
      return "○"
  }
}

export default Plugin.define({
  id: "runs.tui",
  setup(context) {
    const daemonUrl =
      typeof context.options?.daemon === "string"
        ? context.options.daemon
        : process.env.RUNS_DAEMON || "http://127.0.0.1:4730"
    const client = new RunsClient(daemonUrl)

    const [saved, updateSaved] = context.storage.store<SavedState>("runs-ui", {
      initial: {
        sidebar: false,
        collapsed: false,
        mode: "pixel",
        pinnedRunId: null,
        metricByRun: {},
      },
    })

    const [panelOpen, setPanelOpen] = createSignal(false)
    const isVisible = () => Boolean(saved.sidebar) || panelOpen()

    const [online, setOnline] = createSignal(false)
    const [runs, setRuns] = createSignal<RunRecord[]>([])
    const [detail, setDetail] = createSignal<RunDetail | null>(null)
    const [series, setSeries] = createSignal<SeriesPayload | null>(null)
    const [imageFailed, setImageFailed] = createSignal(false)
    const [sheetBytes, setSheetBytes] = createSignal<Uint8Array | null>(null)
    const [sheetName, setSheetName] = createSignal<string | null>(null)
    const [sheetLoading, setSheetLoading] = createSignal(false)

    // Pick active run: pinned if present, else first live running run, else latest run.
    const activeRun = createMemo<RunRecord | null>(() => {
      const list = runs()
      if (list.length === 0) return null
      const pinned = saved.pinnedRunId
      if (pinned) {
        const hit = list.find((r) => r.id === pinned)
        if (hit) return hit
      }
      return list.find((r) => r.status === "running") ?? list[0]
    })

    const metricNames = createMemo<string[]>(() => {
      const r = activeRun()
      if (!r) return []
      return sortMetrics(Object.keys(r.latest_metrics ?? {}))
    })

    const activeMetric = createMemo<string | null>(() => {
      const r = activeRun()
      const names = metricNames()
      if (!r || names.length === 0) return null
      const remembered = saved.metricByRun[r.id]
      if (remembered && names.includes(remembered)) return remembered
      return names[0]
    })

    const activeMetricIndex = createMemo(() => {
      const m = activeMetric()
      return m ? metricNames().indexOf(m) : -1
    })

    const refreshRuns = async () => {
      try {
        const list = await client.listRuns(60)
        setRuns(list)
        setOnline(true)
      } catch {
        setOnline(false)
      }
    }

    const refreshSeriesForActive = async () => {
      const r = activeRun()
      if (!r) {
        setSeries(null)
        setDetail(null)
        return
      }
      const mode = saved.mode
      const names = metricNames()
      const wanted =
        mode === "spark"
          ? names.slice(0, 4)
          : activeMetric()
            ? [activeMetric()!]
            : names.slice(0, 1)
      if (wanted.length === 0) return
      try {
        const [s, d] = await Promise.all([
          client.getSeries(r.id, wanted, 180),
          client.getRun(r.id).catch(() => null),
        ])
        setSeries(s)
        if (d) setDetail(d)
      } catch {
        // runsd briefly unavailable; SSE loop will recover
      }
    }

    createEffect(() => {
      // Only fetch series/render PNGs when sidebar charts are enabled or /runs panel is open.
      if (!isVisible()) return
      activeRun()?.id
      activeMetric()
      void saved.mode
      void refreshSeriesForActive()
    })

    const cycleMetric = (delta: number) => {
      const r = activeRun()
      const names = metricNames()
      if (!r || names.length === 0) return
      const cur = Math.max(0, activeMetricIndex())
      const next = names[(cur + delta + names.length) % names.length]
      void updateSaved((draft) => {
        draft.metricByRun[r.id] = next
      })
    }

    const cycleRun = (delta: number) => {
      const list = runs()
      if (list.length === 0) return
      const cur = activeRun() ? list.findIndex((r) => r.id === activeRun()!.id) : 0
      const next = list[(cur + delta + list.length) % list.length]
      setSheetBytes(null)
      setSheetName(null)
      void updateSaved((draft) => {
        draft.pinnedRunId = next.id
      })
    }

    const cycleMode = () => {
      const cur = CHART_MODES.indexOf(saved.mode)
      const next = CHART_MODES[(cur + 1) % CHART_MODES.length]
      setImageFailed(false)
      void updateSaved((draft) => {
        draft.mode = next
      })
    }

    const setSidebarEnabled = (enabled: boolean) => {
      void updateSaved((draft) => {
        draft.sidebar = enabled
        if (enabled) draft.collapsed = false
      })
      if (enabled) void refreshRuns()
      context.ui.toast.show({
        message: enabled ? "Runs sidebar charts enabled" : "Runs sidebar charts hidden",
        variant: "info",
      } as any)
    }

    const toggleSidebar = () => setSidebarEnabled(!saved.sidebar)

    const toggleCollapse = () => {
      void updateSaved((draft) => {
        draft.collapsed = !draft.collapsed
      })
    }

    const togglePin = () => {
      const r = activeRun()
      if (!r) return
      const currentlyPinned = saved.pinnedRunId === r.id
      void updateSaved((draft) => {
        draft.pinnedRunId = currentlyPinned ? null : r.id
      })
      context.ui.toast.show({
        message: currentlyPinned ? "Auto-following latest active run" : `Pinned ${r.id}`,
        variant: "info",
      } as any)
    }

    const openRunPicker = async () => {
      const list = runs()
      if (list.length === 0) {
        context.ui.toast.show({ message: "No runs found in runsd", variant: "info" } as any)
        return
      }
      const picked = await context.ui.dialog.select({
        title: "Select run",
        current: activeRun()?.id,
        options: [
          {
            title: "Auto-follow latest active run",
            value: "__auto__",
            description: "Unpin and follow whichever run is currently training",
          },
          ...list.map((r) => ({
            title: `${statusGlyph(r.status)} ${r.id}`,
            value: r.id,
            category: r.source,
            description: `${r.status} · ${r.step_col} ${r.last_step ?? 0} · ${r.row_count} rows`,
          })),
        ],
      })
      if (!picked) return
      setSheetBytes(null)
      setSheetName(null)
      void updateSaved((draft) => {
        draft.pinnedRunId = picked === "__auto__" ? null : picked
      })
    }

    const openMetricPicker = async () => {
      const r = activeRun()
      const names = metricNames()
      if (!r || names.length === 0) return
      const picked = await context.ui.dialog.select({
        title: `Metric (${r.name})`,
        current: activeMetric() ?? undefined,
        options: names.map((m) => {
          const s = r.latest_metrics[m]
          return {
            title: m,
            value: m,
            description: s
              ? `last ${formatNum(s.last_val)}  [${formatNum(s.min_val)} .. ${formatNum(s.max_val)}]${s.has_nan ? "  NaN!" : ""}`
              : "",
          }
        }),
      })
      if (!picked) return
      void updateSaved((draft) => {
        draft.metricByRun[r.id] = picked
      })
    }

    const openHelp = () => {
      context.ui.dialog.show(() => (
        <box flexDirection="column" paddingLeft={2} paddingRight={2} paddingTop={1} paddingBottom={1} gap={1}>
          <text fg={context.theme.text.base}>
            <b>runs · shortcuts</b>
          </text>
          <box flexDirection="column">
            <text fg={context.theme.text.muted}>
              <b>from anywhere (composer):</b>
            </text>
            <text fg={context.theme.text.base}>  alt+[  /  alt+]            prev / next metric</text>
            <text fg={context.theme.text.base}>  alt+shift+[ / alt+shift+]  prev / next run</text>
            <text fg={context.theme.text.base}>  alt+m                      cycle render mode (px / blk / brl / spk)</text>
            <text fg={context.theme.text.base}>  alt+r  or  /runs           open full Runs panel</text>
            <text fg={context.theme.text.base}>  /runs on | off | sidebar   show / hide sidebar charts (off by default)</text>
            <text fg={context.theme.text.base}>  /runs pick | metric | sync | media | help</text>
          </box>
          <box flexDirection="column">
            <text fg={context.theme.text.muted}>
              <b>inside the Runs panel:</b>
            </text>
            <text fg={context.theme.text.base}>  ← / →                      prev / next metric</text>
            <text fg={context.theme.text.base}>  ↑ / ↓                      prev / next run</text>
            <text fg={context.theme.text.base}>  m                          cycle render mode</text>
            <text fg={context.theme.text.base}>  b                          toggle sidebar charts on / off</text>
            <text fg={context.theme.text.base}>  v                          view video contact sheet</text>
            <text fg={context.theme.text.base}>  p                          pin / auto-follow run</text>
            <text fg={context.theme.text.base}>  s                          sync all runsd sources</text>
            <text fg={context.theme.text.base}>  f                          toggle fullscreen</text>
            <text fg={context.theme.text.base}>  ?  /  esc                  shortcuts / close</text>
          </box>
          <text fg={context.theme.text.muted}>esc to close</text>
        </box>
      ))
    }

    const openMediaSheet = async () => {
      const d = detail()
      if (!d) return
      const videos = d.artifacts.filter((a: ArtifactRecord) => a.kind === "video")
      if (videos.length === 0) {
        context.ui.toast.show({ message: `No videos on ${d.run.id}`, variant: "info" } as any)
        return
      }
      const target =
        videos.length === 1
          ? videos[0].relpath
          : await context.ui.dialog.select({
              title: `Contact sheet (${d.run.name})`,
              options: videos.map((v: ArtifactRecord) => ({
                title: v.relpath,
                value: v.relpath,
                description: `${Math.round(v.size / 1024)} KiB`,
              })),
            })
      if (!target) return
      setSheetLoading(true)
      try {
        const bytes = await client.fetchContactSheet(d.run.id, target)
        setSheetBytes(bytes)
        setSheetName(target)
      } catch (e) {
        context.ui.toast.show({ message: `Contact sheet failed: ${String(e)}`, variant: "error" } as any)
      } finally {
        setSheetLoading(false)
      }
    }

    // Initial load + SSE live stream
    void refreshRuns()
    const stopSse = client.subscribe(
      (ev) => {
        if (ev.type === "source_synced" || ev.type === "run_updated") {
          void refreshRuns()
          if (isVisible() && ev.type === "run_updated" && ev.run_id === activeRun()?.id) {
            void refreshSeriesForActive()
          }
        } else if (ev.type === "metrics_appended") {
          void refreshRuns()
          if (isVisible() && ev.run_id === activeRun()?.id) {
            void refreshSeriesForActive()
          }
        } else if (ev.type === "alert_fired") {
          const variant = ev.alert.severity === "crit" ? "error" : ev.alert.severity === "warn" ? "warning" : "info"
          context.ui.toast.show({
            title: `runs · ${ev.alert.run_id}`,
            message: ev.alert.message,
            variant,
          } as any)
        }
      },
      (isUp) => {
        setOnline(isUp)
        if (isUp) void refreshRuns()
      },
    )

    // Reusable chart renderer supporting pixel (Kitty), blocks, braille, and multi-spark modes.
    const ChartCanvas = (props: {
      widthCols: number
      fullWidth?: boolean
      heightRows: number
      pxWidth: number
      pxHeight: number
      showLabels?: boolean
    }) => {
      const plugin = usePlugin()
      const effectiveMode = createMemo<ChartMode>(() => {
        const m = saved.mode
        if ((m === "pixel" || m === "blocks") && imageFailed()) return "braille"
        return m
      })

      const palette = createMemo(() =>
        defaultPalette(
          (plugin.theme as any)?.accent?.base ?? (plugin.theme as any)?.primary ?? "#8aadf4",
          (plugin.theme as any)?.background?.element ??
            (plugin.theme as any)?.background?.panel ??
            (plugin.theme as any)?.background?.base ??
            "#1e2030",
          (plugin.theme as any)?.text?.muted ?? (plugin.theme as any)?.text?.base ?? "#a5adcb",
        ),
      )

      const pts = createMemo(() => {
        const s = series()
        const m = activeMetric()
        if (!s || !m) return []
        return toPoints(s.series[m])
      })

      const png = createMemo(() => {
        if (effectiveMode() !== "pixel" && effectiveMode() !== "blocks") return undefined
        const p = pts()
        if (p.length === 0) return undefined
        return renderChartPng(p, props.pxWidth, props.pxHeight, palette(), series()?.restarts ?? [], {
          showLabels: props.showLabels ?? false,
        })
      })

      const brailleLines = createMemo(() => {
        if (effectiveMode() !== "braille") return []
        return renderBrailleChart(pts(), props.widthCols, props.heightRows)
      })

      const sparkRows = createMemo(() => {
        if (effectiveMode() !== "spark") return []
        const s = series()
        const names = metricNames().slice(0, 4)
        const barW = Math.max(8, props.widthCols - 20)
        return names.map((m) => {
          const p = toPoints(s?.series[m])
          const sum = activeRun()?.latest_metrics[m]
          return {
            name: m,
            line: renderSparkline(p, barW),
            last: formatNum(sum?.last_val),
          }
        })
      })

      return (
        <box flexDirection="column" width={props.fullWidth ? "100%" : props.widthCols}>
          <Show when={effectiveMode() === "pixel" || effectiveMode() === "blocks"}>
            <Show
              when={png()}
              fallback={<text fg={plugin.theme.text.muted}>waiting for points…</text>}
            >
              {(bytes: any) => (
                <image
                  source={bytes()}
                  fit="fill"
                  protocol={effectiveMode() === "blocks" ? "blocks" : "auto"}
                  style={{
                    width: props.fullWidth ? "100%" : props.widthCols,
                    height: props.heightRows,
                  }}
                  onError={() => setImageFailed(true)}
                />
              )}
            </Show>
          </Show>
          <Show when={effectiveMode() === "braille"}>
            <For each={brailleLines()}>
              {(line) => <text fg={(plugin.theme as any)?.accent?.base ?? plugin.theme.text.base}>{line}</text>}
            </For>
          </Show>
          <Show when={effectiveMode() === "spark"}>
            <For each={sparkRows()}>
              {(row) => (
                <box flexDirection="row" justifyContent="space-between" width="100%">
                  <text fg={plugin.theme.text.muted}>{row.name.slice(0, 11).padEnd(11)}</text>
                  <text fg={(plugin.theme as any)?.accent?.base ?? plugin.theme.text.base}>{row.line}</text>
                  <text fg={plugin.theme.text.base}>{row.last.padStart(7)}</text>
                </box>
              )}
            </For>
          </Show>
        </box>
      )
    }

    // 1. Sidebar widget right below MCP servers
    const SidebarWidget = () => {
      const plugin = usePlugin()
      const r = activeRun
      const m = activeMetric
      const mSum = createMemo(() => {
        const run = r()
        const name = m()
        return run && name ? run.latest_metrics[name] : undefined
      })
      const statusColor = createMemo(() => {
        const st = r()?.status
        if (st === "running") return (plugin.theme as any)?.status?.success ?? "#7ee787"
        if (st === "failed") return (plugin.theme as any)?.status?.error ?? "#f85149"
        return plugin.theme.text.muted
      })

      return (
        <Show when={Boolean(saved.sidebar)}>
          <box flexDirection="column" width="100%" marginTop={1} gap={0}>
            {/* Section header matching ▼ MCP rhythm */}
            <box flexDirection="row" justifyContent="space-between" width="100%">
              <text fg={plugin.theme.text.base} onMouseUp={toggleCollapse}>
                <b>{saved.collapsed ? "▸" : "▼"} Runs</b>
              </text>
              <box flexDirection="row" gap={1}>
                <Show when={!saved.collapsed && online() && r()}>
                  <text fg={plugin.theme.text.muted} onMouseUp={cycleMode}>
                    [{MODE_BADGE[saved.mode]}]
                  </text>
                  <text fg={plugin.theme.text.muted} onMouseUp={openHelp}>
                    ?
                  </text>
                  <text fg={plugin.theme.text.muted} onMouseUp={() => context.ui.panel.open(PANEL_NAME)}>
                    ⤢
                  </text>
                </Show>
                <text fg={plugin.theme.text.muted} onMouseUp={() => setSidebarEnabled(false)}>
                  ×
                </text>
              </box>
            </box>

          <Show when={!saved.collapsed}>
            <Show
              when={online() && r()}
              fallback={
                <text fg={plugin.theme.text.muted}>
                  {online() ? "no runs indexed" : "runsd offline (127.0.0.1:4730)"}
                </text>
              }
            >
              {(run: any) => (
                <box flexDirection="column" width="100%" gap={0}>
                  {/* Run row: bullet + name left, step right (aligned like MCP rows) */}
                  <box flexDirection="row" justifyContent="space-between" width="100%">
                    <text fg={plugin.theme.text.base} onMouseUp={() => void openRunPicker()}>
                      <span fg={statusColor()}>{statusGlyph(run().status)}</span>{" "}
                      {saved.pinnedRunId === run().id ? "*" : ""}
                      {run().name.slice(0, 20)}
                    </text>
                    <text fg={plugin.theme.text.muted}>
                      {run().step_col}{" "}
                      {run().last_step !== null && run().last_step !== undefined
                        ? Math.round(run().last_step)
                        : "-"}
                    </text>
                  </box>

                  {/* Metric header above the chart: metric name left, current value right */}
                  <Show when={saved.mode !== "spark" && m()}>
                    <box flexDirection="row" justifyContent="space-between" width="100%" marginTop={1}>
                      <text fg={plugin.theme.text.base} onMouseUp={() => void openMetricPicker()}>
                        <b>{m()!.slice(0, 22)}</b>
                      </text>
                      <text fg={(plugin.theme as any)?.accent?.base ?? plugin.theme.text.base}>
                        <b>{formatNum(mSum()?.last_val)}</b>
                        {mSum()?.has_nan ? " !" : ""}
                      </text>
                    </box>
                  </Show>

                  {/* Edge-to-edge full-width chart */}
                  <box width="100%" marginTop={saved.mode === "spark" ? 1 : 0}>
                    <ChartCanvas
                      widthCols={38}
                      fullWidth
                      heightRows={8}
                      pxWidth={640}
                      pxHeight={224}
                      showLabels={false}
                    />
                  </box>

                  {/* Clean bounds & navigation rows below the chart */}
                  <Show when={saved.mode !== "spark" && m()}>
                    <Show when={mSum()}>
                      {(sum: any) => (
                        <box flexDirection="row" justifyContent="space-between" width="100%">
                          <text fg={plugin.theme.text.muted}>min {formatNum(sum().min_val)}</text>
                          <text fg={plugin.theme.text.muted}>max {formatNum(sum().max_val)}</text>
                        </box>
                      )}
                    </Show>
                    <box flexDirection="row" justifyContent="space-between" width="100%">
                      <text fg={plugin.theme.text.muted} onMouseUp={() => cycleMetric(-1)}>
                        ◀ prev
                      </text>
                      <text fg={plugin.theme.text.muted} onMouseUp={() => void openMetricPicker()}>
                        {activeMetricIndex() + 1} / {metricNames().length}
                      </text>
                      <text fg={plugin.theme.text.muted} onMouseUp={() => cycleMetric(1)}>
                        next ▶
                      </text>
                    </box>
                  </Show>
                </box>
              )}
            </Show>
          </Show>
          </box>
        </Show>
      )
    }

    // 2. Full interactive Session Panel (/runs or <leader>r): bare arrow keys work directly!
    const RunsPanel = (props: { panel: any }) => {
      const plugin = usePlugin()
      setPanelOpen(true)
      onCleanup(() => setPanelOpen(false))

      plugin.keymap.layer(() => ({
        mode: "global",
        priority: 500,
        commands: [
          { id: "runs.panel.metric_prev", title: "Previous metric", bind: "left", run: () => cycleMetric(-1) },
          { id: "runs.panel.metric_next", title: "Next metric", bind: "right", run: () => cycleMetric(1) },
          { id: "runs.panel.run_prev", title: "Previous run", bind: "up", run: () => cycleRun(-1) },
          { id: "runs.panel.run_next", title: "Next run", bind: "down", run: () => cycleRun(1) },
          { id: "runs.panel.mode", title: "Cycle chart mode", bind: "m", run: cycleMode },
          { id: "runs.panel.sidebar", title: "Toggle sidebar charts", bind: "b", run: toggleSidebar },
          { id: "runs.panel.pin", title: "Pin/unpin run", bind: "p", run: togglePin },
          { id: "runs.panel.media", title: "View video contact sheet", bind: "v", run: () => void openMediaSheet() },
          {
            id: "runs.panel.sync",
            title: "Sync sources",
            bind: "s",
            run: () => {
              context.ui.toast.show({ message: "Syncing runsd sources…", variant: "info" } as any)
              void client.triggerSync("all").then(() => refreshRuns())
            },
          },
          { id: "runs.panel.fullscreen", title: "Toggle fullscreen", bind: "f", run: () => props.panel.toggleFullscreen() },
          { id: "runs.panel.help", title: "Show shortcuts", bind: ["?", "shift+/"], run: openHelp },
          {
            id: "runs.panel.close",
            title: "Close runs panel",
            bind: "escape",
            run: () => {
              if (sheetBytes()) {
                setSheetBytes(null)
                setSheetName(null)
              } else {
                props.panel.close()
              }
            },
          },
        ],
        bindings: [
          "runs.panel.metric_prev",
          "runs.panel.metric_next",
          "runs.panel.run_prev",
          "runs.panel.run_next",
          "runs.panel.mode",
          "runs.panel.sidebar",
          "runs.panel.pin",
          "runs.panel.media",
          "runs.panel.sync",
          "runs.panel.fullscreen",
          "runs.panel.help",
          "runs.panel.close",
        ],
      }))

      const panelCols = createMemo(() => Math.max(40, (props.panel.width ?? 80) - 6))

      return (
        <box flexDirection="column" paddingLeft={2} paddingRight={2} paddingTop={1} paddingBottom={1} gap={1}>
          <box flexDirection="row" justifyContent="space-between">
            <text fg={plugin.theme.text.base}>
              <b>runs</b> · {activeRun()?.id ?? "none"} [{activeRun()?.status ?? "-"}]
              {saved.pinnedRunId === activeRun()?.id ? " (pinned)" : " (auto)"}
            </text>
            <text fg={plugin.theme.text.muted}>
              mode:{saved.mode} · {activeRun()?.step_col ?? "step"} {activeRun()?.last_step ?? "-"}
            </text>
          </box>

          <Show
            when={sheetBytes()}
            fallback={
              <box flexDirection="column" gap={1}>
                <text fg={plugin.theme.text.base}>
                  ◀ <b>{activeMetric() ?? "-"}</b> ▶ ({activeMetricIndex() + 1}/{metricNames().length})
                </text>
                <ChartCanvas
                  widthCols={panelCols()}
                  fullWidth
                  heightRows={14}
                  pxWidth={920}
                  pxHeight={300}
                  showLabels
                />
                <Show when={activeRun()}>
                  {(run: any) => (
                    <box flexDirection="column">
                      <text fg={plugin.theme.text.muted}>
                        <b>runs ({runs().length})</b> — ↑↓ switch · ←→ metric · m mode ({saved.mode}) · b sidebar ({saved.sidebar ? "on" : "off"}) · v video sheet · p pin · s sync · f full · esc close
                      </text>
                      <For each={runs().slice(0, 8)}>
                        {(item) => (
                          <text fg={item.id === run().id ? plugin.theme.text.base : plugin.theme.text.muted}>
                            {item.id === run().id ? "▸ " : "  "}
                            {statusGlyph(item.status)} {item.id.padEnd(32)} {item.step_col} {String(item.last_step ?? "-").padStart(6)} ({item.row_count} rows)
                          </text>
                        )}
                      </For>
                    </box>
                  )}
                </Show>
              </box>
            }
          >
            {(bytes: any) => (
              <box flexDirection="column" gap={1}>
                <text fg={plugin.theme.text.base}>
                  <b>contact sheet:</b> {sheetName()} {sheetLoading() ? "(loading…)" : "· esc back"}
                </text>
                <image
                  source={bytes()}
                  fit="fit"
                  protocol="auto"
                  style={{ width: panelCols(), height: 22 }}
                />
              </box>
            )}
          </Show>
        </box>
      )
    }

    // Register sidebar & panel slots
    const stopSidebar = context.ui.slot({
      append: "sidebar.content",
      render: () => <SidebarWidget />,
    } as any)

    const stopPanel = context.ui.slot({
      append: "session.panel",
      render: (panel: any) => (
        <Show when={panel.name === PANEL_NAME}>
          <RunsPanel panel={panel} />
        </Show>
      ),
    } as any)

    // Global conflict-free single-chord keymap (works directly from the composer, verified free in
    // OpenCode V2, Ghostty, and Hyprland).
    context.keymap.layer(() => ({
      mode: "global",
      priority: 50,
      commands: [
        {
          id: "runs.open",
          title: "Runs: open panel",
          group: "Runs",
          bind: "alt+r",
          palette: true,
          slash: { name: "runs", arguments: true },
          run: (arg?: string) => {
            const sub = (arg ?? "").trim().toLowerCase()
            if (sub === "on" || sub === "show") {
              setSidebarEnabled(true)
              return
            }
            if (sub === "off" || sub === "hide") {
              setSidebarEnabled(false)
              return
            }
            if (sub === "sidebar" || sub === "toggle") {
              toggleSidebar()
              return
            }
            if (sub === "help" || sub === "?") {
              openHelp()
              return
            }
            if (sub === "mode") {
              cycleMode()
              return
            }
            if (sub === "pin" || sub === "pick") {
              void openRunPicker()
              return
            }
            if (sub === "metric") {
              void openMetricPicker()
              return
            }
            if (sub === "sync") {
              void client.triggerSync("all").then(() => refreshRuns())
              context.ui.toast.show({ message: "Synced runsd sources", variant: "info" } as any)
              return
            }
            if (sub === "media" || sub === "sheet") {
              context.ui.panel.open(PANEL_NAME)
              void openMediaSheet()
              return
            }
            context.ui.panel.open(PANEL_NAME)
          },
        },
        {
          id: "runs.metric.prev",
          title: "Runs: previous metric",
          group: "Runs",
          bind: "alt+[",
          palette: true,
          run: () => cycleMetric(-1),
        },
        {
          id: "runs.metric.next",
          title: "Runs: next metric",
          group: "Runs",
          bind: "alt+]",
          palette: true,
          run: () => cycleMetric(1),
        },
        {
          id: "runs.run.prev",
          title: "Runs: previous run",
          group: "Runs",
          bind: ["alt+shift+[", "alt+{"],
          palette: true,
          run: () => cycleRun(-1),
        },
        {
          id: "runs.run.next",
          title: "Runs: next run",
          group: "Runs",
          bind: ["alt+shift+]", "alt+}"],
          palette: true,
          run: () => cycleRun(1),
        },
        {
          id: "runs.mode.cycle",
          title: "Runs: cycle chart render mode (pixel/blocks/braille/spark)",
          group: "Runs",
          bind: "alt+m",
          palette: true,
          run: cycleMode,
        },
        {
          id: "runs.sidebar.toggle",
          title: "Runs: toggle sidebar charts",
          group: "Runs",
          palette: true,
          run: toggleSidebar,
        },
        {
          id: "runs.pick",
          title: "Runs: pick or pin run",
          group: "Runs",
          palette: true,
          slash: { name: "runs-pick" },
          run: () => void openRunPicker(),
        },
        {
          id: "runs.help",
          title: "Runs: show shortcuts",
          group: "Runs",
          palette: true,
          run: openHelp,
        },
      ],
      bindings: [
        "runs.open",
        "runs.metric.prev",
        "runs.metric.next",
        "runs.run.prev",
        "runs.run.next",
        "runs.mode.cycle",
      ],
    }))

    return () => {
      stopSse()
      if (typeof stopSidebar === "function") stopSidebar()
      if (typeof stopPanel === "function") stopPanel()
    }
  },
})
