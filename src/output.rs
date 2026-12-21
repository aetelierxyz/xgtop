use crate::app::{GpuInfo, Header};
use crate::host::HostSample;
use crate::model::{GpuProcess, Sample, throttle};
use crate::sampler::{GpuSnap, GpuState, Snapshot};

pub const CSV_HEADER: &str = "ts,gpu,pci_bus,name,util_pct,enc_pct,dec_pct,vram_used_mib,vram_total_mib,mem_busy_pct,power_w,power_limit_w,temp_c,gr_mhz,sm_mhz,mem_mhz,pstate,fan_pct,pcie_gen,pcie_width,pcie_rx_mbs_20ms,pcie_tx_mbs_20ms,throttle,viol_power_ms,viol_sync_ms,xid_last";

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Int(i64),
    Fixed(u64, u32),
    Str(String),
    Bool(bool),
    Null,
}

impl Val {
    fn csv(&self) -> String {
        match self {
            Val::Int(v) => v.to_string(),
            Val::Fixed(v, d) => fixed(*v, *d),
            Val::Str(s) => csv_str(s),
            Val::Bool(b) => b.to_string(),
            Val::Null => String::new(),
        }
    }

    fn json(&self) -> String {
        match self {
            Val::Int(v) => v.to_string(),
            Val::Fixed(v, d) => fixed(*v, *d),
            Val::Str(s) => json_str(s),
            Val::Bool(b) => b.to_string(),
            Val::Null => "null".into(),
        }
    }
}

fn fixed(v: u64, digits: u32) -> String {
    let p = 10u64.pow(digits);
    format!("{}.{:0w$}", v / p, v % p, w = digits as usize)
}

fn int<T: Into<i64>>(v: Option<T>) -> Val {
    v.map(|x| Val::Int(x.into())).unwrap_or(Val::Null)
}

fn uint(v: Option<u64>) -> Val {
    v.map(|x| Val::Int(x.min(i64::MAX as u64) as i64))
        .unwrap_or(Val::Null)
}

fn watts(mw: Option<u32>) -> Val {
    mw.map(|m| Val::Fixed(m as u64 / 10, 2))
        .unwrap_or(Val::Null)
}

fn mbs(kbs: Option<u32>) -> Val {
    kbs.map(|k| Val::Fixed(k as u64 / 100, 1))
        .unwrap_or(Val::Null)
}

fn mib(b: Option<u64>) -> Val {
    uint(b.map(|v| v >> 20))
}

pub fn csv_str(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn days_to_civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(any(test, feature = "replay"))]
pub fn civil_to_days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn rfc3339(unix_ms: u64) -> String {
    let secs = (unix_ms / 1000) as i64;
    let (y, mo, d) = days_to_civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        s / 3600,
        s / 60 % 60,
        s % 60,
        unix_ms % 1000
    )
}

#[cfg(any(test, feature = "replay"))]
pub fn parse_rfc3339(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<u32>().ok();
    let days = civil_to_days(n(0..4)? as i64, n(5..7)?, n(8..10)?);
    let secs = days * 86_400 + (n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?) as i64;
    let ms = if b[19] == b'.' {
        let frac: String = s[20..].chars().take_while(|c| c.is_ascii_digit()).collect();
        let f3: String = frac.chars().chain("000".chars()).take(3).collect();
        f3.parse::<u64>().ok()?
    } else {
        0
    };
    u64::try_from(secs).ok().map(|v| v * 1000 + ms)
}

pub fn gpu_fields(s: &Sample) -> Vec<(&'static str, Val)> {
    vec![
        ("util_pct", int(s.util)),
        ("enc_pct", int(s.enc)),
        ("dec_pct", int(s.dec)),
        ("vram_used_mib", mib(s.vram_used)),
        ("vram_total_mib", mib(s.vram_total)),
        ("mem_busy_pct", int(s.mem_busy)),
        ("power_w", watts(s.power_mw)),
        ("power_limit_w", watts(s.power_limit_mw)),
        ("temp_c", int(s.temp_c)),
        ("gr_mhz", int(s.clk_gr)),
        ("sm_mhz", int(s.clk_sm)),
        ("mem_mhz", int(s.clk_mem)),
        ("pstate", int(s.pstate)),
        ("fan_pct", int(s.fan())),
        ("pcie_gen", int(s.pcie_gen)),
        ("pcie_width", int(s.pcie_width)),
        ("pcie_rx_mbs_20ms", mbs(s.pcie_rx_kbs)),
        ("pcie_tx_mbs_20ms", mbs(s.pcie_tx_kbs)),
        (
            "throttle",
            s.throttle
                .map(|m| Val::Str(throttle::label(m, "+")))
                .unwrap_or(Val::Null),
        ),
        ("viol_power_ms", uint(s.viol_power_ms)),
        ("viol_sync_ms", uint(s.viol_sync_ms)),
        ("xid_last", uint(s.xid_last.map(|x| x.code))),
    ]
}

pub fn extra_fields(s: &Sample) -> Vec<(&'static str, Val)> {
    vec![
        ("temp_slow_c", int(s.temp_slow_c)),
        ("temp_shut_c", int(s.temp_shut_c)),
        ("gr_max_mhz", int(s.max_gr)),
        ("sm_max_mhz", int(s.max_sm)),
        ("mem_max_mhz", int(s.max_mem)),
        ("pcie_max_gen", int(s.pcie_max_gen)),
        ("pcie_max_width", int(s.pcie_max_width)),
        ("pcie_replay", uint(s.pcie_replay)),
        ("power_default_w", watts(s.power_default_mw)),
        ("power_min_w", watts(s.power_min_mw)),
        ("power_max_w", watts(s.power_max_mw)),
        ("energy_j", uint(s.energy_mj.map(|v| v / 1000))),
        ("fan_rpm", int(s.fan_rpm)),
        ("vf_offset_mhz", int(s.vf_offset_mhz)),
        (
            "persistence",
            s.persistence.map(Val::Bool).unwrap_or(Val::Null),
        ),
        ("ecc_uncorrected", uint(s.ecc_volatile)),
    ]
}

fn state_key(g: &GpuSnap) -> &'static str {
    match g.state {
        GpuState::Ok => "ok",
        GpuState::Lost => "lost",
        GpuState::Unavailable(_) => "unavailable",
    }
}

pub fn csv(snap: &Snapshot, gpus: &[GpuInfo]) -> String {
    let ts = rfc3339(snap.unix_ms);
    let mut out = String::from(CSV_HEADER);
    out.push('\n');
    for (info, g) in gpus.iter().zip(&snap.gpus) {
        let mut row = vec![
            ts.clone(),
            info.number.to_string(),
            info.bus.to_string(),
            csv_str(&info.name),
        ];
        row.extend(gpu_fields(&g.sample).iter().map(|(_, v)| v.csv()));
        out.push_str(&row.join(","));
        out.push('\n');
    }
    out
}

fn object(items: &[(&str, Val)]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|(k, v)| format!("{}:{}", json_str(k), v.json()))
        .collect();
    parts.join(",")
}

fn proc_json(p: &GpuProcess) -> String {
    let items = [
        ("pid", Val::Int(p.pid as i64)),
        ("user", Val::Str(p.user.clone())),
        ("uid", int(p.uid)),
        ("type", Val::Str(p.kind.letter().into())),
        ("vram_mib", mib(p.vram)),
        ("sm_pct", int(p.sm)),
        ("cpu_pct", int(p.cpu_pct)),
        ("rss_mib", mib(p.rss)),
        ("command", Val::Str(p.command.clone())),
    ];
    format!("{{{}}}", object(&items))
}

fn host_json(ts: &str, h: &Header, host: Option<&HostSample>) -> String {
    let s = |v: &Option<String>| v.clone().map(Val::Str).unwrap_or(Val::Null);
    let centi = |v: Option<u64>| v.map(|x| Val::Fixed(x, 2)).unwrap_or(Val::Null);
    let load = host.and_then(|x| x.load);
    let items = [
        ("kind", Val::Str("host".into())),
        ("ts", Val::Str(ts.into())),
        ("hostname", Val::Str(h.hostname.clone())),
        ("os", Val::Str(h.os.clone())),
        ("kernel", Val::Str(h.kernel.clone())),
        ("arch", Val::Str(h.arch.clone())),
        ("driver", s(&h.driver)),
        ("nvml", s(&h.nvml)),
        ("cuda", s(&h.cuda)),
        ("load1", centi(load.map(|l| l.one))),
        ("load5", centi(load.map(|l| l.five))),
        ("load15", centi(load.map(|l| l.fifteen))),
        ("psi_cpu", centi(host.and_then(|x| x.psi_cpu))),
        ("psi_mem", centi(host.and_then(|x| x.psi_mem))),
        ("psi_io", centi(host.and_then(|x| x.psi_io))),
        ("ram_used_mib", mib(host.and_then(|x| x.ram_used))),
        ("ram_total_mib", mib(host.and_then(|x| x.ram_total))),
        ("disk_util_pct", int(host.and_then(|x| x.disk_util))),
        (
            "disk",
            host.and_then(|x| x.disk_name.clone())
                .map(Val::Str)
                .unwrap_or(Val::Null),
        ),
    ];
    format!("{{{}}}", object(&items))
}

pub fn json(snap: &Snapshot, gpus: &[GpuInfo], header: &Header) -> String {
    let ts = rfc3339(snap.unix_ms);
    let mut out = host_json(&ts, header, snap.host.as_ref());
    out.push('\n');
    for (info, g) in gpus.iter().zip(&snap.gpus) {
        let mut items = vec![
            ("kind", Val::Str("gpu".into())),
            ("ts", Val::Str(ts.clone())),
            ("gpu", Val::Int(info.number as i64)),
            ("pci_bus", Val::Str(info.bus.to_string())),
            ("name", Val::Str(info.name.clone())),
            ("vendor", Val::Str(info.vendor.key().into())),
            ("arch", Val::Str(info.arch.clone())),
            ("state", Val::Str(state_key(g).into())),
        ];
        items.extend(gpu_fields(&g.sample));
        items.extend(extra_fields(&g.sample));
        let procs: Vec<String> = g.procs.iter().map(proc_json).collect();
        out.push_str(&format!(
            "{{{},\"procs\":[{}]}}\n",
            object(&items),
            procs.join(",")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, header};

    #[test]
    fn timestamps_are_rfc3339_utc() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339(1_798_249_323_456), "2026-12-26T01:42:03.456Z");
        assert_eq!(rfc3339(951_782_400_000), "2000-02-29T00:00:00.000Z");
        for ms in [0, 951_782_400_000, 1_798_249_323_456, 4_102_444_800_999] {
            assert_eq!(parse_rfc3339(&rfc3339(ms)), Some(ms));
        }
        assert_eq!(
            parse_rfc3339("2026-12-21T02:15:04Z"),
            Some(1_797_819_304_000)
        );
        assert_eq!(parse_rfc3339("nope"), None);
    }

    #[test]
    fn csv_has_the_spec_header_and_one_row_per_gpu() {
        let a = app(2);
        let text = csv(a.snap.as_ref().unwrap(), &a.gpus);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], CSV_HEADER);
        let cols: Vec<&str> = lines[1].split(',').collect();
        assert_eq!(cols.len(), CSV_HEADER.split(',').count());
        assert_eq!(
            &cols[1..],
            &[
                "1",
                "0000:01:00.0",
                "GTX 1080 Ti",
                "61",
                "0",
                "0",
                "2708",
                "11264",
                "17",
                "136.00",
                "250.00",
                "61",
                "1683",
                "1683",
                "5505",
                "2",
                "38",
                "3",
                "16",
                "412.0",
                "37.0",
                "none",
                "0",
                "0",
                ""
            ]
        );
        assert_eq!(lines[2].split(',').nth(1), Some("2"));
    }

    #[test]
    fn csv_quotes_awkward_names_and_leaves_missing_values_empty() {
        let mut a = app(1);
        a.gpus[0].name = "odd, \"name\"".into();
        let mut s = a.snap.clone().unwrap();
        s.gpus[0].sample = Sample::default();
        let text = csv(&s, &a.gpus);
        let row = text.lines().nth(1).unwrap();
        assert!(row.contains(",\"odd, \"\"name\"\"\","));
        assert!(row.ends_with(",,,,,,,,,,,,,,,,,,,,,,"));
    }

    #[test]
    fn json_lines_start_with_the_host_and_carry_processes() {
        let a = app(1);
        let text = json(a.snap.as_ref().unwrap(), &a.gpus, &header());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("{\"kind\":\"host\",\"ts\":\""));
        assert!(lines[0].contains("\"hostname\":\"ultradian-server\""));
        assert!(lines[0].contains("\"load1\":null"));
        assert!(lines[1].starts_with("{\"kind\":\"gpu\""));
        assert!(
            lines[1].contains("\"gpu\":1,\"pci_bus\":\"0000:01:00.0\",\"name\":\"GTX 1080 Ti\"")
        );
        assert!(lines[1].contains("\"power_w\":136.00"));
        assert!(lines[1].contains("\"xid_last\":null"));
        assert!(lines[1].contains("\"persistence\":true"));
        assert!(lines[1].contains(
            "{\"pid\":41123,\"user\":\"dev\",\"uid\":1000,\"type\":\"C\",\"vram_mib\":2508,\"sm_pct\":58,\"cpu_pct\":102,\"rss_mib\":3225,\"command\":\"python train.py --epochs 40\"}"
        ));
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(json_str("a\"b\\c\nd\u{1}"), "\"a\\\"b\\\\c\\nd\\u0001\"");
    }
}
