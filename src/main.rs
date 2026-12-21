#![cfg_attr(not(any(feature = "nvml", feature = "replay")), allow(dead_code))]

mod app;
mod args;
mod backend;
mod clock;
mod config;
mod detect;
mod fmt;
mod host;
mod model;
mod output;
mod probe;
mod procs;
mod sampler;
mod term;
mod ui;

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};

use app::{App, Effect, GpuInfo, Header, Options};
use args::{ArgError, Args, Format};
use backend::BackendError;
use clock::{HELPER_TIMEOUT, Reply};
use config::{Config, DetectedGpu, Mode};
use detect::{Detection, Selected};
use host::HostSource;
use model::{FIELDS, Metric, PciBus, Vendor};
use procs::{KillCheck, Pidfd};
use sampler::{Command, GpuSnap, GpuState, SHUTDOWN_BUDGET, Sampler, Slot, Snapshot};
use term::{Pipe, Wake};

const EXIT_RUNTIME: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_NO_GPU: u8 = 3;

enum Exit {
    Quit,
    Signal(i32),
}

fn main() -> ExitCode {
    let args = match args::parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(ArgError::Help) => return write_out(&format!("{}\n", args::USAGE)),
        Err(ArgError::Version) => return print_version(),
        Err(ArgError::Usage(m)) => {
            warn(&m);
            stderr_line(args::USAGE);
            return ExitCode::from(EXIT_USAGE);
        }
    };
    match run(args) {
        Ok(code) => code,
        Err(e) => {
            warn(&e);
            ExitCode::from(EXIT_RUNTIME)
        }
    }
}

fn exit_for(e: io::Error) -> ExitCode {
    if e.kind() == io::ErrorKind::BrokenPipe {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_RUNTIME)
    }
}

fn emit(text: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(text.as_bytes())?;
    out.flush()
}

fn write_out(text: &str) -> ExitCode {
    emit(text).map_or_else(exit_for, |()| ExitCode::SUCCESS)
}

fn stderr_line(text: &str) {
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "{text}");
}

fn warn(text: &str) {
    stderr_line(&format!("xgtop: {text}"));
}

fn print_version() -> ExitCode {
    let head = format!(
        "xgtop {} {} {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    if let Err(e) = emit(&head) {
        return exit_for(e);
    }
    let mut text = String::new();
    for l in backend::load(&[Vendor::Nvidia]) {
        match (l.backend, l.error) {
            (Some(b), _) => {
                let v = b.version();
                text.push_str(&format!(
                    "nvml {}  driver {}  cuda {}\n",
                    fmt::opt(v.library),
                    fmt::opt(v.driver),
                    fmt::opt(v.cuda)
                ));
            }
            (None, Some(e)) => text.push_str(&format!("nvml: {e}\n")),
            (None, None) => {}
        }
    }
    write_out(&text)
}

fn load_config(args: &Args) -> Result<Config, String> {
    if args.detect
        && args.write
        && let Some(p) = &args.config
        && !p.exists()
    {
        return Ok(Config::default());
    }
    config::load(args.config.as_deref()).map_err(|e| e.to_string())
}

fn run(args: Args) -> Result<ExitCode, String> {
    if args.restore {
        return Ok(restore_all());
    }
    let cfg = load_config(&args)?;
    let tui = !(args.list || args.detect || args.once);
    if tui && !term::is_interactive() {
        warn("stdin and stdout must be a terminal");
        return Ok(ExitCode::from(EXIT_USAGE));
    }
    if tui {
        term::block_signals();
    }
    let det = detection(&args)?;
    if args.list {
        return Ok(list(&args, &det));
    }
    if args.detect {
        return detect_cmd(&cfg, &args, &det);
    }
    let (selected, mut warnings) = detect::select(&cfg, &args, &det)?;
    if selected.is_empty() {
        no_gpu(&det);
        return Ok(ExitCode::from(EXIT_NO_GPU));
    }
    warnings.extend(det.warnings.iter().cloned());
    let interval = Duration::from_millis(args.interval_ms.unwrap_or(cfg.interval_ms));
    let header = header(&det);
    let infos = infos(&selected);
    let slots = open_slots(&selected, &det);
    drop(det);
    let foreign_ns = !procs::initial_pid_ns();
    if args.once {
        return Ok(once(
            slots, &cfg, &args, &infos, &header, interval, foreign_ns,
        ));
    }
    tui_main(
        &cfg, &args, slots, infos, header, warnings, interval, foreign_ns,
    )
}

fn detection(args: &Args) -> Result<Detection, String> {
    #[cfg(feature = "replay")]
    if let Some(p) = &args.replay {
        let b = backend::replay::ReplayBackend::load(p)?;
        let ids = backend::GpuBackend::devices(&b).map_err(|e| e.to_string())?;
        return Ok(Detection {
            loaded: vec![backend::Loaded {
                backend: Some(Box::new(b)),
                vendor: Vendor::Nvidia,
                error: None,
            }],
            found: ids
                .into_iter()
                .map(|identity| detect::Found {
                    backend: 0,
                    identity,
                })
                .collect(),
            warnings: Vec::new(),
        });
    }
    let vendors = match args.vendor {
        Some(v) => vec![v],
        None => vec![Vendor::Nvidia, Vendor::Amd],
    };
    Ok(detect::detect(&vendors))
}

fn header(det: &Detection) -> Header {
    let h = host::HostInfo::probe();
    let v = det.version(Vendor::Nvidia).unwrap_or_default();
    Header {
        hostname: h.nodename,
        os: h.os,
        kernel: h.kernel,
        arch: h.arch,
        driver: v.driver.or_else(detect::nvidia_driver_version),
        nvml: v.library,
        cuda: v.cuda,
    }
}

fn infos(selected: &[Selected]) -> Vec<GpuInfo> {
    selected
        .iter()
        .map(|s| GpuInfo {
            number: s.number,
            bus: s.bus,
            vendor: s.vendor,
            name: s.name.clone(),
            arch: s
                .identity
                .as_ref()
                .map(|i| i.arch.key().to_string())
                .unwrap_or_else(|| "--".into()),
            metrics: s.metrics.clone(),
        })
        .collect()
}

fn open_slots(selected: &[Selected], det: &Detection) -> Vec<Slot> {
    selected
        .iter()
        .map(|s| {
            let be = s.backend.and_then(|b| det.backend(b));
            let (dev, state) = match (&s.unavailable, be, &s.identity) {
                (Some(u), _, _) => (None, GpuState::Unavailable(u.clone())),
                (None, Some(b), Some(id)) => match b.open(id) {
                    Ok(d) if d.identity().bus == s.bus => (Some(d), GpuState::Ok),
                    Ok(_) => (
                        None,
                        GpuState::Unavailable("backend returned another GPU".into()),
                    ),
                    Err(BackendError::GpuLost) => (None, GpuState::Lost),
                    Err(e) => (None, GpuState::Unavailable(e.to_string())),
                },
                _ => (None, GpuState::Unavailable("backend unavailable".into())),
            };
            Slot {
                number: s.number,
                bus: s.bus,
                backend: s.backend,
                procs: s.metrics.contains(&Metric::Procs),
                dev,
                snap: GpuSnap::new(state),
            }
        })
        .collect()
}

fn no_gpu(det: &Detection) {
    warn("no GPU found");
    if let Some(e) = det.error_for(Vendor::Nvidia) {
        warn(&format!("nvml: {e}"));
    }
    for w in &det.warnings {
        warn(w);
    }
}

fn once(
    slots: Vec<Slot>,
    cfg: &Config,
    args: &Args,
    infos: &[GpuInfo],
    header: &Header,
    interval: Duration,
    foreign_ns: bool,
) -> ExitCode {
    let host = cfg.host.then(HostSource::new);
    let mut s = Sampler::new(slots, host, None, interval, true, foreign_ns, &[]);
    s.round();
    std::thread::sleep(interval);
    s.round();
    let snap = s.snapshot();
    let text = match args.format.unwrap_or(Format::Csv) {
        Format::Csv => output::csv(&snap, infos),
        Format::Json => output::json(&snap, infos, header),
    };
    write_out(&text)
}

fn wrap_fields(label: &str, items: &[&str]) -> String {
    let mut out = String::new();
    let mut line = format!("  {label:<12}");
    let base = line.len();
    for it in items {
        if line.len() > base && line.len() + 1 + it.len() > 78 {
            out.push_str(line.trim_end());
            out.push('\n');
            line = " ".repeat(base);
        }
        if line.len() > base {
            line.push(' ');
        }
        line.push_str(it);
    }
    if items.is_empty() {
        line.push_str("none");
    }
    out.push_str(&line);
    out.push('\n');
    out
}

fn describe_probe(p: &clock::Probe) -> String {
    let w = |v: Option<u32>| {
        v.map(|m| fmt::watts(m).to_string())
            .unwrap_or_else(|| "--".into())
    };
    format!(
        "strategy {}  power {} W, {}-{} W, default {} W  offset {} MHz, {}..{}  persist {}  baseline {}",
        p.strategy.key(),
        w(p.power_mw),
        w(p.min_mw),
        w(p.max_mw),
        w(p.default_mw),
        p.offset_mhz
            .map(|v| format!("{v:+}"))
            .unwrap_or_else(|| "--".into()),
        p.offset_min,
        p.offset_max,
        match p.persist {
            Some(true) => "on",
            Some(false) => "off",
            None => "--",
        },
        if p.baseline { "yes" } else { "no" }
    )
}

fn probe_line(helper: Option<&Path>, bus: PciBus) -> String {
    let Some(h) = helper else {
        return "helper not installed".into();
    };
    match clock::run_helper(h, &["probe".into(), bus.to_string()], HELPER_TIMEOUT) {
        Ok(r @ Reply::Ok(_)) => match clock::parse_probe(&r) {
            Some(p) => describe_probe(&p),
            None => "unreadable probe reply".into(),
        },
        Ok(Reply::Err(c, t)) => format!("err {c} {t}"),
        Err(e) => e,
    }
}

fn list(args: &Args, det: &Detection) -> ExitCode {
    let mut out = String::new();
    for l in &det.loaded {
        match (&l.backend, &l.error) {
            (Some(b), _) => {
                let v = b.version();
                out.push_str(&format!(
                    "{} {}  driver {}  cuda {}\n",
                    l.vendor.backend(),
                    fmt::opt(v.library),
                    fmt::opt(v.driver),
                    fmt::opt(v.cuda)
                ));
            }
            (None, Some(e)) if l.vendor == Vendor::Nvidia || args.vendor == Some(l.vendor) => {
                out.push_str(&format!("{}: {e}\n", l.vendor.backend()));
            }
            _ => {}
        }
    }
    let found: Vec<&detect::Found> = det
        .found
        .iter()
        .filter(|f| args.vendor.is_none_or(|v| v == f.identity.vendor))
        .collect();
    let helper = clock::find_helper();
    for (k, f) in found.iter().enumerate() {
        let id = &f.identity;
        out.push_str(&format!("\ngpu{} {} {}\n", k + 1, id.bus, id.name));
        out.push_str(&format!(
            "  vendor {} {:04x}:{:04x}  subsystem {}  arch {}  backend {}\n",
            id.vendor.key(),
            id.pci_vendor,
            id.pci_device,
            id.subsystem
                .map(|s| format!("{s:08x}"))
                .unwrap_or_else(|| "--".into()),
            id.arch.key(),
            id.vendor.backend()
        ));
        out.push_str(&format!("  uuid {}\n", id.uuid));
        out.push_str(&format!("  note {}\n", detect::arch_note(id.arch)));
        match det.backend(f.backend).map(|b| b.open(id)) {
            Some(Ok(dev)) => {
                let caps = dev.capabilities();
                let yes: Vec<&str> = FIELDS
                    .iter()
                    .filter(|x| caps.has(**x))
                    .map(|x| x.key())
                    .collect();
                let no: Vec<&str> = FIELDS
                    .iter()
                    .filter(|x| !caps.has(**x))
                    .map(|x| x.key())
                    .collect();
                out.push_str(&wrap_fields("supported", &yes));
                out.push_str(&wrap_fields("unsupported", &no));
            }
            Some(Err(e)) => out.push_str(&format!("  open failed: {e}\n")),
            None => {}
        }
        if args.probe {
            out.push_str(&format!(
                "  clock {}\n",
                probe_line(helper.as_deref(), id.bus)
            ));
        } else {
            out.push_str("  clock unprobed, run xgtop --list --probe\n");
        }
    }
    if det.warnings.is_empty() {
        out.push_str("\ndriver check ok\n");
    } else {
        out.push('\n');
        for w in &det.warnings {
            out.push_str(&format!("driver check: {w}\n"));
        }
    }
    let code = write_out(&out);
    if found.is_empty() {
        warn("no GPU found");
        return ExitCode::from(EXIT_NO_GPU);
    }
    code
}

fn detect_cmd(cfg: &Config, args: &Args, det: &Detection) -> Result<ExitCode, String> {
    let mut c = cfg.clone();
    c.mode = Mode::Auto;
    let (selected, warnings) = detect::select(&c, args, det)?;
    for w in &warnings {
        warn(w);
    }
    if selected.is_empty() {
        no_gpu(det);
        return Ok(ExitCode::from(EXIT_NO_GPU));
    }
    let gpus: Vec<DetectedGpu> = selected
        .iter()
        .filter_map(|s| {
            s.identity.as_ref().map(|id| DetectedGpu {
                identity: id,
                name: Some(s.name.as_str()),
                metrics: &s.metrics,
            })
        })
        .collect();
    let text = config::render_manual(&c, &gpus);
    if !args.write {
        return Ok(write_out(&text));
    }
    let path = args
        .config
        .clone()
        .or_else(config::default_path)
        .ok_or("no config path: set HOME or use --config")?;
    if path.exists() && !args.force {
        return Err(format!(
            "{} exists, use --force to overwrite",
            path.display()
        ));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    warn(&format!("wrote {}", path.display()));
    Ok(ExitCode::SUCCESS)
}

fn restore_all() -> ExitCode {
    let bases = clock::baselines();
    if bases.is_empty() {
        return write_out(&format!("no clock baselines in {}\n", clock::BASELINE_DIR));
    }
    let Some(h) = clock::find_helper() else {
        warn("helper not installed");
        return ExitCode::from(EXIT_RUNTIME);
    };
    let mut ok = true;
    for b in bases {
        match clock::run_helper(&h, &["restore".into(), b.to_string()], HELPER_TIMEOUT) {
            Ok(Reply::Ok(kv)) => {
                let kv: Vec<String> = kv.iter().map(|(k, v)| format!("{k}={v}")).collect();
                let _ = emit(&format!("{b} restored {}\n", kv.join(" ")));
            }
            Ok(Reply::Err(c, t)) => {
                ok = false;
                let _ = emit(&format!("{b} err {c} {t}\n"));
            }
            Err(e) => {
                ok = false;
                let _ = emit(&format!("{b} {e}\n"));
            }
        }
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_RUNTIME)
    }
}

#[allow(clippy::too_many_arguments)]
fn tui_main(
    cfg: &Config,
    args: &Args,
    slots: Vec<Slot>,
    infos: Vec<GpuInfo>,
    header: Header,
    mut warnings: Vec<String>,
    interval: Duration,
    foreign_ns: bool,
) -> Result<ExitCode, String> {
    let pipe = Pipe::new().map_err(|e| format!("pipe: {e}"))?;
    let helper = clock::find_helper();
    let baselines = clock::baselines();
    if !baselines.is_empty() {
        warnings.insert(0, "clock changes active".into());
    }
    let blocked = args
        .no_actions
        .then(|| "actions disabled by --no-actions".to_string());
    let opts = Options {
        interval,
        layout: cfg.layout,
        host: cfg.host,
        kill_signal: cfg.kill_signal,
        kill_block: blocked
            .clone()
            .or_else(|| procs::kill_blocker(cfg.kill).map(String::from)),
        clock_block: blocked
            .or_else(|| (!cfg.clock).then(|| "clock disabled in config".to_string())),
        helper: helper.is_some(),
        my_uid: procs::real_uid(),
    };
    let host = cfg.host.then(HostSource::new);
    let sampler = Sampler::new(slots, host, helper, interval, false, foreign_ns, &baselines);
    let (stx, srx) = mpsc::channel();
    let (ctx, crx) = mpsc::channel();
    sampler
        .spawn(stx, crx, pipe.write_fd())
        .map_err(|e| format!("sampler: {e}"))?;
    term::install_handlers(pipe.write_fd());
    term::unblock_signals();
    let mut app = App::new(infos, header, warnings, opts);
    let res = ratatui::run(|t| ui_loop(t, &mut app, &srx, &ctx, &pipe));
    match res {
        Exit::Quit => Ok(ExitCode::SUCCESS),
        Exit::Signal(sig) => Ok(ExitCode::from((128 + sig).clamp(0, 255) as u8)),
    }
}

fn prepare_kill(app: &mut App, slot: &mut Option<Pidfd>, pid: u32) {
    match procs::prepare_kill(pid, app.opts.my_uid) {
        KillCheck::Ready(fd) => {
            *slot = Some(fd);
            app.kill_ready();
        }
        KillCheck::Gone => app.kill_result(pid, "gone"),
        KillCheck::Denied => app.kill_result(pid, "denied: not your process"),
        KillCheck::Unsupported => app.kill_result(pid, "failed: pidfd needs Linux 5.3"),
        KillCheck::Failed(e) => app.kill_result(pid, &format!("failed: {e}")),
    }
}

fn send_kill(slot: &mut Option<Pidfd>, sig: i32) -> String {
    match slot.take() {
        Some(fd) => match fd.signal(sig) {
            Ok(()) => "sent".into(),
            Err(e) if e.raw_os_error() == Some(libc::ESRCH) => "gone".into(),
            Err(e) => format!("failed: {e}"),
        },
        None => "failed: no pidfd".into(),
    }
}

fn shutdown(
    t: &mut DefaultTerminal,
    app: &mut App,
    rx: &Receiver<Snapshot>,
    tx: &Sender<Command>,
    restore: bool,
    exit: Exit,
) -> Exit {
    let n = app.changed();
    let restore = restore && n > 0;
    if tx.send(Command::Shutdown { restore }).is_err() || !restore {
        return exit;
    }
    app.say(format!(
        "restoring clocks on {n} GPU{}",
        if n == 1 { "" } else { "s" }
    ));
    let _ = t.draw(|f| ui::render(f, app));
    let deadline = Instant::now() + SHUTDOWN_BUDGET + Duration::from_millis(500);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left) {
            Ok(s) => {
                let done = s.done;
                app.on_snapshot(s);
                if done {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    exit
}

fn ui_loop(
    t: &mut DefaultTerminal,
    app: &mut App,
    rx: &Receiver<Snapshot>,
    tx: &Sender<Command>,
    pipe: &Pipe,
) -> Exit {
    let hangup = Exit::Signal(libc::SIGHUP);
    let mut dirty = true;
    let mut kill_fd: Option<Pidfd> = None;
    loop {
        if let Some(sig) = term::pending() {
            return shutdown(t, app, rx, tx, true, Exit::Signal(sig));
        }
        if dirty {
            if t.draw(|f| ui::render(f, app)).is_err() {
                return shutdown(t, app, rx, tx, true, hangup);
            }
            dirty = false;
        }
        let now = Instant::now();
        let timeout = app
            .stale_deadline(now)
            .map(|d| d.saturating_duration_since(now));
        match pipe.wait(timeout) {
            Ok(Wake::Ready) => {}
            Ok(Wake::Timeout) => dirty = true,
            Ok(Wake::Hangup) | Err(_) => return shutdown(t, app, rx, tx, true, hangup),
        }
        pipe.drain();
        while let Ok(s) = rx.try_recv() {
            app.on_snapshot(s);
            dirty = true;
        }
        loop {
            match event::poll(Duration::ZERO) {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => return shutdown(t, app, rx, tx, true, hangup),
            }
            let ev = match event::read() {
                Ok(e) => e,
                Err(_) => return shutdown(t, app, rx, tx, true, hangup),
            };
            match ev {
                Event::Key(k) if k.kind == KeyEventKind::Press => {
                    dirty = true;
                    match app.on_key(k) {
                        Effect::None => {}
                        Effect::Send(c) => {
                            let _ = tx.send(c);
                        }
                        Effect::PrepareKill { pid } => prepare_kill(app, &mut kill_fd, pid),
                        Effect::Kill { pid, sig } => {
                            let r = send_kill(&mut kill_fd, sig);
                            app.kill_result(pid, &r);
                        }
                        Effect::CancelKill => kill_fd = None,
                        Effect::Quit { restore } => {
                            return shutdown(t, app, rx, tx, restore, Exit::Quit);
                        }
                    }
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
        }
    }
}
