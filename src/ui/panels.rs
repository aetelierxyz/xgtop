use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Padding, Paragraph};

use super::{
    BAD, COMPACT_ROWS, CYAN, DIM, KEY, LABEL, Overview, WARN, bar_width, heat, inner_width,
    overview_layout,
};
use crate::app::App;
use crate::fmt;
use crate::model::{GpuProcess, Metric, Sample, throttle};
use crate::sampler::GpuState;

pub const PROC_FIXED: usize = 43;

fn block(title: Line<'static>, border: Style) -> Block<'static> {
    Block::bordered()
        .border_style(border)
        .padding(Padding::horizontal(1))
        .title(title.right_aligned())
}

fn pct(v: Option<u32>) -> String {
    v.map(|p| format!("{p}%")).unwrap_or_else(|| "--".into())
}

fn pct4(v: Option<u16>) -> String {
    v.map(|p| format!("{p:>3}%"))
        .unwrap_or_else(|| " -- ".into())
}

fn watts(mw: Option<u32>) -> String {
    mw.map(|m| fmt::watts(m).to_string())
        .unwrap_or_else(|| "--".into())
}

fn mbs(kbs: Option<u32>) -> String {
    kbs.map(|k| (k / 1000).to_string())
        .unwrap_or_else(|| "--".into())
}

fn link(g: Option<u32>, w: Option<u32>) -> String {
    match (g, w) {
        (Some(g), Some(w)) => format!("gen{g} x{w}"),
        _ => "--".into(),
    }
}

fn pstate(p: Option<u8>) -> String {
    p.map(|p| format!("P{p}")).unwrap_or_else(|| "P--".into())
}

fn clamp_pct(v: Option<u32>) -> Option<u16> {
    v.map(|p| p.min(100) as u16)
}

fn now_unix() -> u64 {
    crate::sampler::unix_ms() / 1000
}

pub fn meter(label: &str, percent: Option<u16>, detail: String, width: usize) -> Line<'static> {
    let mut spans = vec![Span::styled(format!("{label:<LABEL$}"), KEY)];
    match percent {
        Some(p) => {
            spans.push(Span::styled("[", DIM));
            spans.push(Span::styled(fmt::bar(p, width), heat(p)));
            spans.push(Span::styled("] ", DIM));
            spans.push(Span::raw(format!("{p:>3}%  ")));
        }
        None => {
            spans.push(Span::styled("[", DIM));
            spans.push(Span::styled(fmt::bar(0, width), DIM));
            spans.push(Span::styled("]   --  ", DIM));
        }
    }
    spans.push(Span::styled(detail, DIM));
    Line::from(spans)
}

fn kv(label: &str, mut value: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = vec![Span::styled(format!("{label:<LABEL$}"), KEY)];
    spans.append(&mut value);
    Line::from(spans)
}

fn mini(label: &str, p: Option<u16>, width: usize) -> Vec<Span<'static>> {
    let bar = match p {
        Some(v) => Span::styled(fmt::bar(v, width), heat(v)),
        None => Span::styled(fmt::bar(0, width), DIM),
    };
    vec![
        Span::styled(format!("{label} "), KEY),
        Span::styled("[", DIM),
        bar,
        Span::styled("] ", DIM),
        Span::raw(pct4(p)),
    ]
}

fn pairs(items: &[(&str, String)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, (k, v)) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        if !k.is_empty() {
            spans.push(Span::styled(format!("{k} "), KEY));
        }
        spans.push(Span::raw(v.clone()));
    }
    Line::from(spans)
}

fn power_detail(s: &Sample) -> String {
    let mut d = format!("{} / {} W", watts(s.power_mw), watts(s.power_limit_mw));
    if let Some(mj) = s.energy_mj {
        let t = mj / 360_000;
        d.push_str(&format!("  {}.{} Wh", t / 10, t % 10));
    }
    d
}

fn fan_detail(s: &Sample) -> String {
    let rpm = fmt::opt(s.fan_rpm);
    if s.fans.len() > 1 {
        format!("{} fans  RPM {rpm}", s.fans.len())
    } else {
        format!("RPM {rpm}")
    }
}

fn throttle_style(mask: u64) -> Style {
    if throttle::severe(mask) {
        BAD
    } else if mask & !throttle::IDLE != 0 {
        WARN
    } else {
        Style::new()
    }
}

fn throttle_spans(s: &Sample) -> Vec<Span<'static>> {
    let reasons = match s.throttle {
        Some(m) => Span::styled(throttle::label(m, "+"), throttle_style(m)),
        None => Span::raw("--"),
    };
    let xid = match s.xid_last {
        Some(x) => format!(
            "{} {}",
            x.code,
            fmt::age(now_unix().saturating_sub(x.at_unix))
        ),
        None => "--".into(),
    };
    let rest = format!(
        "  viol pwr {} ms  sync {} ms  xid {}  ecc {}",
        fmt::opt(s.viol_power_ms),
        fmt::opt(s.viol_sync_ms),
        xid,
        fmt::opt(s.ecc_volatile)
    );
    let xid_style = if s.xid_last.is_some() {
        BAD
    } else {
        Style::new()
    };
    vec![reasons, Span::styled(rest, xid_style)]
}

fn ctl_spans(app: &App, i: usize) -> Vec<Span<'static>> {
    let g = app.gpu(i);
    let empty = Sample::default();
    let s = g.map(|g| &g.sample).unwrap_or(&empty);
    let strategy = if app.opts.clock_block.is_some() {
        "disabled".to_string()
    } else if !app.opts.helper {
        "no helper".to_string()
    } else {
        match g.and_then(|g| g.clock.probe.as_ref()) {
            None => "unprobed".to_string(),
            Some(Err(_)) => "probe failed".to_string(),
            Some(Ok(p)) => p.strategy.key().to_string(),
        }
    };
    let star = if g.is_some_and(|g| g.clock.baseline) {
        "*"
    } else {
        ""
    };
    let off = s
        .vf_offset_mhz
        .map(|v| format!("{v:+}"))
        .unwrap_or_else(|| "--".into());
    let persist = match s.persistence {
        Some(true) => "on",
        Some(false) => "off",
        None => "--",
    };
    let mut spans = vec![Span::raw(format!(
        "{strategy}{star}  pl {} W  off {off} MHz  persist {persist}",
        watts(s.power_limit_mw)
    ))];
    if g.is_some_and(|g| g.clock.busy) {
        spans.push(Span::styled("  applying", WARN));
    }
    spans
}

fn gpu_rows(app: &App, i: usize, inner: u16) -> Vec<Line<'static>> {
    let info = &app.gpus[i];
    let empty = Sample::default();
    let s = app.gpu(i).map(|g| &g.sample).unwrap_or(&empty);
    let bw = bar_width(inner);
    let mut meters = Vec::new();
    let mut texts = Vec::new();
    for m in &info.metrics {
        match m {
            Metric::Util => meters.push(meter(
                "util",
                clamp_pct(s.util),
                format!("enc {}  dec {}", pct(s.enc), pct(s.dec)),
                bw,
            )),
            Metric::Vram => meters.push(meter(
                "vram",
                s.vram_pct(),
                match (s.vram_used, s.vram_total) {
                    (Some(u), Some(t)) => fmt::ratio_bytes(u, t),
                    _ => "--".into(),
                },
                bw,
            )),
            Metric::MemBusy => meters.push(meter(
                "mem-busy",
                clamp_pct(s.mem_busy),
                "time reading/writing".into(),
                bw,
            )),
            Metric::Power => meters.push(meter("power", s.power_pct(), power_detail(s), bw)),
            Metric::Temp => meters.push(meter(
                "temp",
                s.temp_pct(),
                format!(
                    "{} C  slow {}  shut {}",
                    fmt::opt(s.temp_c),
                    fmt::opt(s.temp_slow_c),
                    fmt::opt(s.temp_shut_c)
                ),
                bw,
            )),
            Metric::Fan => meters.push(meter("fan", clamp_pct(s.fan()), fan_detail(s), bw)),
            Metric::Clocks => texts.push(kv(
                "clocks",
                vec![Span::raw(format!(
                    "gr {}/{}  sm {}/{}  mem {}/{} MHz  {}",
                    fmt::opt(s.clk_gr),
                    fmt::opt(s.max_gr),
                    fmt::opt(s.clk_sm),
                    fmt::opt(s.max_sm),
                    fmt::opt(s.clk_mem),
                    fmt::opt(s.max_mem),
                    pstate(s.pstate)
                ))],
            )),
            Metric::Pcie => texts.push(kv(
                "pcie",
                vec![Span::raw(format!(
                    "{} of {}  rx {} tx {} MB/s (20 ms)  replay {}",
                    link(s.pcie_gen, s.pcie_width),
                    link(s.pcie_max_gen, s.pcie_max_width),
                    mbs(s.pcie_rx_kbs),
                    mbs(s.pcie_tx_kbs),
                    fmt::opt(s.pcie_replay)
                ))],
            )),
            Metric::Throttle => texts.push(kv("throttle", throttle_spans(s))),
            Metric::Procs => {}
        }
    }
    meters.append(&mut texts);
    meters.push(kv("ctl", ctl_spans(app, i)));
    meters
}

fn state_suffix(app: &App, i: usize, now: Instant) -> Option<(String, Style)> {
    match app.gpu(i).map(|g| &g.state) {
        Some(GpuState::Lost) => Some(("lost".into(), BAD)),
        Some(GpuState::Unavailable(u)) => Some((u.clone(), WARN)),
        Some(GpuState::Ok) if app.stale(i, now) => Some(("stale".into(), WARN)),
        _ => None,
    }
}

fn title(app: &App, i: usize, now: Instant, head: String) -> Line<'static> {
    let mut spans = vec![Span::styled(format!(" {head}"), KEY)];
    if let Some((t, st)) = state_suffix(app, i, now) {
        spans.push(Span::styled(format!(" {t}"), st));
    }
    spans.push(Span::raw(" "));
    Line::from(spans)
}

fn proc_header() -> String {
    format!(
        " {:>6} {:<8} {:<2}{:>5} {:>4} {:>5} {:>5}  {}",
        "PID", "USER", "T", "VRAM", "SM", "CPU", "RSS", "COMMAND"
    )
}

fn proc_row(p: &GpuProcess, mark: &str, inner: usize) -> String {
    let short = |v: Option<u64>| v.map(fmt::short_bytes).unwrap_or_else(|| "--".into());
    let p100 = |v: Option<u32>| v.map(|x| format!("{x}%")).unwrap_or_else(|| "--".into());
    format!(
        "{mark}{:>6} {:<8} {:<2}{:>5} {:>4} {:>5} {:>5}  {}",
        p.pid,
        fmt::trunc(&p.user, 8),
        p.kind.letter(),
        short(p.vram),
        p100(p.sm),
        p100(p.cpu_pct),
        short(p.rss),
        fmt::trunc(&p.command, inner.saturating_sub(PROC_FIXED))
    )
}

fn proc_panel(frame: &mut Frame, app: &App, i: usize, area: Rect, select: bool) {
    let info = &app.gpus[i];
    let head = format!(" processes gpu{}  sort {} ", info.number, app.sort.key());
    let b = block(Line::from(Span::styled(head, KEY)), DIM);
    let inner = inner_width(area.width) as usize;
    let rows = area.height.saturating_sub(3) as usize;
    if select {
        app.page.set(rows.max(1));
    }
    let list = app.procs(i);
    let off = if select && rows > 0 && app.sel >= rows {
        app.sel + 1 - rows
    } else {
        0
    };
    let mut lines = vec![Line::styled(proc_header(), KEY)];
    for (k, p) in list.iter().enumerate().skip(off).take(rows) {
        let chosen = select && k == app.sel;
        let mark = if chosen { ">" } else { " " };
        let mut style = if p.uid == Some(app.opts.my_uid) {
            Style::new()
        } else {
            DIM
        };
        if chosen {
            style = style.add_modifier(Modifier::BOLD);
        }
        lines.push(Line::styled(proc_row(p, mark, inner), style));
    }
    frame.render_widget(Paragraph::new(lines).block(b), area);
}

pub fn focus(frame: &mut Frame, app: &App, body: Rect, now: Instant) -> Option<Rect> {
    if app.gpus.is_empty() || body.height == 0 {
        return None;
    }
    let i = app.cursor;
    let info = &app.gpus[i];
    let rows = gpu_rows(app, i, inner_width(body.width));
    let h = (rows.len() as u16 + 2).min(body.height);
    let [ga, pa] = Layout::vertical([Constraint::Length(h), Constraint::Min(0)]).areas(body);
    let t = title(
        app,
        i,
        now,
        format!(
            "gpu{} {} {} {}",
            info.number, info.name, info.bus, info.arch
        ),
    );
    frame.render_widget(Paragraph::new(rows).block(block(t, DIM)), ga);
    if info.shows(Metric::Procs) && pa.height >= 3 {
        proc_panel(frame, app, i, pa, true);
        Some(pa)
    } else {
        Some(ga)
    }
}

fn compact(frame: &mut Frame, app: &App, i: usize, area: Rect, now: Instant) {
    let info = &app.gpus[i];
    let focused = i == app.cursor;
    let mark = if focused { "> " } else { "" };
    let t = title(
        app,
        i,
        now,
        format!("{mark}gpu{} {} {}", info.number, info.name, info.bus),
    );
    let border = if focused { CYAN } else { DIM };
    let inner = inner_width(area.width) as usize;
    let lines = match app.gpu(i).map(|g| &g.state) {
        Some(GpuState::Unavailable(u)) => vec![Line::styled(u.clone(), DIM)],
        Some(GpuState::Lost) => vec![Line::styled("lost", BAD)],
        _ => {
            let empty = Sample::default();
            let s = app.gpu(i).map(|g| &g.sample).unwrap_or(&empty);
            let total = inner.saturating_sub(29).max(8);
            let b1 = total * 3 / 5;
            let b2 = total - b1;
            let mut r1 = mini("util", clamp_pct(s.util), b1);
            r1.push(Span::raw("  "));
            r1.append(&mut mini("vram", s.vram_pct(), b2));
            let thr = s
                .throttle
                .map(|m| throttle::label(m, "+"))
                .unwrap_or_else(|| "--".into());
            vec![
                Line::from(r1),
                pairs(&[
                    (
                        "power",
                        format!("{}/{} W", watts(s.power_mw), watts(s.power_limit_mw)),
                    ),
                    ("temp", format!("{} C", fmt::opt(s.temp_c))),
                    ("fan", pct(s.fan())),
                    ("gr", fmt::opt(s.clk_gr)),
                ]),
                pairs(&[
                    ("pcie", link(s.pcie_gen, s.pcie_width)),
                    (
                        "rx",
                        format!("{} tx {} MB/s", mbs(s.pcie_rx_kbs), mbs(s.pcie_tx_kbs)),
                    ),
                    ("thr", fmt::trunc(&thr, 16)),
                    ("", pstate(s.pstate)),
                ]),
            ]
        }
    };
    frame.render_widget(Paragraph::new(lines).block(block(t, border)), area);
}

fn gpu_line(app: &App, i: usize, now: Instant, width: usize) -> Line<'static> {
    let info = &app.gpus[i];
    let focused = i == app.cursor;
    let mark = if focused { "> " } else { "  " };
    let name = fmt::trunc(&info.name, 14);
    let head = format!("  {mark}gpu{} {name:<14} ", info.number);
    let (text, style) = match app.gpu(i).map(|g| &g.state) {
        Some(GpuState::Unavailable(u)) => (format!("{head} --   {u}"), DIM),
        Some(GpuState::Lost) => (format!("{head} --   lost"), BAD),
        _ => {
            let empty = Sample::default();
            let s = app.gpu(i).map(|g| &g.sample).unwrap_or(&empty);
            let vram = s
                .vram_pct()
                .map(|p| format!("{p:>2}%"))
                .unwrap_or_else(|| "--".into());
            let power = format!("{}/{} W", watts(s.power_mw), watts(s.power_limit_mw));
            let temp = s
                .temp_c
                .map(|t| format!("{t:>2} C"))
                .unwrap_or_else(|| "-- C".into());
            let fan = s
                .fan()
                .map(|f| format!("{f:>2}%"))
                .unwrap_or_else(|| "--".into());
            let thr = s
                .throttle
                .map(|m| throttle::label(m, "+"))
                .unwrap_or_else(|| "--".into());
            let mut t = format!(
                "{head}{}  vram {vram}  {power:>9}  {temp}  fan {fan}  {thr}",
                pct4(clamp_pct(s.util))
            );
            if app.stale(i, now) {
                t.push_str("  stale");
            }
            (t, if focused { CYAN } else { Style::new() })
        }
    };
    let style = if focused && style == DIM { CYAN } else { style };
    Line::styled(fmt::trunc(&text, width), style)
}

pub fn overview(
    frame: &mut Frame,
    app: &App,
    body: Rect,
    height: u16,
    now: Instant,
) -> Option<Rect> {
    let n = app.gpus.len();
    if n == 0 || body.height == 0 {
        return None;
    }
    let procs_ok = app.gpus[app.cursor].shows(Metric::Procs);
    match overview_layout(n, body.width, height, app.opts.layout) {
        Overview::Panels { cols, rows } => {
            let grid_h = (rows * COMPACT_ROWS).min(body.height);
            let [grid, rest] =
                Layout::vertical([Constraint::Length(grid_h), Constraint::Min(0)]).areas(body);
            let row_areas =
                Layout::vertical(vec![Constraint::Length(COMPACT_ROWS); rows as usize]).split(grid);
            let mut last = None;
            for (r, ra) in row_areas.iter().enumerate() {
                let cells =
                    Layout::horizontal(vec![Constraint::Ratio(1, cols as u32); cols as usize])
                        .split(*ra);
                for (c, cell) in cells.iter().enumerate() {
                    let i = r * cols as usize + c;
                    if i >= n {
                        break;
                    }
                    compact(frame, app, i, *cell, now);
                    last = Some(*cell);
                }
            }
            if procs_ok && rest.height >= 4 {
                proc_panel(frame, app, app.cursor, rest, false);
                last = Some(rest);
            }
            last
        }
        Overview::Lines => {
            let h = (n as u16).min(body.height);
            let [la, _, rest] = Layout::vertical([
                Constraint::Length(h),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .areas(body);
            let lines: Vec<Line> = (0..n)
                .map(|i| gpu_line(app, i, now, la.width as usize))
                .collect();
            frame.render_widget(Paragraph::new(lines), la);
            if procs_ok && rest.height >= 4 {
                proc_panel(frame, app, app.cursor, rest, false);
                Some(rest)
            } else {
                None
            }
        }
    }
}
