import { deflateSync } from "node:zlib"
import type { RestartMarker } from "./client"

export type ChartMode = "pixel" | "blocks" | "braille" | "spark"

export const CHART_MODES: ChartMode[] = ["pixel", "blocks", "braille", "spark"]

export interface ChartPoint {
  step: number
  value: number | null
}

export interface Rgba {
  r: number
  g: number
  b: number
  a: number
}

export interface ChartPalette {
  bg: Rgba
  grid: Rgba
  line: Rgba
  fill: Rgba
  dot: Rgba
  text: Rgba
  nan: Rgba
  restart: Rgba
  border: Rgba
}

export function parseColor(input: unknown, fallback: Rgba): Rgba {
  if (typeof input === "string") {
    const hex = input.trim().replace(/^#/, "")
    if (hex.length === 6) {
      const r = Number.parseInt(hex.slice(0, 2), 16)
      const g = Number.parseInt(hex.slice(2, 4), 16)
      const b = Number.parseInt(hex.slice(4, 6), 16)
      if (!Number.isNaN(r) && !Number.isNaN(g) && !Number.isNaN(b)) {
        return { r, g, b, a: 255 }
      }
    }
  } else if (input && typeof input === "object") {
    const obj = input as Record<string, unknown>
    if (typeof obj.r === "number" && typeof obj.g === "number" && typeof obj.b === "number") {
      const scale = obj.r <= 1 && obj.g <= 1 && obj.b <= 1 ? 255 : 1
      return {
        r: Math.round(obj.r * scale),
        g: Math.round(obj.g * scale),
        b: Math.round(obj.b * scale),
        a: typeof obj.a === "number" ? Math.round((obj.a <= 1 ? obj.a * 255 : obj.a)) : 255,
      }
    }
  }
  return fallback
}

export function defaultPalette(accentInput?: unknown, bgInput?: unknown, textInput?: unknown): ChartPalette {
  const line = parseColor(accentInput, { r: 138, g: 173, b: 244, a: 255 })
  const bg = parseColor(bgInput, { r: 30, g: 32, b: 48, a: 255 })
  const text = parseColor(textInput, { r: 165, g: 173, b: 203, a: 220 })
  return {
    bg,
    grid: { r: text.r, g: text.g, b: text.b, a: 34 },
    border: { r: text.r, g: text.g, b: text.b, a: 48 },
    line,
    fill: { r: line.r, g: line.g, b: line.b, a: 52 },
    dot: { r: Math.min(255, line.r + 65), g: Math.min(255, line.g + 65), b: Math.min(255, line.b + 65), a: 255 },
    text,
    nan: { r: 245, g: 95, b: 105, a: 235 },
    restart: { r: 245, g: 190, b: 85, a: 175 },
  }
}

export function formatNum(v: number | null | undefined): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "NaN"
  const abs = Math.abs(v)
  if (abs >= 1e6) return `${(v / 1e6).toFixed(1)}M`
  if (abs >= 1e3) return `${(v / 1e3).toFixed(1)}k`
  if (abs >= 100) return v.toFixed(1)
  if (abs >= 1) return v.toFixed(2)
  if (abs >= 0.01 || abs === 0) return v.toFixed(3)
  return v.toExponential(1)
}

export function toPoints(pairs: Array<[number | null, number | null]> | undefined): ChartPoint[] {
  if (!pairs) return []
  return pairs
    .filter((p) => p[0] !== null && Number.isFinite(p[0]))
    .map((p) => ({
      step: p[0] as number,
      value: p[1] !== null && Number.isFinite(p[1]) ? (p[1] as number) : null,
    }))
}

function computeBounds(pts: ChartPoint[]): { minX: number; maxX: number; minY: number; maxY: number; hasFinite: boolean } {
  let minX = Infinity
  let maxX = -Infinity
  let minY = Infinity
  let maxY = -Infinity
  for (const p of pts) {
    if (p.step < minX) minX = p.step
    if (p.step > maxX) maxX = p.step
    if (p.value !== null) {
      if (p.value < minY) minY = p.value
      if (p.value > maxY) maxY = p.value
    }
  }
  const hasFinite = Number.isFinite(minY) && Number.isFinite(maxY)
  if (!hasFinite) {
    minY = 0
    maxY = 1
  } else if (Math.abs(maxY - minY) < 1e-12) {
    const pad = Math.abs(minY) > 1e-6 ? Math.abs(minY) * 0.1 : 0.5
    minY -= pad
    maxY += pad
  }
  if (!Number.isFinite(minX) || !Number.isFinite(maxX) || maxX <= minX) {
    minX = 0
    maxX = Math.max(1, pts.length - 1)
  }
  return { minX, maxX, minY, maxY, hasFinite }
}

// ---- Mode 1 & 2: High-DPI Antialiased RGBA PNG (Kitty graphics / Sixel / Blocks via OpenTUI <image>)

const FONT_3X5: Record<string, string[]> = {
  "0": ["111", "101", "101", "101", "111"],
  "1": ["010", "110", "010", "010", "111"],
  "2": ["111", "001", "111", "100", "111"],
  "3": ["111", "001", "111", "001", "111"],
  "4": ["101", "101", "111", "001", "001"],
  "5": ["111", "100", "111", "001", "111"],
  "6": ["111", "100", "111", "101", "111"],
  "7": ["111", "001", "010", "010", "010"],
  "8": ["111", "101", "111", "101", "111"],
  "9": ["111", "101", "111", "001", "111"],
  ".": ["000", "000", "000", "000", "010"],
  "-": ["000", "000", "111", "000", "000"],
  "+": ["000", "010", "111", "010", "000"],
  "e": ["000", "111", "111", "100", "111"],
  "k": ["100", "101", "110", "101", "101"],
  "M": ["101", "111", "111", "101", "101"],
  "N": ["101", "111", "111", "111", "101"],
  "a": ["000", "111", "101", "111", "101"],
  " ": ["000", "000", "000", "000", "000"],
}

export interface RenderPngOptions {
  showLabels?: boolean
}

export function renderChartPng(
  points: ChartPoint[],
  width: number,
  height: number,
  palette: ChartPalette,
  restarts: RestartMarker[] = [],
  options: RenderPngOptions = {},
): Uint8Array {
  const showLabels = options.showLabels ?? false
  const w = Math.max(64, Math.floor(width))
  const h = Math.max(40, Math.floor(height))
  const buf = new Uint8Array(w * h * 4)

  // Fill background
  for (let i = 0; i < w * h; i++) {
    buf[i * 4] = palette.bg.r
    buf[i * 4 + 1] = palette.bg.g
    buf[i * 4 + 2] = palette.bg.b
    buf[i * 4 + 3] = palette.bg.a
  }

  const blend = (x: number, y: number, c: Rgba, alphaScale = 1) => {
    const ix = Math.floor(x)
    const iy = Math.floor(y)
    if (ix < 0 || ix >= w || iy < 0 || iy >= h) return
    const sa = (c.a / 255) * Math.max(0, Math.min(1, alphaScale))
    if (sa <= 0) return
    const idx = (iy * w + ix) * 4
    const da = buf[idx + 3] / 255
    const outA = sa + da * (1 - sa)
    if (outA <= 0) return
    buf[idx] = Math.round((c.r * sa + buf[idx] * da * (1 - sa)) / outA)
    buf[idx + 1] = Math.round((c.g * sa + buf[idx + 1] * da * (1 - sa)) / outA)
    buf[idx + 2] = Math.round((c.b * sa + buf[idx + 2] * da * (1 - sa)) / outA)
    buf[idx + 3] = Math.round(outA * 255)
  }

  // Subtle 1px frame
  for (let x = 0; x < w; x++) {
    blend(x, 0, palette.border)
    blend(x, h - 1, palette.border)
  }
  for (let y = 0; y < h; y++) {
    blend(0, y, palette.border)
    blend(w - 1, y, palette.border)
  }

  const padL = 10
  const padR = 12
  const padT = showLabels ? 20 : 12
  const padB = showLabels ? 18 : 12
  const plotW = Math.max(10, w - padL - padR)
  const plotH = Math.max(10, h - padT - padB)

  // Subtle dashed horizontal gridlines (top, mid, bottom)
  for (const frac of [0, 0.5, 1]) {
    const gy = Math.round(padT + frac * plotH)
    for (let x = padL; x < w - padR; x += 6) {
      blend(x, gy, palette.grid)
      blend(x + 1, gy, palette.grid)
    }
  }

  if (points.length === 0) {
    return encodePng(w, h, buf)
  }

  const { minX, maxX, minY, maxY, hasFinite } = computeBounds(points)
  const mapX = (s: number) => padL + ((s - minX) / (maxX - minX)) * (plotW - 1)
  const mapY = (v: number) => padT + (1 - (v - minY) / (maxY - minY)) * (plotH - 1)

  // Faint solid zero-reference line when series spans negative and positive values
  if (hasFinite && minY < 0 && maxY > 0) {
    const zy = Math.round(mapY(0))
    for (let x = padL; x < w - padR; x++) {
      blend(x, zy, palette.text, 0.25)
    }
  }

  // Vertical amber markers at restart boundaries
  for (const rs of restarts) {
    if (rs.next_step >= minX && rs.next_step <= maxX) {
      const rx = Math.round(mapX(rs.next_step))
      for (let y = padT; y <= padT + plotH; y += 4) {
        blend(rx, y, palette.restart)
      }
    }
  }

  // Crisp 2.5px Xiaolin Wu antialiased polyline
  const drawAaLine = (x0: number, y0: number, x1: number, y1: number, c: Rgba) => {
    const steep = Math.abs(y1 - y0) > Math.abs(x1 - x0)
    let ax = x0
    let ay = y0
    let bx = x1
    let by = y1
    if (steep) {
      ;[ax, ay] = [ay, ax]
      ;[bx, by] = [by, bx]
    }
    if (ax > bx) {
      ;[ax, bx] = [bx, ax]
      ;[ay, by] = [by, ay]
    }
    const dx = bx - ax
    const dy = by - ay
    const grad = dx === 0 ? 1 : dy / dx

    const plot = (px: number, py: number, alpha: number) => {
      if (steep) {
        blend(py - 1, px, c, alpha * 0.45)
        blend(py, px, c, alpha)
        blend(py + 1, px, c, alpha * 0.75)
      } else {
        blend(px, py - 1, c, alpha * 0.45)
        blend(px, py, c, alpha)
        blend(px, py + 1, c, alpha * 0.75)
      }
    }

    const xEnd = Math.round(ax)
    let intery = ay + grad * (xEnd - ax)
    const xEnd2 = Math.round(bx)
    for (let x = xEnd; x <= xEnd2; x++) {
      const fy = Math.floor(intery)
      const frac = intery - fy
      plot(x, fy, 1 - frac)
      plot(x, fy + 1, frac)
      intery += grad
    }
  }

  if (hasFinite) {
    let prev: { x: number; y: number } | null = null
    let lastValid: { x: number; y: number; v: number } | null = null
    const baseY = padT + plotH - 1
    const colTop = new Float32Array(w).fill(Number.POSITIVE_INFINITY)
    const segments: Array<[number, number, number, number]> = []

    for (const p of points) {
      const px = mapX(p.step)
      if (p.value === null) {
        const ix = Math.round(px)
        for (let y = padT; y <= baseY; y += 2) {
          blend(ix, y, palette.nan, 0.85)
        }
        prev = null
        continue
      }
      const py = mapY(p.value)
      if (prev) {
        const x0 = Math.max(padL, Math.floor(Math.min(prev.x, px)))
        const x1 = Math.min(w - padR - 1, Math.ceil(Math.max(prev.x, px)))
        const spanX = Math.max(1e-6, px - prev.x)
        for (let x = x0; x <= x1; x++) {
          const t = Math.max(0, Math.min(1, (x - prev.x) / spanX))
          const topY = prev.y + t * (py - prev.y)
          if (topY < colTop[x]) colTop[x] = topY
        }
        segments.push([prev.x, prev.y, px, py])
      }
      prev = { x: px, y: py }
      lastValid = { x: px, y: py, v: p.value }
    }

    // Single-pass smooth vertical gradient fill (zero overlapping column stripes)
    for (let x = padL; x < w - padR; x++) {
      if (!Number.isFinite(colTop[x])) continue
      const topY = Math.round(colTop[x])
      const spanY = Math.max(1, baseY - topY + 8)
      for (let y = topY + 1; y <= baseY; y++) {
        const fade = 1 - (y - topY) / spanY
        blend(x, y, palette.fill, fade * fade)
      }
    }

    // Antialiased polyline drawn crisply on top of the gradient fill
    for (const [x0, y0, x1, y1] of segments) {
      drawAaLine(x0, y0, x1, y1, palette.line)
    }

    // Highlight latest point with a crisp dot
    if (lastValid) {
      const r = w >= 500 ? 4.2 : 3.2
      for (let dy = -5; dy <= 5; dy++) {
        for (let dx = -5; dx <= 5; dx++) {
          const d = Math.hypot(dx, dy)
          if (d <= r) {
            blend(lastValid.x + dx, lastValid.y + dy, palette.dot, d <= r - 1.2 ? 1 : (r - d) / 1.2)
          }
        }
      }
    }

    if (showLabels) {
      const drawText = (str: string, x0: number, y0: number, scale: number, c: Rgba) => {
        let cx = x0
        for (const ch of str) {
          const glyph = FONT_3X5[ch] ?? FONT_3X5[" "]
          for (let gy = 0; gy < 5; gy++) {
            for (let gx = 0; gx < 3; gx++) {
              if (glyph[gy][gx] === "1") {
                for (let sy = 0; sy < scale; sy++) {
                  for (let sx = 0; sx < scale; sx++) {
                    blend(cx + gx * scale + sx, y0 + gy * scale + sy, c)
                  }
                }
              }
            }
          }
          cx += 4 * scale
        }
      }

      const scale = w >= 600 ? 2 : 1
      drawText(formatNum(maxY), padL, 5, scale, palette.text)
      drawText(formatNum(minY), padL, h - 5 * scale - 4, scale, palette.text)
      if (lastValid) {
        const label = formatNum(lastValid.v)
        const labelW = label.length * 4 * scale
        drawText(label, w - padR - labelW, 5, scale, palette.dot)
      }
    }
  }

  return encodePng(w, h, buf)
}

// Minimal, zero-dependency RGBA PNG encoder (RFC 2083) using node:zlib.
const CRC_TABLE = (() => {
  const t = new Uint32Array(256)
  for (let n = 0; n < 256; n++) {
    let c = n
    for (let k = 0; k < 8; k++) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
    }
    t[n] = c >>> 0
  }
  return t
})()

function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff
  for (let i = 0; i < bytes.length; i++) {
    c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8)
  }
  return (c ^ 0xffffffff) >>> 0
}

function pngChunk(type: string, data: Uint8Array): Uint8Array {
  const out = new Uint8Array(12 + data.length)
  const view = new DataView(out.buffer)
  view.setUint32(0, data.length, false)
  for (let i = 0; i < 4; i++) out[4 + i] = type.charCodeAt(i)
  out.set(data, 8)
  const crc = crc32(out.subarray(4, 8 + data.length))
  view.setUint32(8 + data.length, crc, false)
  return out
}

function encodePng(width: number, height: number, rgba: Uint8Array): Uint8Array {
  const stride = width * 4
  const raw = new Uint8Array(height * (1 + stride))
  for (let y = 0; y < height; y++) {
    raw[y * (1 + stride)] = 0 // filter type 0 (None)
    raw.set(rgba.subarray(y * stride, (y + 1) * stride), y * (1 + stride) + 1)
  }
  const compressed = new Uint8Array(deflateSync(raw, { level: 1 }))

  const ihdr = new Uint8Array(13)
  const dv = new DataView(ihdr.buffer)
  dv.setUint32(0, width, false)
  dv.setUint32(4, height, false)
  ihdr[8] = 8 // bit depth
  ihdr[9] = 6 // RGBA
  ihdr[10] = 0
  ihdr[11] = 0
  ihdr[12] = 0

  const sig = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10])
  const cIhdr = pngChunk("IHDR", ihdr)
  const cIdat = pngChunk("IDAT", compressed)
  const cIend = pngChunk("IEND", new Uint8Array(0))

  const out = new Uint8Array(sig.length + cIhdr.length + cIdat.length + cIend.length)
  let off = 0
  for (const part of [sig, cIhdr, cIdat, cIend]) {
    out.set(part, off)
    off += part.length
  }
  return out
}

// ---- Mode 3: Multi-row Unicode Braille line chart (2x4 sub-pixels per character cell)

const BRAILLE_BITS = [
  [0x01, 0x08],
  [0x02, 0x10],
  [0x04, 0x20],
  [0x40, 0x80],
]

export function renderBrailleChart(points: ChartPoint[], cols: number, rows: number): string[] {
  const c = Math.max(8, Math.floor(cols))
  const r = Math.max(2, Math.floor(rows))
  const pxW = c * 2
  const pxH = r * 4
  const grid = new Uint8Array(c * r)

  if (points.length === 0) {
    return Array.from({ length: r }, () => "⠀".repeat(c))
  }

  const { minX, maxX, minY, maxY, hasFinite } = computeBounds(points)
  if (!hasFinite) {
    return Array.from({ length: r }, () => "⠀".repeat(c))
  }

  const setDot = (x: number, y: number) => {
    const ix = Math.max(0, Math.min(pxW - 1, Math.round(x)))
    const iy = Math.max(0, Math.min(pxH - 1, Math.round(y)))
    const cellX = ix >> 1
    const cellY = iy >> 2
    grid[cellY * c + cellX] |= BRAILLE_BITS[iy & 3][ix & 1]
  }

  const drawSeg = (x0: number, y0: number, x1: number, y1: number) => {
    const steps = Math.max(1, Math.ceil(Math.max(Math.abs(x1 - x0), Math.abs(y1 - y0))))
    for (let i = 0; i <= steps; i++) {
      const t = i / steps
      setDot(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t)
    }
  }

  let prev: { x: number; y: number } | null = null
  for (const p of points) {
    if (p.value === null) {
      prev = null
      continue
    }
    const x = ((p.step - minX) / (maxX - minX)) * (pxW - 1)
    const y = (1 - (p.value - minY) / (maxY - minY)) * (pxH - 1)
    if (prev) {
      drawSeg(prev.x, prev.y, x, y)
    } else {
      setDot(x, y)
    }
    prev = { x, y }
  }

  const lines: string[] = []
  for (let row = 0; row < r; row++) {
    let s = ""
    for (let col = 0; col < c; col++) {
      s += String.fromCharCode(0x2800 + grid[row * c + col])
    }
    lines.push(s)
  }
  return lines
}

// ---- Mode 4: Ultra-compact single-row sparkline

const SPARK_BARS = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"]

export function renderSparkline(points: ChartPoint[], width: number): string {
  const w = Math.max(4, Math.floor(width))
  if (points.length === 0) return ""
  const { minY, maxY, hasFinite } = computeBounds(points)
  if (!hasFinite) return "!".repeat(Math.min(w, points.length))

  // Resample to width buckets
  let out = ""
  for (let i = 0; i < w; i++) {
    const idx = Math.min(points.length - 1, Math.floor((i * points.length) / w))
    const v = points[idx].value
    if (v === null) {
      out += "!"
    } else {
      const norm = Math.max(0, Math.min(1, (v - minY) / (maxY - minY)))
      out += SPARK_BARS[Math.round(norm * 7)]
    }
  }
  return out
}
