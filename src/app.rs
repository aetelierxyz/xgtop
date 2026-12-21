use std::cell::Cell;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::clock::{self, Current, Plan, Step, Strategy};
use crate::config::{KillSignal, LayoutMode};
use crate::model::{GpuProcess, Metric, PciBus, Vendor};
use crate::sampler::{Command, GpuSnap, GpuState, Snapshot};

pub const STATUS_TTL: u8 = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct GpuInfo {
    pub number: u8,
    pub bus: PciBus,
    pub vendor: Vendor,
    pub name: String,
    pub arch: String,
    pub metrics: Vec<Metric>,
}

impl GpuInfo {
    pub fn shows(&self, m: Metric) -> bool {
        self.metrics.contains(&m)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    pub hostname: String,
    pub os: String,
    pub kernel: String,
    pub arch: String,
    pub driver: Option<String>,
    pub nvml: Option<String>,
    pub cuda: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Overview,
    Focus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Vram,
    Sm,
    Cpu,
    Pid,
}

impl Sort {
    pub fn key(self) -> &'static str {
        match self {
            Sort::Vram => "vram",
            Sort::Sm => "sm",
            Sort::Cpu => "cpu",
            Sort::Pid => "pid",
        }
    }

    fn next(self) -> Self {
        match self {
            Sort::Vram => Sort::Sm,
            Sort::Sm => Sort::Cpu,
            Sort::Cpu => Sort::Pid,
            Sort::Pid => Sort::Vram,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Modal {
    Kill {
        gpu: usize,
        pid: u32,
        command: String,
        sig: i32,
    },
    Clock {
        gpu: usize,
        plan: Plan,
        persist_off: bool,
    },
    Restore {
        gpu: usize,
    },
    Quit {
        n: usize,
    },
}

#[derive(Debug, PartialEq)]
pub enum Effect {
    None,
    Send(Command),
    PrepareKill { pid: u32 },
    Kill { pid: u32, sig: i32 },
    CancelKill,
    Quit { restore: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub text: String,
    pub ttl: u8,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub interval: Duration,
    pub layout: LayoutMode,
    pub host: bool,
    pub kill_signal: KillSignal,
    pub kill_block: Option<String>,
    pub clock_block: Option<String>,
    pub helper: bool,
    pub my_uid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingClock {
    gpu: usize,
    step: Option<Step>,
    want: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct PendingKill {
    gpu: usize,
    pid: u32,
    command: String,
    sig: i32,
}

pub struct App {
    pub gpus: Vec<GpuInfo>,
    pub header: Header,
    pub warnings: Vec<String>,
    pub opts: Options,
    pub snap: Option<Snapshot>,
    pub view: View,
    pub cursor: usize,
    pub sel: usize,
    sel_pid: Option<u32>,
    pub sort: Sort,
    pub modal: Option<Modal>,
    pub help: bool,
    pub status: Option<Status>,
    pub page: Cell<usize>,
    pending_clock: Option<PendingClock>,
    pending_kill: Option<PendingKill>,
}

pub fn signal_name(sig: i32) -> &'static str {
    match sig {
        libc::SIGTERM => "SIGTERM",
        libc::SIGKILL => "SIGKILL",
        libc::SIGINT => "SIGINT",
        libc::SIGHUP => "SIGHUP",
        libc::SIGQUIT => "SIGQUIT",
        _ => "signal",
    }
}

fn sort_procs(list: &mut [&GpuProcess], sort: Sort) {
    let desc = |a: Option<u64>, b: Option<u64>| b.unwrap_or(0).cmp(&a.unwrap_or(0));
    list.sort_by(|a, b| {
        let o = match sort {
            Sort::Vram => desc(a.vram, b.vram),
            Sort::Sm => desc(a.sm.map(u64::from), b.sm.map(u64::from)),
            Sort::Cpu => desc(a.cpu_pct.map(u64::from), b.cpu_pct.map(u64::from)),
            Sort::Pid => std::cmp::Ordering::Equal,
        };
        o.then(a.pid.cmp(&b.pid))
    });
}

impl App {
    pub fn new(gpus: Vec<GpuInfo>, header: Header, warnings: Vec<String>, opts: Options) -> Self {
        let view = if gpus.len() >= 2 {
            View::Overview
        } else {
            View::Focus
        };
        Self {
            gpus,
            header,
            warnings,
            opts,
            snap: None,
            view,
            cursor: 0,
            sel: 0,
            sel_pid: None,
            sort: Sort::Vram,
            modal: None,
            help: false,
            status: None,
            page: Cell::new(7),
            pending_clock: None,
            pending_kill: None,
        }
    }

    pub fn gpu(&self, i: usize) -> Option<&GpuSnap> {
        self.snap.as_ref().and_then(|s| s.gpus.get(i))
    }

    pub fn changed(&self) -> usize {
        self.snap
            .as_ref()
            .map(|s| s.gpus.iter().filter(|g| g.clock.changed).count())
            .unwrap_or(0)
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.status = Some(Status {
            text: text.into(),
            ttl: STATUS_TTL,
        });
    }

    pub fn status_text(&self) -> Option<&str> {
        self.status
            .as_ref()
            .map(|s| s.text.as_str())
            .or_else(|| self.warnings.first().map(String::as_str))
    }

    pub fn procs(&self, i: usize) -> Vec<&GpuProcess> {
        let mut v: Vec<&GpuProcess> = match self.gpu(i) {
            Some(g) => g.procs.iter().collect(),
            None => Vec::new(),
        };
        sort_procs(&mut v, self.sort);
        v
    }

    pub fn selected(&self) -> Option<&GpuProcess> {
        self.procs(self.cursor).get(self.sel).copied()
    }

    fn reselect(&mut self) {
        let pids: Vec<u32> = self.procs(self.cursor).iter().map(|p| p.pid).collect();
        if pids.is_empty() {
            self.sel = 0;
            self.sel_pid = None;
            return;
        }
        if let Some(pid) = self.sel_pid
            && let Some(i) = pids.iter().position(|p| *p == pid)
        {
            self.sel = i;
            return;
        }
        self.sel = self.sel.min(pids.len() - 1);
        self.sel_pid = Some(pids[self.sel]);
    }

    fn move_sel(&mut self, delta: isize) {
        let n = self.procs(self.cursor).len();
        if n == 0 {
            return;
        }
        let to = (self.sel as isize + delta).clamp(0, n as isize - 1) as usize;
        self.sel = to;
        self.sel_pid = self.procs(self.cursor).get(to).map(|p| p.pid);
    }

    fn focus(&mut self, i: usize) {
        if i >= self.gpus.len() {
            return;
        }
        if i != self.cursor {
            self.sel = 0;
            self.sel_pid = None;
        }
        self.cursor = i;
        self.view = View::Focus;
        self.reselect();
    }

    pub fn stale(&self, i: usize, now: Instant) -> bool {
        match self.gpu(i) {
            Some(g) if g.state == GpuState::Ok => g
                .sampled_at
                .is_some_and(|t| now.saturating_duration_since(t) > self.opts.interval * 2),
            _ => false,
        }
    }

    pub fn stale_deadline(&self, now: Instant) -> Option<Instant> {
        let s = self.snap.as_ref()?;
        s.gpus
            .iter()
            .filter(|g| g.state == GpuState::Ok)
            .filter_map(|g| g.sampled_at)
            .map(|t| t + self.opts.interval * 2 + Duration::from_millis(1))
            .filter(|d| *d > now)
            .min()
    }

    pub fn on_snapshot(&mut self, s: Snapshot) {
        if let Some(st) = self.status.as_mut() {
            if st.ttl <= 1 {
                self.status = None;
            } else {
                st.ttl -= 1;
            }
        }
        for m in &s.messages {
            self.say(m.clone());
        }
        self.snap = Some(s);
        self.resolve_probe();
        self.reselect();
    }

    fn resolve_probe(&mut self) {
        let Some(p) = self.pending_clock else {
            return;
        };
        let Some((busy, probes, probe)) = self
            .gpu(p.gpu)
            .map(|g| (g.clock.busy, g.clock.probes, g.clock.probe.clone()))
        else {
            return;
        };
        if busy || probes < p.want {
            return;
        }
        self.pending_clock = None;
        let n = self.gpus[p.gpu].number;
        match probe {
            Some(Ok(_)) => match p.step {
                Some(step) if self.modal.is_none() => self.open_clock(p.gpu, step),
                Some(_) => {}
                None => self.open_restore(p.gpu),
            },
            Some(Err(e)) => self.say(format!("gpu{n} {e}")),
            None => {}
        }
    }

    fn quit(&mut self) -> Effect {
        let n = self.changed();
        if n > 0 {
            self.modal = Some(Modal::Quit { n });
            Effect::None
        } else {
            Effect::Quit { restore: false }
        }
    }

    pub fn on_key(&mut self, k: KeyEvent) -> Effect {
        let ctrl_c = k.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C'));
        if let Some(m) = self.modal.clone() {
            return self.modal_key(m, k.code);
        }
        if ctrl_c {
            return self.quit();
        }
        if self.help {
            match k.code {
                KeyCode::Esc | KeyCode::Char('?') => self.help = false,
                KeyCode::Char('q') | KeyCode::Char('Q') => return self.quit(),
                _ => {}
            }
            return Effect::None;
        }
        let n = self.gpus.len();
        match k.code {
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => return self.quit(),
            KeyCode::Char('r') | KeyCode::Char('R') => return Effect::Send(Command::Refresh),
            KeyCode::Char(c @ '1'..='6') => self.focus(c as usize - '1' as usize),
            KeyCode::Tab => match self.view {
                View::Overview => self.focus(self.cursor),
                View::Focus => self.view = View::Overview,
            },
            KeyCode::Char('o') => self.view = View::Overview,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('s') => {
                self.sort = self.sort.next();
                self.sel = 0;
                self.sel_pid = None;
                self.reselect();
            }
            KeyCode::Char('k') => return self.kill(self.opts.kill_signal.number()),
            KeyCode::Char('K') => return self.kill(libc::SIGKILL),
            KeyCode::Char('+') => return self.clock_key(Some(Step::Up)),
            KeyCode::Char('-') => return self.clock_key(Some(Step::Down)),
            KeyCode::Char('=') => return self.clock_key(None),
            code if self.view == View::Overview && n > 0 => match code {
                KeyCode::Enter => self.focus(self.cursor),
                KeyCode::Left | KeyCode::Up => self.cursor = (self.cursor + n - 1) % n,
                KeyCode::Right | KeyCode::Down => self.cursor = (self.cursor + 1) % n,
                _ => {}
            },
            code => {
                let page = self.page.get().max(1) as isize;
                match code {
                    KeyCode::Up => self.move_sel(-1),
                    KeyCode::Down => self.move_sel(1),
                    KeyCode::PageUp => self.move_sel(-page),
                    KeyCode::PageDown => self.move_sel(page),
                    KeyCode::Home => self.move_sel(isize::MIN / 2),
                    KeyCode::End => self.move_sel(isize::MAX / 2),
                    _ => {}
                }
            }
        }
        Effect::None
    }

    fn modal_key(&mut self, m: Modal, code: KeyCode) -> Effect {
        match (m, code) {
            (Modal::Kill { .. }, KeyCode::Char('n') | KeyCode::Esc) => {
                self.modal = None;
                Effect::CancelKill
            }
            (_, KeyCode::Char('n') | KeyCode::Esc) => {
                self.modal = None;
                Effect::None
            }
            (Modal::Kill { pid, sig, .. }, KeyCode::Char('y')) => {
                self.modal = None;
                Effect::Kill { pid, sig }
            }
            (Modal::Clock { gpu, plan, .. }, KeyCode::Char('y')) => {
                self.modal = None;
                Effect::Send(Command::Clock(gpu, plan.action))
            }
            (Modal::Restore { gpu }, KeyCode::Char('y')) => {
                self.modal = None;
                Effect::Send(Command::Restore(gpu))
            }
            (Modal::Quit { .. }, KeyCode::Char('y')) => {
                self.modal = None;
                Effect::Quit { restore: true }
            }
            (Modal::Quit { .. }, KeyCode::Char('k')) => {
                self.modal = None;
                Effect::Quit { restore: false }
            }
            _ => Effect::None,
        }
    }

    fn kill(&mut self, sig: i32) -> Effect {
        if self.view != View::Focus {
            self.say("kill: focus a GPU first");
            return Effect::None;
        }
        if let Some(r) = self.opts.kill_block.clone() {
            self.say(r);
            return Effect::None;
        }
        let Some(p) = self.selected().cloned() else {
            self.say("kill: no process selected");
            return Effect::None;
        };
        if p.uid != Some(self.opts.my_uid) {
            self.say(format!("kill {}: denied: not your process", p.pid));
            return Effect::None;
        }
        self.pending_kill = Some(PendingKill {
            gpu: self.cursor,
            pid: p.pid,
            command: p.command.clone(),
            sig,
        });
        Effect::PrepareKill { pid: p.pid }
    }

    pub fn kill_ready(&mut self) {
        if let Some(p) = self.pending_kill.take() {
            self.modal = Some(Modal::Kill {
                gpu: p.gpu,
                pid: p.pid,
                command: p.command,
                sig: p.sig,
            });
        }
    }

    pub fn kill_result(&mut self, pid: u32, text: &str) {
        self.pending_kill = None;
        self.say(format!("kill {pid}: {text}"));
    }

    fn clock_key(&mut self, step: Option<Step>) -> Effect {
        let i = self.cursor;
        let Some(info) = self.gpus.get(i) else {
            return Effect::None;
        };
        let n = info.number;
        if let Some(r) = self.opts.clock_block.clone() {
            self.say(r);
            return Effect::None;
        }
        if !self.opts.helper {
            self.say("helper not installed");
            return Effect::None;
        }
        let Some(g) = self.gpu(i) else {
            return Effect::None;
        };
        match &g.state {
            GpuState::Ok => {}
            GpuState::Lost => {
                self.say(format!("gpu{n} lost"));
                return Effect::None;
            }
            GpuState::Unavailable(u) => {
                let t = format!("gpu{n} {u}");
                self.say(t);
                return Effect::None;
            }
        }
        if g.clock.busy {
            self.say(format!("gpu{n} applying"));
            return Effect::None;
        }
        if step.is_none() {
            if !g.clock.baseline {
                self.say(format!("gpu{n} has no baseline to restore"));
                return Effect::None;
            }
            self.open_restore(i);
            return Effect::None;
        }
        match &g.clock.probe {
            Some(Ok(_)) => {
                if let Some(s) = step {
                    self.open_clock(i, s);
                }
                Effect::None
            }
            _ => {
                self.pending_clock = Some(PendingClock {
                    gpu: i,
                    step,
                    want: g.clock.probes + 1,
                });
                self.say(format!("gpu{n} probing clock control"));
                Effect::Send(Command::Probe(i))
            }
        }
    }

    fn open_restore(&mut self, i: usize) {
        self.modal = Some(Modal::Restore { gpu: i });
    }

    fn open_clock(&mut self, i: usize, step: Step) {
        let n = self.gpus[i].number;
        let Some(g) = self.gpu(i) else {
            return;
        };
        let Some(Ok(p)) = &g.clock.probe else {
            return;
        };
        if p.strategy == Strategy::None {
            self.say(format!("gpu{n} clock control unsupported"));
            return;
        }
        let cur = Current {
            power_mw: g.sample.power_limit_mw.or(p.power_mw).unwrap_or(0),
            offset_mhz: g.sample.vf_offset_mhz.or(p.offset_mhz).unwrap_or(0),
            locked_max: g.clock.locked_max,
        };
        let persist_off = g.sample.persistence.or(p.persist) == Some(false);
        if cur.power_mw == 0 && p.strategy != Strategy::Locked {
            self.say(format!("gpu{n} power limit unknown"));
            return;
        }
        match clock::plan(p, cur, step) {
            Some(plan) => {
                self.modal = Some(Modal::Clock {
                    gpu: i,
                    plan,
                    persist_off,
                })
            }
            None => {
                let edge = if step == Step::Up { "upper" } else { "lower" };
                self.say(format!("gpu{n} at the {edge} limit"));
            }
        }
    }

    pub fn modal_lines(&self, width: usize) -> Vec<String> {
        let Some(m) = &self.modal else {
            return Vec::new();
        };
        let ident = |i: usize| {
            let g = &self.gpus[i];
            format!("gpu{} {} {}", g.number, g.name, g.bus)
        };
        match m {
            Modal::Kill {
                gpu,
                pid,
                command,
                sig,
            } => {
                let n = self.gpus[*gpu].number;
                let tail = format!(" on gpu{n} with {}? y/n", signal_name(*sig));
                let head = format!("kill {pid} ");
                let room = width.saturating_sub(head.len() + tail.len());
                vec![format!("{head}{}{tail}", crate::fmt::trunc(command, room))]
            }
            Modal::Clock {
                gpu,
                plan,
                persist_off,
            } => {
                let mut v = vec![format!("{}  {}  y/n", ident(*gpu), plan.describe())];
                if *persist_off {
                    v.push("persist off: may revert when the driver unloads".into());
                }
                v
            }
            Modal::Restore { gpu } => vec![format!("restore {} baseline? y/n", ident(*gpu))],
            Modal::Quit { n } => vec![format!(
                "restore clocks on {n} GPU{}? y restore and quit, k keep and quit, n stay",
                if *n == 1 { "" } else { "s" }
            )],
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::backend::GpuBackend;
    use crate::backend::fake::{FakeBackend, gtx1080ti};
    use crate::clock::{Action, Probe};
    use crate::model::METRICS;
    use crate::sampler::{GpuSnap, Sampler, Slot};

    pub fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    pub fn ch(c: char) -> KeyEvent {
        key(KeyCode::Char(c))
    }

    pub fn infos(n: usize) -> Vec<GpuInfo> {
        (0..n)
            .map(|i| GpuInfo {
                number: i as u8 + 1,
                bus: PciBus::parse(&format!("0000:{:02x}:00.0", i + 1)).unwrap(),
                vendor: Vendor::Nvidia,
                name: "GTX 1080 Ti".into(),
                arch: "pascal".into(),
                metrics: METRICS.to_vec(),
            })
            .collect()
    }

    pub fn opts() -> Options {
        Options {
            interval: Duration::from_millis(1000),
            layout: LayoutMode::Auto,
            host: true,
            kill_signal: KillSignal::Term,
            kill_block: None,
            clock_block: None,
            helper: true,
            my_uid: 1000,
        }
    }

    pub fn header() -> Header {
        Header {
            hostname: "ultradian-server".into(),
            os: "Ubuntu 24.04.3 LTS".into(),
            kernel: "6.8.0-90-generic".into(),
            arch: "x86_64".into(),
            driver: Some("580.95.05".into()),
            nvml: Some("12.580.95.05".into()),
            cuda: Some("13.0".into()),
        }
    }

    pub fn snapshot(b: &FakeBackend) -> Snapshot {
        let slots = b
            .devices()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, id)| Slot {
                number: i as u8 + 1,
                bus: id.bus,
                backend: Some(0),
                procs: true,
                dev: Some(b.open(id).unwrap()),
                snap: GpuSnap::new(GpuState::Ok),
            })
            .collect();
        let mut s = Sampler::new(
            slots,
            None,
            None,
            Duration::from_millis(1000),
            false,
            true,
            &[],
        );
        s.round();
        s.snapshot()
    }

    pub fn app(n: usize) -> App {
        let b = crate::backend::fake::fleet(n);
        let mut a = App::new(infos(n), header(), Vec::new(), opts());
        a.on_snapshot(snapshot(&b));
        a
    }

    fn probe() -> Probe {
        Probe {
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
        }
    }

    fn resnap(a: &mut App, f: impl FnOnce(&mut Snapshot)) {
        let mut s = a.snap.clone().unwrap();
        s.messages.clear();
        f(&mut s);
        a.on_snapshot(s);
    }

    #[test]
    fn one_gpu_starts_in_focus_and_more_in_overview() {
        assert_eq!(app(1).view, View::Focus);
        assert_eq!(app(2).view, View::Overview);
    }

    #[test]
    fn number_keys_focus_and_tab_toggles() {
        let mut a = app(3);
        a.on_key(ch('2'));
        assert_eq!((a.view, a.cursor), (View::Focus, 1));
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.view, View::Overview);
        a.on_key(key(KeyCode::Right));
        a.on_key(key(KeyCode::Enter));
        assert_eq!((a.view, a.cursor), (View::Focus, 2));
        a.on_key(ch('9'));
        assert_eq!(a.cursor, 2);
        a.on_key(ch('o'));
        assert_eq!(a.view, View::Overview);
        a.on_key(key(KeyCode::Left));
        assert_eq!(a.cursor, 1);
    }

    #[test]
    fn quit_without_changes_needs_no_prompt() {
        let mut a = app(1);
        assert_eq!(a.on_key(ch('q')), Effect::Quit { restore: false });
        assert_eq!(a.on_key(key(KeyCode::Esc)), Effect::Quit { restore: false });
        let ctrl = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(a.on_key(ctrl), Effect::Quit { restore: false });
    }

    #[test]
    fn quit_after_a_change_asks_to_restore() {
        let mut a = app(2);
        resnap(&mut a, |s| s.gpus[1].clock.changed = true);
        assert_eq!(a.on_key(ch('q')), Effect::None);
        assert_eq!(a.modal, Some(Modal::Quit { n: 1 }));
        assert_eq!(a.on_key(ch('x')), Effect::None);
        assert_eq!(a.on_key(ch('n')), Effect::None);
        assert!(a.modal.is_none());
        a.on_key(ch('q'));
        assert_eq!(a.on_key(ch('k')), Effect::Quit { restore: false });
        a.on_key(ch('q'));
        assert_eq!(a.on_key(ch('y')), Effect::Quit { restore: true });
    }

    #[test]
    fn sort_cycles_and_selection_follows_the_pid() {
        let mut a = app(1);
        assert_eq!(a.selected().unwrap().pid, 41123);
        a.on_key(key(KeyCode::Down));
        assert_eq!(a.selected().unwrap().pid, 1711);
        a.on_key(ch('s'));
        assert_eq!(a.sort, Sort::Sm);
        a.on_key(ch('s'));
        a.on_key(ch('s'));
        assert_eq!(a.sort, Sort::Pid);
        assert_eq!(a.procs(0)[0].pid, 1711);
        a.on_key(key(KeyCode::End));
        assert_eq!(a.selected().unwrap().pid, 41123);
        resnap(&mut a, |s| s.gpus[0].procs.reverse());
        assert_eq!(a.selected().unwrap().pid, 41123);
        a.on_key(key(KeyCode::Home));
        assert_eq!(a.sel, 0);
    }

    #[test]
    fn kill_refuses_other_users_and_asks_for_own() {
        let mut a = app(1);
        a.on_key(key(KeyCode::Down));
        assert_eq!(a.on_key(ch('k')), Effect::None);
        assert_eq!(a.status_text(), Some("kill 1711: denied: not your process"));
        a.on_key(key(KeyCode::Up));
        assert_eq!(a.on_key(ch('k')), Effect::PrepareKill { pid: 41123 });
        a.kill_ready();
        assert!(matches!(
            a.modal,
            Some(Modal::Kill {
                pid: 41123,
                sig: libc::SIGTERM,
                ..
            })
        ));
        assert_eq!(
            a.modal_lines(76),
            vec!["kill 41123 python train.py --epochs 40 on gpu1 with SIGTERM? y/n".to_string()]
        );
        assert_eq!(a.on_key(ch('q')), Effect::None);
        assert_eq!(
            a.on_key(ch('y')),
            Effect::Kill {
                pid: 41123,
                sig: libc::SIGTERM
            }
        );
        assert_eq!(a.on_key(ch('K')), Effect::PrepareKill { pid: 41123 });
        a.kill_ready();
        assert!(matches!(
            a.modal,
            Some(Modal::Kill {
                sig: libc::SIGKILL,
                ..
            })
        ));
        assert_eq!(a.on_key(key(KeyCode::Esc)), Effect::CancelKill);
    }

    #[test]
    fn kill_is_blocked_with_a_reason() {
        let mut a = app(1);
        a.opts.kill_block = Some("kill disabled when running as root".into());
        assert_eq!(a.on_key(ch('k')), Effect::None);
        assert_eq!(a.status_text(), Some("kill disabled when running as root"));
        let mut b = app(2);
        assert_eq!(b.on_key(ch('k')), Effect::None);
        assert_eq!(b.status_text(), Some("kill: focus a GPU first"));
    }

    #[test]
    fn clock_keys_without_the_helper_change_nothing() {
        let mut a = app(1);
        a.opts.helper = false;
        for c in ['+', '-', '='] {
            assert_eq!(a.on_key(ch(c)), Effect::None);
            assert_eq!(a.status_text(), Some("helper not installed"));
        }
        assert!(a.modal.is_none());
    }

    #[test]
    fn the_first_clock_key_probes_then_opens_the_modal() {
        let mut a = app(1);
        assert_eq!(a.on_key(ch('+')), Effect::Send(Command::Probe(0)));
        resnap(&mut a, |s| s.gpus[0].clock.busy = true);
        assert!(a.modal.is_none());
        resnap(&mut a, |s| {
            s.gpus[0].clock.busy = false;
            s.gpus[0].clock.probes = 1;
            s.gpus[0].clock.probe = Some(Ok(probe()));
        });
        let Some(Modal::Clock { plan, .. }) = a.modal.clone() else {
            panic!("no clock modal");
        };
        assert_eq!(plan.action, Action::Power(262_500));
        assert_eq!(
            a.modal_lines(76),
            vec![
                "gpu1 GTX 1080 Ti 0000:01:00.0  power 250 -> 263 W  offset +0 -> +0 MHz  y/n"
                    .to_string()
            ]
        );
        assert_eq!(
            a.on_key(ch('y')),
            Effect::Send(Command::Clock(0, Action::Power(262_500)))
        );
    }

    #[test]
    fn a_stale_probe_error_does_not_answer_a_new_probe() {
        let mut a = app(1);
        resnap(&mut a, |s| {
            s.gpus[0].clock.probes = 1;
            s.gpus[0].clock.probe = Some(Err("helper timed out".into()));
        });
        assert_eq!(a.on_key(ch('-')), Effect::Send(Command::Probe(0)));
        resnap(&mut a, |_| {});
        assert_eq!(a.status_text(), Some("gpu1 probing clock control"));
        resnap(&mut a, |s| {
            s.gpus[0].clock.probes = 2;
            s.gpus[0].clock.probe = Some(Ok(probe()));
        });
        assert!(matches!(a.modal, Some(Modal::Clock { .. })));
    }

    #[test]
    fn persistence_off_adds_a_warning_line() {
        let mut a = app(1);
        resnap(&mut a, |s| {
            s.gpus[0].clock.probes = 1;
            s.gpus[0].clock.probe = Some(Ok(probe()));
            s.gpus[0].sample.persistence = Some(false);
        });
        a.on_key(ch('-'));
        let lines = a.modal_lines(76);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1], "persist off: may revert when the driver unloads");
    }

    #[test]
    fn restore_needs_a_baseline() {
        let mut a = app(1);
        assert_eq!(a.on_key(ch('=')), Effect::None);
        assert_eq!(a.status_text(), Some("gpu1 has no baseline to restore"));
        resnap(&mut a, |s| s.gpus[0].clock.baseline = true);
        a.on_key(ch('='));
        assert_eq!(a.modal, Some(Modal::Restore { gpu: 0 }));
        assert_eq!(a.on_key(ch('y')), Effect::Send(Command::Restore(0)));
    }

    #[test]
    fn status_lines_expire_after_five_snapshots() {
        let mut a = app(1);
        a.say("hello");
        for _ in 0..4 {
            resnap(&mut a, |_| {});
            assert_eq!(a.status_text(), Some("hello"));
        }
        resnap(&mut a, |_| {});
        assert_eq!(a.status_text(), None);
        a.warnings.push("clock changes active".into());
        assert_eq!(a.status_text(), Some("clock changes active"));
    }

    #[test]
    fn a_gpu_goes_stale_after_two_intervals() {
        let a = app(1);
        let t = a.gpu(0).unwrap().sampled_at.unwrap();
        assert!(!a.stale(0, t + Duration::from_millis(2000)));
        assert!(a.stale(0, t + Duration::from_millis(2001)));
        assert_eq!(a.stale_deadline(t), Some(t + Duration::from_millis(2001)));
        assert_eq!(a.stale_deadline(t + Duration::from_secs(3)), None);
    }

    #[test]
    fn help_swallows_keys_until_closed() {
        let mut a = app(1);
        a.on_key(ch('?'));
        assert!(a.help);
        assert_eq!(a.on_key(ch('k')), Effect::None);
        assert!(a.help);
        a.on_key(key(KeyCode::Esc));
        assert!(!a.help);
    }

    #[test]
    fn refresh_goes_to_the_sampler() {
        let mut a = app(1);
        assert_eq!(a.on_key(ch('r')), Effect::Send(Command::Refresh));
    }

    #[test]
    fn gpu_snapshot_lookup_is_by_index() {
        let b = FakeBackend::new(vec![gtx1080ti("0000:01:00.0", 0)]);
        let s = snapshot(&b);
        assert_eq!(s.gpus.len(), 1);
    }
}
