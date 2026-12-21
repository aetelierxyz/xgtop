use std::collections::HashMap;

use crate::probe::{Probe, fields, lines, parse_centi, parse_u64, read_trimmed};

#[derive(Clone, Debug, Default)]
pub struct HostInfo {
    pub nodename: String,
    pub os: String,
    pub kernel: String,
    pub arch: String,
}

fn c_field(f: &[libc::c_char]) -> String {
    let bytes = unsafe { std::slice::from_raw_parts(f.as_ptr().cast::<u8>(), f.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

pub fn parse_pretty_name(data: &[u8]) -> Option<String> {
    for line in lines(data) {
        if let Some(rest) = line.strip_prefix(b"PRETTY_NAME=") {
            let s = std::str::from_utf8(rest).ok()?.trim();
            return Some(s.trim_matches('"').to_string());
        }
    }
    None
}

impl HostInfo {
    pub fn probe() -> Self {
        let mut u: libc::utsname = unsafe { std::mem::zeroed() };
        let ok = unsafe { libc::uname(&mut u) } == 0;
        let nodename = if ok {
            c_field(&u.nodename)
        } else {
            read_trimmed("/proc/sys/kernel/hostname").unwrap_or_else(|| "unknown".into())
        };
        Self {
            nodename,
            os: std::fs::read("/etc/os-release")
                .ok()
                .and_then(|d| parse_pretty_name(&d))
                .unwrap_or_else(|| "unknown".into()),
            kernel: if ok {
                c_field(&u.release)
            } else {
                String::new()
            },
            arch: if ok {
                c_field(&u.machine)
            } else {
                String::new()
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Load {
    pub one: u64,
    pub five: u64,
    pub fifteen: u64,
}

pub fn parse_loadavg(data: &[u8]) -> Option<Load> {
    let line = lines(data).next()?;
    let mut it = fields(line);
    let one = parse_centi(it.next()?)?;
    let five = parse_centi(it.next()?)?;
    let fifteen = parse_centi(it.next()?)?;
    Some(Load { one, five, fifteen })
}

pub fn parse_some_avg10(data: &[u8]) -> Option<u64> {
    for line in lines(data) {
        if !line.starts_with(b"some") {
            continue;
        }
        for f in fields(line).skip(1) {
            if let Some(v) = f.strip_prefix(b"avg10=") {
                return parse_centi(v);
            }
        }
    }
    None
}

fn kb_value(line: &[u8], label: &[u8]) -> Option<u64> {
    let rest = line.strip_prefix(label)?;
    let start = rest.iter().position(|b| b.is_ascii_digit())?;
    parse_u64(&rest[start..]).map(|kb| kb.saturating_mul(1024))
}

pub fn parse_meminfo(data: &[u8]) -> Option<(u64, u64)> {
    let mut total = None;
    let mut avail = None;
    for line in lines(data) {
        if let Some(v) = kb_value(line, b"MemTotal:") {
            total = Some(v);
        } else if let Some(v) = kb_value(line, b"MemAvailable:") {
            avail = Some(v);
        }
    }
    let t = total?;
    Some((t.saturating_sub(avail?), t))
}

pub fn parse_diskstats(data: &[u8], want: &[String], out: &mut HashMap<String, u64>) {
    out.clear();
    for line in lines(data) {
        let mut it = fields(line);
        let (Some(_), Some(_), Some(name)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        let Ok(name) = std::str::from_utf8(name) else {
            continue;
        };
        if !want.iter().any(|w| w == name) {
            continue;
        }
        let v: Vec<u64> = it.take(10).filter_map(parse_u64).collect();
        if v.len() == 10 {
            out.insert(name.to_string(), v[9]);
        }
    }
}

pub fn physical_disks() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/sys/block") else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if std::path::Path::new(&format!("/sys/block/{name}/device")).exists() {
            out.push(name);
        }
    }
    out.sort();
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostSample {
    pub load: Option<Load>,
    pub psi_cpu: Option<u64>,
    pub psi_mem: Option<u64>,
    pub psi_io: Option<u64>,
    pub ram_used: Option<u64>,
    pub ram_total: Option<u64>,
    pub disk_util: Option<u16>,
    pub disk_name: Option<String>,
}

impl HostSample {
    pub fn ram_pct(&self) -> Option<u16> {
        Some(crate::fmt::pct(self.ram_used?, self.ram_total?))
    }
}

pub struct HostSource {
    load: Probe,
    psi_cpu: Probe,
    psi_mem: Probe,
    psi_io: Probe,
    meminfo: Probe,
    diskstats: Probe,
    disks: Vec<String>,
    cur: HashMap<String, u64>,
    prev: HashMap<String, u64>,
    pub sample: HostSample,
}

impl HostSource {
    pub fn new() -> Self {
        Self {
            load: Probe::open("/proc/loadavg", 128),
            psi_cpu: Probe::open("/proc/pressure/cpu", 256),
            psi_mem: Probe::open("/proc/pressure/memory", 256),
            psi_io: Probe::open("/proc/pressure/io", 256),
            meminfo: Probe::open("/proc/meminfo", 8192),
            diskstats: Probe::open("/proc/diskstats", 65536),
            disks: physical_disks(),
            cur: HashMap::new(),
            prev: HashMap::new(),
            sample: HostSample::default(),
        }
    }

    pub fn tick(&mut self, round: u64, dt_ms: u64) {
        if self.meminfo.refresh()
            && let Some((used, total)) = parse_meminfo(self.meminfo.data())
        {
            self.sample.ram_used = Some(used);
            self.sample.ram_total = Some(total);
        }
        if self.diskstats.refresh() {
            parse_diskstats(self.diskstats.data(), &self.disks, &mut self.cur);
            let mut best: Option<(u16, &String)> = None;
            if dt_ms > 0 {
                for (name, io) in &self.cur {
                    if let Some(p) = self.prev.get(name) {
                        let u = crate::fmt::pct(io.saturating_sub(*p), dt_ms);
                        if best.is_none_or(|(b, n)| u > b || (u == b && name < n)) {
                            best = Some((u, name));
                        }
                    }
                }
            }
            self.sample.disk_util = best.map(|b| b.0);
            self.sample.disk_name = best.map(|b| b.1.clone());
            std::mem::swap(&mut self.prev, &mut self.cur);
        }
        if round.is_multiple_of(2) {
            if self.load.refresh() {
                self.sample.load = parse_loadavg(self.load.data());
            }
            if self.psi_cpu.refresh() {
                self.sample.psi_cpu = parse_some_avg10(self.psi_cpu.data());
            }
            if self.psi_mem.refresh() {
                self.sample.psi_mem = parse_some_avg10(self.psi_mem.data());
            }
            if self.psi_io.refresh() {
                self.sample.psi_io = parse_some_avg10(self.psi_io.data());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loadavg_reads_three_fields_without_floats() {
        let l = parse_loadavg(b"0.95 0.34 0.18 7/257 2179\n").unwrap();
        assert_eq!((l.one, l.five, l.fifteen), (95, 34, 18));
        assert!(parse_loadavg(b"0.08 0.02\n").is_none());
    }

    #[test]
    fn psi_reads_avg10_from_the_some_line() {
        let d = b"some avg10=2.79 avg60=0.00 avg300=0.00 total=1\nfull avg10=99.00 avg60=0.00 avg300=0.00 total=1\n";
        assert_eq!(parse_some_avg10(d), Some(279));
        assert!(parse_some_avg10(b"full avg10=1.00\n").is_none());
    }

    #[test]
    fn meminfo_uses_total_minus_available() {
        let d = b"MemTotal:        4000 kB\nMemFree:         100 kB\nMemAvailable:    3000 kB\n";
        assert_eq!(parse_meminfo(d), Some((1000 * 1024, 4000 * 1024)));
        assert!(parse_meminfo(b"MemTotal: 4000 kB\n").is_none());
    }

    #[test]
    fn diskstats_keeps_only_wanted_devices() {
        let d = b"   8       0 sda 1 2 3 4 5 6 7 8 9 777 11\n   8       1 sda1 1 2 3 4 5 6 7 8 9 555 11\n 259       0 nvme0n1 1 2 3 4 5 6 7 8 9 42 11\n";
        let mut out = HashMap::new();
        parse_diskstats(d, &["sda".to_string(), "nvme0n1".to_string()], &mut out);
        assert_eq!(out.get("sda"), Some(&777));
        assert_eq!(out.get("nvme0n1"), Some(&42));
        assert!(!out.contains_key("sda1"));
    }

    #[test]
    fn pretty_name_strips_quotes() {
        assert_eq!(
            parse_pretty_name(b"NAME=x\nPRETTY_NAME=\"Ubuntu 24.04.3 LTS\"\n").as_deref(),
            Some("Ubuntu 24.04.3 LTS")
        );
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "requires a live Linux host")]
    fn a_live_host_reports_memory_and_load() {
        let mut h = HostSource::new();
        h.tick(0, 0);
        assert!(h.sample.ram_total.is_some());
        assert!(h.sample.load.is_some());
    }
}
