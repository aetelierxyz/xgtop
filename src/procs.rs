use std::collections::{BTreeSet, HashMap};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::RawFd;
use std::time::Instant;

use crate::model::GpuProcess;
use crate::probe::{fields, lines, parse_u64};

pub const INITIAL_PID_NS: u64 = 4026531836;

pub fn parse_status_uid(data: &[u8]) -> Option<u32> {
    for line in lines(data) {
        if let Some(rest) = line.strip_prefix(b"Uid:") {
            return fields(rest).next().and_then(parse_u64).map(|v| v as u32);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub ticks: u64,
    pub start: u64,
}

pub fn parse_stat(data: &[u8]) -> Option<Stat> {
    let close = data.iter().rposition(|&b| b == b')')?;
    let rest = &data[close + 1..];
    let f: Vec<&[u8]> = fields(rest).collect();
    let utime = parse_u64(f.get(11)?)?;
    let stime = parse_u64(f.get(12)?)?;
    let start = parse_u64(f.get(19)?)?;
    Some(Stat {
        ticks: utime.saturating_add(stime),
        start,
    })
}

pub fn parse_comm(data: &[u8]) -> Option<String> {
    let open = data.iter().position(|&b| b == b'(')?;
    let close = data.iter().rposition(|&b| b == b')')?;
    if close <= open {
        return None;
    }
    Some(String::from_utf8_lossy(&data[open + 1..close]).into_owned())
}

pub fn parse_statm_rss_pages(data: &[u8]) -> Option<u64> {
    fields(lines(data).next()?).nth(1).and_then(parse_u64)
}

pub fn parse_cmdline(data: &[u8]) -> String {
    let parts: Vec<String> = data
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    parts.join(" ")
}

pub fn user_name(uid: u32) -> String {
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) };
    if rc != 0 || out.is_null() || pw.pw_name.is_null() {
        return uid.to_string();
    }
    unsafe { std::ffi::CStr::from_ptr(pw.pw_name) }
        .to_string_lossy()
        .into_owned()
}

pub fn initial_pid_ns() -> bool {
    std::fs::metadata("/proc/self/ns/pid")
        .map(|m| m.ino() == INITIAL_PID_NS)
        .unwrap_or(true)
}

pub fn real_uid() -> u32 {
    unsafe { libc::getuid() }
}

pub fn effective_uid() -> u32 {
    unsafe { libc::geteuid() }
}

struct Prev {
    stat: Stat,
    at: Instant,
}

pub struct ProcTable {
    clk_tck: u64,
    page: u64,
    prev: HashMap<u32, Prev>,
    users: HashMap<u32, String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcInfo {
    pub uid: Option<u32>,
    pub user: String,
    pub command: String,
    pub cpu_pct: Option<u32>,
    pub rss: Option<u64>,
}

impl ProcTable {
    pub fn new() -> Self {
        let clk = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        Self {
            clk_tck: if clk > 0 { clk as u64 } else { 100 },
            page: if page > 0 { page as u64 } else { 4096 },
            prev: HashMap::new(),
            users: HashMap::new(),
        }
    }

    fn user(&mut self, uid: u32) -> String {
        self.users
            .entry(uid)
            .or_insert_with(|| user_name(uid))
            .clone()
    }

    pub fn read(&mut self, pid: u32, now: Instant) -> Option<ProcInfo> {
        let base = format!("/proc/{pid}");
        let status = std::fs::read(format!("{base}/status")).ok()?;
        let stat_raw = std::fs::read(format!("{base}/stat")).ok()?;
        let stat = parse_stat(&stat_raw)?;
        let uid = parse_status_uid(&status);
        let mut command = std::fs::read(format!("{base}/cmdline"))
            .map(|d| parse_cmdline(&d))
            .unwrap_or_default();
        if command.is_empty() {
            command = format!("[{}]", parse_comm(&stat_raw).unwrap_or_default());
        }
        let rss = std::fs::read(format!("{base}/statm"))
            .ok()
            .and_then(|d| parse_statm_rss_pages(&d))
            .map(|p| p.saturating_mul(self.page));
        let cpu_pct = match self.prev.get(&pid) {
            Some(p) if p.stat.start == stat.start => {
                let dt = now.duration_since(p.at).as_millis() as u64;
                let dticks = stat.ticks.saturating_sub(p.stat.ticks);
                (dticks.saturating_mul(100_000) / self.clk_tck)
                    .checked_div(dt)
                    .map(|v| v as u32)
            }
            _ => None,
        };
        self.prev.insert(pid, Prev { stat, at: now });
        let user = match uid {
            Some(u) => self.user(u),
            None => "?".into(),
        };
        Some(ProcInfo {
            uid,
            user,
            command,
            cpu_pct,
            rss,
        })
    }

    pub fn enrich(&mut self, lists: &mut [Vec<GpuProcess>], foreign_ns: bool) {
        let now = Instant::now();
        let pids: BTreeSet<u32> = lists.iter().flatten().map(|p| p.pid).collect();
        self.prev.retain(|pid, _| pids.contains(pid));
        if foreign_ns {
            return;
        }
        let mut info: HashMap<u32, ProcInfo> = HashMap::new();
        for pid in pids {
            if let Some(i) = self.read(pid, now) {
                info.insert(pid, i);
            }
        }
        for p in lists.iter_mut().flatten() {
            if let Some(i) = info.get(&p.pid) {
                p.uid = i.uid;
                p.user = i.user.clone();
                p.command = i.command.clone();
                p.cpu_pct = i.cpu_pct;
                p.rss = i.rss;
            }
        }
    }
}

pub struct Pidfd(RawFd);

impl Pidfd {
    pub fn open(pid: u32) -> io::Result<Self> {
        let r =
            unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::c_int, 0 as libc::c_uint) };
        if r < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(Pidfd(r as RawFd))
        }
    }

    pub fn signal(&self, sig: i32) -> io::Result<()> {
        let r = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.0,
                sig,
                std::ptr::null::<libc::siginfo_t>(),
                0 as libc::c_uint,
            )
        };
        if r < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for Pidfd {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

impl std::fmt::Debug for Pidfd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pidfd({})", self.0)
    }
}

#[derive(Debug)]
pub enum KillCheck {
    Ready(Pidfd),
    Gone,
    Denied,
    Unsupported,
    Failed(io::Error),
}

pub fn prepare_kill(pid: u32, my_uid: u32) -> KillCheck {
    let fd = match Pidfd::open(pid) {
        Ok(fd) => fd,
        Err(e) if e.raw_os_error() == Some(libc::ESRCH) => return KillCheck::Gone,
        Err(e) if e.raw_os_error() == Some(libc::ENOSYS) => return KillCheck::Unsupported,
        Err(e) => return KillCheck::Failed(e),
    };
    let uid = match std::fs::read(format!("/proc/{pid}/status")) {
        Ok(d) => parse_status_uid(&d),
        Err(_) => return KillCheck::Gone,
    };
    if uid != Some(my_uid) {
        return KillCheck::Denied;
    }
    match fd.signal(0) {
        Ok(()) => KillCheck::Ready(fd),
        Err(e) if e.raw_os_error() == Some(libc::ESRCH) => KillCheck::Gone,
        Err(e) => KillCheck::Failed(e),
    }
}

pub fn pidfd_available() -> bool {
    match Pidfd::open(std::process::id()) {
        Ok(_) => true,
        Err(e) => e.raw_os_error() != Some(libc::ENOSYS),
    }
}

pub fn kill_blocker(enabled: bool) -> Option<&'static str> {
    if !enabled {
        return Some("kill disabled in config");
    }
    if real_uid() == 0 || effective_uid() == 0 {
        return Some("kill disabled when running as root");
    }
    if !initial_pid_ns() {
        return Some("kill disabled outside the initial PID namespace");
    }
    if !pidfd_available() {
        return Some("kill needs Linux 5.3");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &[u8] = b"41123 (python train) S 1 41123 41123 0 -1 4194304 1 0 0 0 250 50 0 0 20 0 8 0 987654 1000 100 18446744073709551615\n";

    #[test]
    fn stat_survives_spaces_and_parens_in_comm() {
        let s = parse_stat(STAT).unwrap();
        assert_eq!(s.ticks, 300);
        assert_eq!(s.start, 987654);
        let odd = b"7 (a) b) R 1 1 1 0 -1 0 0 0 0 0 5 6 0 0 20 0 1 0 42 0 0 0\n";
        let s = parse_stat(odd).unwrap();
        assert_eq!((s.ticks, s.start), (11, 42));
        assert_eq!(parse_comm(odd).as_deref(), Some("a) b"));
    }

    #[test]
    fn status_reads_the_real_uid() {
        let d = b"Name:\tpython\nUid:\t1000\t1001\t1002\t1003\nGid:\t1000\n";
        assert_eq!(parse_status_uid(d), Some(1000));
        assert_eq!(parse_status_uid(b"Name: x\n"), None);
    }

    #[test]
    fn cmdline_joins_nul_separated_args() {
        assert_eq!(
            parse_cmdline(b"python\0train.py\0--epochs\x00040\0"),
            "python train.py --epochs 040"
        );
        assert_eq!(parse_cmdline(b""), "");
    }

    #[test]
    fn statm_reads_resident_pages() {
        assert_eq!(parse_statm_rss_pages(b"1000 250 30 1 0 100 0\n"), Some(250));
    }

    #[test]
    fn own_child_is_killable_through_a_pidfd() {
        if !pidfd_available() {
            return;
        }
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        match prepare_kill(child.id(), real_uid()) {
            KillCheck::Ready(fd) => fd.signal(libc::SIGTERM).unwrap(),
            other => panic!("{other:?}"),
        }
        let st = child.wait().unwrap();
        assert!(!st.success());
    }

    #[test]
    fn a_process_of_another_uid_is_denied() {
        if !pidfd_available() || real_uid() == 0 {
            return;
        }
        assert!(matches!(
            prepare_kill(1, real_uid()),
            KillCheck::Denied | KillCheck::Failed(_)
        ));
    }

    #[test]
    fn a_missing_pid_reports_gone() {
        if !pidfd_available() {
            return;
        }
        assert!(matches!(
            prepare_kill(0x3fff_fff0, real_uid()),
            KillCheck::Gone | KillCheck::Failed(_)
        ));
    }

    #[test]
    fn the_table_reads_this_process() {
        let mut t = ProcTable::new();
        let me = std::process::id();
        let a = t.read(me, Instant::now()).unwrap();
        assert_eq!(a.uid, Some(real_uid()));
        assert!(a.rss.unwrap_or(0) > 0);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let b = t.read(me, Instant::now()).unwrap();
        assert!(b.cpu_pct.is_some());
    }
}
