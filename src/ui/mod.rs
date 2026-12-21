mod panels;

use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Padding, Paragraph};

use crate::app::{App, View};
use crate::config::LayoutMode;
use crate::fmt;

pub const LABEL: usize = 10;
pub const PANEL_W: u16 = 53;
pub const COMPACT_ROWS: u16 = 5;
pub const WIDE: u16 = 96;
pub const TALL: u16 = 26;

pub const DIM: Style = Style::new().fg(Color::DarkGray);
pub const KEY: Style = Style::new().fg(Color::Gray);
pub const WARN: Style = Style::new().fg(Color::Yellow);
pub const BAD: Style = Style::new().fg(Color::Red);
pub const CYAN: Style = Style::new().fg(Color::Cyan);

pub fn heat(percent: u16) -> Style {
    let c = if percent >= 85 {
        Color::Red
    } else if percent >= 60 {
        Color::Yellow
    } else {
        Color::Green
    };
    Style::new().fg(c)
}

pub fn header_rows(height: u16) -> u16 {
    if height >= TALL { 3 } else { 2 }
}

pub fn hint_rows(height: u16) -> u16 {
    if height >= TALL { 1 } else { 0 }
}

pub fn inner_width(total: u16) -> u16 {
    total.saturating_sub(4)
}

pub fn bar_width(inner: u16) -> usize {
    (inner as i32 - 46).clamp(8, 40) as usize
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overview {
    Panels { cols: u16, rows: u16 },
    Lines,
}

pub fn overview_layout(n: usize, width: u16, height: u16, mode: LayoutMode) -> Overview {
    let n = n.clamp(1, 6) as u16;
    let cols = match mode {
        LayoutMode::Line => return Overview::Lines,
        LayoutMode::Stack => 1,
        LayoutMode::Auto => (width / PANEL_W).clamp(1, 3).min(n),
    };
    let rows = n.div_ceil(cols);
    if header_rows(height) + rows * COMPACT_ROWS + hint_rows(height) <= height {
        Overview::Panels { cols, rows }
    } else {
        Overview::Lines
    }
}

const HINT_SHORT: [(&str, &str); 7] = [
    ("q", "quit"),
    ("1-6", "gpu"),
    ("tab", "view"),
    ("k", "kill"),
    ("+/-", "clock"),
    ("=", "reset"),
    ("?", "help"),
];

const HINT_LONG: [(&str, &str); 10] = [
    ("q", "quit"),
    ("r", "refresh"),
    ("1-6", "gpu"),
    ("tab", "view"),
    ("\u{2191}\u{2193}", "select"),
    ("s", "sort"),
    ("k", "kill"),
    ("+/-", "clock"),
    ("=", "reset"),
    ("?", "help"),
];

pub fn hint_line(width: u16) -> Line<'static> {
    let set: &[(&str, &str)] = if width >= WIDE {
        &HINT_LONG
    } else {
        &HINT_SHORT
    };
    let mut spans = vec![Span::raw("  ")];
    for (i, (k, d)) in set.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(*k, KEY));
        spans.push(Span::styled(format!(" {d}"), DIM));
    }
    Line::from(spans)
}

const HELP: [(&str, &str); 13] = [
    ("q  Ctrl-C", "quit, offers to restore changed clocks"),
    ("Esc", "close a modal or help, else quit"),
    ("r", "refresh now"),
    ("1-6", "focus gpu N"),
    ("Tab", "toggle overview and focus"),
    ("o", "overview"),
    ("arrows Enter", "overview: move the cursor, focus"),
    ("\u{2191}\u{2193} PgUp PgDn", "focus: select a process"),
    ("Home End", "focus: first or last process"),
    ("s", "sort: vram, sm, cpu, pid"),
    ("k  K", "kill selected: kill_signal, SIGKILL"),
    ("+  -  =", "clock up, down, restore baseline"),
    ("?", "close help"),
];

fn opt_str(v: &Option<String>) -> String {
    v.clone().unwrap_or_else(|| "--".into())
}

fn host_line(app: &App) -> Line<'static> {
    if !app.opts.host {
        return Line::default();
    }
    let hs = app.snap.as_ref().and_then(|s| s.host.as_ref());
    let c = |v: Option<u64>| v.map(fmt::centi).unwrap_or_else(|| "--".into());
    let load = hs
        .and_then(|h| h.load)
        .map(|l| {
            format!(
                "{} {} {}",
                fmt::centi(l.one),
                fmt::centi(l.five),
                fmt::centi(l.fifteen)
            )
        })
        .unwrap_or_else(|| "--".into());
    let p = |v: Option<u16>| v.map(|x| format!("{x}%")).unwrap_or_else(|| "--".into());
    Line::from(vec![
        Span::styled("  load ", DIM),
        Span::raw(load),
        Span::styled("  psi cpu ", DIM),
        Span::raw(c(hs.and_then(|h| h.psi_cpu))),
        Span::styled(" mem ", DIM),
        Span::raw(c(hs.and_then(|h| h.psi_mem))),
        Span::styled(" io ", DIM),
        Span::raw(c(hs.and_then(|h| h.psi_io))),
        Span::styled("  ram ", DIM),
        Span::raw(p(hs.and_then(|h| h.ram_pct()))),
        Span::styled("  disk-io ", DIM),
        Span::raw(p(hs.and_then(|h| h.disk_util))),
    ])
}

fn header_lines(app: &App, rows: u16) -> Vec<Line<'static>> {
    let h = &app.header;
    let title = Line::from(vec![
        Span::raw(" "),
        Span::styled(
            " xgtop ",
            Style::new()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            h.hostname.clone(),
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "  driver {}  cuda {}  gpus {}",
                opt_str(&h.driver),
                opt_str(&h.cuda),
                app.gpus.len()
            ),
            DIM,
        ),
    ]);
    let os = Line::from(Span::styled(
        format!(
            "  {} {} {}  nvml {}",
            h.os,
            h.kernel,
            h.arch,
            opt_str(&h.nvml)
        ),
        DIM,
    ));
    if rows >= 3 {
        vec![title, os, host_line(app)]
    } else {
        vec![title, host_line(app)]
    }
}

fn footer(frame: &mut Frame, app: &App, foot: Rect, last: Option<Rect>) {
    let status = app.status_text();
    if foot.height > 0 {
        let line = match status {
            Some(s) => Line::from(vec![
                Span::raw("  "),
                Span::styled(fmt::trunc(s, foot.width.saturating_sub(2) as usize), WARN),
            ]),
            None => hint_line(foot.width),
        };
        frame.render_widget(Paragraph::new(line), foot);
        return;
    }
    let (Some(s), Some(r)) = (status, last) else {
        return;
    };
    if r.height < 2 || r.width < 8 {
        return;
    }
    let text = format!(" {} ", fmt::trunc(s, r.width as usize - 6));
    let w = (text.chars().count() as u16).min(r.width - 4);
    let area = Rect {
        x: r.x + 2,
        y: r.y + r.height - 1,
        width: w,
        height: 1,
    };
    frame.render_widget(Paragraph::new(Span::styled(text, WARN)), area);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

fn help(frame: &mut Frame, area: Rect) {
    let kw = HELP
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0)
        + 2;
    let lines: Vec<Line> = HELP
        .iter()
        .map(|(k, d)| Line::from(vec![Span::styled(format!("{k:<kw$}"), KEY), Span::raw(*d)]))
        .collect();
    let w = HELP
        .iter()
        .map(|(_, d)| kw + d.chars().count())
        .max()
        .unwrap_or(0) as u16
        + 4;
    let r = centered(area, w, HELP.len() as u16 + 2);
    frame.render_widget(Clear, r);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .border_style(CYAN)
                .padding(Padding::horizontal(1))
                .title(Line::from(Span::styled(" help ", KEY)).right_aligned()),
        ),
        r,
    );
}

fn modal(frame: &mut Frame, app: &App, area: Rect) {
    let lines = app.modal_lines(area.width.saturating_sub(4) as usize);
    if lines.is_empty() {
        return;
    }
    let w = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as u16 + 4;
    let r = centered(area, w, lines.len() as u16 + 2);
    frame.render_widget(Clear, r);
    let text: Vec<Line> = lines.into_iter().map(Line::raw).collect();
    frame.render_widget(
        Paragraph::new(text).block(
            Block::bordered()
                .border_style(WARN)
                .padding(Padding::horizontal(1))
                .title(Line::from(Span::styled(" confirm ", KEY)).right_aligned()),
        ),
        r,
    );
}

pub fn render(frame: &mut Frame, app: &App) {
    render_at(frame, app, Instant::now());
}

pub fn render_at(frame: &mut Frame, app: &App, now: Instant) {
    let area = frame.area();
    let hr = header_rows(area.height);
    let hint = hint_rows(area.height);
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(hr),
        Constraint::Min(0),
        Constraint::Length(hint),
    ])
    .areas(area);
    frame.render_widget(Paragraph::new(header_lines(app, hr)), head);
    let last = match app.view {
        View::Focus => panels::focus(frame, app, body, now),
        View::Overview => panels::overview(frame, app, body, area.height, now),
    };
    footer(frame, app, foot, last);
    if app.help {
        help(frame, area);
    }
    if app.modal.is_some() {
        modal(frame, app, area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, ch};
    use crate::clock::{Probe, Strategy};
    use crate::host::{HostSample, Load};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    const FOCUS_MOCK: &str = include_str!("../../tests/mock/focus-80x26.txt");
    const COMPACT_MOCK: &str = include_str!("../../tests/mock/compact-53.txt");
    const LINES_MOCK: &str = include_str!("../../tests/mock/lines.txt");

    fn screen(a: &App, w: u16, h: u16) -> Vec<String> {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        let now = a
            .gpu(0)
            .and_then(|g| g.sampled_at)
            .unwrap_or_else(Instant::now);
        t.draw(|f| render_at(f, a, now)).unwrap();
        let buf = t.backend().buffer();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| {
                        buf.cell((x, y))
                            .map(|c| c.symbol().to_string())
                            .unwrap_or_default()
                    })
                    .collect::<String>()
            })
            .collect()
    }

    fn mock_host() -> HostSample {
        HostSample {
            load: Some(Load {
                one: 95,
                five: 34,
                fifteen: 18,
            }),
            psi_cpu: Some(0),
            psi_mem: Some(0),
            psi_io: Some(279),
            ram_used: Some(13),
            ram_total: Some(100),
            disk_util: Some(4),
            disk_name: Some("nvme0n1".into()),
        }
    }

    fn mock_app(n: usize) -> App {
        let mut a = app(n);
        let mut s = a.snap.clone().unwrap();
        s.host = Some(mock_host());
        for g in &mut s.gpus {
            g.clock.probes = 1;
            g.clock.probe = Some(Ok(Probe {
                strategy: Strategy::OffsetPower,
                power_mw: Some(250_000),
                default_mw: Some(250_000),
                min_mw: Some(125_000),
                max_mw: Some(300_000),
                offset_mhz: Some(0),
                offset_min: -200,
                offset_max: 0,
                persist: Some(true),
                baseline: false,
                bins: vec![],
            }));
        }
        a.on_snapshot(s);
        a
    }

    fn trimmed(v: &[String]) -> Vec<String> {
        v.iter().map(|l| l.trim_end().to_string()).collect()
    }

    #[test]
    fn focus_view_matches_the_spec_mockup_at_80x26() {
        let a = mock_app(1);
        let got = trimmed(&screen(&a, 80, 26));
        let want: Vec<String> = FOCUS_MOCK
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn focus_view_at_80x24_drops_the_os_line_and_hints_only() {
        let a = mock_app(1);
        let got = trimmed(&screen(&a, 80, 24));
        let want: Vec<String> = FOCUS_MOCK
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect();
        assert_eq!(got[0], want[0]);
        assert_eq!(got[1], want[2]);
        assert_eq!(&got[2..24], &want[3..25]);
    }

    #[test]
    fn compact_panel_matches_the_spec_mockup() {
        let mut a = mock_app(2);
        a.on_key(ch('o'));
        a.cursor = 1;
        let got = screen(&a, 53, 24);
        let want: Vec<&str> = COMPACT_MOCK.lines().collect();
        assert_eq!(&got[7..12], &want[..]);
    }

    #[test]
    fn overview_lines_match_the_spec_mockup() {
        let mut a = mock_app(6);
        let mut s = a.snap.clone().unwrap();
        s.gpus[1].sample.util = Some(0);
        s.gpus[1].sample.vram_used = Some(120 << 20);
        s.gpus[1].sample.power_mw = Some(11_000);
        s.gpus[1].sample.temp_c = Some(34);
        s.gpus[1].sample.fans = vec![23];
        s.gpus[1].sample.throttle = Some(crate::model::throttle::IDLE);
        s.gpus[2].state = crate::sampler::GpuState::Unavailable("backend unavailable".into());
        a.gpus[2].name = "RX 7900 XTX".into();
        a.on_snapshot(s);
        let got = trimmed(&screen(&a, 80, 24));
        let want: Vec<String> = LINES_MOCK.lines().map(String::from).collect();
        assert_eq!(&got[2..5], &want[..]);
    }

    #[test]
    fn hint_rows_have_the_spec_widths() {
        assert_eq!(hint_line(80).width(), 63);
        assert_eq!(hint_line(95).width(), 63);
        assert_eq!(hint_line(96).width(), 93);
    }

    #[test]
    fn row_budgets_follow_the_height() {
        assert_eq!((header_rows(24), hint_rows(24)), (2, 0));
        assert_eq!((header_rows(25), hint_rows(25)), (2, 0));
        assert_eq!((header_rows(26), hint_rows(26)), (3, 1));
        assert_eq!(bar_width(inner_width(80)), 30);
        assert_eq!(bar_width(inner_width(40)), 8);
        assert_eq!(bar_width(inner_width(200)), 40);
    }

    #[test]
    fn overview_breakpoints_follow_the_spec_table() {
        use Overview::*;
        let auto = LayoutMode::Auto;
        for (w, h) in [(80, 24), (80, 26)] {
            assert_eq!(overview_layout(2, w, h, auto), Panels { cols: 1, rows: 2 });
            assert_eq!(overview_layout(3, w, h, auto), Panels { cols: 1, rows: 3 });
            assert_eq!(overview_layout(4, w, h, auto), Panels { cols: 1, rows: 4 });
            assert_eq!(overview_layout(5, w, h, auto), Lines);
            assert_eq!(overview_layout(6, w, h, auto), Lines);
        }
        assert_eq!(
            overview_layout(2, 120, 40, auto),
            Panels { cols: 2, rows: 1 }
        );
        assert_eq!(
            overview_layout(4, 120, 40, auto),
            Panels { cols: 2, rows: 2 }
        );
        assert_eq!(
            overview_layout(6, 120, 40, auto),
            Panels { cols: 2, rows: 3 }
        );
        assert_eq!(
            overview_layout(2, 160, 50, auto),
            Panels { cols: 2, rows: 1 }
        );
        assert_eq!(
            overview_layout(3, 160, 50, auto),
            Panels { cols: 3, rows: 1 }
        );
        assert_eq!(
            overview_layout(6, 200, 50, auto),
            Panels { cols: 3, rows: 2 }
        );
        assert_eq!(overview_layout(2, 200, 50, LayoutMode::Line), Lines);
        assert_eq!(
            overview_layout(2, 200, 50, LayoutMode::Stack),
            Panels { cols: 1, rows: 2 }
        );
        assert_eq!(overview_layout(6, 200, 24, LayoutMode::Stack), Lines);
    }

    #[test]
    fn every_size_shows_every_gpu_without_clipping() {
        for n in 1..=6 {
            for (w, h) in [(80, 24), (80, 26), (120, 40), (200, 50)] {
                let mut a = mock_app(n);
                a.view = View::Overview;
                let s = screen(&a, w, h).join("\n");
                for k in 1..=n {
                    assert!(
                        s.contains(&format!("gpu{k} ")),
                        "n={n} {w}x{h} misses gpu{k}"
                    );
                }
                a.on_key(ch('1'));
                let s = screen(&a, w, h);
                for key in [
                    "util", "vram", "mem-busy", "power", "temp", "fan", "clocks", "pcie",
                    "throttle", "ctl",
                ] {
                    assert!(
                        s.iter().any(|l| l.starts_with(&format!("\u{2502} {key} "))),
                        "n={n} {w}x{h} focus misses {key}"
                    );
                }
                assert!(s.iter().all(|l| l.chars().count() == w as usize));
            }
        }
    }

    #[test]
    fn status_replaces_hints_or_sits_on_the_bottom_border() {
        let mut a = mock_app(1);
        a.say("helper not installed");
        let tall = screen(&a, 80, 26);
        assert_eq!(tall[25].trim_end(), "  helper not installed");
        let short = screen(&a, 80, 24);
        assert!(short[23].starts_with("\u{2514}\u{2500} helper not installed \u{2500}"));
    }

    #[test]
    fn modals_and_help_render_on_top() {
        let mut a = mock_app(1);
        a.on_key(ch('+'));
        let s = screen(&a, 80, 24).join("\n");
        assert!(s.contains(
            "gpu1 GTX 1080 Ti 0000:01:00.0  power 250 -> 263 W  offset +0 -> +0 MHz  y/n"
        ));
        a.on_key(ch('n'));
        a.on_key(ch('?'));
        let s = screen(&a, 80, 24).join("\n");
        assert!(s.contains("sort: vram, sm, cpu, pid"));
    }

    #[test]
    fn lost_and_stale_gpus_say_so() {
        let mut a = mock_app(2);
        let mut s = a.snap.clone().unwrap();
        s.gpus[1].state = crate::sampler::GpuState::Lost;
        a.on_snapshot(s);
        a.view = View::Overview;
        let txt = screen(&a, 80, 24).join("\n");
        assert!(txt.contains("gpu2 GTX 1080 Ti 0000:02:00.0 lost"));
        let t = a.gpu(0).unwrap().sampled_at.unwrap() + std::time::Duration::from_secs(3);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| render_at(f, &a, t)).unwrap();
        let buf = term.backend().buffer();
        let row: String = (0..80)
            .map(|x| buf.cell((x, 2)).unwrap().symbol().to_string())
            .collect();
        assert!(row.contains("gpu1 GTX 1080 Ti 0000:01:00.0 stale"), "{row}");
    }
}
