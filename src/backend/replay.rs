use std::path::Path;

use serde_json::Value;

use super::{BackendError, BackendVersion, GpuBackend, GpuDevice};
use crate::model::{
    Arch, Caps, ClockState, DeviceIdentity, GpuEvent, GpuProcess, MetricSet, PciBus, ProcKind,
    Sample, Vendor, Xid, throttle,
};

#[derive(Clone, Debug)]
struct Frame {
    lost: bool,
    sample: Sample,
    procs: Vec<GpuProcess>,
}

#[derive(Clone, Debug)]
struct Track {
    identity: DeviceIdentity,
    frames: Vec<Frame>,
}

pub struct ReplayBackend {
    version: BackendVersion,
    tracks: Vec<Track>,
}

fn u32f(v: &Value, k: &str) -> Option<u32> {
    v.get(k)?.as_u64().map(|x| x.min(u32::MAX as u64) as u32)
}

fn u64f(v: &Value, k: &str) -> Option<u64> {
    v.get(k)?.as_u64()
}

fn i32f(v: &Value, k: &str) -> Option<i32> {
    v.get(k)?
        .as_i64()
        .map(|x| x.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}

fn strf(v: &Value, k: &str) -> Option<String> {
    v.get(k)?.as_str().map(String::from)
}

fn milli(v: &Value, k: &str) -> Option<u32> {
    v.get(k)?
        .as_f64()
        .map(|x| (x * 1000.0).round().max(0.0) as u32)
}

fn mib(v: &Value, k: &str) -> Option<u64> {
    u64f(v, k).map(|x| x << 20)
}

fn throttle_mask(s: &str) -> u64 {
    s.split('+')
        .filter_map(|n| {
            throttle::NAMES
                .iter()
                .find(|(_, name)| *name == n)
                .map(|(b, _)| *b)
        })
        .fold(0, |a, b| a | b)
}

fn sample(v: &Value, at_unix: u64) -> Sample {
    Sample {
        util: u32f(v, "util_pct"),
        enc: u32f(v, "enc_pct"),
        dec: u32f(v, "dec_pct"),
        vram_used: mib(v, "vram_used_mib"),
        vram_total: mib(v, "vram_total_mib"),
        mem_busy: u32f(v, "mem_busy_pct"),
        power_mw: milli(v, "power_w"),
        power_limit_mw: milli(v, "power_limit_w"),
        power_default_mw: milli(v, "power_default_w"),
        power_min_mw: milli(v, "power_min_w"),
        power_max_mw: milli(v, "power_max_w"),
        energy_mj: u64f(v, "energy_j").map(|j| j * 1000),
        temp_c: u32f(v, "temp_c"),
        temp_slow_c: u32f(v, "temp_slow_c"),
        temp_shut_c: u32f(v, "temp_shut_c"),
        clk_gr: u32f(v, "gr_mhz"),
        clk_sm: u32f(v, "sm_mhz"),
        clk_mem: u32f(v, "mem_mhz"),
        max_gr: u32f(v, "gr_max_mhz"),
        max_sm: u32f(v, "sm_max_mhz"),
        max_mem: u32f(v, "mem_max_mhz"),
        pstate: u32f(v, "pstate").map(|p| p.min(255) as u8),
        fans: u32f(v, "fan_pct").into_iter().collect(),
        fan_rpm: u32f(v, "fan_rpm"),
        pcie_gen: u32f(v, "pcie_gen"),
        pcie_width: u32f(v, "pcie_width"),
        pcie_max_gen: u32f(v, "pcie_max_gen"),
        pcie_max_width: u32f(v, "pcie_max_width"),
        pcie_rx_kbs: milli(v, "pcie_rx_mbs_20ms"),
        pcie_tx_kbs: milli(v, "pcie_tx_mbs_20ms"),
        pcie_replay: u64f(v, "pcie_replay"),
        throttle: strf(v, "throttle").map(|s| throttle_mask(&s)),
        viol_power_ms: u64f(v, "viol_power_ms"),
        viol_sync_ms: u64f(v, "viol_sync_ms"),
        xid_last: u64f(v, "xid_last").map(|code| Xid { code, at_unix }),
        ecc_volatile: u64f(v, "ecc_uncorrected"),
        ecc_aggregate: None,
        vf_offset_mhz: i32f(v, "vf_offset_mhz"),
        persistence: v.get("persistence").and_then(Value::as_bool),
    }
}

fn procs(v: &Value) -> Vec<GpuProcess> {
    let Some(list) = v.get("procs").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|p| {
            let pid = u32f(p, "pid")?;
            let kind = match p.get("type").and_then(Value::as_str) {
                Some("G") => ProcKind::Graphics,
                Some("CG") => ProcKind::Both,
                _ => ProcKind::Compute,
            };
            let mut g = GpuProcess::new(pid, kind, mib(p, "vram_mib"));
            g.sm = u32f(p, "sm_pct");
            g.uid = u32f(p, "uid");
            g.user = strf(p, "user").unwrap_or_else(|| "?".into());
            g.command = strf(p, "command").unwrap_or_else(|| "?".into());
            g.cpu_pct = u32f(p, "cpu_pct");
            g.rss = mib(p, "rss_mib");
            Some(g)
        })
        .collect()
}

impl ReplayBackend {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut version = BackendVersion::default();
        let mut tracks: Vec<Track> = Vec::new();
        for (n, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let v: Value =
                serde_json::from_str(line).map_err(|e| format!("line {}: {e}", n + 1))?;
            match v.get("kind").and_then(Value::as_str) {
                Some("host") => {
                    if version == BackendVersion::default() {
                        version = BackendVersion {
                            driver: strf(&v, "driver"),
                            library: strf(&v, "nvml"),
                            cuda: strf(&v, "cuda"),
                        };
                    }
                }
                Some("gpu") => {
                    let bus = strf(&v, "pci_bus")
                        .and_then(|b| PciBus::parse(&b))
                        .ok_or_else(|| format!("line {}: bad pci_bus", n + 1))?;
                    let at = strf(&v, "ts")
                        .and_then(|t| crate::output::parse_rfc3339(&t))
                        .map(|ms| ms / 1000)
                        .unwrap_or(0);
                    let frame = Frame {
                        lost: v.get("state").and_then(Value::as_str) == Some("lost"),
                        sample: sample(&v, at),
                        procs: procs(&v),
                    };
                    match tracks.iter_mut().find(|t| t.identity.bus == bus) {
                        Some(t) => t.frames.push(frame),
                        None => {
                            let vendor = strf(&v, "vendor")
                                .and_then(|s| Vendor::parse(&s))
                                .unwrap_or(Vendor::Nvidia);
                            let index = tracks.len() as u32;
                            tracks.push(Track {
                                identity: DeviceIdentity {
                                    vendor,
                                    bus,
                                    pci_vendor: vendor.pci_id(),
                                    pci_device: 0,
                                    subsystem: None,
                                    uuid: format!("replay-{bus}"),
                                    name: strf(&v, "name").unwrap_or_else(|| "replay".into()),
                                    arch: strf(&v, "arch")
                                        .and_then(|a| Arch::parse(&a))
                                        .unwrap_or(Arch::Unknown),
                                    index,
                                },
                                frames: vec![frame],
                            });
                        }
                    }
                }
                _ => return Err(format!("line {}: unknown kind", n + 1)),
            }
        }
        if tracks.is_empty() {
            return Err("no gpu lines".into());
        }
        tracks.sort_by_key(|t| t.identity.bus);
        Ok(Self { version, tracks })
    }
}

impl GpuBackend for ReplayBackend {
    fn vendor(&self) -> Vendor {
        Vendor::Nvidia
    }

    fn version(&self) -> BackendVersion {
        self.version.clone()
    }

    fn devices(&self) -> Result<Vec<DeviceIdentity>, BackendError> {
        Ok(self.tracks.iter().map(|t| t.identity.clone()).collect())
    }

    fn open(&self, id: &DeviceIdentity) -> Result<Box<dyn GpuDevice>, BackendError> {
        let t = self
            .tracks
            .iter()
            .find(|t| t.identity.bus == id.bus)
            .ok_or(BackendError::GpuLost)?;
        Ok(Box::new(ReplayDevice {
            track: t.clone(),
            caps: Caps::all(),
            next: 0,
            current: 0,
        }))
    }
}

pub struct ReplayDevice {
    track: Track,
    caps: Caps,
    next: usize,
    current: usize,
}

impl GpuDevice for ReplayDevice {
    fn identity(&self) -> &DeviceIdentity {
        &self.track.identity
    }

    fn capabilities(&self) -> &Caps {
        &self.caps
    }

    fn sample(&mut self, set: MetricSet, out: &mut Sample) -> Result<(), BackendError> {
        if set.has(MetricSet::FAST) {
            self.current = self.next % self.track.frames.len();
            self.next += 1;
        }
        let f = &self.track.frames[self.current];
        if f.lost {
            return Err(BackendError::GpuLost);
        }
        *out = f.sample.clone();
        Ok(())
    }

    fn processes(&mut self, out: &mut Vec<GpuProcess>) -> Result<(), BackendError> {
        out.clone_from(&self.track.frames[self.current].procs);
        Ok(())
    }

    fn events(&mut self, _out: &mut Vec<GpuEvent>) -> Result<(), BackendError> {
        Ok(())
    }

    fn clock_state(&mut self) -> Result<Option<ClockState>, BackendError> {
        let s = &self.track.frames[self.current].sample;
        Ok(Some(ClockState {
            power_mw: s.power_limit_mw,
            default_mw: s.power_default_mw,
            min_mw: s.power_min_mw,
            max_mw: s.power_max_mw,
            offset_mhz: s.vf_offset_mhz,
            persistence: s.persistence,
            gr_bins: Vec::new(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, header};

    fn recording(n: usize) -> String {
        let a = app(n);
        crate::output::json(a.snap.as_ref().unwrap(), &a.gpus, &header())
    }

    #[test]
    fn a_once_json_recording_replays_the_same_sample() {
        let text = recording(2);
        let b = ReplayBackend::parse(&text).unwrap();
        assert_eq!(b.version().driver.as_deref(), Some("580.95.05"));
        let ids = b.devices().unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0].arch, Arch::Pascal);
        let mut d = b.open(&ids[1]).unwrap();
        let mut s = Sample::default();
        d.sample(MetricSet::ALL, &mut s).unwrap();
        let want = &app(2).snap.unwrap().gpus[1].sample;
        assert_eq!(s.util, want.util);
        assert_eq!(s.power_mw, want.power_mw);
        assert_eq!(s.pcie_rx_kbs, want.pcie_rx_kbs);
        assert_eq!(s.temp_slow_c, Some(91));
        assert_eq!(s.throttle, Some(0));
        assert_eq!(s.persistence, Some(true));
        let mut p = Vec::new();
        d.processes(&mut p).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].command, "python train.py --epochs 40");
        assert_eq!(p[0].uid, Some(1000));
    }

    #[test]
    fn frames_cycle_and_a_lost_state_replays_as_lost() {
        let mut text = recording(1);
        let lost = text
            .lines()
            .nth(1)
            .unwrap()
            .replace("\"state\":\"ok\"", "\"state\":\"lost\"");
        text.push_str(&lost);
        text.push('\n');
        let b = ReplayBackend::parse(&text).unwrap();
        let id = &b.devices().unwrap()[0];
        let mut d = b.open(id).unwrap();
        let mut s = Sample::default();
        assert!(d.sample(MetricSet::FAST, &mut s).is_ok());
        assert_eq!(
            d.sample(MetricSet::FAST, &mut s),
            Err(BackendError::GpuLost)
        );
    }

    #[test]
    fn the_synthetic_fixture_replays_sixty_distinct_frames() {
        let text = include_str!("../../tests/replay/synthetic-1080ti.jsonl");
        let b = ReplayBackend::parse(text).unwrap();
        let ids = b.devices().unwrap();
        assert_eq!(ids.len(), 1);
        assert_eq!(ids[0].bus.to_string(), "0000:01:00.0");
        let mut d = b.open(&ids[0]).unwrap();
        let mut power = std::collections::BTreeSet::new();
        for _ in 0..60 {
            let mut s = Sample::default();
            d.sample(MetricSet::FAST, &mut s).unwrap();
            power.insert(s.power_mw.unwrap());
        }
        assert!(power.len() > 50);
    }

    #[test]
    fn throttle_names_map_back_to_bits() {
        assert_eq!(throttle_mask("none"), 0);
        assert_eq!(
            throttle_mask("sw-power+hw-slow"),
            throttle::SW_POWER | throttle::HW_SLOW
        );
    }

    #[test]
    fn garbage_is_rejected_with_a_line_number() {
        assert_eq!(
            ReplayBackend::parse("{\"kind\":\"x\"}").err().unwrap(),
            "line 1: unknown kind"
        );
        assert!(
            ReplayBackend::parse("not json")
                .err()
                .unwrap()
                .starts_with("line 1:")
        );
        assert_eq!(ReplayBackend::parse("").err().unwrap(), "no gpu lines");
    }
}
