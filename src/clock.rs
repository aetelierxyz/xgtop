use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::model::PciBus;

pub const HELPER_PATHS: [&str; 2] = [
    "/usr/libexec/xgtop/xgtop-helper",
    "/usr/local/libexec/xgtop/xgtop-helper",
];
pub const BASELINE_DIR: &str = "/run/xgtop";
pub const OFFSET_STEP: i32 = 15;
pub const HELPER_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    Locked,
    OffsetPower,
    Power,
    None,
}

impl Strategy {
    pub fn key(self) -> &'static str {
        match self {
            Strategy::Locked => "locked",
            Strategy::OffsetPower => "offset+power",
            Strategy::Power => "power",
            Strategy::None => "none",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "locked" => Some(Strategy::Locked),
            "offset+power" => Some(Strategy::OffsetPower),
            "power" => Some(Strategy::Power),
            "none" => Some(Strategy::None),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Probe {
    pub strategy: Strategy,
    pub power_mw: Option<u32>,
    pub default_mw: Option<u32>,
    pub min_mw: Option<u32>,
    pub max_mw: Option<u32>,
    pub offset_mhz: Option<i32>,
    pub offset_min: i32,
    pub offset_max: i32,
    pub persist: Option<bool>,
    pub baseline: bool,
    pub bins: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Ok(Vec<(String, String)>),
    Err(String, String),
}

impl Reply {
    pub fn get(&self, k: &str) -> Option<&str> {
        match self {
            Reply::Ok(kv) => kv.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str()),
            Reply::Err(..) => None,
        }
    }
}

pub fn parse_reply(line: &str) -> Option<Reply> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("ok") {
        if !rest.is_empty() && !rest.starts_with(' ') {
            return None;
        }
        let kv = rest
            .split_whitespace()
            .filter_map(|p| p.split_once('='))
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        return Some(Reply::Ok(kv));
    }
    let rest = line.strip_prefix("err ")?;
    let (code, text) = rest.split_once(' ').unwrap_or((rest, ""));
    Some(Reply::Err(code.to_string(), text.to_string()))
}

pub fn parse_probe(r: &Reply) -> Option<Probe> {
    let strategy = Strategy::parse(r.get("strategy")?)?;
    let num = |k: &str| r.get(k).and_then(|v| v.parse::<u32>().ok());
    let int = |k: &str| r.get(k).and_then(|v| v.parse::<i32>().ok());
    Some(Probe {
        strategy,
        power_mw: num("power_mw"),
        default_mw: num("power_default_mw"),
        min_mw: num("power_min_mw"),
        max_mw: num("power_max_mw"),
        offset_mhz: int("offset_mhz"),
        offset_min: int("offset_min_mhz").unwrap_or(0),
        offset_max: int("offset_max_mhz").unwrap_or(0),
        persist: r.get("persist").map(|v| v == "1"),
        baseline: r.get("baseline") == Some("1"),
        bins: Vec::new(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Power(u32),
    Offset(i32),
    Locked(u32, u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Current {
    pub power_mw: u32,
    pub offset_mhz: i32,
    pub locked_max: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub action: Action,
    pub power: (u32, u32),
    pub offset: (i32, i32),
}

impl Plan {
    pub fn describe(&self) -> String {
        match self.action {
            Action::Locked(_, max) => format!("locked max {max} MHz"),
            _ => format!(
                "power {} -> {} W  offset {:+} -> {:+} MHz",
                crate::fmt::watts(self.power.0),
                crate::fmt::watts(self.power.1),
                self.offset.0,
                self.offset.1
            ),
        }
    }
}

fn power_step(p: &Probe) -> u32 {
    let base = p.default_mw.or(p.power_mw).unwrap_or(100_000);
    (base / 20).max(1000)
}

pub fn plan(p: &Probe, cur: Current, step: Step) -> Option<Plan> {
    let lo = p.min_mw.unwrap_or(cur.power_mw);
    let hi = p.max_mw.unwrap_or(cur.power_mw);
    let ps = power_step(p);
    let pw = cur.power_mw;
    let off = cur.offset_mhz;
    let power = |to: u32| Plan {
        action: Action::Power(to),
        power: (pw, to),
        offset: (off, off),
    };
    let offset = |to: i32| Plan {
        action: Action::Offset(to),
        power: (pw, pw),
        offset: (off, to),
    };
    match (p.strategy, step) {
        (Strategy::None, _) => None,
        (Strategy::Power, Step::Up) => (pw < hi).then(|| power(pw.saturating_add(ps).min(hi))),
        (Strategy::Power, Step::Down) => (pw > lo).then(|| power(pw.saturating_sub(ps).max(lo))),
        (Strategy::OffsetPower, Step::Up) => {
            if off < 0 {
                Some(offset((off + OFFSET_STEP).min(0)))
            } else if pw < hi {
                Some(power(pw.saturating_add(ps).min(hi)))
            } else if off < p.offset_max {
                Some(offset((off + OFFSET_STEP).min(p.offset_max)))
            } else {
                None
            }
        }
        (Strategy::OffsetPower, Step::Down) => {
            if off > 0 {
                Some(offset((off - OFFSET_STEP).max(0)))
            } else if pw > lo {
                Some(power(pw.saturating_sub(ps).max(lo)))
            } else if off > p.offset_min {
                Some(offset((off - OFFSET_STEP).max(p.offset_min)))
            } else {
                None
            }
        }
        (Strategy::Locked, s) => {
            let bins = &p.bins;
            let (&first, &top) = (bins.first()?, bins.last()?);
            let cur_max = cur.locked_max.unwrap_or(top);
            let idx = bins
                .iter()
                .position(|&b| b >= cur_max)
                .unwrap_or(bins.len() - 1);
            let to = match s {
                Step::Up if idx + 1 < bins.len() => bins[idx + 1],
                Step::Down if idx > 0 => bins[idx - 1],
                _ => return None,
            };
            Some(Plan {
                action: Action::Locked(first, to),
                power: (pw, pw),
                offset: (off, off),
            })
        }
    }
}

pub fn action_args(a: Action, bus: PciBus) -> Vec<String> {
    match a {
        Action::Power(mw) => vec!["power".into(), bus.to_string(), mw.to_string()],
        Action::Offset(m) => vec!["offset".into(), bus.to_string(), m.to_string()],
        Action::Locked(lo, hi) => vec![
            "locked".into(),
            bus.to_string(),
            lo.to_string(),
            hi.to_string(),
        ],
    }
}

pub fn find_helper() -> Option<PathBuf> {
    HELPER_PATHS
        .iter()
        .map(PathBuf::from)
        .find(|p| executable(p))
}

fn executable(p: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

pub fn run_helper(path: &Path, args: &[String], timeout: Duration) -> Result<Reply, String> {
    let mut child = Command::new(path)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("helper: {e}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("helper timed out".into());
            }
            Err(e) => return Err(format!("helper: {e}")),
        }
    }
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = so.read_to_string(&mut out);
    }
    let line = out.lines().next().unwrap_or("");
    parse_reply(line).ok_or_else(|| format!("helper: unreadable reply {line:?}"))
}

pub fn parse_baseline_name(name: &str) -> Option<PciBus> {
    PciBus::parse(name.strip_suffix(".baseline")?)
}

pub fn baselines() -> Vec<PciBus> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(BASELINE_DIR) {
        for e in rd.flatten() {
            if let Some(b) = parse_baseline_name(&e.file_name().to_string_lossy()) {
                out.push(b);
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(strategy: Strategy) -> Probe {
        Probe {
            strategy,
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

    fn cur(p: u32, o: i32) -> Current {
        Current {
            power_mw: p,
            offset_mhz: o,
            locked_max: None,
        }
    }

    #[test]
    fn replies_parse_ok_and_err() {
        let r = parse_reply("ok strategy=power power_mw=250000\n").unwrap();
        assert_eq!(r.get("strategy"), Some("power"));
        assert_eq!(
            parse_reply("err owner pid 7 uid 1001"),
            Some(Reply::Err("owner".into(), "pid 7 uid 1001".into()))
        );
        assert!(parse_reply("okay").is_none());
        assert!(parse_reply("").is_none());
    }

    #[test]
    fn probe_replies_fill_limits() {
        let r = parse_reply("ok strategy=offset+power power_mw=250000 power_default_mw=250000 power_min_mw=125000 power_max_mw=300000 offset_mhz=0 offset_min_mhz=-200 offset_max_mhz=0 persist=1 baseline=0").unwrap();
        let p = parse_probe(&r).unwrap();
        assert_eq!(p, probe(Strategy::OffsetPower));
    }

    #[test]
    fn power_steps_are_five_percent_of_default_and_clamped() {
        let p = probe(Strategy::Power);
        assert_eq!(
            plan(&p, cur(250_000, 0), Step::Up).unwrap().action,
            Action::Power(262_500)
        );
        assert_eq!(
            plan(&p, cur(295_000, 0), Step::Up).unwrap().action,
            Action::Power(300_000)
        );
        assert!(plan(&p, cur(300_000, 0), Step::Up).is_none());
        assert_eq!(
            plan(&p, cur(130_000, 0), Step::Down).unwrap().action,
            Action::Power(125_000)
        );
        assert!(plan(&p, cur(125_000, 0), Step::Down).is_none());
    }

    #[test]
    fn the_offset_power_ladder_is_ordered() {
        let mut p = probe(Strategy::OffsetPower);
        assert_eq!(
            plan(&p, cur(250_000, -30), Step::Up).unwrap().action,
            Action::Offset(-15)
        );
        assert_eq!(
            plan(&p, cur(250_000, 0), Step::Up).unwrap().action,
            Action::Power(262_500)
        );
        assert!(plan(&p, cur(300_000, 0), Step::Up).is_none());
        p.offset_max = 30;
        assert_eq!(
            plan(&p, cur(300_000, 0), Step::Up).unwrap().action,
            Action::Offset(15)
        );
        assert_eq!(
            plan(&p, cur(300_000, 30), Step::Down).unwrap().action,
            Action::Offset(15)
        );
        assert_eq!(
            plan(&p, cur(300_000, 0), Step::Down).unwrap().action,
            Action::Power(287_500)
        );
        assert_eq!(
            plan(&p, cur(125_000, 0), Step::Down).unwrap().action,
            Action::Offset(-15)
        );
        assert_eq!(
            plan(&p, cur(125_000, -195), Step::Down).unwrap().action,
            Action::Offset(-200)
        );
        assert!(plan(&p, cur(125_000, -200), Step::Down).is_none());
    }

    #[test]
    fn a_default_offset_cap_of_zero_means_up_only_raises_power() {
        let p = probe(Strategy::OffsetPower);
        let mut c = cur(250_000, 0);
        let mut seen = Vec::new();
        while let Some(pl) = plan(&p, c, Step::Up) {
            seen.push(pl.action);
            match pl.action {
                Action::Power(w) => c.power_mw = w,
                Action::Offset(o) => c.offset_mhz = o,
                Action::Locked(..) => unreachable!(),
            }
        }
        assert!(seen.iter().all(|a| matches!(a, Action::Power(_))));
        assert_eq!(c.power_mw, 300_000);
    }

    #[test]
    fn locked_steps_walk_the_bins() {
        let mut p = probe(Strategy::Locked);
        p.bins = vec![1000, 1500, 1900];
        let c = cur(250_000, 0);
        assert!(plan(&p, c, Step::Up).is_none());
        assert_eq!(
            plan(&p, c, Step::Down).unwrap().action,
            Action::Locked(1000, 1500)
        );
        let c = Current {
            locked_max: Some(1500),
            ..c
        };
        assert_eq!(
            plan(&p, c, Step::Up).unwrap().action,
            Action::Locked(1000, 1900)
        );
        p.bins.clear();
        assert!(plan(&p, c, Step::Down).is_none());
    }

    #[test]
    fn none_strategy_never_plans() {
        assert!(plan(&probe(Strategy::None), cur(250_000, 0), Step::Up).is_none());
    }

    #[test]
    fn plans_describe_both_values() {
        let p = probe(Strategy::Power);
        let pl = plan(&p, cur(250_000, 0), Step::Up).unwrap();
        assert_eq!(pl.describe(), "power 250 -> 263 W  offset +0 -> +0 MHz");
    }

    #[test]
    fn helper_arguments_name_the_bus() {
        let b = PciBus::parse("0000:01:00.0").unwrap();
        assert_eq!(
            action_args(Action::Power(263_000), b),
            vec!["power", "0000:01:00.0", "263000"]
        );
        assert_eq!(
            action_args(Action::Offset(-15), b),
            vec!["offset", "0000:01:00.0", "-15"]
        );
    }

    #[test]
    fn baseline_names_carry_the_bus() {
        assert_eq!(
            parse_baseline_name("0000:01:00.0.baseline"),
            PciBus::parse("0000:01:00.0")
        );
        assert_eq!(parse_baseline_name("0000:01:00.0.tmp"), None);
    }
}
