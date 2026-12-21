use crate::args::{Args, GpuSel};
use crate::backend::{self, BackendError, BackendVersion, GpuBackend, Loaded};
use crate::config::{Config, Mode};
use crate::model::{Arch, DeviceIdentity, METRICS, Metric, PciBus, Vendor};

pub struct Found {
    pub backend: usize,
    pub identity: DeviceIdentity,
}

pub struct Detection {
    pub loaded: Vec<Loaded>,
    pub found: Vec<Found>,
    pub warnings: Vec<String>,
}

impl Detection {
    pub fn backend(&self, i: usize) -> Option<&dyn GpuBackend> {
        self.loaded.get(i).and_then(|l| l.backend.as_deref())
    }

    pub fn version(&self, v: Vendor) -> Option<BackendVersion> {
        self.loaded
            .iter()
            .find(|l| l.vendor == v)
            .and_then(|l| l.backend.as_ref())
            .map(|b| b.version())
    }

    pub fn error_for(&self, v: Vendor) -> Option<&BackendError> {
        self.loaded
            .iter()
            .find(|l| l.vendor == v)
            .and_then(|l| l.error.as_ref())
    }

    pub fn has_backend(&self, v: Vendor) -> bool {
        self.loaded
            .iter()
            .any(|l| l.vendor == v && l.backend.is_some())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciFn {
    pub bus: PciBus,
    pub vendor: u16,
    pub device: u16,
    pub class: u32,
}

fn hex_of(s: &str) -> Option<u32> {
    let t = s.trim();
    let t = t.strip_prefix("0x").unwrap_or(t);
    u32::from_str_radix(t, 16).ok()
}

pub fn parse_sysfs_entry(name: &str, vendor: &str, device: &str, class: &str) -> Option<PciFn> {
    Some(PciFn {
        bus: PciBus::parse(name)?,
        vendor: hex_of(vendor)? as u16,
        device: hex_of(device)? as u16,
        class: hex_of(class)?,
    })
}

pub fn scan_sysfs() -> Vec<PciFn> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/sys/bus/pci/devices") else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let base = e.path();
        let read = |f: &str| std::fs::read_to_string(base.join(f)).unwrap_or_default();
        if let Some(f) = parse_sysfs_entry(&name, &read("vendor"), &read("device"), &read("class"))
        {
            out.push(f);
        }
    }
    out.sort_by_key(|f| f.bus);
    out
}

pub fn nvidia_driver_version() -> Option<String> {
    std::fs::read_to_string("/sys/module/nvidia/version")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn unmanaged_warnings(
    fns: &[PciFn],
    managed: &[PciBus],
    vendors: &[Vendor],
    driver: Option<&str>,
) -> Vec<String> {
    let mut out = Vec::new();
    for f in fns {
        if f.class >> 16 != 0x03 || managed.contains(&f.bus) {
            continue;
        }
        if f.vendor == Vendor::Nvidia.pci_id() && vendors.contains(&Vendor::Nvidia) {
            let by = match driver {
                Some(v) => format!("driver {v}"),
                None => "the NVIDIA driver, none loaded".into(),
            };
            out.push(format!(
                "{} 10de:{:04x} not handled by {by}; Maxwell, Pascal and Volta need branch 580",
                f.bus, f.device
            ));
        } else if f.vendor == Vendor::Amd.pci_id() && vendors.contains(&Vendor::Amd) {
            out.push(format!(
                "{} 1002:{:04x} amd: backend not built in this release",
                f.bus, f.device
            ));
        }
    }
    out
}

pub fn detect(vendors: &[Vendor]) -> Detection {
    let loaded = backend::load(vendors);
    let mut found = Vec::new();
    let mut warnings = Vec::new();
    for (i, l) in loaded.iter().enumerate() {
        if let Some(b) = &l.backend {
            match b.devices() {
                Ok(list) => {
                    found.extend(list.into_iter().filter(|id| id.vendor == b.vendor()).map(
                        |identity| Found {
                            backend: i,
                            identity,
                        },
                    ))
                }
                Err(e) => warnings.push(format!("{}: {e}", l.vendor.key())),
            }
        }
    }
    found.sort_by_key(|f| f.identity.bus);
    let managed: Vec<PciBus> = found.iter().map(|f| f.identity.bus).collect();
    warnings.extend(unmanaged_warnings(
        &scan_sysfs(),
        &managed,
        vendors,
        nvidia_driver_version().as_deref(),
    ));
    Detection {
        loaded,
        found,
        warnings,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selected {
    pub number: u8,
    pub bus: PciBus,
    pub vendor: Vendor,
    pub identity: Option<DeviceIdentity>,
    pub backend: Option<usize>,
    pub name: String,
    pub metrics: Vec<Metric>,
    pub unavailable: Option<String>,
}

pub fn short_name(name: &str) -> String {
    let n = name.trim();
    let n = n.strip_prefix("NVIDIA ").unwrap_or(n);
    let n = n.strip_prefix("GeForce ").unwrap_or(n);
    let n = n.strip_prefix("AMD ").unwrap_or(n);
    let n = n.strip_prefix("Radeon ").unwrap_or(n);
    n.to_string()
}

fn pick(
    list: Vec<Selected>,
    sel: &Option<Vec<GpuSel>>,
    max: usize,
    warnings: &mut Vec<String>,
) -> Result<Vec<Selected>, String> {
    let mut out = match sel {
        Some(want) => {
            let mut out = Vec::new();
            for w in want {
                let hit = match w {
                    GpuSel::Number(n) => list.get(*n as usize - 1),
                    GpuSel::Bus(b) => list.iter().find(|s| s.bus == *b),
                };
                match hit {
                    Some(s) => {
                        if !out.iter().any(|x: &Selected| x.bus == s.bus) {
                            out.push(s.clone());
                        }
                    }
                    None => {
                        let what = match w {
                            GpuSel::Number(n) => n.to_string(),
                            GpuSel::Bus(b) => b.to_string(),
                        };
                        return Err(format!(
                            "--gpu {what}: no such GPU, {} available",
                            list.len()
                        ));
                    }
                }
            }
            if out.len() > 6 {
                return Err("--gpu selects at most 6 GPUs".into());
            }
            out
        }
        None => {
            let mut list = list;
            if list.len() > max {
                warnings.push(format!(
                    "{} GPUs found, showing the first {max}; use --gpu to pick",
                    list.len()
                ));
                list.truncate(max);
            }
            list
        }
    };
    for (i, s) in out.iter_mut().enumerate() {
        s.number = i as u8 + 1;
    }
    Ok(out)
}

pub fn select(
    cfg: &Config,
    args: &Args,
    det: &Detection,
) -> Result<(Vec<Selected>, Vec<String>), String> {
    let mut warnings = Vec::new();
    let vendor_ok = |v: Vendor| args.vendor.is_none_or(|x| x == v);
    let mut list = Vec::new();
    if cfg.mode == Mode::Manual && !args.auto {
        for e in cfg.gpus.iter().filter(|e| vendor_ok(e.vendor)) {
            match det.found.iter().find(|f| f.identity.bus == e.bus) {
                Some(f) if f.identity.vendor != e.vendor => {
                    return Err(format!(
                        "{}: config says {}, hardware is {}",
                        e.bus,
                        e.vendor.key(),
                        f.identity.vendor.key()
                    ));
                }
                Some(f) => list.push(Selected {
                    number: 0,
                    bus: e.bus,
                    vendor: e.vendor,
                    identity: Some(f.identity.clone()),
                    backend: Some(f.backend),
                    name: e
                        .name
                        .clone()
                        .unwrap_or_else(|| short_name(&f.identity.name)),
                    metrics: e.metrics.clone(),
                    unavailable: None,
                }),
                None if !det.has_backend(e.vendor) => list.push(Selected {
                    number: 0,
                    bus: e.bus,
                    vendor: e.vendor,
                    identity: None,
                    backend: None,
                    name: e.name.clone().unwrap_or_else(|| e.vendor.key().to_string()),
                    metrics: e.metrics.clone(),
                    unavailable: Some("backend unavailable".into()),
                }),
                None if e.optional => warnings.push(format!("{} absent, skipped", e.bus)),
                None => return Err(format!("{} listed in config is absent", e.bus)),
            }
        }
    } else {
        for f in det.found.iter().filter(|f| vendor_ok(f.identity.vendor)) {
            let mut s = Selected {
                number: 0,
                bus: f.identity.bus,
                vendor: f.identity.vendor,
                identity: Some(f.identity.clone()),
                backend: Some(f.backend),
                name: short_name(&f.identity.name),
                metrics: METRICS.to_vec(),
                unavailable: None,
            };
            if !args.auto
                && let Some(e) = cfg.gpus.iter().find(|e| e.bus == f.identity.bus)
            {
                if e.vendor != f.identity.vendor {
                    warnings.push(format!(
                        "[[gpu]] {} rejected: vendor does not match hardware",
                        e.bus
                    ));
                } else {
                    if let Some(n) = &e.name {
                        s.name = n.clone();
                    }
                    s.metrics = e.metrics.clone();
                }
            }
            list.push(s);
        }
        if !args.auto {
            for e in &cfg.gpus {
                if !e.optional && !det.found.iter().any(|f| f.identity.bus == e.bus) {
                    warnings.push(format!("[[gpu]] {} not present", e.bus));
                }
            }
        }
    }
    let out = pick(list, &args.gpu, cfg.max_gpus.min(6), &mut warnings)?;
    Ok((out, warnings))
}

pub fn arch_note(a: Arch) -> &'static str {
    match a {
        Arch::Pascal => {
            "first target; GeForce: no ECC, no hotspot or memory temp, no MIG, no NVLink, no locked clocks, no energy counter"
        }
        Arch::Maxwell
        | Arch::Volta
        | Arch::Turing
        | Arch::Ampere
        | Arch::Ada
        | Arch::Hopper
        | Arch::Blackwell => "listed, untested",
        Arch::Rdna2 | Arch::Rdna3 | Arch::Cdna2 | Arch::Cdna3 => "reserved for the amdsmi backend",
        Arch::Unknown => "unknown architecture",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(bus: &str, vendor: Vendor) -> DeviceIdentity {
        DeviceIdentity {
            vendor,
            bus: PciBus::parse(bus).unwrap(),
            pci_vendor: vendor.pci_id(),
            pci_device: 0x1b06,
            subsystem: None,
            uuid: String::new(),
            name: "NVIDIA GeForce GTX 1080 Ti".into(),
            arch: Arch::Pascal,
            index: 0,
        }
    }

    fn det(buses: &[&str]) -> Detection {
        Detection {
            loaded: vec![
                Loaded {
                    backend: Some(Box::new(crate::backend::fake::fleet(0))),
                    vendor: Vendor::Nvidia,
                    error: None,
                },
                Loaded {
                    backend: None,
                    vendor: Vendor::Amd,
                    error: Some(BackendError::LibraryUnavailable("x".into())),
                },
            ],
            found: buses
                .iter()
                .map(|b| Found {
                    backend: 0,
                    identity: id(b, Vendor::Nvidia),
                })
                .collect(),
            warnings: vec![],
        }
    }

    fn manual(text: &str) -> Config {
        crate::config::parse(text, "c").unwrap()
    }

    #[test]
    fn auto_takes_bus_order_and_numbers_from_one() {
        let d = det(&["0000:01:00.0", "0000:02:00.0"]);
        let (s, w) = select(&Config::default(), &Args::default(), &d).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].number, s[1].number), (1, 2));
        assert_eq!(s[0].name, "GTX 1080 Ti");
        assert!(w.is_empty());
    }

    #[test]
    fn more_than_six_gpus_warns_and_truncates() {
        let buses: Vec<String> = (1..=8).map(|i| format!("0000:0{i}:00.0")).collect();
        let refs: Vec<&str> = buses.iter().map(|s| s.as_str()).collect();
        let d = det(&refs);
        let (s, w) = select(&Config::default(), &Args::default(), &d).unwrap();
        assert_eq!(s.len(), 6);
        assert_eq!(w.len(), 1);
        let a = Args {
            gpu: Some(vec![GpuSel::Number(8), GpuSel::Number(7)]),
            ..Args::default()
        };
        let (s, _) = select(&Config::default(), &a, &d).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].bus.to_string(), "0000:08:00.0");
        assert_eq!(s[0].number, 1);
    }

    #[test]
    fn gpu_selection_errors_on_missing_entries() {
        let d = det(&["0000:01:00.0"]);
        let a = Args {
            gpu: Some(vec![GpuSel::Number(2)]),
            ..Args::default()
        };
        assert!(select(&Config::default(), &a, &d).is_err());
    }

    #[test]
    fn manual_mode_keeps_file_order_and_rejects_absent_entries() {
        let d = det(&["0000:01:00.0", "0000:02:00.0"]);
        let c = manual(
            "[general]\nmode = \"manual\"\n[[gpu]]\npci_bus = \"0000:02:00.0\"\nvendor = \"nvidia\"\nname = \"right\"\n[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"nvidia\"\n",
        );
        let (s, _) = select(&c, &Args::default(), &d).unwrap();
        assert_eq!(s[0].name, "right");
        assert_eq!(s[0].number, 1);
        assert_eq!(s[1].bus.to_string(), "0000:01:00.0");
        let c = manual(
            "[general]\nmode = \"manual\"\n[[gpu]]\npci_bus = \"0000:05:00.0\"\nvendor = \"nvidia\"\n",
        );
        assert!(select(&c, &Args::default(), &d).is_err());
        let c = manual(
            "[general]\nmode = \"manual\"\n[[gpu]]\npci_bus = \"0000:05:00.0\"\nvendor = \"nvidia\"\noptional = true\n[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"nvidia\"\n",
        );
        let (s, w) = select(&c, &Args::default(), &d).unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn manual_mode_shows_a_missing_backend_as_unavailable() {
        let d = det(&["0000:01:00.0"]);
        let c = manual(
            "[general]\nmode = \"manual\"\n[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"nvidia\"\n[[gpu]]\npci_bus = \"0000:03:00.0\"\nvendor = \"amd\"\n",
        );
        let (s, _) = select(&c, &Args::default(), &d).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[1].unavailable.as_deref(), Some("backend unavailable"));
    }

    #[test]
    fn manual_mode_rejects_a_vendor_mismatch() {
        let d = det(&["0000:01:00.0"]);
        let c = manual(
            "[general]\nmode = \"manual\"\n[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"amd\"\n",
        );
        assert!(select(&c, &Args::default(), &d).is_err());
    }

    #[test]
    fn auto_mode_applies_overrides_by_bus() {
        let d = det(&["0000:01:00.0"]);
        let c = manual(
            "[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"nvidia\"\nname = \"left\"\nmetrics = [\"util\"]\n",
        );
        let (s, _) = select(&c, &Args::default(), &d).unwrap();
        assert_eq!(s[0].name, "left");
        assert_eq!(s[0].metrics, vec![Metric::Util]);
        let a = Args {
            auto: true,
            ..Args::default()
        };
        let (s, _) = select(&c, &a, &d).unwrap();
        assert_eq!(s[0].name, "GTX 1080 Ti");
    }

    #[test]
    fn sysfs_check_reports_unmanaged_gpus() {
        let f = parse_sysfs_entry("0000:01:00.0", "0x10de\n", "0x1b06\n", "0x030000\n").unwrap();
        let audio =
            parse_sysfs_entry("0000:01:00.1", "0x10de\n", "0x10ef\n", "0x040300\n").unwrap();
        let w = unmanaged_warnings(&[f, audio], &[], &[Vendor::Nvidia], Some("590.12"));
        assert_eq!(w, vec!["0000:01:00.0 10de:1b06 not handled by driver 590.12; Maxwell, Pascal and Volta need branch 580".to_string()]);
        assert!(unmanaged_warnings(&[f], &[f.bus], &[Vendor::Nvidia], None).is_empty());
        let amd = parse_sysfs_entry("0000:03:00.0", "0x1002", "0x744c", "0x030000").unwrap();
        assert_eq!(
            unmanaged_warnings(&[amd], &[], &[Vendor::Nvidia, Vendor::Amd], None).len(),
            1
        );
        assert!(unmanaged_warnings(&[amd], &[], &[Vendor::Nvidia], None).is_empty());
    }

    #[test]
    fn short_names_drop_vendor_prefixes() {
        assert_eq!(short_name("NVIDIA GeForce GTX 1080 Ti"), "GTX 1080 Ti");
        assert_eq!(short_name("NVIDIA RTX A6000"), "RTX A6000");
        assert_eq!(short_name("Tesla V100-SXM2-16GB"), "Tesla V100-SXM2-16GB");
    }
}
