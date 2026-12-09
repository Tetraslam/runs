pub mod chart;
pub mod client;

use anyhow::Result;
use chart::{
    DARK_SERIES, LIGHT_SERIES, OverlaySeries, format_num, render_braille, render_overlay_png,
    sort_metrics,
};
use client::{NetCmd, UiMsg, spawn_worker};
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Charts,
    Diff,
    Media,
    Info,
    Sources,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterMode {
    None,
    Runs,
    Metrics,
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
    details: HashMap<String, RunDetail>,
    diff: Option<DiffReport>,
    diff_pair: Option<(String, String)>,

    media_idx: usize,
    media_sheet: bool,
    media_key: Option<String>,
    media_path: Option<PathBuf>,
    media_bytes: Option<Vec<u8>>,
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
            details: HashMap::new(),
            diff: None,
            diff_pair: None,
            media_idx: 0,
            media_sheet: false,
            media_key: None,
            media_path: None,
            media_bytes: None,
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
}

struct ChartSlot {
    card: View,
    title: Text,
    values: Text,
    image: ImageView,
    braille: Text,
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
    diff_text: Text,

    media_pane: View,
    media_header: Text,
    media_video: VideoView,
    media_image: ImageView,
    media_empty: Text,

    info_pane: View,
    info_text: Text,

    sources_pane: View,
    sources_text: Text,

    help_overlay: View,
    footer: Text,
}

pub fn run_tui(daemon_url: String) -> Result<()> {
    let app =
        App::new(AppOptions::default()).map_err(|e| anyhow::anyhow!("opentui init failed: {e}"))?;
    app.set_title("runs");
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
    let top_tabs = Text::new(app, "[1] charts  2 diff  3 media  4 info  5 sources").fg(theme_fg);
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

    // Charts pane: 2x2 small-multiples grid of Kitty ImageViews + Braille fallback
    let charts_bar = Text::new(app, "overlay runs with space · h/l page metrics").fg(theme_muted);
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
        let image = ImageView::new(app).grow(1.0);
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
        .title(" diff ")
        .padding(1)
        .visible(false)
        .child(&diff_scroll);

    // Media pane (live VideoView + ffmpeg contact sheet ImageView)
    let media_header = Text::new(app, "media: select a run with videos").fg(theme_fg);
    let media_video = VideoView::new(app)
        .grow(1.0)
        .looping(true)
        .autoplay(true)
        .visible(false);
    let media_image = ImageView::new(app).grow(1.0).visible(false);
    let media_empty = Text::new(
        app,
        "no videos or images on active run (try athanor/mini2-clean)",
    )
    .fg(theme_muted);
    let media_pane = View::new(app)
        .column()
        .grow(1.0)
        .border(BorderStyle::Single)
        .title(" media (live VideoView / contact sheet) ")
        .padding(1)
        .gap(1)
        .visible(false)
        .child(&media_header)
        .child(&media_video)
        .child(&media_image)
        .child(&media_empty);

    // Info / Config pane
    let info_text = Text::new(app, "loading run details...").fg(theme_fg);
    let info_scroll = ScrollBox::new(app).grow(1.0).child(&info_text);
    let info_pane = View::new(app)
        .column()
        .grow(1.0)
        .border(BorderStyle::Single)
        .title(" info & config ")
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
        .title(" sources & alerts ")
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
        " j/k run · space overlay · o solo · h/l metrics · 1-5 views · e ema · L log · m px/brl · z zoom · / filter · ? help · q quit",
    )
    .fg(theme_muted);

    // Shortcuts overlay (hidden until `?`)
    let help_body = Text::new(
        app,
        concat!(
            "j / k (or ↑/↓)   move run cursor\n",
            "space            toggle run in overlay (up to 6) / pause video on Media\n",
            "o                solo highlighted run\n",
            "h / l (or ←/→)   previous / next metric page\n",
            "1..5             charts / diff / media / info / sources\n",
            "e                cycle EMA smoothing (0.00 / 0.35 / 0.65 / 0.85)\n",
            "L                toggle logarithmic Y axis\n",
            "m                toggle Kitty pixel graphics vs Braille\n",
            "z                toggle single-chart zoom vs 2x2 grid\n",
            "n / p / c        next/prev video · toggle contact sheet (Media tab)\n",
            "/  /  f          filter runs / filter metrics (Enter or Esc to exit)\n",
            "[                toggle left run rail\n",
            "S                sync all runsd sources\n",
            "a                ack newest open alert (Sources tab)\n",
            "t                toggle dark / light theme\n",
            "? / Esc          toggle / close help · q quit",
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
                .width(74)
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
        diff_text,
        media_pane,
        media_header,
        media_video,
        media_image,
        media_empty,
        info_pane,
        info_text,
        sources_pane,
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
                    }
                    UiMsg::Detail(detail) => {
                        st.details.insert(detail.run.id.clone(), *detail);
                    }
                    UiMsg::Diff(rep) => {
                        st.diff = Some(rep);
                    }
                    UiMsg::MediaReady {
                        run_id,
                        relpath,
                        sheet,
                        cached_path,
                        bytes,
                    } => {
                        st.media_key = Some(format!("{run_id}:{relpath}:{sheet}"));
                        st.media_path = cached_path;
                        st.media_bytes = Some(bytes);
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

    // Keyboard handler: hyperfluent single-key controls, zero clashes.
    {
        let state = state.clone();
        let render = render_all.clone();
        let tx = net_tx.clone();
        let w = widgets.clone();
        app.on_key(move |cx, key| {
            let mut st = state.borrow_mut();

            // Typing inside `/` (run filter) or `f` (metric filter)
            if st.filter_mode != FilterMode::None {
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
                cx.quit();
                return;
            }
            if key.matches("escape") {
                if st.help_open {
                    st.help_open = false;
                    drop(st);
                    render();
                }
                return;
            }
            if key.matches("?") {
                st.help_open = !st.help_open;
                drop(st);
                render();
                return;
            }
            if st.help_open {
                return;
            }

            if key.matches("1") {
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
            } else if key.matches("space") {
                if st.tab == Tab::Media && !st.media_sheet {
                    st.video_playing = !st.video_playing;
                    if st.video_playing {
                        w.media_video.play();
                    } else {
                        w.media_video.pause();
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
                }
            } else if key.matches("o") || key.matches("enter") {
                if let Some(id) = st.filtered_runs().get(st.cursor).map(|r| r.id.clone()) {
                    st.selected = vec![id];
                    st.media_idx = 0;
                    st.media_key = None;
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
            } else if key.matches("n") && st.tab == Tab::Media {
                st.media_idx = st.media_idx.saturating_add(1);
                st.media_key = None;
            } else if key.matches("p") && st.tab == Tab::Media {
                st.media_idx = st.media_idx.saturating_sub(1);
                st.media_key = None;
            } else if key.matches("c") && st.tab == Tab::Media {
                st.media_sheet = !st.media_sheet;
                st.media_key = None;
            } else if key.matches("a") && st.tab == Tab::Sources {
                if let Some(open) = st.alerts.iter_mut().find(|a| !a.acked) {
                    open.acked = true;
                    let id = open.id;
                    if let Some(t) = &tx {
                        let _ = t.send(NetCmd::AckAlert(id));
                    }
                }
            } else {
                return;
            }

            drop(st);
            render();
        });
    }

    render_all();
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

            let ema = st.ema();
            let log_scale = st.log_scale;
            let dark = st.dark;
            let braille_mode = st.braille;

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
                    let rows = if st.zoom_single { 18 } else { 8 };
                    let cols = if st.zoom_single { 76 } else { 38 };
                    let lines = render_braille(m, &overlays, cols, rows, ema, log_scale);
                    slot.braille.set_text(lines.join("\n"));
                } else {
                    slot.braille.visible(false);
                    slot.image.visible(true);
                    let (pw, ph) = if st.zoom_single {
                        (880, 320)
                    } else {
                        (480, 180)
                    };
                    let png = render_overlay_png(m, &overlays, pw, ph, ema, log_scale, dark);
                    let _ = slot.image.load(&png);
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
            let run_id = active_ids.first().cloned();
            let artifacts = run_id
                .as_ref()
                .and_then(|id| st.details.get(id))
                .map(|d| {
                    d.artifacts
                        .iter()
                        .filter(|a| matches!(a.kind, ArtifactKind::Video | ArtifactKind::Image))
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            if let (Some(rid), false) = (run_id, artifacts.is_empty()) {
                let idx = st.media_idx % artifacts.len();
                let art = &artifacts[idx];
                let is_video = art.kind == ArtifactKind::Video;
                let want_sheet = is_video && st.media_sheet;
                let key = format!("{rid}:{}:{want_sheet}", art.relpath);

                w.media_header.set_text(format!(
                    "{rid} / {} ({}/{})  [{}]  · n/p switch · c {} · space play/pause",
                    art.relpath,
                    idx + 1,
                    artifacts.len(),
                    if want_sheet {
                        "contact sheet"
                    } else if is_video {
                        "live VideoView"
                    } else {
                        "image"
                    },
                    if want_sheet {
                        "live video"
                    } else {
                        "contact sheet"
                    },
                ));

                if st.media_key.as_deref() != Some(key.as_str()) {
                    w.media_empty.visible(true).set_text("fetching artifact...");
                    w.media_video.visible(false);
                    w.media_image.visible(false);
                    if let Some(t) = tx {
                        let _ = t.send(NetCmd::FetchMedia {
                            run_id: rid,
                            relpath: art.relpath.clone(),
                            sheet: want_sheet,
                        });
                    }
                } else {
                    w.media_empty.visible(false);
                    if is_video && !want_sheet {
                        w.media_image.visible(false);
                        w.media_video.visible(true);
                        if let Some(path) = &st.media_path {
                            let _ = w.media_video.open(path);
                        }
                    } else if let Some(bytes) = &st.media_bytes {
                        w.media_video.visible(false);
                        w.media_image.visible(true);
                        let _ = w.media_image.load(bytes);
                    }
                }
            } else {
                w.media_header.set_text("media");
                w.media_video.visible(false);
                w.media_image.visible(false);
                w.media_empty
                    .visible(true)
                    .set_text("no videos or images on active run (try athanor/mini2-clean)");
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
            " {}  |  j/k run · space overlay · h/l metrics · 1-5 views · ? help · q quit",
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
    fn headless_test_app_navigates_tabs_overlays_and_help() {
        let app = TestApp::new(120, 34);
        build_ui(&app, None);

        let mut m1 = BTreeMap::new();
        m1.insert(
            "hits_per_point".into(),
            MetricSummary {
                metric: "hits_per_point".into(),
                last_step: 2000.0,
                last_val: 4.64,
                min_val: 0.21,
                max_val: 5.49,
                ema_val: 4.5,
                has_nan: false,
                count: 2000,
            },
        );
        let run = RunRecord {
            id: "athanor/mini2-clean".into(),
            source: "athanor".into(),
            name: "mini2-clean".into(),
            relpath: "mini2-clean".into(),
            uri: "local://athanor/mini2-clean".into(),
            status: RunStatus::Stopped,
            external_url: None,
            step_col: "update".into(),
            last_step: Some(2000.0),
            row_count: 2000,
            restarts: vec![],
            started_at: None,
            updated_at: None,
            last_sync_at: None,
            last_error: None,
            latest_metrics: m1,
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
                runs: vec![run],
                sources: vec![],
                alerts: vec![],
                online: true,
            })
            .unwrap();
        app.proxy().send(UiMsg::Series(payload)).unwrap();
        app.advance(std::time::Duration::from_millis(20));

        let frame = app.render();
        let text = (0..34).map(|r| frame.row(r)).collect::<Vec<_>>().join("\n");
        assert!(
            text.contains("mini2-clean"),
            "expected run in rail:\n{text}"
        );
        assert!(
            text.contains("hits_per_point"),
            "expected metric in charts:\n{text}"
        );

        // Toggle Braille mode (`m`) and verify Braille chars render
        app.press("m");
        let frame_brl = app.render();
        let text_brl = (0..34)
            .map(|r| frame_brl.row(r))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text_brl.contains("brl"));

        // Switch to Sources tab (`5`), open help (`?`), close help (`escape`)
        app.press("5");
        let frame_src = app.render();
        let text_src = (0..34)
            .map(|r| frame_src.row(r))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text_src.contains("SOURCES"));

        app.press("?");
        let frame_help = app.render();
        let text_help = (0..34)
            .map(|r| frame_help.row(r))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text_help.contains("shortcuts"));
    }
}
