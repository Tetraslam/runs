import { z } from "zod"

export const RunStatusSchema = z.enum(["running", "stopped", "failed", "unknown"])
export type RunStatus = z.infer<typeof RunStatusSchema>

export const MetricSummarySchema = z.object({
  metric: z.string(),
  last_step: z.number(),
  last_val: z.number().nullable(),
  min_val: z.number().nullable(),
  max_val: z.number().nullable(),
  ema_val: z.number().nullable(),
  has_nan: z.boolean(),
  count: z.number(),
})
export type MetricSummary = z.infer<typeof MetricSummarySchema>

export const RestartMarkerSchema = z.object({
  line_no: z.number(),
  prev_step: z.number(),
  next_step: z.number(),
})
export type RestartMarker = z.infer<typeof RestartMarkerSchema>

export const RunRecordSchema = z.object({
  id: z.string(),
  source: z.string(),
  name: z.string(),
  relpath: z.string(),
  uri: z.string(),
  status: RunStatusSchema,
  external_url: z.string().nullable().optional(),
  step_col: z.string(),
  last_step: z.number().nullable().optional(),
  row_count: z.number(),
  restarts: z.array(RestartMarkerSchema).default([]),
  started_at: z.string().nullable().optional(),
  updated_at: z.string().nullable().optional(),
  last_sync_at: z.string().nullable().optional(),
  last_error: z.string().nullable().optional(),
  latest_metrics: z.record(z.string(), MetricSummarySchema).default({}),
})
export type RunRecord = z.infer<typeof RunRecordSchema>

export const ArtifactRecordSchema = z.object({
  relpath: z.string(),
  kind: z.enum(["checkpoint", "video", "image", "audio", "eval", "config", "metrics", "other"]),
  size: z.number(),
  mtime: z.number().nullable().optional(),
  inferred_step: z.number().nullable().optional(),
  cached_path: z.string().nullable().optional(),
})
export type ArtifactRecord = z.infer<typeof ArtifactRecordSchema>

export const AlertRecordSchema = z.object({
  id: z.number(),
  run_id: z.string(),
  watcher: z.string(),
  severity: z.enum(["info", "warn", "crit"]),
  dedupe_key: z.string(),
  message: z.string(),
  step: z.number().nullable().optional(),
  created_at: z.string(),
  acked: z.boolean(),
})
export type AlertRecord = z.infer<typeof AlertRecordSchema>

export const RunDetailSchema = z.object({
  run: RunRecordSchema,
  config: z.record(z.string(), z.unknown()),
  artifacts: z.array(ArtifactRecordSchema),
  alerts: z.array(AlertRecordSchema),
})
export type RunDetail = z.infer<typeof RunDetailSchema>

export const SeriesPayloadSchema = z.object({
  run_id: z.string(),
  step_col: z.string(),
  total_rows: z.number(),
  restarts: z.array(RestartMarkerSchema),
  series: z.record(z.string(), z.array(z.tuple([z.number().nullable(), z.number().nullable()]))),
})
export type SeriesPayload = z.infer<typeof SeriesPayloadSchema>

export const DiffReportSchema = z.object({
  run_a: z.string(),
  run_b: z.string(),
  target_step: z.number().nullable().optional(),
  config_diffs: z.array(
    z.object({
      key: z.string(),
      a: z.unknown().optional(),
      b: z.unknown().optional(),
    }),
  ),
  metric_diffs: z.array(
    z.object({
      metric: z.string(),
      step_a: z.number().nullable().optional(),
      val_a: z.number().nullable().optional(),
      step_b: z.number().nullable().optional(),
      val_b: z.number().nullable().optional(),
      delta: z.number().nullable().optional(),
    }),
  ),
})
export type DiffReport = z.infer<typeof DiffReportSchema>

export const SqlResultSchema = z.object({
  columns: z.array(z.string()),
  rows: z.array(z.array(z.unknown())),
})
export type SqlResult = z.infer<typeof SqlResultSchema>

export const SourceHealthSchema = z.object({
  name: z.string(),
  kind: z.string(),
  ok: z.boolean(),
  run_count: z.number(),
  last_sync_at: z.string().nullable().optional(),
  consecutive_failures: z.number(),
  last_error: z.string().nullable().optional(),
})
export type SourceHealth = z.infer<typeof SourceHealthSchema>

export const SseEventSchema = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("run_updated"),
    run_id: z.string(),
    status: RunStatusSchema,
    last_step: z.number().nullable().optional(),
  }),
  z.object({
    type: z.literal("metrics_appended"),
    run_id: z.string(),
    new_rows: z.number(),
    last_step: z.number().nullable().optional(),
  }),
  z.object({
    type: z.literal("alert_fired"),
    alert: AlertRecordSchema,
  }),
  z.object({
    type: z.literal("source_synced"),
    source: z.string(),
    run_count: z.number(),
    ok: z.boolean(),
  }),
])
export type SseEvent = z.infer<typeof SseEventSchema>

const LOW_PRIORITY_METRICS = new Set([
  "decisions",
  "minutes",
  "elapsed_s",
  "per_second",
  "lr",
  "kl",
  "hints",
  "steps_per_sec",
])

const HIGH_PRIORITY_PREFIXES = [
  "loss",
  "reward",
  "hits_per_point",
  "acc",
  "eval",
  "score",
  "rating",
  "elo",
  "spread",
  "fault",
  "end_",
  "vs_ghost:",
]

export function sortMetrics(names: string[]): string[] {
  const rank = (name: string): number => {
    const lower = name.toLowerCase()
    if (LOW_PRIORITY_METRICS.has(lower)) return 100
    for (let i = 0; i < HIGH_PRIORITY_PREFIXES.length; i++) {
      const p = HIGH_PRIORITY_PREFIXES[i]
      if (lower === p || lower.startsWith(p) || lower.includes(`/${p}`)) return i
    }
    return 50
  }
  return [...names].sort((a, b) => {
    const ra = rank(a)
    const rb = rank(b)
    return ra !== rb ? ra - rb : a.localeCompare(b)
  })
}

export function formatNum(v: number | null | undefined): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "—"
  const abs = Math.abs(v)
  if (abs >= 1e9) return `${(v / 1e9).toFixed(2)}B`
  if (abs >= 1e6) return `${(v / 1e6).toFixed(2)}M`
  if (abs >= 1e4) return `${(v / 1e3).toFixed(1)}k`
  if (abs >= 100) return v.toFixed(1)
  if (abs >= 1) return v.toFixed(3)
  if (abs >= 0.001 || abs === 0) return v.toFixed(4)
  return v.toExponential(2)
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`
}

export function formatAge(iso: string | null | undefined): string {
  if (!iso) return "never"
  const ms = Date.now() - Date.parse(iso)
  if (!Number.isFinite(ms) || ms < 0) return "just now"
  const sec = Math.floor(ms / 1000)
  if (sec < 5) return "just now"
  if (sec < 60) return `${sec}s ago`
  const min = Math.floor(sec / 60)
  if (min < 60) return `${min}m ago`
  const hr = Math.floor(min / 60)
  if (hr < 24) return `${hr}h ago`
  return `${Math.floor(hr / 24)}d ago`
}

async function fetchJson<T>(url: string, schema: z.ZodType<T>, init?: RequestInit): Promise<T> {
  const res = await fetch(url, init)
  if (!res.ok) {
    const text = await res.text()
    throw new Error(`${res.status}: ${text}`)
  }
  const raw: unknown = await res.json()
  return schema.parse(raw)
}

export const api = {
  listRuns: async (params?: { source?: string; status?: string; q?: string; limit?: number }) => {
    const qs = new URLSearchParams()
    if (params?.source) qs.set("source", params.source)
    if (params?.status) qs.set("status", params.status)
    if (params?.q) qs.set("q", params.q)
    qs.set("limit", String(params?.limit ?? 300))
    const data = await fetchJson(`/api/runs?${qs.toString()}`, z.object({ runs: z.array(RunRecordSchema) }))
    return data.runs
  },
  getRun: (id: string) => fetchJson(`/api/runs/${encodeURIComponent(id)}`, RunDetailSchema),
  getSeries: (id: string, metrics?: string[], points = 400) => {
    const qs = new URLSearchParams({ points: String(points) })
    if (metrics && metrics.length > 0) qs.set("metrics", metrics.join(","))
    return fetchJson(`/api/runs/${encodeURIComponent(id)}/series?${qs.toString()}`, SeriesPayloadSchema)
  },
  getSys: (id: string, points = 300) =>
    fetchJson(`/api/runs/${encodeURIComponent(id)}/sys?points=${points}`, SeriesPayloadSchema),
  diff: (runA: string, runB: string, step?: number | null) => {
    const qs = new URLSearchParams({ runs: `${runA},${runB}` })
    if (step !== null && step !== undefined && Number.isFinite(step)) qs.set("step", String(step))
    return fetchJson(`/api/diff?${qs.toString()}`, DiffReportSchema)
  },
  listSources: async () => {
    const data = await fetchJson("/api/sources", z.object({ sources: z.array(SourceHealthSchema) }))
    return data.sources
  },
  syncSource: async (name = "all") => {
    const res = await fetch(`/api/sources/${encodeURIComponent(name)}/sync`, { method: "POST" })
    if (!res.ok) throw new Error(await res.text())
    return res.json()
  },
  listAlerts: async (unackedOnly = false) => {
    const data = await fetchJson(
      `/api/alerts?unacked=${unackedOnly ? 1 : 0}`,
      z.object({ alerts: z.array(AlertRecordSchema) }),
    )
    return data.alerts
  },
  ackAlert: async (id: number) => {
    const res = await fetch(`/api/alerts/${id}/ack`, { method: "POST" })
    if (!res.ok) throw new Error(await res.text())
  },
  runSql: (query: string) =>
    fetchJson("/api/sql", SqlResultSchema, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ query }),
    }),
  artifactUrl: (id: string, relpath: string, sheet = false) =>
    `/api/runs/${encodeURIComponent(id)}/artifacts/${relpath}${sheet ? "?sheet=1" : ""}`,
}
