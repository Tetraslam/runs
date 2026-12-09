import { createContext, useCallback, useContext, useEffect, useRef, useState } from "react"
import { toast } from "sonner"
import {
  type AlertRecord,
  api,
  type RunDetail,
  type RunRecord,
  type SeriesPayload,
  type SourceHealth,
  SseEventSchema,
} from "./api"

interface RunsStore {
  runs: RunRecord[]
  sources: SourceHealth[]
  alerts: AlertRecord[]
  online: boolean
  syncing: boolean
  lastSyncedAt: string | null
  seriesCache: Record<string, SeriesPayload>
  sysCache: Record<string, SeriesPayload>
  detailCache: Record<string, RunDetail>
  ensureSeries: (id: string) => void
  ensureDetail: (id: string) => void
  refreshAll: () => Promise<void>
  triggerSync: (source?: string) => Promise<void>
  ackAlert: (id: number) => Promise<void>
}

const Ctx = createContext<RunsStore | null>(null)

export function RunsProvider({ children }: { children: React.ReactNode }) {
  const [runs, setRuns] = useState<RunRecord[]>([])
  const [sources, setSources] = useState<SourceHealth[]>([])
  const [alerts, setAlerts] = useState<AlertRecord[]>([])
  const [online, setOnline] = useState(true)
  const [syncing, setSyncing] = useState(false)
  const [lastSyncedAt, setLastSyncedAt] = useState<string | null>(null)
  const [seriesCache, setSeriesCache] = useState<Record<string, SeriesPayload>>({})
  const [sysCache, setSysCache] = useState<Record<string, SeriesPayload>>({})
  const [detailCache, setDetailCache] = useState<Record<string, RunDetail>>({})

  const inflightSeries = useRef(new Set<string>())
  const inflightDetail = useRef(new Set<string>())

  const refreshAll = useCallback(async () => {
    try {
      const [r, s, a] = await Promise.all([api.listRuns(), api.listSources(), api.listAlerts(false)])
      setRuns(r)
      setSources(s)
      setAlerts(a)
      setOnline(true)
      setLastSyncedAt(new Date().toISOString())
    } catch {
      setOnline(false)
    }
  }, [])

  const fetchSeries = useCallback(async (id: string, force = false) => {
    if (!force && inflightSeries.current.has(id)) return
    inflightSeries.current.add(id)
    try {
      const [payload, sys] = await Promise.all([
        api.getSeries(id, undefined, 450),
        api.getSys(id, 300).catch(() => null),
      ])
      setSeriesCache((prev) => ({ ...prev, [id]: payload }))
      if (sys && sys.total_rows > 0) {
        setSysCache((prev) => ({ ...prev, [id]: sys }))
      }
    } catch {
      // ignore transient error
    } finally {
      inflightSeries.current.delete(id)
    }
  }, [])

  const fetchDetail = useCallback(async (id: string, force = false) => {
    if (!force && inflightDetail.current.has(id)) return
    inflightDetail.current.add(id)
    try {
      const detail = await api.getRun(id)
      setDetailCache((prev) => ({ ...prev, [id]: detail }))
    } catch {
      // ignore transient error
    } finally {
      inflightDetail.current.delete(id)
    }
  }, [])

  const ensureSeries = useCallback(
    (id: string) => {
      if (!seriesCache[id]) {
        void fetchSeries(id)
      }
    },
    [seriesCache, fetchSeries],
  )

  const ensureDetail = useCallback(
    (id: string) => {
      if (!detailCache[id]) {
        void fetchDetail(id)
      }
    },
    [detailCache, fetchDetail],
  )

  const triggerSync = useCallback(
    async (source = "all") => {
      setSyncing(true)
      try {
        await api.syncSource(source)
        await refreshAll()
        toast.success(`synced ${source}`)
      } catch (e) {
        toast.error(`sync failed: ${String(e)}`)
      } finally {
        setSyncing(false)
      }
    },
    [refreshAll],
  )

  const ackAlert = useCallback(async (id: number) => {
    // Optimistic update (perf.md)
    setAlerts((prev) => prev.map((a) => (a.id === id ? { ...a, acked: true } : a)))
    try {
      await api.ackAlert(id)
    } catch (e) {
      toast.error(`ack failed: ${String(e)}`)
    }
  }, [])

  useEffect(() => {
    void refreshAll()
  }, [refreshAll])

  // Live SSE subscription from runsd
  useEffect(() => {
    const es = new EventSource("/api/events")
    es.onopen = () => setOnline(true)
    es.onerror = () => setOnline(false)
    es.onmessage = (msg) => {
      try {
        const parsed = SseEventSchema.safeParse(JSON.parse(msg.data))
        if (!parsed.success) return
        const ev = parsed.data
        if (ev.type === "source_synced" || ev.type === "run_updated") {
          void refreshAll()
          if (ev.type === "run_updated") {
            void fetchSeries(ev.run_id, true)
            void fetchDetail(ev.run_id, true)
          }
        } else if (ev.type === "metrics_appended") {
          void refreshAll()
          void fetchSeries(ev.run_id, true)
        } else if (ev.type === "alert_fired") {
          setAlerts((prev) => [ev.alert, ...prev.filter((a) => a.id !== ev.alert.id)])
          if (ev.alert.severity === "crit") {
            toast.error(`${ev.alert.run_id}: ${ev.alert.message}`)
          } else if (ev.alert.severity === "warn") {
            toast.warning(`${ev.alert.run_id}: ${ev.alert.message}`)
          } else {
            toast.info(`${ev.alert.run_id}: ${ev.alert.message}`)
          }
        }
      } catch {
        // ignore malformed SSE frames
      }
    }
    return () => es.close()
  }, [refreshAll, fetchSeries, fetchDetail])

  return (
    <Ctx.Provider
      value={{
        runs,
        sources,
        alerts,
        online,
        syncing,
        lastSyncedAt,
        seriesCache,
        sysCache,
        detailCache,
        ensureSeries,
        ensureDetail,
        refreshAll,
        triggerSync,
        ackAlert,
      }}
    >
      {children}
    </Ctx.Provider>
  )
}

export function useRunsStore(): RunsStore {
  const v = useContext(Ctx)
  if (!v) throw new Error("useRunsStore must be used inside RunsProvider")
  return v
}
