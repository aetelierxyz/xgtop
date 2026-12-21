use super::{BackendError, BackendVersion, GpuBackend, GpuDevice};
use crate::model::{
    Arch, Caps, ClockState, DeviceIdentity, Field, GpuEvent, GpuProcess, MetricSet, PciBus,
    ProcKind, Sample, Vendor,
};

#[derive(Clone, Debug)]
pub struct FakeGpu {
    pub identity: DeviceIdentity,
    pub caps: Caps,
    pub sample: Sample,
    pub procs: Vec<GpuProcess>,
    pub lose_after: Option<u64>,
    pub clock: ClockState,
}

pub struct FakeBackend {
    pub gpus: Vec<FakeGpu>,
}

impl FakeBackend {
    pub fn new(gpus: Vec<FakeGpu>) -> Self {
        Self { gpus }
    }
}

impl GpuBackend for FakeBackend {
    fn vendor(&self) -> Vendor {
        Vendor::Nvidia
    }

    fn version(&self) -> BackendVersion {
        BackendVersion {
            driver: Some("580.95.05".into()),
            library: Some("12.580.95.05".into()),
            cuda: Some("13.0".into()),
        }
    }

    fn devices(&self) -> Result<Vec<DeviceIdentity>, BackendError> {
        Ok(self.gpus.iter().map(|g| g.identity.clone()).collect())
    }

    fn open(&self, id: &DeviceIdentity) -> Result<Box<dyn GpuDevice>, BackendError> {
        let g = self
            .gpus
            .iter()
            .find(|g| g.identity.bus == id.bus)
            .ok_or(BackendError::GpuLost)?;
        Ok(Box::new(FakeDevice {
            gpu: g.clone(),
            rounds: 0,
        }))
    }
}

pub struct FakeDevice {
    gpu: FakeGpu,
    rounds: u64,
}

impl GpuDevice for FakeDevice {
    fn identity(&self) -> &DeviceIdentity {
        &self.gpu.identity
    }

    fn capabilities(&self) -> &Caps {
        &self.gpu.caps
    }

    fn sample(&mut self, set: MetricSet, out: &mut Sample) -> Result<(), BackendError> {
        if self.gpu.lose_after.is_some_and(|n| self.rounds >= n) {
            return Err(BackendError::GpuLost);
        }
        if set.has(MetricSet::FAST) {
            self.rounds += 1;
            *out = self.gpu.sample.clone();
        }
        Ok(())
    }

    fn processes(&mut self, out: &mut Vec<GpuProcess>) -> Result<(), BackendError> {
        out.clone_from(&self.gpu.procs);
        Ok(())
    }

    fn events(&mut self, _out: &mut Vec<GpuEvent>) -> Result<(), BackendError> {
        Ok(())
    }

    fn clock_state(&mut self) -> Result<Option<ClockState>, BackendError> {
        Ok(Some(self.gpu.clock.clone()))
    }
}

pub fn pascal_caps() -> Caps {
    let mut c = Caps::all();
    for f in [Field::Energy, Field::Ecc, Field::FanRpm, Field::GrClocks] {
        c.set(f, false);
    }
    c
}

pub fn gtx1080ti(bus: &str, index: u32) -> FakeGpu {
    let gib = 1u64 << 30;
    let sample = Sample {
        util: Some(61),
        enc: Some(0),
        dec: Some(0),
        vram_used: Some(gib * 2645 / 1000),
        vram_total: Some(gib * 11),
        mem_busy: Some(17),
        power_mw: Some(136_000),
        power_limit_mw: Some(250_000),
        power_default_mw: Some(250_000),
        power_min_mw: Some(125_000),
        power_max_mw: Some(300_000),
        energy_mj: None,
        temp_c: Some(61),
        temp_slow_c: Some(91),
        temp_shut_c: Some(96),
        clk_gr: Some(1683),
        clk_sm: Some(1683),
        clk_mem: Some(5505),
        max_gr: Some(1911),
        max_sm: Some(1911),
        max_mem: Some(5505),
        pstate: Some(2),
        fans: vec![38],
        fan_rpm: None,
        pcie_gen: Some(3),
        pcie_width: Some(16),
        pcie_max_gen: Some(3),
        pcie_max_width: Some(16),
        pcie_rx_kbs: Some(412_000),
        pcie_tx_kbs: Some(37_000),
        pcie_replay: Some(0),
        throttle: Some(0),
        viol_power_ms: Some(0),
        viol_sync_ms: Some(0),
        xid_last: None,
        ecc_volatile: None,
        ecc_aggregate: None,
        vf_offset_mhz: Some(0),
        persistence: Some(true),
    };
    let mut train = GpuProcess::new(41123, ProcKind::Compute, Some(gib * 245 / 100));
    train.sm = Some(58);
    train.uid = Some(1000);
    train.user = "dev".into();
    train.command = "python train.py --epochs 40".into();
    train.cpu_pct = Some(102);
    train.rss = Some(gib * 315 / 100);
    let mut xorg = GpuProcess::new(1711, ProcKind::Graphics, Some(112 << 20));
    xorg.sm = Some(0);
    xorg.uid = Some(0);
    xorg.user = "root".into();
    xorg.command = "/usr/lib/xorg/Xorg".into();
    xorg.cpu_pct = Some(1);
    xorg.rss = Some(88 << 20);
    FakeGpu {
        identity: DeviceIdentity {
            vendor: Vendor::Nvidia,
            bus: PciBus::parse(bus).expect("fake bus"),
            pci_vendor: 0x10de,
            pci_device: 0x1b06,
            subsystem: Some(0x120f10de),
            uuid: format!("GPU-fake-{index}"),
            name: "NVIDIA GeForce GTX 1080 Ti".into(),
            arch: Arch::Pascal,
            index,
        },
        caps: pascal_caps(),
        sample,
        procs: vec![train, xorg],
        lose_after: None,
        clock: ClockState {
            power_mw: Some(250_000),
            default_mw: Some(250_000),
            min_mw: Some(125_000),
            max_mw: Some(300_000),
            offset_mhz: Some(0),
            persistence: Some(true),
            gr_bins: vec![],
        },
    }
}

pub fn fleet(n: usize) -> FakeBackend {
    FakeBackend::new(
        (0..n)
            .map(|i| gtx1080ti(&format!("0000:{:02x}:00.0", i + 1), i as u32))
            .collect(),
    )
}
