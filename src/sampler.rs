use std::os::fd::RawFd;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::backend::{BackendError, GpuDevice};
use crate::clock::{self, Action, HELPER_TIMEOUT, Probe, Reply};
use crate::host::{HostSample, HostSource};
use crate::model::{GpuEvent, GpuProcess, MetricSet, PciBus, Sample};
use crate::procs::ProcTable;

pub const SHUTDOWN_BUDGET: Duration = Duration::from_secs(5);
const PCIE_GAP: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Refresh,
    Probe(usize),
    Clock(usize, Action),
    Restore(usize),
    Shutdown { restore: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub enum GpuState {
    Ok,
    Lost,
    Unavailable(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClockInfo {
    pub probe: Option<Result<Probe, String>>,
    pub busy: bool,
    pub changed: bool,
    pub baseline: bool,
    pub locked_max: Option<u32>,
    pub probes: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GpuSnap {
    pub state: GpuState,
    pub sample: Sample,
    pub procs: Vec<GpuProcess>,
    pub sampled_at: Option<Instant>,
    pub clock: ClockInfo,
}

impl GpuSnap {
    pub fn new(state: GpuState) -> Self {
        Self {
            state,
            sample: Sample::default(),
            procs: Vec::new(),
            sampled_at: None,
            clock: ClockInfo::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub seq: u64,
    pub round: u64,
    pub unix_ms: u64,
    pub gpus: Vec<GpuSnap>,
    pub host: Option<HostSample>,
    pub messages: Vec<String>,
    pub done: bool,
}

pub struct Slot {
    pub number: u8,
    pub bus: PciBus,
    pub backend: Option<usize>,
    pub procs: bool,
    pub dev: Option<Box<dyn GpuDevice>>,
    pub snap: GpuSnap,
}

pub struct Sampler {
    slots: Vec<Slot>,
    host: Option<HostSource>,
    table: ProcTable,
    foreign_ns: bool,
    helper: Option<PathBuf>,
    interval: Duration,
    full: bool,
    round: u64,
    seq: u64,
    last_round: Option<Instant>,
    last_pcie: Option<Instant>,
    messages: Vec<String>,
}

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn helper_text(code: &str, text: &str) -> String {
    if text.is_empty() {
        code.replace('_', " ")
    } else {
        text.to_string()
    }
}

impl Sampler {
    pub fn new(
        mut slots: Vec<Slot>,
        host: Option<HostSource>,
        helper: Option<PathBuf>,
        interval: Duration,
        full: bool,
        foreign_ns: bool,
        baselines: &[PciBus],
    ) -> Self {
        for s in &mut slots {
            s.snap.clock.baseline = baselines.contains(&s.bus);
        }
        Self {
            slots,
            host,
            table: ProcTable::new(),
            foreign_ns,
            helper,
            interval,
            full,
            round: 0,
            seq: 0,
            last_round: None,
            last_pcie: None,
            messages: Vec::new(),
        }
    }

    fn metric_set(&self, now: Instant) -> MetricSet {
        let r = self.round;
        if self.full || r == 0 {
            return MetricSet::ALL;
        }
        let mut set = MetricSet::FAST;
        if r.is_multiple_of(2) {
            set = set.with(MetricSet::EVERY2);
            if self
                .last_pcie
                .is_none_or(|t| now.duration_since(t) >= PCIE_GAP)
            {
                set = set.with(MetricSet::PCIE);
            }
        }
        if r.is_multiple_of(10) {
            set = set.with(MetricSet::EVERY10);
        }
        set
    }

    pub fn round(&mut self) {
        let now = Instant::now();
        let dt_ms = self
            .last_round
            .map(|t| now.duration_since(t).as_millis() as u64)
            .unwrap_or(0);
        let set = self.metric_set(now);
        if set.has(MetricSet::PCIE) {
            self.last_pcie = Some(now);
        }
        let mut dead: Vec<(usize, String)> = Vec::new();
        for slot in &mut self.slots {
            if slot.snap.state != GpuState::Ok {
                continue;
            }
            let Some(dev) = slot.dev.as_mut() else {
                continue;
            };
            let mut events = Vec::new();
            let res = dev
                .events(&mut events)
                .and_then(|_| dev.sample(set, &mut slot.snap.sample))
                .and_then(|_| {
                    if slot.procs {
                        dev.processes(&mut slot.snap.procs)
                    } else {
                        slot.snap.procs.clear();
                        Ok(())
                    }
                });
            for e in events {
                match e {
                    GpuEvent::Xid(code) => {
                        self.messages.push(format!("gpu{} xid {code}", slot.number))
                    }
                }
            }
            match res {
                Ok(()) => slot.snap.sampled_at = Some(now),
                Err(BackendError::GpuLost) => {
                    slot.snap.state = GpuState::Lost;
                    slot.snap.sample = Sample::default();
                    slot.snap.procs.clear();
                    slot.dev = None;
                    self.messages.push(format!("gpu{} lost", slot.number));
                }
                Err(BackendError::LibraryUnavailable(e)) => {
                    if let Some(b) = slot.backend {
                        dead.push((b, e));
                    }
                }
                Err(e) => self.messages.push(format!("gpu{}: {e}", slot.number)),
            }
        }
        for (b, e) in dead {
            for slot in self.slots.iter_mut().filter(|s| s.backend == Some(b)) {
                slot.snap.state = GpuState::Unavailable("backend unavailable".into());
                slot.dev = None;
            }
            self.messages.push(format!("backend unavailable: {e}"));
        }
        let mut lists: Vec<Vec<GpuProcess>> = self
            .slots
            .iter_mut()
            .map(|s| std::mem::take(&mut s.snap.procs))
            .collect();
        self.table.enrich(&mut lists, self.foreign_ns);
        for (s, l) in self.slots.iter_mut().zip(lists) {
            s.snap.procs = l;
        }
        if let Some(h) = self.host.as_mut() {
            h.tick(self.round, dt_ms);
        }
        self.round += 1;
        self.last_round = Some(now);
    }

    pub fn snapshot(&mut self) -> Snapshot {
        self.seq += 1;
        Snapshot {
            seq: self.seq,
            round: self.round,
            unix_ms: unix_ms(),
            gpus: self.slots.iter().map(|s| s.snap.clone()).collect(),
            host: self.host.as_ref().map(|h| h.sample.clone()),
            messages: std::mem::take(&mut self.messages),
            done: false,
        }
    }

    fn helper_call(&self, args: &[String], timeout: Duration) -> Result<Reply, String> {
        match &self.helper {
            None => Err("helper not installed".into()),
            Some(h) => clock::run_helper(h, args, timeout),
        }
    }

    fn refresh_ctl(&mut self, i: usize) {
        let slot = &mut self.slots[i];
        if let Some(dev) = slot.dev.as_mut() {
            let _ = dev.sample(MetricSet::EVERY2, &mut slot.snap.sample);
        }
    }

    pub fn probe(&mut self, i: usize) {
        let bus = self.slots[i].bus;
        let res = match self.helper_call(&["probe".into(), bus.to_string()], HELPER_TIMEOUT) {
            Ok(r @ Reply::Ok(_)) => {
                clock::parse_probe(&r).ok_or_else(|| "helper: unreadable probe".to_string())
            }
            Ok(Reply::Err(code, text)) => Err(helper_text(&code, &text)),
            Err(e) => Err(e),
        };
        let slot = &mut self.slots[i];
        let res = res.map(|mut p| {
            if let Some(dev) = slot.dev.as_mut()
                && let Ok(Some(cs)) = dev.clock_state()
            {
                p.bins = cs.gr_bins;
            }
            p
        });
        if let Ok(p) = &res {
            slot.snap.clock.baseline = p.baseline;
        }
        slot.snap.clock.probe = Some(res);
        slot.snap.clock.probes += 1;
        slot.snap.clock.busy = false;
    }

    pub fn apply(&mut self, i: usize, a: Action) {
        let bus = self.slots[i].bus;
        let n = self.slots[i].number;
        let res = self.helper_call(&clock::action_args(a, bus), HELPER_TIMEOUT);
        let slot = &mut self.slots[i];
        slot.snap.clock.busy = false;
        match res {
            Ok(Reply::Ok(_)) => {
                slot.snap.clock.changed = true;
                slot.snap.clock.baseline = true;
                if let Some(Ok(p)) = slot.snap.clock.probe.as_mut() {
                    match a {
                        Action::Power(mw) => p.power_mw = Some(mw),
                        Action::Offset(m) => p.offset_mhz = Some(m),
                        Action::Locked(..) => {}
                    }
                }
                let msg = match a {
                    Action::Power(mw) => format!("gpu{n} power limit {} W", crate::fmt::watts(mw)),
                    Action::Offset(m) => format!("gpu{n} offset {m:+} MHz"),
                    Action::Locked(_, hi) => {
                        slot.snap.clock.locked_max = Some(hi);
                        format!("gpu{n} locked max {hi} MHz")
                    }
                };
                self.messages.push(msg);
                self.refresh_ctl(i);
            }
            Ok(Reply::Err(code, text)) => self
                .messages
                .push(format!("gpu{n} clock: {}", helper_text(&code, &text))),
            Err(e) => self.messages.push(format!("gpu{n} clock: {e}")),
        }
    }

    pub fn restore(&mut self, i: usize, timeout: Duration) -> bool {
        let bus = self.slots[i].bus;
        let n = self.slots[i].number;
        let res = self.helper_call(&["restore".into(), bus.to_string()], timeout);
        let slot = &mut self.slots[i];
        slot.snap.clock.busy = false;
        match res {
            Ok(r @ Reply::Ok(_)) => {
                slot.snap.clock.changed = false;
                slot.snap.clock.baseline = false;
                slot.snap.clock.locked_max = None;
                if let Some(Ok(p)) = slot.snap.clock.probe.as_mut() {
                    if let Some(v) = r.get("power_mw").and_then(|v| v.parse().ok()) {
                        p.power_mw = Some(v);
                    }
                    if let Some(v) = r.get("offset_mhz").and_then(|v| v.parse().ok()) {
                        p.offset_mhz = Some(v);
                    }
                    p.baseline = false;
                }
                self.messages.push(format!("gpu{n} restored"));
                self.refresh_ctl(i);
                true
            }
            Ok(Reply::Err(code, text)) => {
                self.messages
                    .push(format!("gpu{n} restore: {}", helper_text(&code, &text)));
                false
            }
            Err(e) => {
                self.messages.push(format!("gpu{n} restore: {e}"));
                false
            }
        }
    }

    pub fn restore_changed(&mut self, budget: Duration) {
        let deadline = Instant::now() + budget;
        for i in 0..self.slots.len() {
            if !self.slots[i].snap.clock.changed {
                continue;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let n = self.slots[i].number;
                self.messages.push(format!("gpu{n} restore: out of time"));
                continue;
            }
            self.restore(i, left);
        }
    }

    fn set_busy(&mut self, i: usize) -> bool {
        match self.slots.get_mut(i) {
            Some(s) => {
                s.snap.clock.busy = true;
                true
            }
            None => false,
        }
    }

    fn publish(&mut self, tx: &Sender<Snapshot>, wake: RawFd) -> bool {
        let s = self.snapshot();
        if tx.send(s).is_err() {
            return false;
        }
        poke(wake);
        true
    }

    pub fn run(mut self, tx: Sender<Snapshot>, rx: Receiver<Command>, wake: RawFd) {
        let mut next = Instant::now();
        loop {
            let now = Instant::now();
            if now >= next {
                self.round();
                if !self.publish(&tx, wake) {
                    return;
                }
                next += self.interval;
                if next <= now {
                    next = now + self.interval;
                }
            }
            let cmd = match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            match cmd {
                Command::Refresh => next = Instant::now(),
                Command::Probe(i) | Command::Clock(i, _) | Command::Restore(i)
                    if !self.set_busy(i) => {}
                Command::Probe(i) => {
                    if !self.publish(&tx, wake) {
                        return;
                    }
                    self.probe(i);
                    if !self.publish(&tx, wake) {
                        return;
                    }
                }
                Command::Clock(i, a) => {
                    if !self.publish(&tx, wake) {
                        return;
                    }
                    self.apply(i, a);
                    if !self.publish(&tx, wake) {
                        return;
                    }
                }
                Command::Restore(i) => {
                    if !self.publish(&tx, wake) {
                        return;
                    }
                    self.restore(i, HELPER_TIMEOUT);
                    if !self.publish(&tx, wake) {
                        return;
                    }
                }
                Command::Shutdown { restore } => {
                    if restore {
                        self.restore_changed(SHUTDOWN_BUDGET);
                    }
                    let mut s = self.snapshot();
                    s.done = true;
                    let _ = tx.send(s);
                    poke(wake);
                    return;
                }
            }
        }
    }

    pub fn spawn(
        self,
        tx: Sender<Snapshot>,
        rx: Receiver<Command>,
        wake: RawFd,
    ) -> std::io::Result<JoinHandle<()>> {
        std::thread::Builder::new()
            .name("sampler".into())
            .spawn(move || self.run(tx, rx, wake))
    }
}

fn poke(fd: RawFd) {
    if fd >= 0 {
        let b = [1u8];
        unsafe {
            libc::write(fd, b.as_ptr().cast(), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::GpuBackend;
    use crate::backend::fake::{FakeBackend, gtx1080ti};

    fn slots(b: &FakeBackend) -> Vec<Slot> {
        b.devices()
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
            .collect()
    }

    fn sampler(b: &FakeBackend) -> Sampler {
        Sampler::new(
            slots(b),
            None,
            None,
            Duration::from_millis(100),
            false,
            true,
            &[],
        )
    }

    #[test]
    fn cadence_follows_the_schedule() {
        let b = FakeBackend::new(vec![gtx1080ti("0000:01:00.0", 0)]);
        let mut s = sampler(&b);
        let t0 = Instant::now();
        assert_eq!(s.metric_set(t0), MetricSet::ALL);
        s.round = 1;
        assert_eq!(s.metric_set(t0), MetricSet::FAST);
        s.round = 2;
        s.last_pcie = Some(t0);
        assert!(!s.metric_set(t0).has(MetricSet::PCIE));
        assert!(s.metric_set(t0).has(MetricSet::EVERY2));
        assert!(s.metric_set(t0 + PCIE_GAP).has(MetricSet::PCIE));
        s.round = 10;
        assert!(s.metric_set(t0).has(MetricSet::EVERY10));
        s.full = true;
        s.round = 3;
        assert_eq!(s.metric_set(t0), MetricSet::ALL);
    }

    #[test]
    fn a_round_fills_samples_and_processes() {
        let b = FakeBackend::new(vec![
            gtx1080ti("0000:01:00.0", 0),
            gtx1080ti("0000:02:00.0", 1),
        ]);
        let mut s = sampler(&b);
        s.round();
        let snap = s.snapshot();
        assert_eq!(snap.gpus.len(), 2);
        assert_eq!(snap.gpus[0].sample.util, Some(61));
        assert_eq!(snap.gpus[1].procs.len(), 2);
        assert!(snap.gpus[0].sampled_at.is_some());
        assert_eq!(snap.seq, 1);
        assert_eq!(snap.round, 1);
    }

    #[test]
    fn a_lost_gpu_stops_sampling_and_says_so() {
        let mut g = gtx1080ti("0000:01:00.0", 0);
        g.lose_after = Some(1);
        let b = FakeBackend::new(vec![g, gtx1080ti("0000:02:00.0", 1)]);
        let mut s = sampler(&b);
        s.round();
        s.round();
        let snap = s.snapshot();
        assert_eq!(snap.gpus[0].state, GpuState::Lost);
        assert_eq!(snap.gpus[1].state, GpuState::Ok);
        assert!(snap.messages.iter().any(|m| m == "gpu1 lost"));
        s.round();
        assert!(s.snapshot().messages.is_empty());
    }

    #[test]
    fn clock_keys_without_the_helper_report_it() {
        let b = FakeBackend::new(vec![gtx1080ti("0000:01:00.0", 0)]);
        let mut s = sampler(&b);
        s.probe(0);
        let snap = s.snapshot();
        assert_eq!(
            snap.gpus[0].clock.probe,
            Some(Err("helper not installed".into()))
        );
        s.apply(0, Action::Power(260_000));
        assert_eq!(
            s.snapshot().messages,
            vec!["gpu1 clock: helper not installed".to_string()]
        );
        assert!(!s.restore(0, Duration::from_secs(1)));
    }

    #[test]
    fn baselines_from_an_earlier_session_mark_the_gpu() {
        let b = FakeBackend::new(vec![
            gtx1080ti("0000:01:00.0", 0),
            gtx1080ti("0000:02:00.0", 1),
        ]);
        let bus = PciBus::parse("0000:02:00.0").unwrap();
        let mut s = Sampler::new(
            slots(&b),
            None,
            None,
            Duration::from_millis(100),
            false,
            true,
            &[bus],
        );
        let snap = s.snapshot();
        assert!(!snap.gpus[0].clock.baseline);
        assert!(snap.gpus[1].clock.baseline);
    }

    #[test]
    fn the_thread_answers_shutdown_with_a_final_snapshot() {
        let b = FakeBackend::new(vec![gtx1080ti("0000:01:00.0", 0)]);
        let s = sampler(&b);
        let (tx, rx) = std::sync::mpsc::channel();
        let (ctx, crx) = std::sync::mpsc::channel();
        let h = s.spawn(tx, crx, -1).unwrap();
        let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!first.done);
        ctx.send(Command::Refresh).unwrap();
        ctx.send(Command::Shutdown { restore: true }).unwrap();
        let mut last = first;
        while let Ok(s) = rx.recv_timeout(Duration::from_secs(5)) {
            let done = s.done;
            last = s;
            if done {
                break;
            }
        }
        assert!(last.done);
        h.join().unwrap();
    }
}
