pub const MAX_ARG: usize = 32;
pub const THERMAL_MARGIN_C: u32 = 5;
pub const SW_THERMAL: u64 = 0x20;
pub const HW_THERMAL: u64 = 0x40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bus {
    pub domain: u32,
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
}

impl Bus {
    pub fn parse(s: &str) -> Option<Self> {
        let (dom, rest) = s.split_once(':')?;
        let (bus, rest) = rest.split_once(':')?;
        let (dev, func) = rest.split_once('.')?;
        let hex = |t: &str, max: usize| {
            !t.is_empty() && t.len() <= max && t.bytes().all(|b| b.is_ascii_hexdigit())
        };
        if !hex(dom, 8)
            || bus.len() != 2
            || dev.len() != 2
            || func.len() != 1
            || !hex(bus, 2)
            || !hex(dev, 2)
            || !hex(func, 1)
        {
            return None;
        }
        let b = Bus {
            domain: u32::from_str_radix(dom, 16).ok()?,
            bus: u8::from_str_radix(bus, 16).ok()?,
            dev: u8::from_str_radix(dev, 16).ok()?,
            func: u8::from_str_radix(func, 16).ok()?,
        };
        if b.domain > 0xffff || b.dev > 0x1f || b.func > 7 {
            return None;
        }
        Some(b)
    }

    pub fn key(&self) -> String {
        format!(
            "{:04x}:{:02x}:{:02x}.{:x}",
            self.domain, self.bus, self.dev, self.func
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cmd {
    Probe(Bus),
    Power(Bus, u32),
    Offset(Bus, i32),
    Locked(Bus, u32, u32),
    Restore(Bus),
}

impl Cmd {
    pub fn bus(&self) -> Bus {
        match self {
            Cmd::Probe(b)
            | Cmd::Power(b, _)
            | Cmd::Offset(b, _)
            | Cmd::Locked(b, _, _)
            | Cmd::Restore(b) => *b,
        }
    }
}

fn num<T: std::str::FromStr>(s: &str) -> Option<T> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

pub fn parse_args(raw: &[Vec<u8>]) -> Result<Cmd, Reply> {
    let usage = || Reply::err("usage", "probe|power|offset|locked|restore <bus> [values]");
    if raw.is_empty() || raw.len() > 4 {
        return Err(usage());
    }
    let mut args = Vec::with_capacity(raw.len());
    for a in raw {
        if a.is_empty() || a.len() > MAX_ARG || !a.iter().all(|b| b.is_ascii_graphic()) {
            return Err(Reply::err("usage", "bad argument"));
        }
        args.push(String::from_utf8_lossy(a).into_owned());
    }
    let bus = || {
        args.get(1)
            .and_then(|b| Bus::parse(b))
            .ok_or_else(|| Reply::err("usage", "bad pci bus"))
    };
    let val = |i: usize| args.get(i).map(String::as_str).ok_or_else(usage);
    let bad = |what: &str| Reply::err("usage", &format!("bad {what}"));
    match (args[0].as_str(), args.len()) {
        ("probe", 2) => Ok(Cmd::Probe(bus()?)),
        ("restore", 2) => Ok(Cmd::Restore(bus()?)),
        ("power", 3) => Ok(Cmd::Power(
            bus()?,
            num(val(2)?).ok_or_else(|| bad("power"))?,
        )),
        ("offset", 3) => Ok(Cmd::Offset(
            bus()?,
            num(val(2)?).ok_or_else(|| bad("offset"))?,
        )),
        ("locked", 4) => {
            let lo: u32 = num(val(2)?).ok_or_else(|| bad("clock"))?;
            let hi: u32 = num(val(3)?).ok_or_else(|| bad("clock"))?;
            if lo > hi {
                return Err(bad("clock range"));
            }
            Ok(Cmd::Locked(bus()?, lo, hi))
        }
        _ => Err(usage()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub offset_max: i32,
    pub offset_min: i32,
    pub power_max_mw: Option<u32>,
    pub power_min_mw: Option<u32>,
    pub allow_uids: Vec<u32>,
    pub allow_locked: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            offset_max: 0,
            offset_min: -200,
            power_max_mw: None,
            power_min_mw: None,
            allow_uids: Vec::new(),
            allow_locked: false,
        }
    }
}

pub fn parse_limits(text: &str) -> Result<Limits, String> {
    let mut l = Limits::default();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |m: &str| format!("line {}: {m}", n + 1);
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| at("expected key = value"))?;
        let (k, v) = (k.trim(), v.trim());
        let int = |v: &str| num::<i64>(v).ok_or_else(|| at(&format!("{k}: expected an integer")));
        let watts = |v: &str| -> Result<u32, String> {
            let w = int(v)?;
            if !(1..=10_000).contains(&w) {
                return Err(at(&format!("{k}: out of range")));
            }
            Ok(w as u32 * 1000)
        };
        let mhz = |v: &str| -> Result<i32, String> {
            let m = int(v)?;
            if !(-1000..=1000).contains(&m) {
                return Err(at(&format!("{k}: out of range")));
            }
            Ok(m as i32)
        };
        match k {
            "offset_max_mhz" => l.offset_max = mhz(v)?,
            "offset_min_mhz" => l.offset_min = mhz(v)?,
            "power_max_w" => l.power_max_mw = Some(watts(v)?),
            "power_min_w" => l.power_min_mw = Some(watts(v)?),
            "allow_locked" => {
                l.allow_locked = match v {
                    "true" => true,
                    "false" => false,
                    _ => return Err(at("allow_locked: expected true or false")),
                }
            }
            "allow_uids" => {
                let inner = v
                    .strip_prefix('[')
                    .and_then(|x| x.strip_suffix(']'))
                    .ok_or_else(|| at("allow_uids: expected [uid, ...]"))?;
                l.allow_uids.clear();
                for part in inner.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                    let u = num::<u32>(part).ok_or_else(|| at("allow_uids: expected integers"))?;
                    l.allow_uids.push(u);
                }
            }
            _ => return Err(at(&format!("unknown key {k}"))),
        }
    }
    if l.offset_min > 0 || l.offset_max < 0 || l.offset_min > l.offset_max {
        return Err("offset_min_mhz must be <= 0 <= offset_max_mhz".into());
    }
    if let (Some(a), Some(b)) = (l.power_min_mw, l.power_max_mw)
        && a > b
    {
        return Err("power_min_w must be <= power_max_w".into());
    }
    Ok(l)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    NotSupported,
    NoPermission,
    Other(String),
}

impl Fail {
    fn reply(&self, what: &str) -> Reply {
        match self {
            Fail::NotSupported => Reply::err("not_supported", &format!("{what} not supported")),
            Fail::NoPermission => Reply::err("no_permission", &format!("{what} needs root")),
            Fail::Other(s) => Reply::err("nvml", &format!("{what}: {s}")),
        }
    }

    fn cap(&self) -> &'static str {
        match self {
            Fail::NotSupported => "not_supported",
            Fail::NoPermission => "no_permission",
            Fail::Other(_) => "error",
        }
    }
}

pub trait Gpu {
    fn volta_plus(&self) -> bool;
    fn power_limit(&self) -> Result<u32, Fail>;
    fn power_default(&self) -> Result<u32, Fail>;
    fn power_constraints(&self) -> Result<(u32, u32), Fail>;
    fn set_power_limit(&mut self, mw: u32) -> Result<(), Fail>;
    fn offset(&self) -> Result<i32, Fail>;
    fn set_offset(&mut self, mhz: i32) -> Result<(), Fail>;
    fn set_locked(&mut self, min: u32, max: u32) -> Result<(), Fail>;
    fn reset_locked(&mut self) -> Result<(), Fail>;
    fn persistence(&self) -> Result<bool, Fail>;
    fn processes(&self) -> Result<Vec<(u32, bool)>, Fail>;
    fn throttle(&self) -> Result<u64, Fail>;
    fn temp(&self) -> Result<u32, Fail>;
    fn slowdown(&self) -> Result<u32, Fail>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Baseline {
    pub power_mw: Option<u32>,
    pub offset_mhz: Option<i32>,
    pub locked: bool,
}

impl Baseline {
    pub fn render(&self) -> String {
        let mut s = String::new();
        if let Some(p) = self.power_mw {
            s.push_str(&format!("power_mw={p}\n"));
        }
        if let Some(o) = self.offset_mhz {
            s.push_str(&format!("offset_mhz={o}\n"));
        }
        s.push_str(&format!("locked={}\n", u8::from(self.locked)));
        s
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut b = Baseline::default();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let (k, v) = line.split_once('=')?;
            match k {
                "power_mw" => b.power_mw = Some(num(v)?),
                "offset_mhz" => b.offset_mhz = Some(num(v)?),
                "locked" => b.locked = v == "1",
                _ => return None,
            }
        }
        Some(b)
    }
}

pub trait Host {
    fn uid_of(&self, pid: u32) -> Option<u32>;
    fn initial_ns(&self) -> bool;
    fn load_baseline(&self, bus: &Bus) -> Result<Option<Baseline>, String>;
    fn save_baseline(&mut self, bus: &Bus, b: &Baseline) -> Result<(), String>;
    fn remove_baseline(&mut self, bus: &Bus) -> Result<(), String>;
    fn audit(&mut self, line: &str);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub ok: bool,
    pub line: String,
}

impl Reply {
    pub fn ok(kv: &[(&str, String)]) -> Self {
        let mut line = String::from("ok");
        for (k, v) in kv {
            line.push_str(&format!(" {k}={v}"));
        }
        Self { ok: true, line }
    }

    pub fn err(code: &str, text: &str) -> Self {
        Self {
            ok: false,
            line: format!("err {code} {text}"),
        }
    }
}

fn cap(r: Result<(), Fail>) -> &'static str {
    match r {
        Ok(()) => "ok",
        Err(e) => e.cap(),
    }
}

fn power_range(gpu: &dyn Gpu, lim: &Limits) -> Option<(u32, u32)> {
    let c = gpu.power_constraints().ok();
    let lo = match (lim.power_min_mw, c) {
        (Some(a), Some((b, _))) => Some(a.max(b)),
        (a, c) => a.or(c.map(|c| c.0)),
    }?;
    let hi = match (lim.power_max_mw, c) {
        (Some(a), Some((_, b))) => Some(a.min(b)),
        (a, c) => a.or(c.map(|c| c.1)),
    }?;
    (lo <= hi).then_some((lo, hi))
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_else(|| "na".into())
}

pub fn probe(
    gpu: &mut dyn Gpu,
    host: &mut dyn Host,
    lim: &Limits,
    bus: &Bus,
    caller: u32,
) -> Reply {
    host.audit(&format!(
        "intent uid={caller} bus={} action=probe",
        bus.key()
    ));
    let power_now = gpu.power_limit();
    let power = match &power_now {
        Ok(v) => cap(gpu.set_power_limit(*v)),
        Err(e) => e.cap(),
    };
    let offset_now = gpu.offset();
    let offset = match &offset_now {
        Ok(v) => cap(gpu.set_offset(*v)),
        Err(e) => e.cap(),
    };
    let locked = if lim.allow_locked && gpu.volta_plus() {
        cap(gpu.reset_locked())
    } else {
        "not_probed"
    };
    let strategy = if locked == "ok" {
        "locked"
    } else if power == "ok" && offset == "ok" {
        "offset+power"
    } else if power == "ok" {
        "power"
    } else {
        "none"
    };
    let range = power_range(gpu, lim);
    let baseline = matches!(host.load_baseline(bus), Ok(Some(_)));
    host.audit(&format!(
        "result uid={caller} bus={} action=probe strategy={strategy} power={power} offset={offset} locked={locked}",
        bus.key()
    ));
    Reply::ok(&[
        ("strategy", strategy.into()),
        ("power", power.into()),
        ("offset", offset.into()),
        ("locked", locked.into()),
        ("power_mw", opt(power_now.ok())),
        ("power_default_mw", opt(gpu.power_default().ok())),
        ("power_min_mw", opt(range.map(|r| r.0))),
        ("power_max_mw", opt(range.map(|r| r.1))),
        ("offset_mhz", opt(offset_now.ok())),
        ("offset_min_mhz", lim.offset_min.to_string()),
        ("offset_max_mhz", lim.offset_max.to_string()),
        ("persist", opt(gpu.persistence().ok().map(u8::from))),
        ("baseline", u8::from(baseline).to_string()),
    ])
}

fn guard_namespace(host: &dyn Host) -> Result<(), Reply> {
    if host.initial_ns() {
        Ok(())
    } else {
        Err(Reply::err(
            "namespace",
            "caller is not in the initial PID namespace",
        ))
    }
}

pub fn guard_owners(
    gpu: &dyn Gpu,
    host: &dyn Host,
    lim: &Limits,
    caller: u32,
) -> Result<(), Reply> {
    let procs = gpu.processes().map_err(|e| e.reply("process list"))?;
    for (pid, graphics) in procs {
        match host.uid_of(pid) {
            None => continue,
            Some(u) if u == caller => continue,
            Some(u) if graphics && (u == 0 || lim.allow_uids.contains(&u)) => continue,
            Some(u) => {
                return Err(Reply::err(
                    "foreign_process",
                    &format!("pid {pid} of uid {u} is using this GPU"),
                ));
            }
        }
    }
    Ok(())
}

pub fn guard_thermal(gpu: &dyn Gpu) -> Result<(), Reply> {
    let t = gpu.throttle().map_err(|e| e.reply("throttle reasons"))?;
    if t & (SW_THERMAL | HW_THERMAL) != 0 {
        return Err(Reply::err("thermal", "thermal throttling is active"));
    }
    let temp = gpu.temp().map_err(|e| e.reply("temperature"))?;
    let slow = gpu.slowdown().map_err(|e| e.reply("slowdown threshold"))?;
    if temp + THERMAL_MARGIN_C >= slow {
        return Err(Reply::err(
            "thermal",
            &format!("{temp} C is within {THERMAL_MARGIN_C} C of slowdown at {slow} C"),
        ));
    }
    Ok(())
}

fn ensure_baseline(
    gpu: &dyn Gpu,
    host: &mut dyn Host,
    bus: &Bus,
    locked: bool,
) -> Result<(), Reply> {
    let cur = host
        .load_baseline(bus)
        .map_err(|e| Reply::err("baseline", &e))?;
    let next = match cur {
        Some(b) if b.locked || !locked => return Ok(()),
        Some(mut b) => {
            b.locked = true;
            b
        }
        None => Baseline {
            power_mw: gpu.power_limit().ok(),
            offset_mhz: gpu.offset().ok(),
            locked,
        },
    };
    host.save_baseline(bus, &next)
        .map_err(|e| Reply::err("baseline", &e))
}

fn apply(
    host: &mut dyn Host,
    caller: u32,
    bus: &Bus,
    action: &str,
    old: String,
    new: String,
    f: impl FnOnce() -> Result<(), Fail>,
) -> Result<(), Reply> {
    host.audit(&format!(
        "intent uid={caller} bus={} action={action} old={old} new={new}",
        bus.key()
    ));
    let r = f();
    host.audit(&format!(
        "result uid={caller} bus={} action={action} old={old} new={new} status={}",
        bus.key(),
        cap(r.clone())
    ));
    r.map_err(|e| e.reply(action))
}

pub fn run(cmd: &Cmd, gpu: &mut dyn Gpu, host: &mut dyn Host, lim: &Limits, caller: u32) -> Reply {
    let bus = cmd.bus();
    let r = match cmd {
        Cmd::Probe(_) => return probe(gpu, host, lim, &bus, caller),
        Cmd::Restore(_) => restore(gpu, host, &bus, caller),
        Cmd::Power(_, want) => set_power(gpu, host, lim, &bus, caller, *want),
        Cmd::Offset(_, want) => set_offset(gpu, host, lim, &bus, caller, *want),
        Cmd::Locked(_, lo, hi) => set_locked(gpu, host, lim, &bus, caller, *lo, *hi),
    };
    r.unwrap_or_else(|e| e)
}

fn set_power(
    gpu: &mut dyn Gpu,
    host: &mut dyn Host,
    lim: &Limits,
    bus: &Bus,
    caller: u32,
    want: u32,
) -> Result<Reply, Reply> {
    guard_namespace(host)?;
    guard_owners(gpu, host, lim, caller)?;
    let cur = gpu.power_limit().map_err(|e| e.reply("power limit"))?;
    let (lo, hi) =
        power_range(gpu, lim).ok_or_else(|| Reply::err("limits", "power limits unknown"))?;
    let new = want.clamp(lo, hi);
    if new > cur {
        guard_thermal(gpu)?;
    }
    ensure_baseline(gpu, host, bus, false)?;
    apply(
        host,
        caller,
        bus,
        "power",
        cur.to_string(),
        new.to_string(),
        || gpu.set_power_limit(new),
    )?;
    Ok(Reply::ok(&[("power_mw", new.to_string())]))
}

fn set_offset(
    gpu: &mut dyn Gpu,
    host: &mut dyn Host,
    lim: &Limits,
    bus: &Bus,
    caller: u32,
    want: i32,
) -> Result<Reply, Reply> {
    guard_namespace(host)?;
    guard_owners(gpu, host, lim, caller)?;
    let cur = gpu.offset().map_err(|e| e.reply("offset"))?;
    let new = want.clamp(lim.offset_min, lim.offset_max);
    if new > cur {
        guard_thermal(gpu)?;
    }
    ensure_baseline(gpu, host, bus, false)?;
    apply(
        host,
        caller,
        bus,
        "offset",
        cur.to_string(),
        new.to_string(),
        || gpu.set_offset(new),
    )?;
    Ok(Reply::ok(&[("offset_mhz", new.to_string())]))
}

#[allow(clippy::too_many_arguments)]
fn set_locked(
    gpu: &mut dyn Gpu,
    host: &mut dyn Host,
    lim: &Limits,
    bus: &Bus,
    caller: u32,
    lo: u32,
    hi: u32,
) -> Result<Reply, Reply> {
    if !lim.allow_locked {
        return Err(Reply::err(
            "not_allowed",
            "locked clocks are off in helper.toml",
        ));
    }
    guard_namespace(host)?;
    guard_owners(gpu, host, lim, caller)?;
    guard_thermal(gpu)?;
    ensure_baseline(gpu, host, bus, true)?;
    apply(
        host,
        caller,
        bus,
        "locked",
        "na".into(),
        format!("{lo}-{hi}"),
        || gpu.set_locked(lo, hi),
    )?;
    Ok(Reply::ok(&[
        ("locked_min_mhz", lo.to_string()),
        ("locked_max_mhz", hi.to_string()),
    ]))
}

fn restore(gpu: &mut dyn Gpu, host: &mut dyn Host, bus: &Bus, caller: u32) -> Result<Reply, Reply> {
    let b = host
        .load_baseline(bus)
        .map_err(|e| Reply::err("baseline", &e))?
        .ok_or_else(|| Reply::err("no_baseline", "no baseline for this GPU"))?;
    let mut failed = Vec::new();
    if b.locked
        && let Err(e) = apply(
            host,
            caller,
            bus,
            "unlock",
            "locked".into(),
            "default".into(),
            || gpu.reset_locked(),
        )
    {
        failed.push(e.line);
    }
    if let Some(p) = b.power_mw
        && gpu.power_limit().ok() != Some(p)
    {
        let old = opt(gpu.power_limit().ok());
        if let Err(e) = apply(host, caller, bus, "power", old, p.to_string(), || {
            gpu.set_power_limit(p)
        }) {
            failed.push(e.line);
        }
    }
    if let Some(o) = b.offset_mhz
        && gpu.offset().ok() != Some(o)
    {
        let old = opt(gpu.offset().ok());
        if let Err(e) = apply(host, caller, bus, "offset", old, o.to_string(), || {
            gpu.set_offset(o)
        }) {
            failed.push(e.line);
        }
    }
    if !failed.is_empty() {
        return Err(Reply::err("restore_failed", &failed.join("; ")));
    }
    host.remove_baseline(bus)
        .map_err(|e| Reply::err("baseline", &e))?;
    Ok(Reply::ok(&[
        ("power_mw", opt(gpu.power_limit().ok())),
        ("offset_mhz", opt(gpu.offset().ok())),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Clone, Debug)]
    struct Mock {
        volta: bool,
        power: u32,
        default: u32,
        range: (u32, u32),
        power_set: Result<(), Fail>,
        offset: Result<i32, Fail>,
        locked: Option<(u32, u32)>,
        procs: Vec<(u32, bool)>,
        throttle: u64,
        temp: u32,
        slowdown: u32,
    }

    impl Mock {
        fn pascal() -> Self {
            Self {
                volta: false,
                power: 250_000,
                default: 250_000,
                range: (125_000, 300_000),
                power_set: Ok(()),
                offset: Ok(0),
                locked: None,
                procs: vec![],
                throttle: 0,
                temp: 61,
                slowdown: 91,
            }
        }
    }

    impl Gpu for Mock {
        fn volta_plus(&self) -> bool {
            self.volta
        }
        fn power_limit(&self) -> Result<u32, Fail> {
            Ok(self.power)
        }
        fn power_default(&self) -> Result<u32, Fail> {
            Ok(self.default)
        }
        fn power_constraints(&self) -> Result<(u32, u32), Fail> {
            Ok(self.range)
        }
        fn set_power_limit(&mut self, mw: u32) -> Result<(), Fail> {
            self.power_set.clone()?;
            self.power = mw;
            Ok(())
        }
        fn offset(&self) -> Result<i32, Fail> {
            self.offset.clone()
        }
        fn set_offset(&mut self, mhz: i32) -> Result<(), Fail> {
            self.offset.clone()?;
            self.offset = Ok(mhz);
            Ok(())
        }
        fn set_locked(&mut self, min: u32, max: u32) -> Result<(), Fail> {
            if !self.volta {
                return Err(Fail::NotSupported);
            }
            self.locked = Some((min, max));
            Ok(())
        }
        fn reset_locked(&mut self) -> Result<(), Fail> {
            if !self.volta {
                return Err(Fail::NotSupported);
            }
            self.locked = None;
            Ok(())
        }
        fn persistence(&self) -> Result<bool, Fail> {
            Ok(true)
        }
        fn processes(&self) -> Result<Vec<(u32, bool)>, Fail> {
            Ok(self.procs.clone())
        }
        fn throttle(&self) -> Result<u64, Fail> {
            Ok(self.throttle)
        }
        fn temp(&self) -> Result<u32, Fail> {
            Ok(self.temp)
        }
        fn slowdown(&self) -> Result<u32, Fail> {
            Ok(self.slowdown)
        }
    }

    #[derive(Default)]
    struct MockHost {
        uids: HashMap<u32, u32>,
        foreign_ns: bool,
        store: HashMap<String, Baseline>,
        log: Vec<String>,
    }

    impl Host for MockHost {
        fn uid_of(&self, pid: u32) -> Option<u32> {
            self.uids.get(&pid).copied()
        }
        fn initial_ns(&self) -> bool {
            !self.foreign_ns
        }
        fn load_baseline(&self, bus: &Bus) -> Result<Option<Baseline>, String> {
            Ok(self.store.get(&bus.key()).cloned())
        }
        fn save_baseline(&mut self, bus: &Bus, b: &Baseline) -> Result<(), String> {
            self.store.insert(bus.key(), b.clone());
            Ok(())
        }
        fn remove_baseline(&mut self, bus: &Bus) -> Result<(), String> {
            self.store.remove(&bus.key());
            Ok(())
        }
        fn audit(&mut self, line: &str) {
            self.log.push(line.to_string());
        }
    }

    const ME: u32 = 1000;

    fn bus() -> Bus {
        Bus::parse("0000:01:00.0").unwrap()
    }

    fn args(v: &[&str]) -> Result<Cmd, Reply> {
        let raw: Vec<Vec<u8>> = v.iter().map(|s| s.as_bytes().to_vec()).collect();
        parse_args(&raw)
    }

    #[test]
    fn arguments_are_strict() {
        assert_eq!(args(&["probe", "0000:01:00.0"]), Ok(Cmd::Probe(bus())));
        assert_eq!(
            args(&["power", "0000:01:00.0", "263000"]),
            Ok(Cmd::Power(bus(), 263_000))
        );
        assert_eq!(
            args(&["offset", "0000:01:00.0", "-15"]),
            Ok(Cmd::Offset(bus(), -15))
        );
        assert_eq!(
            args(&["locked", "0000:01:00.0", "135", "1911"]),
            Ok(Cmd::Locked(bus(), 135, 1911))
        );
        assert_eq!(
            args(&["restore", "00000000:01:00.0"]),
            Ok(Cmd::Restore(bus()))
        );
        for bad in [
            vec!["probe"],
            vec!["probe", "01:00.0"],
            vec!["power", "0000:01:00.0", "+5"],
            vec!["power", "0000:01:00.0", "-5"],
            vec!["power", "0000:01:00.0", "1e3"],
            vec!["offset", "0000:01:00.0", "--15"],
            vec!["locked", "0000:01:00.0", "1911", "135"],
            vec!["kill", "0000:01:00.0"],
            vec!["probe", "0000:01:00.0", "extra"],
            vec!["probe", "0000:01:00.0 "],
            vec!["probe", "0000:01:00.0000000000000000000000000000"],
        ] {
            assert!(args(&bad).is_err(), "{bad:?}");
        }
        let raw = vec![b"probe".to_vec(), vec![0xc3, 0xa9]];
        assert!(parse_args(&raw).is_err());
    }

    #[test]
    fn limits_parse_and_reject_unknown_keys() {
        let l = parse_limits("offset_max_mhz = 50\noffset_min_mhz = -100\npower_max_w = 280\npower_min_w = 150\nallow_uids = [1001, 1002]\nallow_locked = true\n").unwrap();
        assert_eq!(l.offset_max, 50);
        assert_eq!(l.offset_min, -100);
        assert_eq!(l.power_max_mw, Some(280_000));
        assert_eq!(l.power_min_mw, Some(150_000));
        assert_eq!(l.allow_uids, vec![1001, 1002]);
        assert!(l.allow_locked);
        assert_eq!(parse_limits("").unwrap(), Limits::default());
        assert_eq!(
            parse_limits("bogus = 1").unwrap_err(),
            "line 1: unknown key bogus"
        );
        assert!(parse_limits("offset_max_mhz = -5").is_err());
        assert!(parse_limits("power_max_w = 100\npower_min_w = 200").is_err());
        assert!(parse_limits("allow_uids = 1000").is_err());
        assert!(parse_limits("power_max_w = 0").is_err());
    }

    #[test]
    fn probe_on_pascal_picks_power_with_the_default_cap() {
        let mut g = Mock::pascal();
        g.offset = Err(Fail::NotSupported);
        let mut h = MockHost::default();
        let r = run(&Cmd::Probe(bus()), &mut g, &mut h, &Limits::default(), ME);
        assert!(r.ok);
        assert!(r.line.starts_with(
            "ok strategy=power power=ok offset=not_supported locked=not_probed power_mw=250000"
        ));
        assert!(r.line.contains("power_min_mw=125000 power_max_mw=300000"));
        assert!(
            r.line.contains(
                "offset_mhz=na offset_min_mhz=-200 offset_max_mhz=0 persist=1 baseline=0"
            )
        );
        assert!(h.store.is_empty());
        let mut g = Mock::pascal();
        let r = run(&Cmd::Probe(bus()), &mut g, &mut h, &Limits::default(), ME);
        assert!(
            r.line
                .starts_with("ok strategy=offset+power power=ok offset=ok")
        );
    }

    #[test]
    fn probe_without_root_reports_no_permission() {
        let mut g = Mock::pascal();
        g.power_set = Err(Fail::NoPermission);
        g.offset = Err(Fail::NoPermission);
        let r = run(
            &Cmd::Probe(bus()),
            &mut g,
            &mut MockHost::default(),
            &Limits::default(),
            ME,
        );
        assert!(
            r.line
                .starts_with("ok strategy=none power=no_permission offset=no_permission")
        );
    }

    #[test]
    fn locked_is_probed_only_when_allowed_and_volta_plus() {
        let lim = Limits {
            allow_locked: true,
            ..Limits::default()
        };
        let mut g = Mock::pascal();
        g.volta = true;
        let r = run(
            &Cmd::Probe(bus()),
            &mut g,
            &mut MockHost::default(),
            &lim,
            ME,
        );
        assert!(r.line.starts_with("ok strategy=locked"));
        let r = run(
            &Cmd::Locked(bus(), 135, 1911),
            &mut g,
            &mut MockHost::default(),
            &Limits::default(),
            ME,
        );
        assert_eq!(
            r.line,
            "err not_allowed locked clocks are off in helper.toml"
        );
    }

    #[test]
    fn power_is_clamped_and_saves_a_baseline_first() {
        let mut g = Mock::pascal();
        let mut h = MockHost::default();
        let lim = Limits {
            power_max_mw: Some(280_000),
            ..Limits::default()
        };
        let r = run(&Cmd::Power(bus(), 999_000), &mut g, &mut h, &lim, ME);
        assert_eq!(r.line, "ok power_mw=280000");
        assert_eq!(g.power, 280_000);
        assert_eq!(
            h.store.get("0000:01:00.0"),
            Some(&Baseline {
                power_mw: Some(250_000),
                offset_mhz: Some(0),
                locked: false
            })
        );
        let r = run(&Cmd::Power(bus(), 1), &mut g, &mut h, &lim, ME);
        assert_eq!(r.line, "ok power_mw=125000");
        assert_eq!(h.store.get("0000:01:00.0").unwrap().power_mw, Some(250_000));
        assert!(h.log.iter().any(|l| {
            l.starts_with("intent uid=1000 bus=0000:01:00.0 action=power old=250000 new=280000")
        }));
        assert!(h.log.iter().any(|l| l.ends_with("status=ok")));
    }

    #[test]
    fn offset_is_capped_by_the_config() {
        let mut g = Mock::pascal();
        let mut h = MockHost::default();
        let r = run(
            &Cmd::Offset(bus(), 100),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert_eq!(r.line, "ok offset_mhz=0");
        let r = run(
            &Cmd::Offset(bus(), -500),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert_eq!(r.line, "ok offset_mhz=-200");
    }

    #[test]
    fn other_users_work_blocks_changes() {
        let mut g = Mock::pascal();
        g.procs = vec![(1711, true), (2000, false)];
        let mut h = MockHost::default();
        h.uids.insert(1711, 0);
        h.uids.insert(2000, 1001);
        let r = run(
            &Cmd::Power(bus(), 260_000),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert_eq!(
            r.line,
            "err foreign_process pid 2000 of uid 1001 is using this GPU"
        );
        assert_eq!(g.power, 250_000);
        assert!(h.store.is_empty());
        h.uids.insert(2000, ME);
        let r = run(
            &Cmd::Power(bus(), 260_000),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert!(r.ok);
        g.procs = vec![(3000, true)];
        h.uids.insert(3000, 1002);
        let r = run(
            &Cmd::Power(bus(), 255_000),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert!(!r.ok);
        let lim = Limits {
            allow_uids: vec![1002],
            ..Limits::default()
        };
        let r = run(&Cmd::Power(bus(), 255_000), &mut g, &mut h, &lim, ME);
        assert!(r.ok);
        g.procs = vec![(3000, false)];
        let r = run(&Cmd::Power(bus(), 254_000), &mut g, &mut h, &lim, ME);
        assert!(!r.ok);
    }

    #[test]
    fn thermal_rules_block_only_steps_up() {
        let mut g = Mock::pascal();
        let mut h = MockHost::default();
        g.temp = 86;
        let r = run(
            &Cmd::Power(bus(), 260_000),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert_eq!(r.line, "err thermal 86 C is within 5 C of slowdown at 91 C");
        let r = run(
            &Cmd::Power(bus(), 240_000),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert!(r.ok);
        g.temp = 60;
        g.throttle = SW_THERMAL;
        let r = run(
            &Cmd::Power(bus(), 260_000),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert_eq!(r.line, "err thermal thermal throttling is active");
        g.throttle = 0x4;
        assert!(
            run(
                &Cmd::Power(bus(), 260_000),
                &mut g,
                &mut h,
                &Limits::default(),
                ME
            )
            .ok
        );
    }

    #[test]
    fn restore_returns_to_the_admin_baseline_and_forgets_it() {
        let mut g = Mock::pascal();
        g.power = 230_000;
        let mut h = MockHost::default();
        assert_eq!(
            run(&Cmd::Restore(bus()), &mut g, &mut h, &Limits::default(), ME).line,
            "err no_baseline no baseline for this GPU"
        );
        run(
            &Cmd::Power(bus(), 270_000),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        run(
            &Cmd::Power(bus(), 280_000),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        run(
            &Cmd::Offset(bus(), -30),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert_eq!((g.power, g.offset.clone()), (280_000, Ok(-30)));
        g.procs = vec![(2000, false)];
        h.uids.insert(2000, 1001);
        let r = run(&Cmd::Restore(bus()), &mut g, &mut h, &Limits::default(), ME);
        assert_eq!(r.line, "ok power_mw=230000 offset_mhz=0");
        assert_eq!((g.power, g.offset.clone()), (230_000, Ok(0)));
        assert!(h.store.is_empty());
    }

    #[test]
    fn a_foreign_namespace_cannot_set() {
        let mut g = Mock::pascal();
        let mut h = MockHost {
            foreign_ns: true,
            ..MockHost::default()
        };
        let r = run(
            &Cmd::Power(bus(), 260_000),
            &mut g,
            &mut h,
            &Limits::default(),
            ME,
        );
        assert_eq!(
            r.line,
            "err namespace caller is not in the initial PID namespace"
        );
    }

    #[test]
    fn baselines_round_trip() {
        let b = Baseline {
            power_mw: Some(250_000),
            offset_mhz: Some(-15),
            locked: true,
        };
        assert_eq!(Baseline::parse(&b.render()), Some(b));
        assert_eq!(Baseline::parse("power_mw=x\n"), None);
        assert_eq!(Baseline::parse("evil=1\n"), None);
    }

    #[test]
    fn bus_ids_normalise() {
        assert_eq!(
            Bus::parse("00000000:0A:00.0").unwrap().key(),
            "0000:0a:00.0"
        );
        assert!(Bus::parse("0000:01:20.0").is_none());
        assert!(Bus::parse("0000:01:00.8").is_none());
        assert!(Bus::parse("10000:01:00.0").is_none());
    }
}
