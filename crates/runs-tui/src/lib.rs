pub mod chart;
pub mod client;

use anyhow::Result;
use chart::{
    DARK_SERIES, LIGHT_SERIES, OverlaySeries, best_matching_artifact, format_num, render_braille,
    render_overlay_png, sort_metrics,
};
use client::{NetCmd, UiMsg, spawn_worker};
use opentui::native::{ImageFit, KittyImageTransport};
use opentui::prelude::*;
use runs_core::model::{
    AlertRecord, ArtifactKind, DiffReport, RunDetail, RunRecord, RunStatus, SeriesPayload,
    SourceHealth, SseEvent,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use tokio::sync::mpsc;

const EMA_STEPS: [f64; 4] = [0.0, 0.35, 0.65, 0.85];

const ALL_TABS: [Tab; 5] = [Tab::Charts, Tab::Diff, Tab::Media, Tab::Info, Tab::Sources];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Charts,
    Diff,
    Media,
    Info,
    Sources,
}

impl Tab {
    fn step(self, delta: isize) -> Self {
        let idx = ALL_TABS.iter().position(|&t| t == self).unwrap_or(0) as isize;
        let next = (idx + delta).rem_euclid(ALL_TABS.len() as isize) as usize;
        ALL_TABS[next]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterMode {
    None,
    Runs,
    Metrics,
}

#[derive(Default)]
struct MediaSlotState {
    idx: usize,
    loaded_key: Option<String>,
    requested_key: Option<String>,
    path: Option<PathBuf>,
    bytes: Option<Vec<u8>>,
    /// Tracks whether `VideoView::open` already opened `loaded_key` so redraws don't restart playback.
    opened_video_key: Option<String>,
}

struct State {
    runs: Vec<RunRecord>,
    sources: Vec<SourceHealth>,
    alerts: Vec<AlertRecord>,
    online: bool,
    status_note: String,

    cursor: usize,
    selected: Vec<String>,
    tab: Tab,
    metric_page: usize,
    zoom_single: bool,
    ema_idx: usize,
    log_scale: bool,
    braille: bool,
    dark: bool,
    rail_visible: bool,
    help_open: bool,

    run_filter: String,
    metric_filter: String,
    filter_mode: FilterMode,

    series: HashMap<String, SeriesPayload>,
    series_version: u64,
    details: HashMap<String, RunDetail>,
    diff: Option<DiffReport>,
    diff_pair: Option<(String, String)>,

    charts_cache_key: String,
    rail_cache_key: String,

    media_compare: bool,
    media_sheet: bool,
    media_slots: [MediaSlotState; 2],
    video_playing: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            runs: Vec::new(),
            sources: Vec::new(),
            alerts: Vec::new(),
            online: true,
            status_note: String::new(),
            cursor: 0,
            selected: Vec::new(),
            tab: Tab::Charts,
            metric_page: 0,
            zoom_single: false,
            ema_idx: 0,
            log_scale: false,
            braille: false,
            dark: true,
            rail_visible: true,
            help_open: false,
            run_filter: String::new(),
            metric_filter: String::new(),
            filter_mode: FilterMode::None,
            series: HashMap::new(),
            series_version: 0,
            details: HashMap::new(),
            diff: None,
            diff_pair: None,
            charts_cache_key: String::new(),
            rail_cache_key: String::new(),
            media_compare: true,
            media_sheet: false,
            media_slots: [MediaSlotState::default(), MediaSlotState::default()],
            video_playing: true,
        }
    }
}

impl State {
    fn filtered_runs(&self) -> Vec<&RunRecord> {
        let q = self.run_filter.trim().to_ascii_lowercase();
        self.runs
            .iter()
            .filter(|r| {
                q.is_empty()
                    || r.id.to_ascii_lowercase().contains(&q)
                    || r.name.to_ascii_lowercase().contains(&q)
                    || r.source.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    fn active_run_ids(&self) -> Vec<String> {
        if !self.selected.is_empty() {
            return self.selected.clone();
        }
        let filt = self.filtered_runs();
        if let Some(r) = filt.get(self.cursor).or_else(|| filt.first()) {
            return vec![r.id.clone()];
        }
        Vec::new()
    }

    fn filtered_metrics(&self) -> Vec<String> {
        let mut names = Vec::new();
        for id in self.active_run_ids() {
            if let Some(r) = self.runs.iter().find(|x| x.id == id) {
                names.extend(r.latest_metrics.keys().cloned());
            }
            if let Some(s) = self.series.get(&id) {
                names.extend(s.series.keys().cloned());
            }
        }
        let sorted = sort_metrics(names);
        let q = self.metric_filter.trim().to_ascii_lowercase();
        if q.is_empty() {
            return sorted;
        }
        sorted
            .into_iter()
            .filter(|m| m.to_ascii_lowercase().contains(&q))
            .collect()
    }

    fn ema(&self) -> f64 {
        EMA_STEPS[self.ema_idx % EMA_STEPS.len()]
    }

    fn media_artifacts_for(&self, run_id: &str) -> Vec<(String, ArtifactKind)> {
        self.details
            .get(run_id)
            .map(|d| {
                d.artifacts
                    .iter()
                    .filter(|a| matches!(a.kind, ArtifactKind::Video | ArtifactKind::Image))
                    .map(|a| (a.relpath.clone(), a.kind))
                    .collect()
            })
            .unwrap_or_default()
    }
}

struct ChartSlot {
    card: View,
    title: Text,
    values: Text,
    image: ImageView,
    braille: Text,
}

struct MediaSlotWidgets {
    pane: View,
    header: Text,
    video: VideoView,
    image: ImageView,
    empty: Text,
}

struct Widgets {
    top_tabs: Text,
    top_right: Text,
    body: View,
    rail_box: View,
    rail_filter: Text,
    rail_scroll: ScrollBox,
    rail_rows_box: View,

    charts_pane: View,
    charts_bar: Text,
    charts_row_bot: View,
    chart_slots: Vec<ChartSlot>,

    diff_pane: View,
    diff_scroll: ScrollBox,
    diff_text: Text,

    media_pane: View,
    media_bar: Text,
    media_slots: [MediaSlotWidgets; 2],

    info_pane: View,
    info_scroll: ScrollBox,
    info_text: Text,

    sources_pane: View,
    sources_scroll: ScrollBox,
    sources_text: Text,

    help_overlay: View,
    footer: Text,
}

pub fn run_tui(daemon_url: String) -> Result<()> {
    let app =
        App::new(AppOptions::default()).map_err(|e| anyhow::anyhow!("opentui init failed: {e}"))?;
    app.set_title("runs");
    // Fast local Kitty file transport for crisp Retina chart PNGs & HD VideoView frames.
    app.set_kitty_image_transport(KittyImageTransport::File);
    let tx = spawn_worker(daemon_url, app.proxy());
    let _ = tx.send(NetCmd::RefreshAll);
    build_ui(&app, Some(tx));
    app.run()
        .map_err(|e| anyhow::anyhow!("opentui run failed: {e}"))?;
    Ok(())
}

pub fn build_ui(app: &App, net_tx: Option<mpsc::UnboundedSender<NetCmd>>) {
    let state = Rc::new(RefCell::new(State::default()));

    let theme_fg = Color::hex(0xe7e8ec);
    let theme_muted = Color::hex(0x7b8190);
    let theme_accent = Color::hex(0xea580c);

    // Top bar (1 row)
    let top_brand = Text::new(app, " runs ").bold().fg(theme_fg);
    let top_tabs = Text::new(app, "[1 charts]  2 diff  3 media  4 info  5 sources").fg(theme_fg);
    let top_right = Text::new(app, "loading...").fg(theme_muted);
    let top_bar = View::new(app)
        .row()
        .height(1)
        .justify(Justify::SpaceBetween)
        .padding_x(1)
        .child(
            &View::new(app)
                .row()
                .gap(2)
                .child(&top_brand)
                .child(&top_tabs),
        )
        .child(&top_right);

    // Left run rail (32 cols)
    let rail_filter = Text::new(app, " / filter runs").fg(theme_muted);
    let rail_rows_box = View::new(app).column().gap(0);
    let rail_scroll = ScrollBox::new(app).grow(1.0).child(&rail_rows_box);
    let rail_box = View::new(app)
        .column()
        .width(32)
        .border(BorderStyle::Single)
        .title(" runs ")
        .child(&rail_filter)
        .child(&rail_scroll);

    // Charts pane: 2x2 small-multiples grid of crisp 1:1 Retina Kitty ImageViews + Braille toggle
    let charts_bar = Text::new(app, "space overlay · h/l metrics · z zoom").fg(theme_muted);
    let mut chart_slots = Vec::with_capacity(4);
    for _ in 0..4 {
        let title = Text::new(app, "").bold().fg(theme_fg);
        let values = Text::new(app, "").fg(theme_muted);
        let header = View::new(app)
            .row()
            .height(1)
            .justify(Justify::SpaceBetween)
            .child(&title)
            .child(&values);
        let image = ImageView::new(app).fit(ImageFit::Fill).grow(1.0);
        let braille = Text::new(app, "").fg(theme_accent).visible(false);
        let card = View::new(app)
            .column()
            .grow(1.0)
            .border(BorderStyle::Single)
            .padding_x(1)
            .child(&header)
            .child(&image)
            .child(&braille);
        chart_slots.push(ChartSlot {
            card,
            title,
            values,
            image,
            braille,
        });
    }
    let row_top = View::new(app)
        .row()
        .grow(1.0)
        .gap(1)
        .child(&chart_slots[0].card)
        .child(&chart_slots[1].card);
    let row_bot = View::new(app)
        .row()
        .grow(1.0)
        .gap(1)
        .child(&chart_slots[2].card)
        .child(&chart_slots[3].card);
    let charts_pane = View::new(app)
        .column()
        .grow(1.0)
        .gap(1)
        .child(&charts_bar)
        .child(&row_top)
        .child(&row_bot);

    // Diff pane
    let diff_text =
        Text::new(app, "select 2 runs with Space to diff configs and metrics").fg(theme_fg);
    let diff_scroll = ScrollBox::new(app).grow(1.0).child(&diff_text);
    let diff_pane = View::new(app)
        .column()
        .grow(1.0)
        .border(BorderStyle::Single)
        .title(" diff (J/K scroll) ")
        .padding(1)
        .visible(false)
        .child(&diff_scroll);

    // Media pane: first-principles Single | Side-by-Side Compare with auto-paired Slot A + Slot B
    let media_bar = Text::new(app, "media").fg(theme_muted);
    let make_media_slot = |label: &str| {
        let header = Text::new(app, label).bold().fg(theme_fg);
        let video = VideoView::new(app)
            .fit(ImageFit::Contain)
            .grow(1.0)
            .looping(true)
            .autoplay(true)
            .muted(true)
            .visible(false);
        let image = ImageView::new(app)
            .fit(ImageFit::Contain)
            .grow(1.0)
            .visible(false);
        let empty = Text::new(app, "no media on this run").fg(theme_muted);
        let pane = View::new(app)
            .column()
            .grow(1.0)
            .border(BorderStyle::Single)
            .padding_x(1)
            .gap(0)
            .child(&header)
            .child(&video)
            .child(&image)
            .child(&empty);
        MediaSlotWidgets {
            pane,
            header,
            video,
            image,
            empty,
        }
    };
    let slot_a = make_media_slot("slot A");
    let slot_b = make_media_slot("slot B");
    let media_row = View::new(app)
        .row()
        .grow(1.0)
        .gap(1)
        .child(&slot_a.pane)
        .child(&slot_b.pane);
    let media_pane = View::new(app)
        .column()
        .grow(1.0)
        .gap(1)
        .visible(false)
        .child(&media_bar)
        .child(&media_row);

    // Info / Config pane
    let info_text = Text::new(app, "loading run details...").fg(theme_fg);
    let info_scroll = ScrollBox::new(app).grow(1.0).child(&info_text);
    let info_pane = View::new(app)
        .column()
        .grow(1.0)
        .border(BorderStyle::Single)
        .title(" info & config (J/K scroll) ")
        .padding(1)
        .visible(false)
        .child(&info_scroll);

    // Sources & Alerts pane
    let sources_text = Text::new(app, "loading sources & alerts...").fg(theme_fg);
    let sources_scroll = ScrollBox::new(app).grow(1.0).child(&sources_text);
    let sources_pane = View::new(app)
        .column()
        .grow(1.0)
        .border(BorderStyle::Single)
        .title(" sources & alerts (S sync · a ack) ")
        .padding(1)
        .visible(false)
        .child(&sources_scroll);

    let main_col = View::new(app)
        .column()
        .grow(1.0)
        .child(&charts_pane)
        .child(&diff_pane)
        .child(&media_pane)
        .child(&info_pane)
        .child(&sources_pane);

    let body = View::new(app)
        .row()
        .grow(1.0)
        .child(&rail_box)
        .child(&main_col);

    let footer = Text::new(
        app,
        " tab/shift+tab views · j/k run · space overlay · o solo · h/l metrics · v compare · c sheets · ? help · q quit",
    )
    .fg(theme_muted);

    // Shortcuts overlay (replaces body cleanly when `?` is open)
    let help_body = Text::new(
        app,
        concat!(
            "Tab / Shift+Tab  next / previous view\n",
            "1 .. 5           jump to charts / diff / media / info / sources\n",
            "j / k (or ↑/↓)   move run cursor in left rail\n",
            "J / K            scroll active detail pane (diff / info / sources)\n",
            "space            toggle run overlay (up to 6) · or sync play/pause on Media\n",
            "o / Enter        solo highlighted run\n",
            "h / l (or ←/→)   previous / next metric page\n",
            "e / L / m / z    EMA smooth · log Y · pixel/braille · 1-chart zoom\n",
            "v / c            Media: single/compare · live VideoView / contact sheet\n",
            "n / p  ·  N / P  Media: next/prev video in Slot A · next/prev in Slot B\n",
            "/  /  f          filter runs / filter metrics (Enter or Esc when done)\n",
            "[ / S / a / t    toggle rail · sync all · ack alert · dark/light theme\n",
            "? / Esc / q      toggle help · close help · quit",
        ),
    )
    .fg(theme_fg);
    let help_overlay = View::new(app)
        .column()
        .grow(1.0)
        .justify(Justify::Center)
        .align_items(Align::Center)
        .visible(false)
        .child(
            &View::new(app)
                .column()
                .border(BorderStyle::Rounded)
                .title(" runs tui · shortcuts (esc or ? to close) ")
                .padding(1)
                .width(78)
                .child(&help_body),
        );

    app.root()
        .add(&top_bar)
        .add(&body)
        .add(&help_overlay)
        .add(&footer);

    let widgets = Rc::new(Widgets {
        top_tabs,
        top_right,
        body,
        rail_box,
        rail_filter,
        rail_scroll,
        rail_rows_box,
        charts_pane,
        charts_bar,
        charts_row_bot: row_bot,
        chart_slots,
        diff_pane,
        diff_scroll,
        diff_text,
        media_pane,
        media_bar,
        media_slots: [slot_a, slot_b],
        info_pane,
        info_scroll,
        info_text,
        sources_pane,
        sources_scroll,
        sources_text,
        help_overlay,
        footer,
    });

    let app_handle = app.clone();
    let render_all = {
        let state = state.clone();
        let w = widgets.clone();
        let tx = net_tx.clone();
        Rc::new(move || {
            redraw(&app_handle, &state, &w, tx.as_ref());
        })
    };

    // Re-render charts at crisp 1:1 physical pixels whenever terminal layout or size changes.
    {
        let state = state.clone();
        let render = render_all.clone();
        let last_dims = Rc::new(RefCell::new((0u32, 0u32)));
        app.on_layout_changed(move |_cx, w, h| {
            let mut prev = last_dims.borrow_mut();
            if *prev != (w, h) {
                *prev = (w, h);
                if state.borrow().tab == Tab::Charts {
                    render();
                }
            }
        });
    }

    // Handle async messages arriving from the worker thread (and tests).
    {
        let state = state.clone();
        let render = render_all.clone();
        let tx = net_tx.clone();
        app.on_message(move |_cx, msg: &UiMsg| {
            {
                let mut st = state.borrow_mut();
                match msg.clone() {
                    UiMsg::Snapshot {
                        runs,
                        sources,
                        alerts,
                        online,
                    } => {
                        st.runs = runs;
                        st.sources = sources;
                        st.alerts = alerts;
                        st.online = online;
                        if st.selected.is_empty() && !st.runs.is_empty() {
                            let initial: Vec<String> = st
                                .runs
                                .iter()
                                .filter(|r| r.status == RunStatus::Running)
                                .take(2)
                                .map(|r| r.id.clone())
                                .collect();
                            st.selected = if initial.is_empty() {
                                st.runs.iter().take(2).map(|r| r.id.clone()).collect()
                            } else {
                                initial
                            };
                        }
                    }
                    UiMsg::Series(payload) => {
                        st.series.insert(payload.run_id.clone(), payload);
                        st.series_version = st.series_version.wrapping_add(1);
                    }
                    UiMsg::Detail(detail) => {
                        st.details.insert(detail.run.id.clone(), *detail);
                    }
                    UiMsg::Diff(rep) => {
                        st.diff = Some(rep);
                    }
                    UiMsg::MediaReady {
                        slot,
                        run_id,
                        relpath,
                        sheet,
                        cached_path,
                        bytes,
                    } => {
                        if let Some(ms) = st.media_slots.get_mut(slot) {
                            ms.loaded_key = Some(format!("{run_id}:{relpath}:{sheet}"));
                            ms.path = cached_path;
                            ms.bytes = Some(bytes);
                        }
                    }
                    UiMsg::StatusNote(note) => {
                        st.status_note = note;
                    }
                    UiMsg::Sse(ev) => match ev {
                        SseEvent::SourceSynced { .. } | SseEvent::RunUpdated { .. } => {
                            if let Some(t) = &tx {
                                let _ = t.send(NetCmd::RefreshAll);
                            }
                        }
                        SseEvent::MetricsAppended { run_id, .. } => {
                            if let Some(t) = &tx {
                                let _ = t.send(NetCmd::RefreshAll);
                                if st.active_run_ids().contains(&run_id) {
                                    let _ = t.send(NetCmd::FetchSeries(run_id));
                                }
                            }
                        }
                        SseEvent::AlertFired { alert } => {
                            st.status_note = format!("ALERT {}: {}", alert.run_id, alert.message);
                            st.alerts.insert(0, alert);
                        }
                    },
                }
            }
            render();
        });
    }

    // Use `on_key_capture` so focused ScrollBoxes never steal `Tab`, `Shift+Tab`, `j`, or `k`
    // (including after switching Ghostty tabs or clicking anywhere in the UI).
    {
        let state = state.clone();
        let render = render_all.clone();
        let tx = net_tx.clone();
        let w = widgets.clone();
        app.on_key_capture(move |cx, key| {
            let mut st = state.borrow_mut();

            // Typing inside `/` (run filter) or `f` (metric filter)
            if st.filter_mode != FilterMode::None {
                cx.stop_propagation();
                cx.prevent_default();
                if key.matches("escape") || key.matches("enter") {
                    st.filter_mode = FilterMode::None;
                } else if key.matches("backspace") {
                    match st.filter_mode {
                        FilterMode::Runs => {
                            st.run_filter.pop();
                            st.cursor = 0;
                        }
                        FilterMode::Metrics => {
                            st.metric_filter.pop();
                            st.metric_page = 0;
                        }
                        FilterMode::None => {}
                    }
                } else if let KeyCode::Char(ch) = key.code
                    && !ch.is_control()
                {
                    match st.filter_mode {
                        FilterMode::Runs => {
                            st.run_filter.push(ch);
                            st.cursor = 0;
                        }
                        FilterMode::Metrics => {
                            st.metric_filter.push(ch);
                            st.metric_page = 0;
                        }
                        FilterMode::None => {}
                    }
                }
                drop(st);
                render();
                return;
            }

            if key.matches("q") {
                cx.stop_propagation();
                cx.quit();
                return;
            }
            if key.matches("escape") {
                if st.help_open {
                    st.help_open = false;
                    cx.stop_propagation();
                    drop(st);
                    render();
                }
                return;
            }
            if key.matches("?") {
                st.help_open = !st.help_open;
                cx.stop_propagation();
                drop(st);
                render();
                return;
            }
            if st.help_open {
                cx.stop_propagation();
                return;
            }

            let mut handled = true;
            if key.matches("tab") {
                st.tab = st.tab.step(1);
            } else if key.matches("shift+tab") || key.matches("backtab") {
                st.tab = st.tab.step(-1);
            } else if key.matches("1") {
                st.tab = Tab::Charts;
            } else if key.matches("2") {
                st.tab = Tab::Diff;
            } else if key.matches("3") {
                st.tab = Tab::Media;
            } else if key.matches("4") {
                st.tab = Tab::Info;
            } else if key.matches("5") {
                st.tab = Tab::Sources;
            } else if key.matches("j") || key.matches("down") {
                let len = st.filtered_runs().len();
                if len > 0 {
                    st.cursor = (st.cursor + 1) % len;
                }
            } else if key.matches("k") || key.matches("up") {
                let len = st.filtered_runs().len();
                if len > 0 {
                    st.cursor = (st.cursor + len - 1) % len;
                }
            } else if key.matches("J") {
                let scroll = match st.tab {
                    Tab::Diff => Some(&w.diff_scroll),
                    Tab::Info => Some(&w.info_scroll),
                    Tab::Sources => Some(&w.sources_scroll),
                    _ => None,
                };
                if let Some(sb) = scroll {
                    sb.perform(ScrollAction::Down);
                }
            } else if key.matches("K") {
                let scroll = match st.tab {
                    Tab::Diff => Some(&w.diff_scroll),
                    Tab::Info => Some(&w.info_scroll),
                    Tab::Sources => Some(&w.sources_scroll),
                    _ => None,
                };
                if let Some(sb) = scroll {
                    sb.perform(ScrollAction::Up);
                }
            } else if key.matches("space") {
                if st.tab == Tab::Media && !st.media_sheet {
                    st.video_playing = !st.video_playing;
                    for sw in &w.media_slots {
                        if st.video_playing {
                            sw.video.play();
                        } else {
                            sw.video.pause();
                        }
                    }
                } else if let Some(id) = st.filtered_runs().get(st.cursor).map(|r| r.id.clone()) {
                    if let Some(pos) = st.selected.iter().position(|x| x == &id) {
                        if st.selected.len() > 1 {
                            st.selected.remove(pos);
                        }
                    } else {
                        if st.selected.len() >= 6 {
                            st.selected.remove(0);
                        }
                        st.selected.push(id);
                    }
                    st.diff = None;
                    st.diff_pair = None;
                    for ms in &mut st.media_slots {
                        ms.requested_key = None;
                    }
                }
            } else if key.matches("o") || key.matches("enter") {
                if let Some(id) = st.filtered_runs().get(st.cursor).map(|r| r.id.clone()) {
                    st.selected = vec![id];
                    for ms in &mut st.media_slots {
                        ms.idx = 0;
                        ms.requested_key = None;
                        ms.loaded_key = None;
                        ms.opened_video_key = None;
                    }
                }
            } else if key.matches("l") || key.matches("right") {
                let total = st.filtered_metrics().len();
                let per_page = if st.zoom_single { 1 } else { 4 };
                if total > 0 {
                    let pages = total.div_ceil(per_page);
                    st.metric_page = (st.metric_page + 1) % pages;
                }
            } else if key.matches("h") || key.matches("left") {
                let total = st.filtered_metrics().len();
                let per_page = if st.zoom_single { 1 } else { 4 };
                if total > 0 {
                    let pages = total.div_ceil(per_page);
                    st.metric_page = (st.metric_page + pages - 1) % pages;
                }
            } else if key.matches("e") {
                st.ema_idx = (st.ema_idx + 1) % EMA_STEPS.len();
            } else if key.matches("L") {
                st.log_scale = !st.log_scale;
            } else if key.matches("m") {
                st.braille = !st.braille;
            } else if key.matches("z") {
                st.zoom_single = !st.zoom_single;
                st.metric_page = 0;
            } else if key.matches("[") {
                st.rail_visible = !st.rail_visible;
            } else if key.matches("/") {
                st.rail_visible = true;
                st.filter_mode = FilterMode::Runs;
            } else if key.matches("f") {
                st.tab = Tab::Charts;
                st.filter_mode = FilterMode::Metrics;
            } else if key.matches("t") {
                st.dark = !st.dark;
                cx.app().set_theme(if st.dark {
                    Theme::dark()
                } else {
                    Theme::light()
                });
            } else if key.matches("S") {
                if let Some(t) = &tx {
                    let _ = t.send(NetCmd::SyncAll);
                }
            } else if key.matches("v") && st.tab == Tab::Media {
                st.media_compare = !st.media_compare;
            } else if key.matches("n") && st.tab == Tab::Media {
                st.media_slots[0].idx = st.media_slots[0].idx.saturating_add(1);
                st.media_slots[0].requested_key = None;
                // Auto-pair Slot B to match Slot A's new artifact suffix.
                let active = st.active_run_ids();
                if let (Some(id_a), Some(id_b)) = (active.first(), active.get(1)) {
                    let arts_a = st.media_artifacts_for(id_a);
                    let arts_b = st.media_artifacts_for(id_b);
                    if !arts_a.is_empty() && !arts_b.is_empty() {
                        let target = &arts_a[st.media_slots[0].idx % arts_a.len()].0;
                        let cand_names: Vec<String> = arts_b.iter().map(|a| a.0.clone()).collect();
                        st.media_slots[1].idx = best_matching_artifact(target, &cand_names);
                        st.media_slots[1].requested_key = None;
                    }
                }
            } else if key.matches("p") && st.tab == Tab::Media {
                st.media_slots[0].idx = st.media_slots[0].idx.saturating_sub(1);
                st.media_slots[0].requested_key = None;
            } else if key.matches("N") && st.tab == Tab::Media {
                st.media_slots[1].idx = st.media_slots[1].idx.saturating_add(1);
                st.media_slots[1].requested_key = None;
            } else if key.matches("P") && st.tab == Tab::Media {
                st.media_slots[1].idx = st.media_slots[1].idx.saturating_sub(1);
                st.media_slots[1].requested_key = None;
            } else if key.matches("c") && st.tab == Tab::Media {
                st.media_sheet = !st.media_sheet;
                for ms in &mut st.media_slots {
                    ms.requested_key = None;
                    ms.opened_video_key = None;
                }
            } else if key.matches("a") && st.tab == Tab::Sources {
                if let Some(open) = st.alerts.iter_mut().find(|a| !a.acked) {
                    open.acked = true;
                    let id = open.id;
                    if let Some(t) = &tx {
                        let _ = t.send(NetCmd::AckAlert(id));
                    }
                }
            } else {
                handled = false;
            }

            if handled {
                cx.stop_propagation();
                cx.prevent_default();
                drop(st);
                render();
            }
        });
    }

    render_all();
}

/// Compute exact 1:1 physical device-pixel dimensions for an `ImageView` slot using the terminal's
/// reported Kitty pixel resolution so charts render Retina-sharp with zero upscaling blur.
fn chart_pixel_size(app: &App, img: &ImageView, zoom_single: bool) -> (usize, usize) {
    let (term_cols, term_rows) = app.size();
    let tc = u32::from(term_cols);
    let tr = u32::from(term_rows);
    let (res_w, res_h) = app
        .session()
        .resolution()
        .unwrap_or((tc.max(80) * 16, tr.max(24) * 32));
    let cell_w = (res_w as f64 / tc.max(1) as f64).clamp(10.0, 48.0);
    let cell_h = (res_h as f64 / tr.max(1) as f64).clamp(18.0, 96.0);

    let r = img.rect();
    let (w, h) = if r.width >= 10.0 && r.height >= 4.0 {
        (
            (r.width as f64 * cell_w).round() as usize,
            (r.height as f64 * cell_h).round() as usize,
        )
    } else if zoom_single {
        (1600, 720)
    } else {
        (960, 420)
    };
    (w.clamp(320, 2400), h.clamp(160, 1400))
}

fn redraw(
    app: &App,
    state_rc: &Rc<RefCell<State>>,
    w: &Widgets,
    tx: Option<&mpsc::UnboundedSender<NetCmd>>,
) {
    let mut st = state_rc.borrow_mut();

    // 1. Top bar tabs & telemetry
    let tab_label = |t: Tab, num: &str, name: &str| {
        if st.tab == t {
            format!("[{num} {name}]")
        } else {
            format!(" {num} {name} ")
        }
    };
    let open_alerts = st.alerts.iter().filter(|a| !a.acked).count();
    let src_name = if open_alerts > 0 {
        format!("sources({open_alerts})")
    } else {
        "sources".to_string()
    };
    w.top_tabs.set_text(format!(
        "{} {} {} {} {}",
        tab_label(Tab::Charts, "1", "charts"),
        tab_label(Tab::Diff, "2", "diff"),
        tab_label(Tab::Media, "3", "media"),
        tab_label(Tab::Info, "4", "info"),
        tab_label(Tab::Sources, "5", &src_name),
    ));

    let live_count = st
        .runs
        .iter()
        .filter(|r| r.status == RunStatus::Running)
        .count();
    let mode_tag = if st.braille { "brl" } else { "px" };
    let status_str = if !st.online {
        "runsd offline".to_string()
    } else {
        let mut s = format!("{} runs", st.runs.len());
        if live_count > 0 {
            s.push_str(&format!(" · {live_count} live"));
        }
        s.push_str(&format!(" · ema {:.2}", st.ema()));
        if st.log_scale {
            s.push_str(" · log");
        }
        s.push_str(&format!(" · {mode_tag} · ?"));
        s
    };
    w.top_right.set_text(status_str);

    // 2. Left run rail
    w.rail_box.visible(st.rail_visible);
    let filter_line = match st.filter_mode {
        FilterMode::Runs => format!(" / {}_", st.run_filter),
        _ if !st.run_filter.is_empty() => format!(" / {}", st.run_filter),
        _ => " / filter runs".to_string(),
    };
    w.rail_filter.set_text(filter_line);

    let filt_runs: Vec<RunRecord> = st.filtered_runs().into_iter().cloned().collect();
    if !filt_runs.is_empty() && st.cursor >= filt_runs.len() {
        st.cursor = filt_runs.len() - 1;
    }

    let rail_key = format!(
        "{}|{}|{:?}|{}|{}",
        st.cursor,
        st.dark,
        st.selected,
        st.run_filter,
        filt_runs
            .iter()
            .map(|r| format!("{}:{:?}:{}", r.id, r.last_step, r.status))
            .collect::<Vec<_>>()
            .join(",")
    );
    if st.rail_cache_key != rail_key {
        st.rail_cache_key = rail_key;
        w.rail_rows_box.clear();
        let palette = if st.dark { &DARK_SERIES } else { &LIGHT_SERIES };
        let mut focused_row: Option<Text> = None;
        for (idx, r) in filt_runs.iter().enumerate() {
            let sel_idx = st.selected.iter().position(|id| id == &r.id);
            let mark = match sel_idx {
                Some(i) => format!("[{}]", i + 1),
                None => "   ".to_string(),
            };
            let ptr = if idx == st.cursor { ">" } else { " " };
            let step_s = r
                .last_step
                .map(|v| format!("{v:.0}"))
                .unwrap_or_else(|| "—".into());
            let tag = match r.status {
                RunStatus::Running => " live",
                RunStatus::Failed => " err",
                _ => "",
            };
            let name_cut: String = r.name.chars().take(15).collect();
            let line = format!("{ptr}{mark} {name_cut:<15} {step_s:>6}{tag}");
            let row_widget = Text::new(app, line);
            if let Some(si) = sel_idx {
                let c = palette[si % palette.len()];
                row_widget.fg(Color::rgb(c.r, c.g, c.b));
            }
            if idx == st.cursor {
                row_widget.bold();
                focused_row = Some(row_widget.clone());
            }
            w.rail_rows_box.add(&row_widget);
        }
        if let Some(target) = focused_row {
            w.rail_scroll.scroll_into_view(&target);
        }
    }

    // Ensure active runs have cached series & details fetched from runsd
    let active_ids = st.active_run_ids();
    if let Some(t) = tx {
        for id in &active_ids {
            if !st.series.contains_key(id) {
                let _ = t.send(NetCmd::FetchSeries(id.clone()));
            }
            if !st.details.contains_key(id) {
                let _ = t.send(NetCmd::FetchDetail(id.clone()));
            }
        }
    }

    // 3. Toggle active pane visibility (0ms instant switch)
    w.body.visible(!st.help_open);
    w.help_overlay.visible(st.help_open);
    w.charts_pane.visible(st.tab == Tab::Charts);
    w.charts_row_bot.visible(!st.zoom_single);
    w.diff_pane.visible(st.tab == Tab::Diff);
    w.media_pane.visible(st.tab == Tab::Media);
    w.info_pane.visible(st.tab == Tab::Info);
    w.sources_pane.visible(st.tab == Tab::Sources);

    // Pause videos when leaving Media tab so CPU/GPU stays idle on other tabs.
    if st.tab != Tab::Media {
        for sw in &w.media_slots {
            sw.video.pause();
        }
    }

    // 4. Populate active tab
    match st.tab {
        Tab::Charts => {
            let metrics = st.filtered_metrics();
            let per_page = if st.zoom_single { 1 } else { 4 };
            let pages = metrics.len().max(1).div_ceil(per_page);
            if st.metric_page >= pages {
                st.metric_page = 0;
            }
            let start = st.metric_page * per_page;
            let page_metrics: Vec<String> =
                metrics.iter().skip(start).take(per_page).cloned().collect();

            let overlay_names: Vec<String> = active_ids
                .iter()
                .enumerate()
                .map(|(i, id)| format!("[{}] {}", i + 1, id))
                .collect();
            let mf = match st.filter_mode {
                FilterMode::Metrics => format!("  |  metric filter: {}_", st.metric_filter),
                _ if !st.metric_filter.is_empty() => format!("  |  filter: {}", st.metric_filter),
                _ => String::new(),
            };
            w.charts_bar.set_text(format!(
                " {}  |  page {}/{} ({} metrics){mf}",
                overlay_names.join("  "),
                st.metric_page + 1,
                pages,
                metrics.len(),
            ));

            let ema = st.ema();
            let log_scale = st.log_scale;
            let dark = st.dark;
            let braille_mode = st.braille;
            let zoom_single = st.zoom_single;

            let (pw0, ph0) = if !braille_mode {
                chart_pixel_size(app, &w.chart_slots[0].image, zoom_single)
            } else {
                (0, 0)
            };
            let charts_key = format!(
                "{:?}|{:?}|{}|{}|{}|{}|{}|{}|{}x{}",
                active_ids,
                page_metrics,
                st.series_version,
                st.ema_idx,
                log_scale,
                dark,
                braille_mode,
                zoom_single,
                pw0,
                ph0
            );
            if st.charts_cache_key != charts_key {
                st.charts_cache_key = charts_key;
                let overlays: Vec<OverlaySeries<'_>> = active_ids
                    .iter()
                    .enumerate()
                    .filter_map(|(i, id)| {
                        st.series.get(id).map(|payload| OverlaySeries {
                            color_idx: i,
                            payload,
                        })
                    })
                    .collect();

                for (i, slot) in w.chart_slots.iter().enumerate() {
                    if i >= per_page || i >= page_metrics.len() {
                        slot.card.visible(false);
                        continue;
                    }
                    slot.card.visible(true);
                    let m = &page_metrics[i];
                    slot.title.set_text(m.clone());

                    let mut vals = Vec::new();
                    for (oi, id) in active_ids.iter().enumerate() {
                        let v = st
                            .runs
                            .iter()
                            .find(|r| &r.id == id)
                            .and_then(|r| r.latest_metrics.get(m))
                            .map(|s| s.last_val);
                        vals.push(format!("[{}]{}", oi + 1, format_num(v)));
                    }
                    slot.values.set_text(vals.join(" "));

                    if braille_mode {
                        slot.image.visible(false);
                        slot.braille.visible(true);
                        let r = slot.card.rect();
                        let cols = if r.width > 6.0 {
                            (r.width - 4.0) as usize
                        } else if zoom_single {
                            76
                        } else {
                            38
                        };
                        let rows = if r.height > 4.0 {
                            (r.height - 3.0) as usize
                        } else if zoom_single {
                            18
                        } else {
                            8
                        };
                        let lines = render_braille(m, &overlays, cols, rows, ema, log_scale);
                        slot.braille.set_text(lines.join("\n"));
                    } else {
                        slot.braille.visible(false);
                        slot.image.visible(true);
                        let (pw, ph) = chart_pixel_size(app, &slot.image, zoom_single);
                        let png = render_overlay_png(m, &overlays, pw, ph, ema, log_scale, dark);
                        let _ = slot.image.load(&png);
                    }
                }
            }
        }

        Tab::Diff => {
            if active_ids.len() >= 2 {
                let pair = (active_ids[0].clone(), active_ids[1].clone());
                if st.diff_pair.as_ref() != Some(&pair) {
                    st.diff_pair = Some(pair.clone());
                    st.diff = None;
                    if let Some(t) = tx {
                        let _ = t.send(NetCmd::FetchDiff(pair.0, pair.1));
                    }
                }
                if let Some(rep) = &st.diff {
                    let mut out = format!("DIFF  A: {}   vs   B: {}\n\n", rep.run_a, rep.run_b);
                    out.push_str(&format!(
                        "CONFIG DIFFERENCES ({}):\n",
                        rep.config_diffs.len()
                    ));
                    if rep.config_diffs.is_empty() {
                        out.push_str("  (identical)\n");
                    } else {
                        for c in &rep.config_diffs {
                            let va =
                                c.a.as_ref()
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into());
                            let vb =
                                c.b.as_ref()
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into());
                            out.push_str(&format!("  {:<32}  {va}  ->  {vb}\n", c.key));
                        }
                    }
                    out.push_str(&format!("\nMETRICS ({}):\n", rep.metric_diffs.len()));
                    out.push_str(&format!(
                        "  {:<26} {:>10} {:>10} {:>10}\n",
                        "metric", "A", "B", "delta"
                    ));
                    for m in &rep.metric_diffs {
                        let d = m
                            .delta
                            .map(|v| {
                                format!("{}{}", if v > 0.0 { "+" } else { "" }, format_num(Some(v)))
                            })
                            .unwrap_or_else(|| "—".into());
                        out.push_str(&format!(
                            "  {:<26} {:>10} {:>10} {:>10}\n",
                            m.metric,
                            format_num(m.val_a),
                            format_num(m.val_b),
                            d
                        ));
                    }
                    w.diff_text.set_text(out);
                } else {
                    w.diff_text.set_text("fetching diff...");
                }
            } else {
                w.diff_text.set_text(
                    "overlay 2 runs with Space in the left rail to compare configs and metrics",
                );
            }
        }

        Tab::Media => {
            let show_compare = st.media_compare && active_ids.len() >= 2;
            let mode_s = if show_compare {
                "side-by-side compare"
            } else {
                "single"
            };
            let view_s = if st.media_sheet {
                "contact sheets"
            } else {
                "live VideoView"
            };
            w.media_bar.set_text(format!(
                " [{mode_s}] [{view_s}]  · v {} · c {} · n/p slot A · N/P slot B · space {}",
                if show_compare { "single" } else { "compare" },
                if st.media_sheet { "video" } else { "sheets" },
                if st.video_playing { "pause" } else { "play" },
            ));

            w.media_slots[0].pane.visible(true);
            w.media_slots[1].pane.visible(show_compare);

            let slot_count = if show_compare { 2 } else { 1 };
            let want_sheet = st.media_sheet;
            let playing = st.video_playing;

            for slot_i in 0..slot_count {
                let sw = &w.media_slots[slot_i];
                let Some(rid) = active_ids.get(slot_i).cloned() else {
                    sw.header.set_text("no run");
                    sw.video.visible(false);
                    sw.image.visible(false);
                    sw.empty.visible(true).set_text("select a run");
                    continue;
                };
                let arts = st.media_artifacts_for(&rid);
                if arts.is_empty() {
                    sw.header.set_text(format!("[{}] {rid}", slot_i + 1));
                    sw.video.visible(false);
                    sw.image.visible(false);
                    sw.empty
                        .visible(true)
                        .set_text("no videos or images on this run");
                    continue;
                }

                let idx = st.media_slots[slot_i].idx % arts.len();
                let (relpath, kind) = arts[idx].clone();
                let is_video = kind == ArtifactKind::Video;
                let sheet_flag = is_video && want_sheet;
                let key = format!("{rid}:{relpath}:{sheet_flag}");

                sw.header.set_text(format!(
                    "[{}] {rid} / {relpath} ({}/{})",
                    slot_i + 1,
                    idx + 1,
                    arts.len()
                ));

                if st.media_slots[slot_i].loaded_key.as_deref() != Some(key.as_str()) {
                    sw.video.visible(false);
                    sw.image.visible(false);
                    sw.empty.visible(true).set_text("fetching artifact...");
                    if st.media_slots[slot_i].requested_key.as_deref() != Some(key.as_str()) {
                        st.media_slots[slot_i].requested_key = Some(key);
                        if let Some(t) = tx {
                            let _ = t.send(NetCmd::FetchMedia {
                                slot: slot_i,
                                run_id: rid,
                                relpath,
                                sheet: sheet_flag,
                            });
                        }
                    }
                } else {
                    sw.empty.visible(false);
                    if is_video && !sheet_flag {
                        sw.image.visible(false);
                        sw.video.visible(true);
                        if st.media_slots[slot_i].opened_video_key.as_deref() != Some(key.as_str())
                            && let Some(path) = &st.media_slots[slot_i].path
                        {
                            let _ = sw.video.open(path);
                            st.media_slots[slot_i].opened_video_key = Some(key);
                        }
                        if playing {
                            sw.video.play();
                        } else {
                            sw.video.pause();
                        }
                    } else if let Some(bytes) = &st.media_slots[slot_i].bytes {
                        sw.video.pause();
                        sw.video.visible(false);
                        sw.image.visible(true);
                        let _ = sw.image.load(bytes);
                    }
                }
            }
        }

        Tab::Info => {
            if let Some(id) = active_ids.first() {
                if let Some(d) = st.details.get(id) {
                    let r = &d.run;
                    let mut out = format!(
                        "RUN      {}\nURI      {}\nSTATUS   {}\nSTEPS    {} = {:?} ({} rows, {} restarts)\n\n",
                        r.id,
                        r.uri,
                        r.status,
                        r.step_col,
                        r.last_step,
                        r.row_count,
                        r.restarts.len()
                    );
                    out.push_str(&format!("CONFIG ({} keys):\n", d.config.len()));
                    for (k, v) in &d.config {
                        out.push_str(&format!("  {k:<34} {v}\n"));
                    }
                    out.push_str(&format!("\nARTIFACTS ({}):\n", d.artifacts.len()));
                    for a in &d.artifacts {
                        out.push_str(&format!(
                            "  [{:<10}] {:<36} {:>10} B\n",
                            a.kind.as_str(),
                            a.relpath,
                            a.size
                        ));
                    }
                    w.info_text.set_text(out);
                } else {
                    w.info_text.set_text(format!("loading detail for {id}..."));
                }
            } else {
                w.info_text.set_text("no run selected");
            }
        }

        Tab::Sources => {
            let mut out = format!("SOURCES ({})  [S to sync all]:\n", st.sources.len());
            for s in &st.sources {
                out.push_str(&format!(
                    "  {:<18} {:<8} {:<6} {:>4} runs  {}\n",
                    s.name,
                    s.kind,
                    if s.ok { "ok" } else { "ERR" },
                    s.run_count,
                    s.last_error.as_deref().unwrap_or("")
                ));
            }
            out.push_str(&format!(
                "\nALERTS ({} open / {} total)  [a to ack newest]:\n",
                open_alerts,
                st.alerts.len()
            ));
            if st.alerts.is_empty() {
                out.push_str("  no alerts\n");
            } else {
                for a in &st.alerts {
                    out.push_str(&format!(
                        "  #{} [{}] {:<5} {:<24} {} ({})\n",
                        a.id,
                        if a.acked { "ack " } else { "OPEN" },
                        a.severity.as_str(),
                        a.run_id,
                        a.message,
                        a.watcher
                    ));
                }
            }
            w.sources_text.set_text(out);
        }
    }

    // 5. Footer status note
    if !st.status_note.is_empty() {
        w.footer.set_text(format!(
            " {}  |  tab/shift+tab views · j/k run · space overlay · ? help · q quit",
            st.status_note
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentui::testing::TestApp;
    use runs_core::model::MetricSummary;
    use std::collections::BTreeMap;

    #[test]
    fn headless_test_app_tab_cycling_and_jk_never_stolen() {
        let app = TestApp::new(120, 34);
        build_ui(&app, None);

        let make_run = |name: &str, step: f64| {
            let mut m = BTreeMap::new();
            m.insert(
                "hits_per_point".into(),
                MetricSummary {
                    metric: "hits_per_point".into(),
                    last_step: step,
                    last_val: 4.64,
                    min_val: 0.21,
                    max_val: 5.49,
                    ema_val: 4.5,
                    has_nan: false,
                    count: 100,
                },
            );
            RunRecord {
                id: format!("athanor/{name}"),
                source: "athanor".into(),
                name: name.into(),
                relpath: name.into(),
                uri: format!("local://athanor/{name}"),
                status: RunStatus::Stopped,
                external_url: None,
                step_col: "update".into(),
                last_step: Some(step),
                row_count: 100,
                restarts: vec![],
                started_at: None,
                updated_at: None,
                last_sync_at: None,
                last_error: None,
                latest_metrics: m,
            }
        };

        let mut s_map = BTreeMap::new();
        s_map.insert(
            "hits_per_point".into(),
            (0..40)
                .map(|i| [Some(i as f64 * 50.0), Some(1.0 + (i as f64) * 0.1)])
                .collect(),
        );
        let payload = SeriesPayload {
            run_id: "athanor/mini2-clean".into(),
            step_col: "update".into(),
            total_rows: 40,
            restarts: vec![],
            series: s_map,
        };

        app.proxy()
            .send(UiMsg::Snapshot {
                runs: vec![
                    make_run("mini2-clean", 2000.0),
                    make_run("mini2-league", 5000.0),
                ],
                sources: vec![],
                alerts: vec![],
                online: true,
            })
            .unwrap();
        app.proxy().send(UiMsg::Series(payload)).unwrap();
        app.advance(std::time::Duration::from_millis(20));

        // Tab through Charts -> Diff -> Media -> Shift+Tab -> Diff -> Shift+Tab -> Charts
        app.press("tab");
        let f_diff = app.render();
        let t_diff = (0..34)
            .map(|r| f_diff.row(r))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            t_diff.contains("[2 diff]"),
            "Tab should move to Diff:\n{t_diff}"
        );

        app.press("tab");
        let f_media = app.render();
        let t_media = (0..34)
            .map(|r| f_media.row(r))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            t_media.contains("[3 media]"),
            "Tab should move to Media:\n{t_media}"
        );

        app.press("shift+tab");
        app.press("shift+tab");
        let f_charts = app.render();
        let t_charts = (0..34)
            .map(|r| f_charts.row(r))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(t_charts.contains("[1 charts]"));

        // j/k still works reliably after tabbing & clicking
        app.press("j");
        let f_j = app.render();
        let t_j = (0..34).map(|r| f_j.row(r)).collect::<Vec<_>>().join("\n");
        assert!(
            t_j.contains(">[2] mini2-league"),
            "j must move cursor to second run:\n{t_j}"
        );

        app.press("m");
        let f_brl = app.render();
        let t_brl = (0..34).map(|r| f_brl.row(r)).collect::<Vec<_>>().join("\n");
        assert!(t_brl.contains("brl"));

        app.press("?");
        let f_help = app.render();
        let t_help = (0..34)
            .map(|r| f_help.row(r))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(t_help.contains("Tab / Shift+Tab"));
    }
}
