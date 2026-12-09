import { describe, expect, test } from "bun:test"
import { writeFileSync } from "node:fs"
import {
  defaultPalette,
  renderBrailleChart,
  renderChartPng,
  renderSparkline,
  toPoints,
} from "../src/chart"
import { RunsClient, sortMetrics } from "../src/client"

describe("chart renderers", () => {
  test("encodes a valid RGBA PNG with NaN and restart markers", () => {
    const pts = Array.from({ length: 120 }, (_, i) => ({
      step: i * 10,
      value: i === 60 ? null : Math.sin(i * 0.12) * 2 + i * 0.03,
    }))
    const png = renderChartPng(pts, 384, 148, defaultPalette("#82aaff"), [
      { line_no: 40, prev_step: 400, next_step: 350 },
    ])
    // Standard PNG magic header
    expect(Array.from(png.slice(0, 8))).toEqual([137, 80, 78, 71, 13, 10, 26, 10])
    const dv = new DataView(png.buffer, png.byteOffset, png.byteLength)
    expect(dv.getUint32(16, false)).toBe(384)
    expect(dv.getUint32(20, false)).toBe(148)
    expect(png.byteLength).toBeGreaterThan(500)
  })

  test("renders multi-row braille canvas and sparkline cleanly", () => {
    const pts = Array.from({ length: 60 }, (_, i) => ({ step: i, value: Math.cos(i * 0.1) }))
    const lines = renderBrailleChart(pts, 32, 6)
    expect(lines.length).toBe(6)
    expect(lines[0].length).toBe(32)
    for (const line of lines) {
      for (const ch of line) {
        const cp = ch.codePointAt(0)!
        expect(cp).toBeGreaterThanOrEqual(0x2800)
        expect(cp).toBeLessThanOrEqual(0x28ff)
      }
    }
    const spark = renderSparkline(pts, 20)
    expect(spark.length).toBe(20)
  })

  test("sorts high-signal metrics ahead of bookkeeping counters", () => {
    const sorted = sortMetrics(["decisions", "minutes", "hits_per_point", "loss", "per_second", "spread"])
    expect(sorted.indexOf("loss")).toBeLessThan(sorted.indexOf("decisions"))
    expect(sorted.indexOf("hits_per_point")).toBeLessThan(sorted.indexOf("minutes"))
    expect(sorted.indexOf("spread")).toBeLessThan(sorted.indexOf("per_second"))
  })

  test("renders real runsd mini2-clean data to a verifiable PNG preview", async () => {
    const client = new RunsClient("http://127.0.0.1:4730")
    const runs = await client.listRuns(20)
    expect(runs.length).toBeGreaterThan(0)
    const target = runs.find((r) => r.name === "mini2-clean") ?? runs[0]
    const series = await client.getSeries(target.id, ["hits_per_point"], 160)
    const pts = toPoints(series.series.hits_per_point)
    expect(pts.length).toBeGreaterThan(10)
    const png = renderChartPng(pts, 480, 180, defaultPalette("#82aaff"), series.restarts)
    writeFileSync("/tmp/opencode/runs-sidebar-preview.png", png)
    expect(png.byteLength).toBeGreaterThan(800)
  })
})
