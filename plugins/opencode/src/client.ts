export type RunStatus = "running" | "stopped" | "failed" | "unknown"

export interface MetricSummary {
  metric: string
  last_step: number
  last_val: number | null
  min_val: number | null
  max_val: number | null
  ema_val: number | null
  has_nan: boolean
  count: number
}

export interface RestartMarker {
  line_no: number
  prev_step: number
  next_step: number
}

export interface RunRecord {
  id: string
  source: string
  name: string
  relpath: string
  uri: string
  status: RunStatus
  external_url?: string | null
  step_col: string
  last_step?: number | null
  row_count: number
  restarts: RestartMarker[]
  updated_at?: string | null
  last_sync_at?: string | null
  latest_metrics: Record<string, MetricSummary>
}

export interface ArtifactRecord {
  relpath: string
  kind: "checkpoint" | "video" | "image" | "audio" | "eval" | "config" | "metrics" | "other"
  size: number
  mtime?: number | null
  inferred_step?: number | null
  cached_path?: string | null
}

export interface AlertRecord {
  id: number
  run_id: string
  watcher: string
  severity: "info" | "warn" | "crit"
  dedupe_key: string
  message: string
  step?: number | null
  created_at: string
  acked: boolean
}

export interface RunDetail {
  run: RunRecord
  config: Record<string, unknown>
  artifacts: ArtifactRecord[]
  alerts: AlertRecord[]
}

export interface SeriesPayload {
  run_id: string
  step_col: string
  total_rows: number
  restarts: RestartMarker[]
  series: Record<string, Array<[number | null, number | null]>>
}

export type SseEvent =
  | { type: "run_updated"; run_id: string; status: RunStatus; last_step?: number | null }
  | { type: "metrics_appended"; run_id: string; new_rows: number; last_step?: number | null }
  | { type: "alert_fired"; alert: AlertRecord }
  | { type: "source_synced"; source: string; run_count: number; ok: boolean }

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

/** Order metrics so high-signal curves appear first and bookkeeping counters sit at the end. */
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
    if (ra !== rb) return ra - rb
    return a.localeCompare(b)
  })
}

export class RunsClient {
  readonly base: string

  constructor(base = process.env.RUNS_DAEMON || "http://127.0.0.1:4730") {
    this.base = base.replace(/\/+$/, "")
  }

  private async getJson<T>(path: string, timeoutMs = 4000): Promise<T> {
    const res = await fetch(`${this.base}${path}`, {
      signal: AbortSignal.timeout(timeoutMs),
    })
    if (!res.ok) {
      throw new Error(`runsd ${res.status}: ${await res.text()}`)
    }
    return (await res.json()) as T
  }

  async listRuns(limit = 50): Promise<RunRecord[]> {
    const data = await this.getJson<{ runs: RunRecord[] }>(`/api/runs?limit=${limit}`)
    return data.runs ?? []
  }

  async getRun(id: string): Promise<RunDetail> {
    return this.getJson<RunDetail>(`/api/runs/${encodeURIComponent(id)}`)
  }

  async getSeries(id: string, metrics: string[], points = 160): Promise<SeriesPayload> {
    const q = new URLSearchParams({ points: String(points) })
    if (metrics.length > 0) q.set("metrics", metrics.join(","))
    return this.getJson<SeriesPayload>(`/api/runs/${encodeURIComponent(id)}/series?${q.toString()}`)
  }

  async fetchContactSheet(id: string, artifactRelpath: string): Promise<Uint8Array> {
    const url = `${this.base}/api/runs/${encodeURIComponent(id)}/artifacts/${artifactRelpath}?sheet=1`
    const res = await fetch(url, { signal: AbortSignal.timeout(30_000) })
    if (!res.ok) {
      throw new Error(`sheet ${res.status}: ${await res.text()}`)
    }
    return new Uint8Array(await res.arrayBuffer())
  }

  async triggerSync(source = "all"): Promise<void> {
    await fetch(`${this.base}/api/sources/${encodeURIComponent(source)}/sync`, {
      method: "POST",
      signal: AbortSignal.timeout(15_000),
    })
  }

  /** Subscribe to runsd SSE stream with automatic silent reconnect on disconnect. */
  subscribe(onEvent: (ev: SseEvent) => void, onStatus?: (online: boolean) => void): () => void {
    const controller = new AbortController()
    let stopped = false

    const loop = async () => {
      let delayMs = 1000
      while (!stopped) {
        try {
          const res = await fetch(`${this.base}/api/events`, {
            signal: controller.signal,
            headers: { Accept: "text/event-stream" },
          })
          if (!res.ok || !res.body) throw new Error(`HTTP ${res.status}`)
          onStatus?.(true)
          delayMs = 1000

          const reader = res.body.getReader()
          const decoder = new TextDecoder()
          let buf = ""
          while (!stopped) {
            const { value, done } = await reader.read()
            if (done) break
            buf += decoder.decode(value, { stream: true })
            let nl = buf.indexOf("\n")
            while (nl !== -1) {
              const line = buf.slice(0, nl).trim()
              buf = buf.slice(nl + 1)
              if (line.startsWith("data:")) {
                const raw = line.slice(5).trim()
                if (raw) {
                  try {
                    onEvent(JSON.parse(raw) as SseEvent)
                  } catch {
                    // ignore malformed keepalive/comment frames
                  }
                }
              }
              nl = buf.indexOf("\n")
            }
          }
        } catch {
          if (stopped) break
          onStatus?.(false)
          await new Promise((r) => setTimeout(r, delayMs))
          delayMs = Math.min(delayMs * 2, 15_000)
        }
      }
    }

    void loop()
    return () => {
      stopped = true
      controller.abort()
    }
  }
}
