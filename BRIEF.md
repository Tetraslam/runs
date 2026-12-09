# brief

## the product
`runs` web UI: an embedded, zero-config local cockpit served directly by `runsd` (`127.0.0.1:4730`) for comparing ML and RL training runs across local machines, Modal, SSH/Tailscale, S3/Tigris, and custom compute plugins. researchers and engineers come here to compare 2 to 6 runs across small-multiples curves, inspect exact config and metric deltas, play rendered videos side-by-side, query run metadata in SQL, and check live source/alert status — on desktop or from a phone over Tailscale.

## the feeling
**quiet, exact, alive.** an instrument sheet where the curves carry all the color and weight, controls sit right beside what they change, and live numbers update cleanly without chrome getting in the way.

## direction
**tufte data-ink**, grounded in laboratory instrument clarity (not a beige serif blog and not a generic dark-indigo dashboard).
- data marks (the run curves, anomaly ticks, restart lines, live status dots) carry the only real chroma; surfaces, axes, hairlines, and labels stay strictly neutral.
- small multiples with comparable scales and synchronized crosshairs replace giant decorative single-chart cards.
- controls sit inline right beside the evidence they affect (smoothing, log scale, metric filter, step zoom) — no hidden modal wizards.
- both **light** (default, crisp laboratory paper `#f8f8f5` with `#141517` ink) and **dark** (purpose-designed matte charcoal `#121316` with `#e7e8ec` ink — never inverted blue-tinted devtool slate) are first-class.

## primary sources
- **Edward Tufte, *The Visual Display of Quantitative Information* & *Tufte CSS* (`edwardtufte.github.io/tufte-css`)**: reserve color strictly for data figures; keep body ink near-black on slightly off-white paper (`#f8f8f5` / `#141517`) so contrast is crisp without glare; subordinate gridlines and axes to hairline neutrals; keep numbers and labels directly adjacent to their curves.
- **Red Blob Games (`redblobgames.com`)**: interactive controls sit directly next to the diagrams they alter, and visual encodings (run color, step axis, marker glyphs) stay consistent across every panel and view.
- **Oxide Computer (`oxide.computer`)**: technical clarity through clean hierarchy, crisp tabular monospace numerals, and honest status indicators without fake-hacker terminal costume.
- **Gwern (`gwern.net`)**: dense, scannable, information-first layout where the main evidence leads and metadata recedes quietly until needed.

## identity
- **palette (light — default)**:
  - canvas `#f8f8f5`, rail `#f2f2ee`, card surface `#ffffff`, hairline border `#e2e2dc`, subtle rule `#ecece7`
  - primary ink `#141517`, secondary ink `#52555c`, muted ink `#7b7f88`
  - accent (interactive focus / active tab / live signal): deep vermilion-rust `#c2410c` (light) / `#ea580c` (dark)
  - 6 perceptual data-series inks (used strictly for overlaid runs — never for chrome): cobalt `#1d4ed8`, vermilion `#c2410c`, forest `#15803d`, plum `#7e22ce`, ochre `#a16207`, teal `#0f766e`
  - honest severity only: emerald `#15803d` (running), amber `#b45309` (warn/restart), crimson `#dc2626` (NaN/failed/crit)
- **palette (dark — designed on purpose)**:
  - canvas `#121316`, rail `#16171b`, card surface `#191b20`, hairline border `#272a32`, subtle rule `#202229`
  - primary ink `#e7e8ec`, secondary ink `#a2a7b4`, muted ink `#6d7280`
  - series inks lifted for dark legibility: `#60a5fa`, `#fb923c`, `#4ade80`, `#c084fc`, `#facc15`, `#2dd4bf`
- **type**: Inter (`@fontsource-variable/inter`) for UI labels and prose; Commit Mono (`@fontsource/commit-mono`, `tabular-nums`) for every number, step, metric delta, SQL cell, and run ID. zero Google Fonts requests.
- **shape**: tight precision geometry (`2px`–`4px` radius), `1px` hairline borders, zero drop shadows on data cards, compact instrument density.
- **texture and shaders**: none — pure data-ink clarity; no decorative grain or glows competing with live curves.
- **motion**: fast, deliberate transitions (`140ms cubic-bezier(0.2, 0, 0, 1)` for hover/tab/filter states; `200ms` for rail/drawer collapse); zero bounce; `prefers-reduced-motion` respected.
- **voice**: direct, lowercase, technical — says exact counts, steps, timestamps, and errors with zero filler ("15 runs · 1 live", "synced 12s ago", "no config differences").

## hierarchy
1. **Charts (default view)**: small-multiples metric grid leads immediately; left collapsible/resizable run rail (`260px`) holds run selection + source/status filters + FTS search; slim top bar (`40px`) holds view tabs, live SSE indicator, `⌘K` command trigger, sync, and theme toggle; inline chart control strip (metric filter, EMA smoothing, log scale, zoom reset) sits directly above the grid.
2. **Diff**: changed config keys table leads (identical keys hidden behind a toggle), followed by matched-step metric delta table with signed tabular deltas.
3. **Media**: run + video selector strip leads into side-by-side native HTML5 `<video>` players with synchronized play/pause and instant contact-sheet toggle.
4. **SQL**: query bar with one-click preset pills above a dense tabular result grid.
5. **Sources & Alerts**: compact source health strip (status, run count, last sync, errors) above the unacked alert list with one-click ack.

## not parc
closest existing project is `parc` (warm off-white paper, ember accent, crisp minimalism). three concrete differences:
1. **laboratory neutral paper, not warm cream**: cool neutral `#f8f8f5` + `#ffffff` plot sheets with 1px precision hairlines instead of `parc`'s warm beige stepped surfaces.
2. **data-driven multi-hue curves, not single-accent social feed**: color belongs to the 6 run-overlay lines and NaN/restart markers, while UI chrome stays monochrome neutral.
3. **small-multiples instrument grid, not single-column stream**: multi-pane resizable workspace with synced Canvas2D crosshairs, tabular numeric alignment, and zero dither shaders.
