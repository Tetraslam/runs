import { ArrowsClockwise, Check } from "@phosphor-icons/react"
import { formatAge } from "../api"
import { useRunsStore } from "../store"

export function SourcesAlertsView() {
  const { sources, alerts, syncing, triggerSync, ackAlert } = useRunsStore()

  return (
    <div className="h-full overflow-y-auto p-4 space-y-6">
      <section>
        <div className="mb-2 flex items-center justify-between">
          <h2 className="text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
            sources ({sources.length})
          </h2>
          <button
            type="button"
            disabled={syncing}
            onClick={() => void triggerSync("all")}
            className="inline-flex items-center gap-1 rounded-[3px] border bg-[var(--surface)] px-2 py-1 text-[11px] text-[var(--ink)] hover:bg-[var(--surface-hover)] disabled:opacity-50"
            style={{ borderColor: "var(--border)" }}
          >
            <ArrowsClockwise size={12} className={syncing ? "animate-spin" : ""} />
            <span>sync all</span>
          </button>
        </div>

        <div className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3">
          {sources.map((s) => (
            <div
              key={s.name}
              className="flex flex-col justify-between rounded-[3px] border bg-[var(--surface)] p-3"
              style={{ borderColor: "var(--border)" }}
            >
              <div className="flex items-start justify-between gap-2">
                <div>
                  <div className="flex items-baseline gap-2 font-medium text-[13px] text-[var(--ink)]">
                    <span>{s.name}</span>
                    <span
                      className="font-mono-num text-[10px] font-semibold uppercase"
                      style={{ color: s.ok ? "var(--ink-muted)" : "var(--status-crit)" }}
                    >
                      {s.ok ? "ok" : `err ×${s.consecutive_failures}`}
                    </span>
                  </div>
                  <div className="font-mono-num text-[11px] text-[var(--ink-muted)]">
                    {s.kind} · {s.run_count} runs · synced {formatAge(s.last_sync_at)}
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => void triggerSync(s.name)}
                  className="rounded-[2px] border px-1.5 py-0.5 text-[11px] text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)] hover:text-[var(--ink)]"
                  style={{ borderColor: "var(--border)" }}
                >
                  sync
                </button>
              </div>
              {s.last_error && (
                <div className="mt-2 rounded-[2px] bg-[var(--canvas)] p-2 font-mono-num text-[11px] text-[var(--status-crit)]">
                  {s.last_error}
                </div>
              )}
            </div>
          ))}
        </div>
      </section>

      <section>
        <h2 className="mb-2 text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
          alerts ({alerts.filter((a) => !a.acked).length} open / {alerts.length} total)
        </h2>
        {alerts.length === 0 ? (
          <div
            className="rounded-[3px] border bg-[var(--surface)] p-4 text-[12px] text-[var(--ink-muted)]"
            style={{ borderColor: "var(--border)" }}
          >
            no alerts fired
          </div>
        ) : (
          <div
            className="divide-y rounded-[3px] border bg-[var(--surface)]"
            style={{ borderColor: "var(--border)" }}
          >
            {alerts.map((a) => (
              <div
                key={a.id}
                className={`flex items-center justify-between gap-3 px-3 py-2 ${a.acked ? "opacity-55" : ""}`}
                style={{ borderColor: "var(--rule)" }}
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-2 font-mono-num text-[11px]">
                    <span
                      className="uppercase font-semibold"
                      style={{
                        color:
                          a.severity === "crit"
                            ? "var(--status-crit)"
                            : a.severity === "warn"
                              ? "var(--status-warn)"
                              : "var(--ink-muted)",
                      }}
                    >
                      {a.severity}
                    </span>
                    <span className="text-[var(--ink)]">{a.run_id}</span>
                    <span className="text-[var(--ink-muted)]">{a.watcher}</span>
                    <span className="text-[var(--ink-muted)]">{formatAge(a.created_at)}</span>
                  </div>
                  <div className="text-[12px] text-[var(--ink-secondary)]">{a.message}</div>
                </div>
                {!a.acked && (
                  <button
                    type="button"
                    onClick={() => void ackAlert(a.id)}
                    className="inline-flex shrink-0 items-center gap-1 rounded-[3px] border px-2 py-0.5 text-[11px] text-[var(--ink)] hover:bg-[var(--surface-hover)]"
                    style={{ borderColor: "var(--border)" }}
                  >
                    <Check size={11} />
                    <span>ack</span>
                  </button>
                )}
              </div>
            ))}
          </div>
        )}
      </section>
    </div>
  )
}
