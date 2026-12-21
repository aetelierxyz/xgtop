use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml::Spanned;

use crate::model::{Arch, DeviceIdentity, METRICS, Metric, PciBus, Vendor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutMode {
    Auto,
    Stack,
    Line,
}

impl LayoutMode {
    pub fn key(self) -> &'static str {
        match self {
            LayoutMode::Auto => "auto",
            LayoutMode::Stack => "stack",
            LayoutMode::Line => "line",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillSignal {
    Term,
    Kill,
}

impl KillSignal {
    pub fn key(self) -> &'static str {
        match self {
            KillSignal::Term => "TERM",
            KillSignal::Kill => "KILL",
        }
    }

    pub fn number(self) -> i32 {
        match self {
            KillSignal::Term => libc::SIGTERM,
            KillSignal::Kill => libc::SIGKILL,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GpuEntry {
    pub bus: PciBus,
    pub vendor: Vendor,
    pub name: Option<String>,
    pub arch: Option<Arch>,
    pub metrics: Vec<Metric>,
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub mode: Mode,
    pub interval_ms: u64,
    pub max_gpus: usize,
    pub layout: LayoutMode,
    pub host: bool,
    pub kill: bool,
    pub clock: bool,
    pub kill_signal: KillSignal,
    pub gpus: Vec<GpuEntry>,
    pub path: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::Auto,
            interval_ms: 1000,
            max_gpus: 6,
            layout: LayoutMode::Auto,
            host: true,
            kill: true,
            clock: true,
            kill_signal: KillSignal::Term,
            gpus: Vec::new(),
            path: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConfigError {
    pub path: String,
    pub line: Option<usize>,
    pub key: String,
    pub msg: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(l) => write!(f, "{}:{}: {}: {}", self.path, l, self.key, self.msg),
            None => write!(f, "{}: {}: {}", self.path, self.key, self.msg),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    general: Option<RawGeneral>,
    actions: Option<RawActions>,
    gpu: Option<Vec<Spanned<RawGpu>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGeneral {
    mode: Option<Spanned<String>>,
    interval_ms: Option<Spanned<i64>>,
    max_gpus: Option<Spanned<i64>>,
    layout: Option<Spanned<String>>,
    host: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawActions {
    kill: Option<bool>,
    clock: Option<bool>,
    kill_signal: Option<Spanned<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGpu {
    pci_bus: Spanned<String>,
    vendor: Spanned<String>,
    name: Option<String>,
    arch: Option<Spanned<String>>,
    backend: Option<Spanned<String>>,
    metrics: Option<Spanned<Vec<Spanned<String>>>>,
    optional: Option<bool>,
}

fn line_of(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset.min(text.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

struct Ctx<'a> {
    text: &'a str,
    path: &'a str,
}

impl Ctx<'_> {
    fn err<T>(
        &self,
        span: std::ops::Range<usize>,
        key: &str,
        msg: impl Into<String>,
    ) -> Result<T, ConfigError> {
        Err(ConfigError {
            path: self.path.to_string(),
            line: Some(line_of(self.text, span.start)),
            key: key.to_string(),
            msg: msg.into(),
        })
    }
}

pub fn default_path() -> Option<PathBuf> {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
        return Some(PathBuf::from(x).join("xgtop/config.toml"));
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".config/xgtop/config.toml"))
}

pub fn load(explicit: Option<&Path>) -> Result<Config, ConfigError> {
    let path = match explicit {
        Some(p) => p.to_path_buf(),
        None => match default_path() {
            Some(p) if p.exists() => p,
            _ => return Ok(Config::default()),
        },
    };
    let shown = path.display().to_string();
    let text = std::fs::read_to_string(&path).map_err(|e| ConfigError {
        path: shown.clone(),
        line: None,
        key: "file".into(),
        msg: e.to_string(),
    })?;
    let mut cfg = parse(&text, &shown)?;
    cfg.path = Some(path);
    Ok(cfg)
}

pub fn parse(text: &str, path: &str) -> Result<Config, ConfigError> {
    let cx = Ctx { text, path };
    let raw: RawFile = toml::from_str(text).map_err(|e| ConfigError {
        path: path.to_string(),
        line: e.span().map(|s| line_of(text, s.start)),
        key: "syntax".into(),
        msg: e.message().trim().to_string(),
    })?;
    let mut cfg = Config::default();
    if let Some(g) = raw.general {
        if let Some(m) = g.mode {
            cfg.mode = match m.get_ref().as_str() {
                "auto" => Mode::Auto,
                "manual" => Mode::Manual,
                other => {
                    return cx.err(
                        m.span(),
                        "mode",
                        format!("expected auto or manual, got {other:?}"),
                    );
                }
            };
        }
        if let Some(i) = g.interval_ms {
            let v = *i.get_ref();
            if v < 100 {
                return cx.err(i.span(), "interval_ms", "must be an integer of 100 or more");
            }
            cfg.interval_ms = v as u64;
        }
        if let Some(n) = g.max_gpus {
            let v = *n.get_ref();
            if !(1..=6).contains(&v) {
                return cx.err(n.span(), "max_gpus", "must be 1 to 6");
            }
            cfg.max_gpus = v as usize;
        }
        if let Some(l) = g.layout {
            cfg.layout = match l.get_ref().as_str() {
                "auto" => LayoutMode::Auto,
                "stack" => LayoutMode::Stack,
                "line" => LayoutMode::Line,
                other => {
                    return cx.err(
                        l.span(),
                        "layout",
                        format!("expected auto, stack or line, got {other:?}"),
                    );
                }
            };
        }
        if let Some(h) = g.host {
            cfg.host = h;
        }
    }
    if let Some(a) = raw.actions {
        if let Some(k) = a.kill {
            cfg.kill = k;
        }
        if let Some(c) = a.clock {
            cfg.clock = c;
        }
        if let Some(s) = a.kill_signal {
            cfg.kill_signal = match s.get_ref().as_str() {
                "TERM" => KillSignal::Term,
                "KILL" => KillSignal::Kill,
                other => {
                    return cx.err(
                        s.span(),
                        "kill_signal",
                        format!("expected TERM or KILL, got {other:?}"),
                    );
                }
            };
        }
    }
    let entries = raw.gpu.unwrap_or_default();
    if entries.len() > 6 {
        return cx.err(entries[6].span(), "gpu", "at most 6 [[gpu]] entries");
    }
    for e in entries {
        let span = e.span();
        let g = e.into_inner();
        let Some(bus) = PciBus::parse(g.pci_bus.get_ref()) else {
            return cx.err(g.pci_bus.span(), "pci_bus", "expected DDDD:BB:DD.F in hex");
        };
        if cfg.gpus.iter().any(|x| x.bus == bus) {
            return cx.err(g.pci_bus.span(), "pci_bus", format!("{bus} listed twice"));
        }
        let Some(vendor) = Vendor::parse(g.vendor.get_ref()) else {
            return cx.err(g.vendor.span(), "vendor", "expected nvidia or amd");
        };
        let arch = match g.arch {
            None => None,
            Some(a) if a.get_ref() == "auto" => None,
            Some(a) => match Arch::parse(a.get_ref()) {
                Some(x) if x.vendor() == Some(vendor) => Some(x),
                _ => {
                    return cx.err(
                        a.span(),
                        "arch",
                        format!("unknown {} arch {:?}", vendor.key(), a.get_ref()),
                    );
                }
            },
        };
        if let Some(b) = g.backend
            && b.get_ref() != vendor.backend()
        {
            return cx.err(
                b.span(),
                "backend",
                format!("{} needs backend {}", vendor.key(), vendor.backend()),
            );
        }
        let metrics = match g.metrics {
            None => METRICS.to_vec(),
            Some(list) => {
                let mut out = Vec::new();
                for m in list.into_inner() {
                    let Some(k) = Metric::parse(m.get_ref()) else {
                        return cx.err(
                            m.span(),
                            "metrics",
                            format!("unknown metric {:?}", m.get_ref()),
                        );
                    };
                    if !out.contains(&k) {
                        out.push(k);
                    }
                }
                out
            }
        };
        let _ = span;
        cfg.gpus.push(GpuEntry {
            bus,
            vendor,
            name: g.name.filter(|n| !n.trim().is_empty()),
            arch,
            metrics,
            optional: g.optional.unwrap_or(false),
        });
    }
    if cfg.mode == Mode::Manual && cfg.gpus.is_empty() {
        return Err(ConfigError {
            path: path.to_string(),
            line: None,
            key: "gpu".into(),
            msg: "manual mode needs 1 to 6 [[gpu]] entries".into(),
        });
    }
    Ok(cfg)
}

pub fn toml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04X}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub struct DetectedGpu<'a> {
    pub identity: &'a DeviceIdentity,
    pub name: Option<&'a str>,
    pub metrics: &'a [Metric],
}

pub fn render_manual(cfg: &Config, gpus: &[DetectedGpu<'_>]) -> String {
    let mut s = String::new();
    s.push_str("[general]\n");
    s.push_str("mode = \"manual\"\n");
    s.push_str(&format!("interval_ms = {}\n", cfg.interval_ms));
    s.push_str(&format!("max_gpus = {}\n", cfg.max_gpus));
    s.push_str(&format!("layout = \"{}\"\n", cfg.layout.key()));
    s.push_str(&format!("host = {}\n", cfg.host));
    s.push_str("\n[actions]\n");
    s.push_str(&format!("kill = {}\n", cfg.kill));
    s.push_str(&format!("clock = {}\n", cfg.clock));
    s.push_str(&format!("kill_signal = \"{}\"\n", cfg.kill_signal.key()));
    for g in gpus {
        let id = g.identity;
        s.push_str("\n[[gpu]]\n");
        s.push_str(&format!("pci_bus = \"{}\"\n", id.bus));
        s.push_str(&format!("vendor = \"{}\"\n", id.vendor.key()));
        s.push_str(&format!(
            "name = {}\n",
            toml_str(g.name.unwrap_or(&id.name))
        ));
        let arch = if id.arch == Arch::Unknown {
            "auto"
        } else {
            id.arch.key()
        };
        s.push_str(&format!("arch = \"{arch}\"\n"));
        s.push_str(&format!("backend = \"{}\"\n", id.vendor.backend()));
        let m: Vec<String> = g
            .metrics
            .iter()
            .map(|m| format!("\"{}\"", m.key()))
            .collect();
        s.push_str(&format!("metrics = [{}]\n", m.join(", ")));
        s.push_str("optional = false\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC_EXAMPLE: &str = r#"[general]
mode = "auto"
interval_ms = 1000
max_gpus = 6
layout = "auto"
host = true

[actions]
kill = true
clock = true
kill_signal = "TERM"

[[gpu]]
pci_bus = "0000:01:00.0"
vendor = "nvidia"
name = "GTX 1080 Ti"
arch = "pascal"
backend = "nvml"
metrics = ["util", "vram", "mem_busy", "power", "temp", "clocks", "fan", "procs", "pcie", "throttle"]
optional = false

[[gpu]]
pci_bus = "0000:03:00.0"
vendor = "amd"
name = "RX 7900 XTX"
arch = "rdna3"
backend = "amdsmi"
optional = true
"#;

    fn err(text: &str) -> ConfigError {
        parse(text, "c.toml").unwrap_err()
    }

    #[test]
    fn the_spec_example_parses() {
        let c = parse(SPEC_EXAMPLE, "c.toml").unwrap();
        assert_eq!(c.mode, Mode::Auto);
        assert_eq!(c.gpus.len(), 2);
        assert_eq!(c.gpus[0].arch, Some(Arch::Pascal));
        assert_eq!(c.gpus[0].metrics.len(), 10);
        assert_eq!(c.gpus[1].vendor, Vendor::Amd);
        assert!(c.gpus[1].optional);
        assert_eq!(c.gpus[1].metrics, METRICS.to_vec());
    }

    #[test]
    fn an_empty_file_is_auto_with_defaults() {
        assert_eq!(parse("", "c.toml").unwrap(), Config::default());
    }

    #[test]
    fn errors_name_line_and_key() {
        let e = err("[general]\nmode = \"auto\"\ninterval_ms = 50\n");
        assert_eq!(e.line, Some(3));
        assert_eq!(e.key, "interval_ms");
        assert!(e.to_string().starts_with("c.toml:3: interval_ms:"));
    }

    #[test]
    fn unknown_keys_are_errors() {
        let e = err("[general]\nrefresh_ms = 1000\n");
        assert_eq!(e.key, "syntax");
        assert_eq!(e.line, Some(2));
        assert!(e.msg.contains("refresh_ms"), "{}", e.msg);
    }

    #[test]
    fn validation_rules_reject_bad_values() {
        assert_eq!(err("[general]\nmax_gpus = 7\n").key, "max_gpus");
        assert_eq!(err("[general]\nlayout = \"grid\"\n").key, "layout");
        assert_eq!(err("[general]\nmode = \"both\"\n").key, "mode");
        assert_eq!(err("[actions]\nkill_signal = \"HUP\"\n").key, "kill_signal");
        assert_eq!(
            err("[[gpu]]\npci_bus = \"01:00.0\"\nvendor = \"nvidia\"\n").key,
            "pci_bus"
        );
        assert_eq!(
            err("[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"intel\"\n").key,
            "vendor"
        );
        assert_eq!(
            err("[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"nvidia\"\narch = \"rdna3\"\n").key,
            "arch"
        );
        assert_eq!(
            err("[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"nvidia\"\nbackend = \"amdsmi\"\n")
                .key,
            "backend"
        );
        assert_eq!(
            err(
                "[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"nvidia\"\nmetrics = [\"mem_bw\"]\n"
            )
            .key,
            "metrics"
        );
        let dup = "[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"nvidia\"\n[[gpu]]\npci_bus = \"0000:01:00.0\"\nvendor = \"nvidia\"\n";
        assert_eq!(err(dup).key, "pci_bus");
        assert_eq!(err("[general]\nmode = \"manual\"\n").key, "gpu");
    }

    #[test]
    fn seven_entries_are_rejected() {
        let mut t = String::new();
        for i in 0..7 {
            t.push_str(&format!(
                "[[gpu]]\npci_bus = \"0000:0{i}:00.0\"\nvendor = \"nvidia\"\n"
            ));
        }
        assert_eq!(err(&t).key, "gpu");
    }

    #[test]
    fn bus_ids_are_normalised_to_lower_case() {
        let c = parse(
            "[[gpu]]\npci_bus = \"0000:0A:00.0\"\nvendor = \"nvidia\"\n",
            "c",
        )
        .unwrap();
        assert_eq!(c.gpus[0].bus.to_string(), "0000:0a:00.0");
    }

    #[test]
    fn detect_output_loads_back_unchanged() {
        let id = DeviceIdentity {
            vendor: Vendor::Nvidia,
            bus: PciBus::parse("0000:01:00.0").unwrap(),
            pci_vendor: 0x10de,
            pci_device: 0x1b06,
            subsystem: None,
            uuid: "GPU-1".into(),
            name: "NVIDIA GeForce GTX 1080 Ti \"FE\"".into(),
            arch: Arch::Pascal,
            index: 0,
        };
        let cfg = Config::default();
        let text = render_manual(
            &cfg,
            &[DetectedGpu {
                identity: &id,
                name: None,
                metrics: &METRICS,
            }],
        );
        let back = parse(&text, "d.toml").unwrap();
        assert_eq!(back.mode, Mode::Manual);
        assert_eq!(back.gpus.len(), 1);
        assert_eq!(back.gpus[0].bus, id.bus);
        assert_eq!(back.gpus[0].name.as_deref(), Some(id.name.as_str()));
        assert_eq!(back.gpus[0].arch, Some(Arch::Pascal));
        assert_eq!(back.gpus[0].metrics, METRICS.to_vec());
        assert_eq!(
            render_manual(
                &back,
                &[DetectedGpu {
                    identity: &id,
                    name: back.gpus[0].name.as_deref(),
                    metrics: &back.gpus[0].metrics
                }]
            ),
            text
        );
    }
}
