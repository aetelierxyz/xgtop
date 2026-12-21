use std::fmt;

use crate::model::{
    Caps, ClockState, DeviceIdentity, GpuEvent, GpuProcess, MetricSet, Sample, Vendor,
};

#[cfg(test)]
pub mod fake;
#[cfg(feature = "nvml")]
pub mod nvml;
#[cfg(feature = "replay")]
pub mod replay;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendError {
    NotSupported,
    NoPermission,
    GpuLost,
    LibraryUnavailable(String),
    Transient(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackendError::NotSupported => write!(f, "not supported"),
            BackendError::NoPermission => write!(f, "no permission"),
            BackendError::GpuLost => write!(f, "gpu lost"),
            BackendError::LibraryUnavailable(s) => write!(f, "backend unavailable: {s}"),
            BackendError::Transient(s) => write!(f, "{s}"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendVersion {
    pub driver: Option<String>,
    pub library: Option<String>,
    pub cuda: Option<String>,
}

pub trait GpuBackend: Send + Sync {
    fn vendor(&self) -> Vendor;
    fn version(&self) -> BackendVersion;
    fn devices(&self) -> Result<Vec<DeviceIdentity>, BackendError>;
    fn open(&self, id: &DeviceIdentity) -> Result<Box<dyn GpuDevice>, BackendError>;
}

pub trait GpuDevice: Send {
    fn identity(&self) -> &DeviceIdentity;
    fn capabilities(&self) -> &Caps;
    fn sample(&mut self, set: MetricSet, out: &mut Sample) -> Result<(), BackendError>;
    fn processes(&mut self, out: &mut Vec<GpuProcess>) -> Result<(), BackendError>;
    fn events(&mut self, out: &mut Vec<GpuEvent>) -> Result<(), BackendError>;
    fn clock_state(&mut self) -> Result<Option<ClockState>, BackendError>;
}

pub struct Loaded {
    pub backend: Option<Box<dyn GpuBackend>>,
    pub vendor: Vendor,
    pub error: Option<BackendError>,
}

pub fn load(vendors: &[Vendor]) -> Vec<Loaded> {
    let mut out = Vec::new();
    for v in vendors {
        match v {
            Vendor::Nvidia => out.push(load_nvidia()),
            Vendor::Amd => out.push(Loaded {
                backend: None,
                vendor: Vendor::Amd,
                error: Some(BackendError::LibraryUnavailable(
                    "amdsmi backend not built in this release".into(),
                )),
            }),
        }
    }
    out
}

#[cfg(feature = "nvml")]
fn load_nvidia() -> Loaded {
    match nvml::NvmlBackend::new() {
        Ok(b) => Loaded {
            backend: Some(Box::new(b)),
            vendor: Vendor::Nvidia,
            error: None,
        },
        Err(e) => Loaded {
            backend: None,
            vendor: Vendor::Nvidia,
            error: Some(e),
        },
    }
}

#[cfg(not(feature = "nvml"))]
fn load_nvidia() -> Loaded {
    Loaded {
        backend: None,
        vendor: Vendor::Nvidia,
        error: Some(BackendError::LibraryUnavailable(
            "built without the nvml feature".into(),
        )),
    }
}
