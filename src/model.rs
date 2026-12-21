use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Vendor {
    Nvidia,
    Amd,
}

impl Vendor {
    pub fn key(self) -> &'static str {
        match self {
            Vendor::Nvidia => "nvidia",
            Vendor::Amd => "amd",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "nvidia" => Some(Vendor::Nvidia),
            "amd" => Some(Vendor::Amd),
            _ => None,
        }
    }

    pub fn pci_id(self) -> u16 {
        match self {
            Vendor::Nvidia => 0x10de,
            Vendor::Amd => 0x1002,
        }
    }

    pub fn backend(self) -> &'static str {
        match self {
            Vendor::Nvidia => "nvml",
            Vendor::Amd => "amdsmi",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PciBus {
    pub domain: u32,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciBus {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let (dom, rest) = s.split_once(':')?;
        let (bus, rest) = rest.split_once(':')?;
        let (dev, func) = rest.split_once('.')?;
        if dom.is_empty() || dom.len() > 8 || bus.len() != 2 || dev.len() != 2 || func.len() != 1 {
            return None;
        }
        let hex = |t: &str| t.bytes().all(|b| b.is_ascii_hexdigit());
        if !hex(dom) || !hex(bus) || !hex(dev) || !hex(func) {
            return None;
        }
        let domain = u32::from_str_radix(dom, 16).ok()?;
        let bus = u8::from_str_radix(bus, 16).ok()?;
        let device = u8::from_str_radix(dev, 16).ok()?;
        let function = u8::from_str_radix(func, 16).ok()?;
        if device > 0x1f || function > 7 || domain > 0xffff {
            return None;
        }
        Some(Self {
            domain,
            bus,
            device,
            function,
        })
    }
}

impl fmt::Display for PciBus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04x}:{:02x}:{:02x}.{:x}",
            self.domain, self.bus, self.device, self.function
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arch {
    Maxwell,
    Pascal,
    Volta,
    Turing,
    Ampere,
    Ada,
    Hopper,
    Blackwell,
    Rdna2,
    Rdna3,
    Cdna2,
    Cdna3,
    Unknown,
}

pub const ARCHES: [Arch; 12] = [
    Arch::Maxwell,
    Arch::Pascal,
    Arch::Volta,
    Arch::Turing,
    Arch::Ampere,
    Arch::Ada,
    Arch::Hopper,
    Arch::Blackwell,
    Arch::Rdna2,
    Arch::Rdna3,
    Arch::Cdna2,
    Arch::Cdna3,
];

impl Arch {
    pub fn key(self) -> &'static str {
        match self {
            Arch::Maxwell => "maxwell",
            Arch::Pascal => "pascal",
            Arch::Volta => "volta",
            Arch::Turing => "turing",
            Arch::Ampere => "ampere",
            Arch::Ada => "ada",
            Arch::Hopper => "hopper",
            Arch::Blackwell => "blackwell",
            Arch::Rdna2 => "rdna2",
            Arch::Rdna3 => "rdna3",
            Arch::Cdna2 => "cdna2",
            Arch::Cdna3 => "cdna3",
            Arch::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        ARCHES.iter().copied().find(|a| a.key() == s)
    }

    pub fn vendor(self) -> Option<Vendor> {
        match self {
            Arch::Rdna2 | Arch::Rdna3 | Arch::Cdna2 | Arch::Cdna3 => Some(Vendor::Amd),
            Arch::Unknown => None,
            _ => Some(Vendor::Nvidia),
        }
    }

    pub fn from_pci(vendor: u16, device: u16) -> Self {
        if vendor != 0x10de {
            return Arch::Unknown;
        }
        match device {
            0x1340..=0x13ff | 0x1400..=0x14ff | 0x1600..=0x17ff => Arch::Maxwell,
            0x15f0..=0x15ff | 0x1b00..=0x1d7f => Arch::Pascal,
            0x1d80..=0x1dff => Arch::Volta,
            0x1e00..=0x1fff | 0x2100..=0x21ff => Arch::Turing,
            0x2000..=0x20ff | 0x2200..=0x22ff | 0x2400..=0x25ff => Arch::Ampere,
            0x2300..=0x23ff => Arch::Hopper,
            0x2600..=0x28ff => Arch::Ada,
            0x2900..=0x2fff => Arch::Blackwell,
            _ => Arch::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Metric {
    Util,
    Vram,
    MemBusy,
    Power,
    Temp,
    Clocks,
    Fan,
    Procs,
    Pcie,
    Throttle,
}

pub const METRICS: [Metric; 10] = [
    Metric::Util,
    Metric::Vram,
    Metric::MemBusy,
    Metric::Power,
    Metric::Temp,
    Metric::Clocks,
    Metric::Fan,
    Metric::Procs,
    Metric::Pcie,
    Metric::Throttle,
];

impl Metric {
    pub fn key(self) -> &'static str {
        match self {
            Metric::Util => "util",
            Metric::Vram => "vram",
            Metric::MemBusy => "mem_busy",
            Metric::Power => "power",
            Metric::Temp => "temp",
            Metric::Clocks => "clocks",
            Metric::Fan => "fan",
            Metric::Procs => "procs",
            Metric::Pcie => "pcie",
            Metric::Throttle => "throttle",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        METRICS.iter().copied().find(|m| m.key() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    GpuUtil,
    EncUtil,
    DecUtil,
    MemInfo,
    MemBusy,
    PowerUsage,
    PowerLimit,
    PowerDefault,
    PowerConstraints,
    Energy,
    Temp,
    TempSlow,
    TempShut,
    ClockGr,
    ClockSm,
    ClockMem,
    ClockMax,
    PState,
    FanPct,
    FanRpm,
    Procs,
    ProcUtil,
    PcieLink,
    PcieMax,
    PcieTput,
    PcieReplay,
    Throttle,
    ViolPower,
    ViolSync,
    Xid,
    Ecc,
    VfOffset,
    Persistence,
    GrClocks,
}

pub const FIELDS: [Field; 34] = [
    Field::GpuUtil,
    Field::EncUtil,
    Field::DecUtil,
    Field::MemInfo,
    Field::MemBusy,
    Field::PowerUsage,
    Field::PowerLimit,
    Field::PowerDefault,
    Field::PowerConstraints,
    Field::Energy,
    Field::Temp,
    Field::TempSlow,
    Field::TempShut,
    Field::ClockGr,
    Field::ClockSm,
    Field::ClockMem,
    Field::ClockMax,
    Field::PState,
    Field::FanPct,
    Field::FanRpm,
    Field::Procs,
    Field::ProcUtil,
    Field::PcieLink,
    Field::PcieMax,
    Field::PcieTput,
    Field::PcieReplay,
    Field::Throttle,
    Field::ViolPower,
    Field::ViolSync,
    Field::Xid,
    Field::Ecc,
    Field::VfOffset,
    Field::Persistence,
    Field::GrClocks,
];

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::GpuUtil => "gpu_util",
            Field::EncUtil => "enc_util",
            Field::DecUtil => "dec_util",
            Field::MemInfo => "mem_info",
            Field::MemBusy => "mem_busy",
            Field::PowerUsage => "power_usage",
            Field::PowerLimit => "power_limit",
            Field::PowerDefault => "power_default",
            Field::PowerConstraints => "power_constraints",
            Field::Energy => "energy",
            Field::Temp => "temp",
            Field::TempSlow => "temp_slowdown",
            Field::TempShut => "temp_shutdown",
            Field::ClockGr => "clock_graphics",
            Field::ClockSm => "clock_sm",
            Field::ClockMem => "clock_memory",
            Field::ClockMax => "clock_max",
            Field::PState => "pstate",
            Field::FanPct => "fan_pct",
            Field::FanRpm => "fan_rpm",
            Field::Procs => "procs",
            Field::ProcUtil => "proc_util",
            Field::PcieLink => "pcie_link",
            Field::PcieMax => "pcie_max",
            Field::PcieTput => "pcie_throughput",
            Field::PcieReplay => "pcie_replay",
            Field::Throttle => "throttle",
            Field::ViolPower => "violation_power",
            Field::ViolSync => "violation_sync",
            Field::Xid => "xid",
            Field::Ecc => "ecc",
            Field::VfOffset => "vf_offset",
            Field::Persistence => "persistence",
            Field::GrClocks => "graphics_clocks",
        }
    }

    fn bit(self) -> u64 {
        1u64 << (self as u32)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps(u64);

impl Caps {
    #[cfg(any(test, feature = "replay"))]
    pub fn all() -> Self {
        let mut c = Caps(0);
        for f in FIELDS {
            c.set(f, true);
        }
        c
    }

    pub fn has(&self, f: Field) -> bool {
        self.0 & f.bit() != 0
    }

    pub fn set(&mut self, f: Field, on: bool) {
        if on {
            self.0 |= f.bit();
        } else {
            self.0 &= !f.bit();
        }
    }
}

pub mod throttle {
    pub const IDLE: u64 = 0x1;
    pub const APP_CLK: u64 = 0x2;
    pub const SW_POWER: u64 = 0x4;
    pub const HW_SLOW: u64 = 0x8;
    pub const SYNC_BOOST: u64 = 0x10;
    pub const SW_THERMAL: u64 = 0x20;
    pub const HW_THERMAL: u64 = 0x40;
    pub const HW_POWER_BRAKE: u64 = 0x80;
    pub const DISPLAY_CLK: u64 = 0x100;

    pub const NAMES: [(u64, &str); 9] = [
        (IDLE, "idle"),
        (APP_CLK, "app-clk"),
        (SW_POWER, "sw-power"),
        (HW_SLOW, "hw-slow"),
        (SYNC_BOOST, "sync-boost"),
        (SW_THERMAL, "sw-thermal"),
        (HW_THERMAL, "hw-thermal"),
        (HW_POWER_BRAKE, "hw-power-brake"),
        (DISPLAY_CLK, "display-clk"),
    ];

    pub fn names(mask: u64) -> Vec<&'static str> {
        NAMES
            .iter()
            .filter(|(b, _)| mask & b != 0)
            .map(|(_, n)| *n)
            .collect()
    }

    pub fn label(mask: u64, sep: &str) -> String {
        let n = names(mask);
        if n.is_empty() {
            "none".into()
        } else {
            n.join(sep)
        }
    }

    pub fn severe(mask: u64) -> bool {
        mask & (HW_SLOW | SW_THERMAL | HW_THERMAL | HW_POWER_BRAKE) != 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceIdentity {
    pub vendor: Vendor,
    pub bus: PciBus,
    pub pci_vendor: u16,
    pub pci_device: u16,
    pub subsystem: Option<u32>,
    pub uuid: String,
    pub name: String,
    pub arch: Arch,
    pub index: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub util: Option<u32>,
    pub enc: Option<u32>,
    pub dec: Option<u32>,
    pub vram_used: Option<u64>,
    pub vram_total: Option<u64>,
    pub mem_busy: Option<u32>,
    pub power_mw: Option<u32>,
    pub power_limit_mw: Option<u32>,
    pub power_default_mw: Option<u32>,
    pub power_min_mw: Option<u32>,
    pub power_max_mw: Option<u32>,
    pub energy_mj: Option<u64>,
    pub temp_c: Option<u32>,
    pub temp_slow_c: Option<u32>,
    pub temp_shut_c: Option<u32>,
    pub clk_gr: Option<u32>,
    pub clk_sm: Option<u32>,
    pub clk_mem: Option<u32>,
    pub max_gr: Option<u32>,
    pub max_sm: Option<u32>,
    pub max_mem: Option<u32>,
    pub pstate: Option<u8>,
    pub fans: Vec<u32>,
    pub fan_rpm: Option<u32>,
    pub pcie_gen: Option<u32>,
    pub pcie_width: Option<u32>,
    pub pcie_max_gen: Option<u32>,
    pub pcie_max_width: Option<u32>,
    pub pcie_rx_kbs: Option<u32>,
    pub pcie_tx_kbs: Option<u32>,
    pub pcie_replay: Option<u64>,
    pub throttle: Option<u64>,
    pub viol_power_ms: Option<u64>,
    pub viol_sync_ms: Option<u64>,
    pub xid_last: Option<Xid>,
    pub ecc_volatile: Option<u64>,
    pub ecc_aggregate: Option<u64>,
    pub vf_offset_mhz: Option<i32>,
    pub persistence: Option<bool>,
}

impl Sample {
    pub fn fan(&self) -> Option<u32> {
        if self.fans.is_empty() {
            None
        } else {
            Some(self.fans.iter().copied().max().unwrap_or(0))
        }
    }

    pub fn power_pct(&self) -> Option<u16> {
        let p = self.power_mw?;
        let l = self.power_limit_mw?;
        Some(crate::fmt::pct(p as u64, l as u64))
    }

    pub fn temp_pct(&self) -> Option<u16> {
        let t = self.temp_c?;
        let s = self.temp_slow_c.or(self.temp_shut_c)?;
        Some(crate::fmt::pct(t as u64, s as u64))
    }

    pub fn vram_pct(&self) -> Option<u16> {
        let u = self.vram_used?;
        let t = self.vram_total?;
        Some(crate::fmt::pct(u, t))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Xid {
    pub code: u64,
    pub at_unix: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcKind {
    Compute,
    Graphics,
    Both,
}

impl ProcKind {
    pub fn letter(self) -> &'static str {
        match self {
            ProcKind::Compute => "C",
            ProcKind::Graphics => "G",
            ProcKind::Both => "CG",
        }
    }

    pub fn merge(self, other: ProcKind) -> ProcKind {
        if self == other { self } else { ProcKind::Both }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GpuProcess {
    pub pid: u32,
    pub kind: ProcKind,
    pub vram: Option<u64>,
    pub sm: Option<u32>,
    pub uid: Option<u32>,
    pub user: String,
    pub command: String,
    pub cpu_pct: Option<u32>,
    pub rss: Option<u64>,
}

impl GpuProcess {
    pub fn new(pid: u32, kind: ProcKind, vram: Option<u64>) -> Self {
        Self {
            pid,
            kind,
            vram,
            sm: None,
            uid: None,
            user: "?".into(),
            command: "?".into(),
            cpu_pct: None,
            rss: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum GpuEvent {
    Xid(u64),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClockState {
    pub power_mw: Option<u32>,
    pub default_mw: Option<u32>,
    pub min_mw: Option<u32>,
    pub max_mw: Option<u32>,
    pub offset_mhz: Option<i32>,
    pub persistence: Option<bool>,
    pub gr_bins: Vec<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MetricSet(u8);

impl MetricSet {
    pub const FAST: MetricSet = MetricSet(1);
    pub const EVERY2: MetricSet = MetricSet(2);
    pub const PCIE: MetricSet = MetricSet(4);
    pub const EVERY10: MetricSet = MetricSet(8);
    pub const STATIC: MetricSet = MetricSet(16);
    pub const ALL: MetricSet = MetricSet(31);

    pub fn has(self, o: MetricSet) -> bool {
        self.0 & o.0 == o.0
    }

    pub fn with(self, o: MetricSet) -> MetricSet {
        MetricSet(self.0 | o.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pci_bus_parses_nvml_and_short_forms() {
        let a = PciBus::parse("00000000:01:00.0").unwrap();
        let b = PciBus::parse("0000:01:00.0").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.to_string(), "0000:01:00.0");
        assert_eq!(
            PciBus::parse("0000:0A:1f.7").unwrap().to_string(),
            "0000:0a:1f.7"
        );
    }

    #[test]
    fn pci_bus_rejects_malformed_ids() {
        for s in [
            "",
            "01:00.0",
            "0000:01:00",
            "0000:1:00.0",
            "0000:01:20.0",
            "0000:01:00.8",
            "zzzz:01:00.0",
            "0000:01:00.0x",
        ] {
            assert!(PciBus::parse(s).is_none(), "{s}");
        }
    }

    #[test]
    fn arch_keys_round_trip() {
        for a in ARCHES {
            assert_eq!(Arch::parse(a.key()), Some(a));
        }
        assert_eq!(Arch::parse("kepler"), None);
    }

    #[test]
    fn pascal_device_ids_map_to_pascal() {
        assert_eq!(Arch::from_pci(0x10de, 0x1b06), Arch::Pascal);
        assert_eq!(Arch::from_pci(0x10de, 0x1b80), Arch::Pascal);
        assert_eq!(Arch::from_pci(0x10de, 0x1d81), Arch::Volta);
        assert_eq!(Arch::from_pci(0x1002, 0x1b06), Arch::Unknown);
    }

    #[test]
    fn metric_keys_round_trip() {
        for m in METRICS {
            assert_eq!(Metric::parse(m.key()), Some(m));
        }
        assert_eq!(Metric::parse("mem_bw"), None);
    }

    #[test]
    fn caps_set_and_clear_bits() {
        let mut c = Caps::default();
        assert!(!c.has(Field::Energy));
        c.set(Field::Energy, true);
        assert!(c.has(Field::Energy));
        c.set(Field::Energy, false);
        assert!(!c.has(Field::Energy));
        assert_eq!(FIELDS.len(), Field::GrClocks as usize + 1);
    }

    #[test]
    fn throttle_labels_follow_the_spec_names() {
        assert_eq!(throttle::label(0, "+"), "none");
        assert_eq!(
            throttle::label(throttle::SW_POWER | throttle::HW_THERMAL, "+"),
            "sw-power+hw-thermal"
        );
        assert!(throttle::severe(throttle::HW_SLOW));
        assert!(!throttle::severe(throttle::IDLE | throttle::SW_POWER));
    }

    #[test]
    fn metric_sets_combine() {
        let s = MetricSet::FAST.with(MetricSet::PCIE);
        assert!(s.has(MetricSet::FAST));
        assert!(s.has(MetricSet::PCIE));
        assert!(!s.has(MetricSet::EVERY10));
        assert!(MetricSet::ALL.has(MetricSet::STATIC));
    }

    #[test]
    fn sample_percentages_need_both_values() {
        let mut s = Sample::default();
        assert_eq!(s.power_pct(), None);
        s.power_mw = Some(136_000);
        s.power_limit_mw = Some(250_000);
        assert_eq!(s.power_pct(), Some(54));
        s.temp_c = Some(61);
        s.temp_slow_c = Some(91);
        assert_eq!(s.temp_pct(), Some(67));
    }
}
