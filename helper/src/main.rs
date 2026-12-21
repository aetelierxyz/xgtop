mod logic;

use std::ffi::CString;
use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use nvml_wrapper::enum_wrappers::device::{TemperatureSensor, TemperatureThreshold};
use nvml_wrapper::enums::device::{DeviceArchitecture, GpuLockedClocksSetting};
use nvml_wrapper::error::NvmlError;
use nvml_wrapper::{Device, Nvml};

use logic::{Baseline, Bus, Fail, Gpu, Host, Limits, Reply};

const CONFIG: &str = "/etc/xgtop/helper.toml";
const RUN_DIR: &str = "/run/xgtop";
const INITIAL_PID_NS: &str = "pid:[4026531836]";

fn ensure_std_fds() {
    for fd in 0..3 {
        let open = unsafe { libc::fcntl(fd, libc::F_GETFD) } != -1;
        if !open {
            let p = c"/dev/null";
            unsafe {
                libc::open(p.as_ptr(), libc::O_RDWR);
            }
        }
    }
}

fn close_extra_fds() {
    let r = unsafe { libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0u32) };
    if r == 0 {
        return;
    }
    let max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    let max = if max <= 0 { 1024 } else { max.min(65_536) } as i32;
    for fd in 3..max {
        unsafe {
            libc::close(fd);
        }
    }
}

fn reset_signals() {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::pthread_sigmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
        for sig in 1..libc::SIGRTMAX() {
            if sig != libc::SIGKILL && sig != libc::SIGSTOP {
                libc::signal(sig, libc::SIG_DFL);
            }
        }
    }
}

fn harden() {
    ensure_std_fds();
    close_extra_fds();
    unsafe {
        libc::clearenv();
        libc::umask(0o077);
    }
    reset_signals();
    unsafe {
        libc::openlog(c"xgtop-helper".as_ptr(), libc::LOG_PID, libc::LOG_AUTHPRIV);
    }
}

fn log(line: &str) {
    let clean: String = line
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if let Ok(msg) = CString::new(clean) {
        unsafe {
            libc::syslog(libc::LOG_NOTICE, c"%s".as_ptr(), msg.as_ptr());
        }
    }
}

fn trusted(meta: &fs::Metadata) -> bool {
    meta.uid() == 0 && meta.mode() & 0o022 == 0
}

fn load_limits() -> Result<Limits, String> {
    let path = Path::new(CONFIG);
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => return Ok(Limits::default()),
    };
    if !meta.file_type().is_file() || !trusted(&meta) {
        log(&format!(
            "{CONFIG} ignored: not a root-owned file without group or world write"
        ));
        return Ok(Limits::default());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{CONFIG}: {e}"))?;
    logic::parse_limits(&text).map_err(|e| format!("{CONFIG}: {e}"))
}

fn fail(e: NvmlError) -> Fail {
    match e {
        NvmlError::NotSupported
        | NvmlError::FunctionNotFound
        | NvmlError::FailedToLoadSymbol(_) => Fail::NotSupported,
        NvmlError::NoPermission => Fail::NoPermission,
        e => Fail::Other(e.to_string()),
    }
}

struct Nv<'a> {
    dev: Device<'a>,
}

impl Gpu for Nv<'_> {
    fn volta_plus(&self) -> bool {
        !matches!(
            self.dev.architecture(),
            Ok(DeviceArchitecture::Kepler
                | DeviceArchitecture::Maxwell
                | DeviceArchitecture::Pascal)
                | Err(_)
        )
    }

    fn power_limit(&self) -> Result<u32, Fail> {
        self.dev.power_management_limit().map_err(fail)
    }

    fn power_default(&self) -> Result<u32, Fail> {
        self.dev.power_management_limit_default().map_err(fail)
    }

    fn power_constraints(&self) -> Result<(u32, u32), Fail> {
        self.dev
            .power_management_limit_constraints()
            .map(|c| (c.min_limit, c.max_limit))
            .map_err(fail)
    }

    fn set_power_limit(&mut self, mw: u32) -> Result<(), Fail> {
        self.dev.set_power_management_limit(mw).map_err(fail)
    }

    fn offset(&self) -> Result<i32, Fail> {
        self.dev.gpc_clock_vf_offset().map_err(fail)
    }

    fn set_offset(&mut self, mhz: i32) -> Result<(), Fail> {
        self.dev.set_gpc_clock_vf_offset(mhz).map_err(fail)
    }

    fn set_locked(&mut self, min: u32, max: u32) -> Result<(), Fail> {
        self.dev
            .set_gpu_locked_clocks(GpuLockedClocksSetting::Numeric {
                min_clock_mhz: min,
                max_clock_mhz: max,
            })
            .map_err(fail)
    }

    fn reset_locked(&mut self) -> Result<(), Fail> {
        self.dev.reset_gpu_locked_clocks().map_err(fail)
    }

    fn persistence(&self) -> Result<bool, Fail> {
        self.dev.is_in_persistent_mode().map_err(fail)
    }

    fn processes(&self) -> Result<Vec<(u32, bool)>, Fail> {
        let compute = self.dev.running_compute_processes().map_err(fail)?;
        let graphics = self.dev.running_graphics_processes().map_err(fail)?;
        let mut out: Vec<(u32, bool)> = compute.iter().map(|p| (p.pid, false)).collect();
        for p in graphics {
            if !out.iter().any(|(pid, _)| *pid == p.pid) {
                out.push((p.pid, true));
            }
        }
        Ok(out)
    }

    fn throttle(&self) -> Result<u64, Fail> {
        self.dev
            .current_throttle_reasons()
            .map(|t| t.bits())
            .map_err(fail)
    }

    fn temp(&self) -> Result<u32, Fail> {
        self.dev.temperature(TemperatureSensor::Gpu).map_err(fail)
    }

    fn slowdown(&self) -> Result<u32, Fail> {
        self.dev
            .temperature_threshold(TemperatureThreshold::Slowdown)
            .map_err(fail)
    }
}

struct Sys;

fn baseline_path(bus: &Bus) -> PathBuf {
    Path::new(RUN_DIR).join(format!("{}.baseline", bus.key()))
}

fn run_dir() -> Result<(), String> {
    match fs::symlink_metadata(RUN_DIR) {
        Ok(m) if m.file_type().is_dir() && trusted(&m) => Ok(()),
        Ok(_) => Err(format!("{RUN_DIR} is not a root-owned directory")),
        Err(_) => {
            fs::DirBuilder::new()
                .mode(0o755)
                .create(RUN_DIR)
                .map_err(|e| format!("{RUN_DIR}: {e}"))?;
            fs::set_permissions(RUN_DIR, fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("{RUN_DIR}: {e}"))
        }
    }
}

impl Host for Sys {
    fn uid_of(&self, pid: u32) -> Option<u32> {
        let s = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let line = s.lines().find(|l| l.starts_with("Uid:"))?;
        line.split_whitespace().nth(1)?.parse().ok()
    }

    fn initial_ns(&self) -> bool {
        fs::read_link("/proc/self/ns/pid")
            .map(|p| p.as_os_str().as_bytes() == INITIAL_PID_NS.as_bytes())
            .unwrap_or(false)
    }

    fn load_baseline(&self, bus: &Bus) -> Result<Option<Baseline>, String> {
        let p = baseline_path(bus);
        let meta = match fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", p.display())),
        };
        if !meta.file_type().is_file() || !trusted(&meta) {
            return Err(format!("{} is not a root-owned file", p.display()));
        }
        let text = fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        Baseline::parse(&text)
            .map(Some)
            .ok_or_else(|| format!("{}: unreadable", p.display()))
    }

    fn save_baseline(&mut self, bus: &Bus, b: &Baseline) -> Result<(), String> {
        run_dir()?;
        let dst = baseline_path(bus);
        let tmp = Path::new(RUN_DIR).join(format!(".{}.{}", bus.key(), std::process::id()));
        let _ = fs::remove_file(&tmp);
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        let res = (|| {
            f.write_all(b.render().as_bytes())?;
            if unsafe { libc::fchmod(f.as_raw_fd(), 0o644) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            f.sync_all()?;
            fs::rename(&tmp, &dst)
        })();
        if let Err(e) = res {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}: {e}", dst.display()));
        }
        Ok(())
    }

    fn remove_baseline(&mut self, bus: &Bus) -> Result<(), String> {
        let p = baseline_path(bus);
        match fs::remove_file(&p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", p.display())),
        }
    }

    fn audit(&mut self, line: &str) {
        log(line);
    }
}

fn emit(r: &Reply) -> ExitCode {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", r.line);
    let _ = out.flush();
    if r.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn main() -> ExitCode {
    let raw: Vec<Vec<u8>> = std::env::args_os()
        .skip(1)
        .map(|a| a.as_bytes().to_vec())
        .collect();
    harden();
    let cmd = match logic::parse_args(&raw) {
        Ok(c) => c,
        Err(r) => return emit(&r),
    };
    let caller = unsafe { libc::getuid() };
    let limits = match load_limits() {
        Ok(l) => l,
        Err(e) => {
            log(&e);
            return emit(&Reply::err("config", &e));
        }
    };
    let nvml = match Nvml::init() {
        Ok(n) => n,
        Err(e) => return emit(&Reply::err("nvml", &e.to_string())),
    };
    let bus = cmd.bus();
    let dev = match nvml.device_by_pci_bus_id(bus.key()) {
        Ok(d) => d,
        Err(NvmlError::NotFound) | Err(NvmlError::InvalidArg) => {
            return emit(&Reply::err(
                "unknown_gpu",
                &format!("no GPU at {}", bus.key()),
            ));
        }
        Err(e) => return emit(&Reply::err("nvml", &e.to_string())),
    };
    let mut gpu = Nv { dev };
    let r = logic::run(&cmd, &mut gpu, &mut Sys, &limits, caller);
    emit(&r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first() -> (Nvml, String) {
        let nvml = Nvml::init().expect("NVML");
        let bus = nvml
            .device_by_index(0)
            .and_then(|d| d.pci_info())
            .expect("GPU 0")
            .bus_id;
        (nvml, bus)
    }

    #[test]
    #[ignore = "needs an NVIDIA GPU and root"]
    fn power_limit_round_trip_on_hardware() {
        let (nvml, bus) = first();
        let mut gpu = Nv {
            dev: nvml.device_by_pci_bus_id(bus).unwrap(),
        };
        let before = gpu.power_limit().unwrap();
        let (min, max) = gpu.power_constraints().unwrap();
        assert!(min <= before && before <= max);
        let step = gpu.power_default().unwrap() / 20;
        let target = before
            .checked_sub(step)
            .filter(|t| *t >= min)
            .unwrap_or(before + step)
            .min(max);
        gpu.set_power_limit(target).unwrap();
        let during = gpu.power_limit();
        let restored = gpu.set_power_limit(before);
        let after = gpu.power_limit();
        restored.unwrap();
        assert_eq!(after.unwrap(), before);
        assert!(during.unwrap().abs_diff(target) <= 1000);
    }

    #[test]
    #[ignore = "needs an NVIDIA GPU and root"]
    fn probe_answers_on_hardware() {
        let (nvml, bus) = first();
        let mut gpu = Nv {
            dev: nvml.device_by_pci_bus_id(bus.as_str()).unwrap(),
        };
        let cmd = logic::parse_args(&[b"probe".to_vec(), bus.into_bytes()]).unwrap();
        let r = logic::run(&cmd, &mut gpu, &mut Sys, &Limits::default(), 0);
        assert!(r.ok, "{}", r.line);
        assert!(r.line.contains("strategy="), "{}", r.line);
    }
}
