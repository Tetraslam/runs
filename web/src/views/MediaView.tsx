import { Columns, FilmStrip, GridFour, Pause, Play, Square } from "@phosphor-icons/react"
import { Slider, SliderControl, SliderIndicator, SliderThumb, SliderTrack } from "@ui-sdk/react/slider"
import { useEffect, useMemo, useRef, useState } from "react"
import { api, formatBytes } from "../api"
import { useRunsStore } from "../store"

interface MediaViewProps {
  selectedIds: string[]
}

function bestMatchingIndex(target: string, candidates: string[]): number {
  if (candidates.length === 0) return 0
  const norm = (s: string) => s.replace(/\d+/g, "").toLowerCase()
  const tail = (s: string) => s.split(/[-_]/).pop()?.toLowerCase() ?? s.toLowerCase()
  const tn = norm(target)
  const tt = tail(target)
  let best = 0
  let bestScore = 0
  candidates.forEach((c, i) => {
    let score = 0
    if (c === target) score += 100
    if (norm(c) === tn) score += 50
    if (tail(c) === tt) score += 20
    if (score > bestScore) {
      bestScore = score
      best = i
    }
  })
  return best
}

function formatTime(secs: number): string {
  if (!Number.isFinite(secs) || secs < 0) return "0:00"
  const m = Math.floor(secs / 60)
  const s = Math.floor(secs % 60)
  return `${m}:${String(s).padStart(2, "0")}`
}

export function MediaView({ selectedIds }: MediaViewProps) {
  const { runs, detailCache, ensureDetail } = useRunsStore()
  const [compare, setCompare] = useState(selectedIds.length >= 2)
  const [sheetMode, setSheetMode] = useState(false)
  const [runA, setRunA] = useState<string>("")
  const [runB, setRunB] = useState<string>("")
  const [artA, setArtA] = useState<string>("")
  const [artB, setArtB] = useState<string>("")
  const [playing, setPlaying] = useState(false)
  const [currentTime, setCurrentTime] = useState(0)
  const [duration, setDuration] = useState(0)

  const videoARef = useRef<HTMLVideoElement | null>(null)
  const videoBRef = useRef<HTMLVideoElement | null>(null)

  // Keep default runs aligned with rail selection when empty
  useEffect(() => {
    if (selectedIds[0] && (!runA || !runs.some((r) => r.id === runA))) {
      setRunA(selectedIds[0])
    } else if (!runA && runs[0]) {
      setRunA(runs[0].id)
    }
    if (selectedIds[1] && (!runB || !runs.some((r) => r.id === runB))) {
      setRunB(selectedIds[1])
      setCompare(true)
    } else if (!runB && runs.length >= 2) {
      const other = runs.find((r) => r.id !== (selectedIds[0] || runs[0]?.id))
      if (other) setRunB(other.id)
    }
  }, [selectedIds, runs, runA, runB])

  useEffect(() => {
    if (runA) ensureDetail(runA)
    if (runB) ensureDetail(runB)
  }, [runA, runB, ensureDetail])

  const mediaA = useMemo(
    () => (detailCache[runA]?.artifacts ?? []).filter((a) => a.kind === "video" || a.kind === "image"),
    [detailCache, runA],
  )
  const mediaB = useMemo(
    () => (detailCache[runB]?.artifacts ?? []).filter((a) => a.kind === "video" || a.kind === "image"),
    [detailCache, runB],
  )

  // Default artifact A & auto-pair artifact B by filename suffix (e.g. -self.mp4, -pusher.mp4)
  useEffect(() => {
    if (mediaA.length > 0 && !mediaA.some((m) => m.relpath === artA)) {
      setArtA(mediaA[0].relpath)
    }
  }, [mediaA, artA])

  useEffect(() => {
    if (mediaB.length === 0) return
    if (!mediaB.some((m) => m.relpath === artB)) {
      const idx = artA
        ? bestMatchingIndex(
            artA,
            mediaB.map((m) => m.relpath),
          )
        : 0
      setArtB(mediaB[idx]?.relpath ?? mediaB[0].relpath)
    }
  }, [mediaB, artA, artB])

  const handleSelectArtA = (next: string) => {
    setArtA(next)
    if (compare && mediaB.length > 0) {
      const idx = bestMatchingIndex(
        next,
        mediaB.map((m) => m.relpath),
      )
      setArtB(mediaB[idx]?.relpath ?? artB)
    }
  }

  const activeVideos = () =>
    [videoARef.current, compare ? videoBRef.current : null].filter((v): v is HTMLVideoElement => v !== null)

  const togglePlayAll = () => {
    const vids = activeVideos()
    if (vids.length === 0) return
    if (playing) {
      for (const v of vids) v.pause()
      setPlaying(false)
    } else {
      for (const v of vids) void v.play()
      setPlaying(true)
    }
  }

  const seekAll = (sec: number) => {
    setCurrentTime(sec)
    for (const v of activeVideos()) {
      if (Number.isFinite(v.duration)) {
        v.currentTime = Math.min(sec, v.duration)
      }
    }
  }

  const slots = compare
    ? [
        {
          label: "A",
          runId: runA,
          onRun: (id: string) => {
            setRunA(id)
            setArtA("")
          },
          items: mediaA,
          art: artA,
          onArt: handleSelectArtA,
          vref: videoARef,
        },
        {
          label: "B",
          runId: runB,
          onRun: (id: string) => {
            setRunB(id)
            setArtB("")
          },
          items: mediaB,
          art: artB,
          onArt: setArtB,
          vref: videoBRef,
        },
      ]
    : [
        {
          label: "A",
          runId: runA,
          onRun: (id: string) => {
            setRunA(id)
            setArtA("")
          },
          items: mediaA,
          art: artA,
          onArt: handleSelectArtA,
          vref: videoARef,
        },
      ]

  const hasVideo = slots.some((s) => /\.(mp4|webm|mov)$/i.test(s.art))

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* Unified transport & mode toolbar */}
      <div
        className="flex flex-wrap items-center justify-between gap-3 border-b bg-[var(--surface)] px-3 py-2 text-[12px]"
        style={{ borderColor: "var(--border)" }}
      >
        <div className="flex items-center gap-2">
          <div
            className="inline-flex overflow-hidden rounded-[3px] border"
            style={{ borderColor: "var(--border)" }}
          >
            <button
              type="button"
              onClick={() => setCompare(false)}
              className={`inline-flex items-center gap-1 px-2 py-0.5 text-[11px] ${
                !compare
                  ? "bg-[var(--ink)] text-[var(--canvas)]"
                  : "text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)]"
              }`}
            >
              <Square size={11} />
              <span>single</span>
            </button>
            <button
              type="button"
              onClick={() => setCompare(true)}
              className={`inline-flex items-center gap-1 px-2 py-0.5 text-[11px] ${
                compare
                  ? "bg-[var(--ink)] text-[var(--canvas)]"
                  : "text-[var(--ink-secondary)] hover:bg-[var(--surface-hover)]"
              }`}
            >
              <Columns size={11} />
              <span>compare</span>
            </button>
          </div>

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
            <span>{sheetMode ? "video" : "contact sheets"}</span>
          </button>
        </div>

        {/* Shared synchronized play + timeline scrubber when in video mode */}
        {!sheetMode && hasVideo && (
          <div className="flex flex-1 items-center gap-2.5 max-w-[440px]">
            <button
              type="button"
              onClick={togglePlayAll}
              className="inline-flex shrink-0 items-center gap-1 rounded-[3px] border px-2 py-0.5 text-[11px] text-[var(--ink)] hover:bg-[var(--surface-hover)]"
              style={{ borderColor: "var(--border)" }}
            >
              {playing ? <Pause size={12} /> : <Play size={12} />}
              <span>{playing ? "pause" : compare ? "sync play" : "play"}</span>
            </button>

            <Slider
              value={currentTime}
              min={0}
              max={Math.max(duration, 0.1)}
              step={0.05}
              onValueChange={(v) => seekAll(typeof v === "number" ? v : (v[0] ?? 0))}
              className="flex-1"
            >
              <SliderControl className="relative flex h-5 w-full cursor-pointer items-center touch-none">
                <SliderTrack className="relative h-1 w-full rounded-full bg-[var(--border)]">
                  <SliderIndicator className="absolute h-full rounded-full bg-[var(--accent)]" />
                  <SliderThumb
                    aria-label="Synchronized video scrubber"
                    className="block h-3 w-3 rounded-full border bg-[var(--surface)]"
                    style={{ borderColor: "var(--ink)" }}
                  />
                </SliderTrack>
              </SliderControl>
            </Slider>

            <span className="shrink-0 font-mono-num text-[11px] text-[var(--ink-muted)]">
              {formatTime(currentTime)} / {formatTime(duration)}
            </span>
          </div>
        )}
      </div>

      {/* Clean 1-up or 2-up stage with inline per-slot selectors */}
      <div className="flex-1 overflow-y-auto p-3">
        <div className={`grid gap-3 ${compare ? "grid-cols-1 lg:grid-cols-2" : "grid-cols-1"}`}>
          {slots.map((slot, idx) => {
            const selectedMeta = slot.items.find((m) => m.relpath === slot.art)
            const isVideo = /\.(mp4|webm|mov)$/i.test(slot.art)
            const src =
              slot.runId && slot.art ? api.artifactUrl(slot.runId, slot.art, isVideo && sheetMode) : ""

            return (
              <figure
                key={slot.label}
                className="flex flex-col overflow-hidden rounded-[3px] border bg-[var(--surface)]"
                style={{ borderColor: "var(--border)" }}
              >
                {/* Inline slot header: Run selector + Artifact selector right on the frame */}
                <figcaption
                  className="flex flex-wrap items-center gap-2 border-b px-2.5 py-1.5 text-[11px]"
                  style={{ borderColor: "var(--rule)" }}
                >
                  <span className="font-mono-num font-semibold text-[var(--accent)]">{slot.label}</span>
                  <select
                    aria-label={`Run for slot ${slot.label}`}
                    value={slot.runId}
                    onChange={(e) => slot.onRun(e.target.value)}
                    className="max-w-[190px] truncate rounded-[2px] border bg-[var(--canvas)] px-1.5 py-0.5 font-mono-num text-[11px] text-[var(--ink)]"
                    style={{ borderColor: "var(--border)" }}
                  >
                    {runs.map((r) => (
                      <option key={r.id} value={r.id}>
                        {r.id}
                      </option>
                    ))}
                  </select>

                  <select
                    aria-label={`Media file for slot ${slot.label}`}
                    value={slot.art}
                    onChange={(e) => slot.onArt(e.target.value)}
                    disabled={slot.items.length === 0}
                    className="min-w-[140px] flex-1 truncate rounded-[2px] border bg-[var(--canvas)] px-1.5 py-0.5 font-mono-num text-[11px] text-[var(--ink)] disabled:opacity-50"
                    style={{ borderColor: "var(--border)" }}
                  >
                    {slot.items.length === 0 ? (
                      <option value="">no videos or images</option>
                    ) : (
                      slot.items.map((m) => (
                        <option key={m.relpath} value={m.relpath}>
                          {m.relpath} ({formatBytes(m.size)})
                        </option>
                      ))
                    )}
                  </select>

                  {selectedMeta && (
                    <a
                      href={api.artifactUrl(slot.runId, slot.art, false)}
                      target="_blank"
                      rel="noreferrer"
                      className="font-mono-num text-[var(--ink-muted)] underline hover:text-[var(--ink)]"
                    >
                      raw
                    </a>
                  )}
                </figcaption>

                <div className="flex min-h-[280px] flex-1 items-center justify-center bg-black">
                  {!src ? (
                    <span className="font-mono-num text-[11px] text-[var(--ink-muted)]">
                      no videos or images on {slot.runId || "this run"}
                    </span>
                  ) : isVideo && !sheetMode ? (
                    <video
                      key={`${slot.runId}:${slot.art}`}
                      ref={slot.vref}
                      src={src}
                      controls
                      loop
                      playsInline
                      onLoadedMetadata={(e) => {
                        if (idx === 0) setDuration(e.currentTarget.duration || 0)
                      }}
                      onTimeUpdate={(e) => {
                        if (idx === 0) setCurrentTime(e.currentTarget.currentTime)
                      }}
                      className="max-h-[540px] w-full object-contain"
                    >
                      <track kind="captions" />
                    </video>
                  ) : (
                    <img src={src} alt={slot.art} className="max-h-[560px] w-full object-contain" />
                  )}
                </div>
              </figure>
            )
          })}
        </div>
      </div>
    </div>
  )
}
