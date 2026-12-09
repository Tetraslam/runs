import { FilmStrip, GridFour, Pause, Play } from "@phosphor-icons/react"
import { useEffect, useMemo, useRef, useState } from "react"
import { api, formatBytes } from "../api"
import { useRunsStore } from "../store"

interface MediaViewProps {
  selectedIds: string[]
}

export function MediaView({ selectedIds }: MediaViewProps) {
  const { detailCache, ensureDetail } = useRunsStore()
  const [sheetMode, setSheetMode] = useState(false)
  const [picked, setPicked] = useState<Array<{ runId: string; relpath: string }>>([])
  const videoRefs = useRef<Array<HTMLVideoElement | null>>([])
  const [playing, setPlaying] = useState(false)

  useEffect(() => {
    for (const id of selectedIds) ensureDetail(id)
  }, [selectedIds, ensureDetail])

  const allMedia = useMemo(() => {
    const list: Array<{ runId: string; runName: string; relpath: string; kind: string; size: number }> = []
    for (const id of selectedIds) {
      const d = detailCache[id]
      if (!d) continue
      for (const a of d.artifacts) {
        if (a.kind === "video" || a.kind === "image") {
          list.push({ runId: id, runName: d.run.name, relpath: a.relpath, kind: a.kind, size: a.size })
        }
      }
    }
    return list
  }, [selectedIds, detailCache])

  useEffect(() => {
    if (picked.length === 0 && allMedia.length > 0) {
      setPicked(allMedia.slice(0, 2).map((m) => ({ runId: m.runId, relpath: m.relpath })))
    }
  }, [allMedia, picked.length])

  const togglePlayAll = () => {
    const vids = videoRefs.current.filter((v): v is HTMLVideoElement => v !== null)
    if (vids.length === 0) return
    if (playing) {
      for (const v of vids) v.pause()
      setPlaying(false)
    } else {
      for (const v of vids) void v.play()
      setPlaying(true)
    }
  }

  const toggleItem = (runId: string, relpath: string) => {
    const exists = picked.some((p) => p.runId === runId && p.relpath === relpath)
    if (exists) {
      setPicked(picked.filter((p) => !(p.runId === runId && p.relpath === relpath)))
    } else {
      setPicked([...picked.slice(-1), { runId, relpath }])
    }
  }

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <div
        className="flex flex-wrap items-center justify-between gap-2 border-b bg-[var(--surface)] px-3 py-2 text-[12px]"
        style={{ borderColor: "var(--border)" }}
      >
        <div className="flex items-center gap-2 text-[var(--ink-secondary)]">
          <span>
            {allMedia.length} media artifacts across {selectedIds.length} run(s)
          </span>
        </div>
        <div className="flex items-center gap-2">
          {!sheetMode && picked.length > 0 && (
            <button
              type="button"
              onClick={togglePlayAll}
              className="inline-flex items-center gap-1 rounded-[3px] border px-2 py-0.5 text-[11px] text-[var(--ink)] hover:bg-[var(--surface-hover)]"
              style={{ borderColor: "var(--border)" }}
            >
              {playing ? <Pause size={12} /> : <Play size={12} />}
              <span>{playing ? "pause all" : "sync play"}</span>
            </button>
          )}
          <button
            type="button"
            onClick={() => setSheetMode((v) => !v)}
            className={`inline-flex items-center gap-1 rounded-[3px] border px-2 py-0.5 text-[11px] ${
              sheetMode
                ? "bg-[var(--ink)] text-[var(--canvas)]"
                : "text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)]"
            }`}
            style={{ borderColor: "var(--border)" }}
          >
            {sheetMode ? <FilmStrip size={12} /> : <GridFour size={12} />}
            <span>{sheetMode ? "video mode" : "contact sheets"}</span>
          </button>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-4 space-y-4">
        {allMedia.length === 0 ? (
          <div className="py-12 text-center text-[12px] text-[var(--ink-muted)]">
            no videos or images on the selected runs (try selecting athanor/mini2-clean)
          </div>
        ) : (
          <>
            {/* Artifact chip selector (click up to 2 for side-by-side compare) */}
            <div className="flex flex-wrap gap-1.5">
              {allMedia.map((m) => {
                const active = picked.some((p) => p.runId === m.runId && p.relpath === m.relpath)
                return (
                  <button
                    key={`${m.runId}:${m.relpath}`}
                    type="button"
                    onClick={() => toggleItem(m.runId, m.relpath)}
                    className={`rounded-[3px] border px-2 py-1 font-mono-num text-[11px] transition-colors ${
                      active
                        ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--ink)]"
                        : "bg-[var(--surface)] text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)]"
                    }`}
                    style={active ? undefined : { borderColor: "var(--border)" }}
                  >
                    {m.runName}/{m.relpath}{" "}
                    <span className="text-[var(--ink-muted)]">({formatBytes(m.size)})</span>
                  </button>
                )
              })}
            </div>

            {/* Side-by-side viewer */}
            <div className={`grid gap-4 ${picked.length > 1 ? "grid-cols-1 lg:grid-cols-2" : "grid-cols-1"}`}>
              {picked.map((item, idx) => {
                const isVideo = /\.(mp4|webm|mov)$/i.test(item.relpath)
                const src = api.artifactUrl(item.runId, item.relpath, isVideo && sheetMode)
                return (
                  <figure
                    key={`${item.runId}:${item.relpath}:${sheetMode}`}
                    className="overflow-hidden rounded-[3px] border bg-[var(--surface)]"
                    style={{ borderColor: "var(--border)" }}
                  >
                    <figcaption
                      className="flex items-center justify-between border-b px-3 py-1.5 font-mono-num text-[11px] text-[var(--ink-secondary)]"
                      style={{ borderColor: "var(--rule)" }}
                    >
                      <span className="truncate text-[var(--ink)]">
                        {item.runId} / {item.relpath}
                      </span>
                      <a
                        href={api.artifactUrl(item.runId, item.relpath, false)}
                        target="_blank"
                        rel="noreferrer"
                        className="underline hover:text-[var(--ink)]"
                      >
                        raw
                      </a>
                    </figcaption>
                    <div className="bg-black">
                      {isVideo && !sheetMode ? (
                        <video
                          ref={(el) => {
                            videoRefs.current[idx] = el
                          }}
                          src={src}
                          controls
                          loop
                          playsInline
                          className="max-h-[460px] w-full object-contain"
                        >
                          <track kind="captions" />
                        </video>
                      ) : (
                        <img src={src} alt={item.relpath} className="max-h-[520px] w-full object-contain" />
                      )}
                    </div>
                  </figure>
                )
              })}
            </div>
          </>
        )}
      </div>
    </div>
  )
}
