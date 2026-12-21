use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use nvml_wrapper::bitmasks::event::EventTypes;
use nvml_wrapper::enum_wrappers::device::{
    Clock, EccCounter, MemoryError, PcieUtilCounter, PerformancePolicy, PerformanceState,
    TemperatureSensor, TemperatureThreshold,
};
use nvml_wrapper::enums::device::{DeviceArchitecture, UsedGpuMemory};
use nvml_wrapper::enums::event::XidError;
use nvml_wrapper::error::NvmlError;
use nvml_wrapper::{Device, EventSet, Nvml};

use super::{BackendError, BackendVersion, GpuBackend, GpuDevice};
use crate::model::{
    Arch, Caps, ClockState, DeviceIdentity, Field, GpuEvent, GpuProcess, MetricSet, PciBus,
    ProcKind, Sample, Vendor, Xid,
};

static NVML: OnceLock<Result<Nvml, String>> = OnceLock::new();

pub fn handle() -> Result<&'static Nvml, BackendError> {
    match NVML.get_or_init(|| Nvml::init().map_err(|e| e.to_string())) {
        Ok(n) => Ok(n),
        Err(e) => Err(BackendError::LibraryUnavailable(e.clone())),
    }
}

pub fn map_err(e: NvmlError) -> BackendError {
    match e {
        NvmlError::NotSupported
        | NvmlError::FunctionNotFound
        | NvmlError::FailedToLoadSymbol(_) => BackendError::NotSupported,
        NvmlError::NoPermission => BackendError::NoPermission,
        NvmlError::GpuLost => BackendError::GpuLost,
        NvmlError::Uninitialized
        | NvmlError::DriverNotLoaded
        | NvmlError::LibraryNotFound
        | NvmlError::LibloadingError(_)
        | NvmlError::LibRmVersionMismatch => BackendError::LibraryUnavailable(e.to_string()),
        other => BackendError::Transient(other.to_string()),
    }
}

fn get<T>(r: Result<T, NvmlError>) -> Result<Option<T>, BackendError> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) => match map_err(e) {
            BackendError::GpuLost => Err(BackendError::GpuLost),
            BackendError::LibraryUnavailable(s) => Err(BackendError::LibraryUnavailable(s)),
            _ => Ok(None),
        },
    }
}

fn supported<T>(r: &Result<T, NvmlError>) -> bool {
    !matches!(
        r,
        Err(NvmlError::NotSupported)
            | Err(NvmlError::FunctionNotFound)
            | Err(NvmlError::FailedToLoadSymbol(_))
    )
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

fn map_arch(a: DeviceArchitecture) -> Arch {
    match a {
        DeviceArchitecture::Maxwell => Arch::Maxwell,
        DeviceArchitecture::Pascal => Arch::Pascal,
        DeviceArchitecture::Volta => Arch::Volta,
        DeviceArchitecture::Turing => Arch::Turing,
        DeviceArchitecture::Ampere => Arch::Ampere,
        DeviceArchitecture::Ada => Arch::Ada,
        DeviceArchitecture::Hopper => Arch::Hopper,
        DeviceArchitecture::Blackwell => Arch::Blackwell,
        _ => Arch::Unknown,
    }
}

pub fn pstate_num(p: PerformanceState) -> Option<u8> {
    Some(match p {
        PerformanceState::Zero => 0,
        PerformanceState::One => 1,
        PerformanceState::Two => 2,
        PerformanceState::Three => 3,
        PerformanceState::Four => 4,
        PerformanceState::Five => 5,
        PerformanceState::Six => 6,
        PerformanceState::Seven => 7,
        PerformanceState::Eight => 8,
        PerformanceState::Nine => 9,
        PerformanceState::Ten => 10,
        PerformanceState::Eleven => 11,
        PerformanceState::Twelve => 12,
        PerformanceState::Thirteen => 13,
        PerformanceState::Fourteen => 14,
        PerformanceState::Fifteen => 15,
        _ => return None,
    })
}

fn identity(dev: &Device<'static>, index: u32) -> Result<DeviceIdentity, BackendError> {
    let pci = dev.pci_info().map_err(map_err)?;
    let bus = PciBus::parse(&pci.bus_id)
        .ok_or_else(|| BackendError::Transient(format!("unreadable bus id {}", pci.bus_id)))?;
    let pci_vendor = (pci.pci_device_id & 0xffff) as u16;
    let pci_device = (pci.pci_device_id >> 16) as u16;
    let mut arch = dev.architecture().map(map_arch).unwrap_or(Arch::Unknown);
    if arch == Arch::Unknown {
        arch = Arch::from_pci(pci_vendor, pci_device);
    }
    Ok(DeviceIdentity {
        vendor: Vendor::Nvidia,
        bus,
        pci_vendor,
        pci_device,
        subsystem: pci.pci_sub_system_id,
        uuid: dev.uuid().unwrap_or_default(),
        name: dev.name().unwrap_or_else(|_| "NVIDIA GPU".into()),
        arch,
        index,
    })
}

pub struct NvmlBackend {
    nvml: &'static Nvml,
}

impl NvmlBackend {
    pub fn new() -> Result<Self, BackendError> {
        Ok(Self { nvml: handle()? })
    }
}

impl GpuBackend for NvmlBackend {
    fn vendor(&self) -> Vendor {
        Vendor::Nvidia
    }

    fn version(&self) -> BackendVersion {
        BackendVersion {
            driver: self.nvml.sys_driver_version().ok(),
            library: self.nvml.sys_nvml_version().ok(),
            cuda: self
                .nvml
                .sys_cuda_driver_version()
                .ok()
                .map(|v| format!("{}.{}", v / 1000, (v % 1000) / 10)),
        }
    }

    fn devices(&self) -> Result<Vec<DeviceIdentity>, BackendError> {
        let n = self.nvml.device_count().map_err(map_err)?;
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            let dev = self.nvml.device_by_index(i).map_err(map_err)?;
            out.push(identity(&dev, i)?);
        }
        Ok(out)
    }

    fn open(&self, id: &DeviceIdentity) -> Result<Box<dyn GpuDevice>, BackendError> {
        let dev = self
            .nvml
            .device_by_pci_bus_id(id.bus.to_string())
            .or_else(|_| self.nvml.device_by_index(id.index))
            .map_err(map_err)?;
        let ident = identity(&dev, id.index)?;
        if ident.bus != id.bus {
            return Err(BackendError::Transient(format!("{} moved", id.bus)));
        }
        Ok(Box::new(NvmlDevice::probe(self.nvml, dev, ident)))
    }
}

pub struct NvmlDevice {
    dev: Device<'static>,
    ident: DeviceIdentity,
    caps: Caps,
    events: Option<EventSet<'static>>,
    fans: u32,
    last_seen: Option<u64>,
    viol_power: Option<u64>,
    viol_sync: Option<u64>,
    energy_start: Option<u64>,
    xid: Option<Xid>,
}

impl NvmlDevice {
    fn probe(nvml: &'static Nvml, dev: Device<'static>, ident: DeviceIdentity) -> Self {
        let mut c = Caps::default();
        let u = dev.utilization_rates();
        c.set(Field::GpuUtil, supported(&u));
        c.set(Field::MemBusy, supported(&u));
        c.set(Field::EncUtil, supported(&dev.encoder_utilization()));
        c.set(Field::DecUtil, supported(&dev.decoder_utilization()));
        c.set(Field::MemInfo, supported(&dev.memory_info()));
        c.set(Field::PowerUsage, supported(&dev.power_usage()));
        c.set(Field::PowerLimit, supported(&dev.power_management_limit()));
        c.set(
            Field::PowerDefault,
            supported(&dev.power_management_limit_default()),
        );
        c.set(
            Field::PowerConstraints,
            supported(&dev.power_management_limit_constraints()),
        );
        c.set(Field::Energy, supported(&dev.total_energy_consumption()));
        c.set(
            Field::Temp,
            supported(&dev.temperature(TemperatureSensor::Gpu)),
        );
        c.set(
            Field::TempSlow,
            supported(&dev.temperature_threshold(TemperatureThreshold::Slowdown)),
        );
        c.set(
            Field::TempShut,
            supported(&dev.temperature_threshold(TemperatureThreshold::Shutdown)),
        );
        c.set(Field::ClockGr, supported(&dev.clock_info(Clock::Graphics)));
        c.set(Field::ClockSm, supported(&dev.clock_info(Clock::SM)));
        c.set(Field::ClockMem, supported(&dev.clock_info(Clock::Memory)));
        c.set(
            Field::ClockMax,
            supported(&dev.max_clock_info(Clock::Graphics)),
        );
        c.set(Field::PState, supported(&dev.performance_state()));
        let fans = dev.num_fans().unwrap_or(0);
        c.set(Field::FanPct, fans > 0 && supported(&dev.fan_speed(0)));
        c.set(Field::FanRpm, fans > 0 && supported(&dev.fan_speed_rpm(0)));
        c.set(Field::Procs, supported(&dev.running_compute_processes()));
        let pu = dev.process_utilization_stats(None);
        c.set(Field::ProcUtil, supported(&pu));
        c.set(Field::PcieLink, supported(&dev.current_pcie_link_gen()));
        c.set(Field::PcieMax, supported(&dev.max_pcie_link_gen()));
        c.set(
            Field::PcieTput,
            supported(&dev.pcie_throughput(PcieUtilCounter::Receive)),
        );
        c.set(Field::PcieReplay, supported(&dev.pcie_replay_counter()));
        c.set(Field::Throttle, supported(&dev.current_throttle_reasons()));
        c.set(
            Field::ViolPower,
            supported(&dev.violation_status(PerformancePolicy::Power)),
        );
        c.set(
            Field::ViolSync,
            supported(&dev.violation_status(PerformancePolicy::SyncBoost)),
        );
        let ecc = dev.total_ecc_errors(MemoryError::Uncorrected, EccCounter::Volatile);
        c.set(Field::Ecc, supported(&ecc) && ecc.is_ok());
        c.set(Field::VfOffset, supported(&dev.gpc_clock_vf_offset()));
        c.set(Field::Persistence, supported(&dev.is_in_persistent_mode()));
        let max_mem = dev.max_clock_info(Clock::Memory).unwrap_or(0);
        c.set(
            Field::GrClocks,
            max_mem > 0 && supported(&dev.supported_graphics_clocks(max_mem)),
        );
        let events = match nvml.create_event_set() {
            Ok(set) => dev
                .register_events(EventTypes::CRITICAL_XID_ERROR, set)
                .ok(),
            Err(_) => None,
        };
        c.set(Field::Xid, events.is_some());
        Self {
            dev,
            ident,
            caps: c,
            events,
            fans,
            last_seen: None,
            viol_power: None,
            viol_sync: None,
            energy_start: None,
            xid: None,
        }
    }

    fn violation(&mut self, policy: PerformancePolicy) -> Result<Option<u64>, BackendError> {
        let Some(v) = get(self.dev.violation_status(policy))? else {
            return Ok(None);
        };
        let prev = match policy {
            PerformancePolicy::Power => &mut self.viol_power,
            _ => &mut self.viol_sync,
        };
        let out = prev.map(|p| v.violation_time.saturating_sub(p) / 1_000_000);
        *prev = Some(v.violation_time);
        Ok(out)
    }
}

fn vram_of(m: &UsedGpuMemory) -> Option<u64> {
    match m {
        UsedGpuMemory::Used(b) => Some(*b),
        UsedGpuMemory::Unavailable => None,
    }
}

impl GpuDevice for NvmlDevice {
    fn identity(&self) -> &DeviceIdentity {
        &self.ident
    }

    fn capabilities(&self) -> &Caps {
        &self.caps
    }

    fn sample(&mut self, set: MetricSet, out: &mut Sample) -> Result<(), BackendError> {
        let c = self.caps;
        if set.has(MetricSet::STATIC) {
            if c.has(Field::ClockMax) {
                out.max_gr = get(self.dev.max_clock_info(Clock::Graphics))?;
                out.max_sm = get(self.dev.max_clock_info(Clock::SM))?;
                out.max_mem = get(self.dev.max_clock_info(Clock::Memory))?;
            }
            if c.has(Field::PcieMax) {
                out.pcie_max_gen = get(self.dev.max_pcie_link_gen())?;
                out.pcie_max_width = get(self.dev.max_pcie_link_width())?;
            }
            if c.has(Field::PowerDefault) {
                out.power_default_mw = get(self.dev.power_management_limit_default())?;
            }
            if c.has(Field::PowerConstraints)
                && let Some(pc) = get(self.dev.power_management_limit_constraints())?
            {
                out.power_min_mw = Some(pc.min_limit);
                out.power_max_mw = Some(pc.max_limit);
            }
        }
        if set.has(MetricSet::FAST) {
            if c.has(Field::GpuUtil) {
                let u = get(self.dev.utilization_rates())?;
                out.util = u.as_ref().map(|u| u.gpu);
                out.mem_busy = u.as_ref().map(|u| u.memory);
            }
            if c.has(Field::EncUtil) {
                out.enc = get(self.dev.encoder_utilization())?.map(|u| u.utilization);
            }
            if c.has(Field::DecUtil) {
                out.dec = get(self.dev.decoder_utilization())?.map(|u| u.utilization);
            }
            if c.has(Field::MemInfo) {
                let m = get(self.dev.memory_info())?;
                out.vram_used = m.as_ref().map(|m| m.used);
                out.vram_total = m.as_ref().map(|m| m.total);
            }
            if c.has(Field::PowerUsage) {
                out.power_mw = get(self.dev.power_usage())?;
            }
            if c.has(Field::Energy) {
                let e = get(self.dev.total_energy_consumption())?;
                if self.energy_start.is_none() {
                    self.energy_start = e;
                }
                out.energy_mj = match (e, self.energy_start) {
                    (Some(v), Some(s)) => Some(v.saturating_sub(s)),
                    _ => None,
                };
            }
            if c.has(Field::Temp) {
                out.temp_c = get(self.dev.temperature(TemperatureSensor::Gpu))?;
            }
            if c.has(Field::ClockGr) {
                out.clk_gr = get(self.dev.clock_info(Clock::Graphics))?;
            }
            if c.has(Field::ClockSm) {
                out.clk_sm = get(self.dev.clock_info(Clock::SM))?;
            }
            if c.has(Field::ClockMem) {
                out.clk_mem = get(self.dev.clock_info(Clock::Memory))?;
            }
            if c.has(Field::Throttle) {
                out.throttle = get(self.dev.current_throttle_reasons())?.map(|t| t.bits());
            }
            if c.has(Field::ViolPower) {
                out.viol_power_ms = self.violation(PerformancePolicy::Power)?;
            }
            if c.has(Field::ViolSync) {
                out.viol_sync_ms = self.violation(PerformancePolicy::SyncBoost)?;
            }
            out.xid_last = self.xid;
        }
        if set.has(MetricSet::EVERY2) {
            if c.has(Field::FanPct) {
                out.fans.clear();
                for i in 0..self.fans {
                    if let Some(v) = get(self.dev.fan_speed(i))? {
                        out.fans.push(v);
                    }
                }
            }
            if c.has(Field::FanRpm) {
                out.fan_rpm = get(self.dev.fan_speed_rpm(0))?;
            }
            if c.has(Field::PState) {
                out.pstate = get(self.dev.performance_state())?.and_then(pstate_num);
            }
            if c.has(Field::PowerLimit) {
                out.power_limit_mw = get(self.dev.power_management_limit())?;
            }
            if c.has(Field::VfOffset) {
                out.vf_offset_mhz = get(self.dev.gpc_clock_vf_offset())?;
            }
            if c.has(Field::Persistence) {
                out.persistence = get(self.dev.is_in_persistent_mode())?;
            }
            if c.has(Field::PcieLink) {
                out.pcie_gen = get(self.dev.current_pcie_link_gen())?;
                out.pcie_width = get(self.dev.current_pcie_link_width())?;
            }
        }
        if set.has(MetricSet::PCIE) && c.has(Field::PcieTput) {
            out.pcie_rx_kbs = get(self.dev.pcie_throughput(PcieUtilCounter::Receive))?;
            out.pcie_tx_kbs = get(self.dev.pcie_throughput(PcieUtilCounter::Send))?;
        }
        if set.has(MetricSet::EVERY10) {
            if c.has(Field::Ecc) {
                out.ecc_volatile = get(self
                    .dev
                    .total_ecc_errors(MemoryError::Uncorrected, EccCounter::Volatile))?;
                out.ecc_aggregate = get(self
                    .dev
                    .total_ecc_errors(MemoryError::Uncorrected, EccCounter::Aggregate))?;
            }
            if c.has(Field::PcieReplay) {
                out.pcie_replay = get(self.dev.pcie_replay_counter())?.map(u64::from);
            }
            if c.has(Field::TempSlow) {
                out.temp_slow_c = get(self
                    .dev
                    .temperature_threshold(TemperatureThreshold::Slowdown))?;
            }
            if c.has(Field::TempShut) {
                out.temp_shut_c = get(self
                    .dev
                    .temperature_threshold(TemperatureThreshold::Shutdown))?;
            }
        }
        Ok(())
    }

    fn processes(&mut self, out: &mut Vec<GpuProcess>) -> Result<(), BackendError> {
        out.clear();
        if !self.caps.has(Field::Procs) {
            return Ok(());
        }
        let compute = get(self.dev.running_compute_processes())?.unwrap_or_default();
        let graphics = get(self.dev.running_graphics_processes())?.unwrap_or_default();
        for (list, kind) in [(compute, ProcKind::Compute), (graphics, ProcKind::Graphics)] {
            for p in list {
                let vram = vram_of(&p.used_gpu_memory);
                match out.iter_mut().find(|x| x.pid == p.pid) {
                    Some(x) => {
                        x.kind = x.kind.merge(kind);
                        x.vram = match (x.vram, vram) {
                            (Some(a), Some(b)) => Some(a.max(b)),
                            (a, b) => a.or(b),
                        };
                    }
                    None => out.push(GpuProcess::new(p.pid, kind, vram)),
                }
            }
        }
        if !self.caps.has(Field::ProcUtil) {
            return Ok(());
        }
        let had_window = self.last_seen.is_some();
        match self.dev.process_utilization_stats(self.last_seen) {
            Ok(samples) => {
                let mut best: HashMap<u32, (u64, u32)> = HashMap::new();
                let mut newest = self.last_seen.unwrap_or(0);
                for s in samples {
                    newest = newest.max(s.timestamp);
                    let e = best.entry(s.pid).or_insert((s.timestamp, s.sm_util));
                    if s.timestamp >= e.0 {
                        *e = (s.timestamp, s.sm_util);
                    }
                }
                for p in out.iter_mut() {
                    p.sm = match best.get(&p.pid) {
                        Some((_, sm)) => Some(*sm),
                        None if had_window => Some(0),
                        None => None,
                    };
                }
                self.last_seen = Some(if newest == 0 { now_us() } else { newest });
            }
            Err(NvmlError::NotFound) => {
                for p in out.iter_mut() {
                    p.sm = if had_window { Some(0) } else { None };
                }
                if self.last_seen.is_none() {
                    self.last_seen = Some(now_us());
                }
            }
            Err(NvmlError::GpuLost) => return Err(BackendError::GpuLost),
            Err(_) => {}
        }
        Ok(())
    }

    fn events(&mut self, out: &mut Vec<GpuEvent>) -> Result<(), BackendError> {
        let Some(set) = self.events.as_ref() else {
            return Ok(());
        };
        for _ in 0..64 {
            match set.wait(0) {
                Ok(data) => {
                    if data.event_type.contains(EventTypes::CRITICAL_XID_ERROR) {
                        let code = match data.event_data {
                            Some(XidError::Value(v)) => v,
                            _ => 0,
                        };
                        self.xid = Some(Xid {
                            code,
                            at_unix: now_unix(),
                        });
                        out.push(GpuEvent::Xid(code));
                    }
                }
                Err(NvmlError::GpuLost) => return Err(BackendError::GpuLost),
                Err(_) => break,
            }
        }
        Ok(())
    }

    fn clock_state(&mut self) -> Result<Option<ClockState>, BackendError> {
        let c = self.caps;
        let mut s = ClockState::default();
        if c.has(Field::PowerLimit) {
            s.power_mw = get(self.dev.power_management_limit())?;
        }
        if c.has(Field::PowerDefault) {
            s.default_mw = get(self.dev.power_management_limit_default())?;
        }
        if c.has(Field::PowerConstraints)
            && let Some(pc) = get(self.dev.power_management_limit_constraints())?
        {
            s.min_mw = Some(pc.min_limit);
            s.max_mw = Some(pc.max_limit);
        }
        if c.has(Field::VfOffset) {
            s.offset_mhz = get(self.dev.gpc_clock_vf_offset())?;
        }
        if c.has(Field::Persistence) {
            s.persistence = get(self.dev.is_in_persistent_mode())?;
        }
        if c.has(Field::GrClocks) {
            let mem = get(self.dev.max_clock_info(Clock::Memory))?.unwrap_or(0);
            if mem > 0
                && let Some(mut bins) = get(self.dev.supported_graphics_clocks(mem))?
            {
                bins.sort_unstable();
                bins.dedup();
                s.gr_bins = bins;
            }
        }
        Ok(Some(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs an NVIDIA GPU"]
    fn nvml_lists_and_samples_every_gpu() {
        let b = NvmlBackend::new().expect("NVML");
        assert!(b.version().driver.is_some());
        let ids = b.devices().unwrap();
        assert!(!ids.is_empty());
        for id in &ids {
            let mut d = b.open(id).unwrap();
            assert_eq!(d.identity().bus, id.bus);
            let mut s = Sample::default();
            d.sample(MetricSet::ALL, &mut s).unwrap();
            let bus = &id.bus;
            assert!(s.util.is_some(), "{bus} util");
            assert!(
                s.vram_used.is_some() && s.vram_total.is_some(),
                "{bus} vram"
            );
            assert!(
                s.power_mw.is_some() && s.power_limit_mw.is_some(),
                "{bus} power"
            );
            assert!(s.temp_c.is_some(), "{bus} temp");
            assert!(s.clk_gr.is_some() && s.clk_mem.is_some(), "{bus} clocks");
            assert!(s.pcie_gen.is_some() && s.pcie_width.is_some(), "{bus} pcie");
            assert!(s.throttle.is_some(), "{bus} throttle");
            let mut p = Vec::new();
            d.processes(&mut p).unwrap();
            let mut e = Vec::new();
            d.events(&mut e).unwrap();
        }
    }
}
