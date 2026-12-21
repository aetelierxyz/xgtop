use std::path::PathBuf;

use crate::model::{PciBus, Vendor};

pub const MIN_MS: u64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuSel {
    Number(u8),
    Bus(PciBus),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Json,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Args {
    pub interval_ms: Option<u64>,
    pub config: Option<PathBuf>,
    pub auto: bool,
    pub gpu: Option<Vec<GpuSel>>,
    pub vendor: Option<Vendor>,
    pub list: bool,
    pub probe: bool,
    pub detect: bool,
    pub write: bool,
    pub force: bool,
    pub once: bool,
    pub format: Option<Format>,
    pub restore: bool,
    pub no_actions: bool,
    pub replay: Option<PathBuf>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            interval_ms: None,
            config: None,
            auto: false,
            gpu: None,
            vendor: None,
            list: false,
            probe: false,
            detect: false,
            write: false,
            force: false,
            once: false,
            format: None,
            restore: false,
            no_actions: false,
            replay: None,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum ArgError {
    Help,
    Version,
    Usage(String),
}

pub const USAGE: &str = "usage: xgtop [interval_ms] [options]

  interval_ms           refresh period in ms, minimum 100, default 1000
  -i, --interval <ms>   same as interval_ms
  -c, --config <path>   config file
      --auto            force auto mode, ignore [[gpu]] entries
  -g, --gpu <list>      select GPUs by number or PCI bus: 1,3 or 0000:01:00.0
      --vendor <v>      nvidia or amd
  -l, --list            print detected GPUs and capabilities
      --probe           with --list, run the helper setter probe
      --detect          print a manual config
      --write, --force  with --detect, write the config file
      --once            print one sample and exit
      --csv, --json     --once format, csv by default
      --restore         restore clock baselines and exit
      --no-actions      start with kill and clock disabled
  -h, --help            print this message
  -V, --version         print version

keys: q quit, 1-6 gpu, tab view, k kill, + - clock, = reset, ? help";

fn parse_ms(v: &str) -> Result<u64, ArgError> {
    match v.parse::<u64>() {
        Ok(x) if x >= MIN_MS => Ok(x),
        _ => Err(ArgError::Usage(format!("interval must be an integer >= {MIN_MS}"))),
    }
}

pub fn parse_gpu_list(v: &str) -> Result<Vec<GpuSel>, ArgError> {
    let mut out = Vec::new();
    for part in v.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let sel = if let Some(b) = PciBus::parse(part) {
            GpuSel::Bus(b)
        } else {
            match part.parse::<u8>() {
                Ok(n) if (1..=64).contains(&n) => GpuSel::Number(n),
                _ => return Err(ArgError::Usage(format!("bad --gpu entry {part:?}"))),
            }
        };
        if !out.contains(&sel) {
            out.push(sel);
        }
    }
    if out.is_empty() {
        return Err(ArgError::Usage("--gpu needs at least one entry".into()));
    }
    Ok(out)
}

pub fn parse<I: Iterator<Item = String>>(args: I) -> Result<Args, ArgError> {
    let mut a = Args::default();
    let mut positional: Option<u64> = None;
    let mut flag_ms: Option<u64> = None;
    let mut it = args.peekable();
    while let Some(raw) = it.next() {
        let (name, inline) = match raw.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
            _ => (raw.clone(), None),
        };
        let mut value = |it: &mut std::iter::Peekable<I>| -> Result<String, ArgError> {
            if let Some(v) = inline.clone() {
                return Ok(v);
            }
            it.next().ok_or_else(|| ArgError::Usage(format!("{name} needs a value")))
        };
        match name.as_str() {
            "-h" | "--help" => return Err(ArgError::Help),
            "-V" | "--version" => return Err(ArgError::Version),
            "-i" | "--interval" => flag_ms = Some(parse_ms(&value(&mut it)?)?),
            "-c" | "--config" => a.config = Some(PathBuf::from(value(&mut it)?)),
            "--auto" => a.auto = true,
            "-g" | "--gpu" => a.gpu = Some(parse_gpu_list(&value(&mut it)?)?),
            "--vendor" => {
                let v = value(&mut it)?;
                a.vendor = Some(Vendor::parse(&v).ok_or_else(|| ArgError::Usage(format!("unknown vendor {v:?}")))?);
            }
            "-l" | "--list" => a.list = true,
            "--probe" => a.probe = true,
            "--detect" => a.detect = true,
            "--write" => a.write = true,
            "--force" => a.force = true,
            "--once" => a.once = true,
            "--csv" => a.format = Some(Format::Csv),
            "--json" => a.format = Some(Format::Json),
            "--restore" => a.restore = true,
            "--no-actions" => a.no_actions = true,
            "--replay" => a.replay = Some(PathBuf::from(value(&mut it)?)),
            s if s.starts_with('-') => return Err(ArgError::Usage(format!("unknown option {s}"))),
            s => {
                if positional.is_some() {
                    return Err(ArgError::Usage("expected at most one interval_ms".into()));
                }
                positional = Some(parse_ms(s)?);
            }
        }
    }
    a.interval_ms = match (positional, flag_ms) {
        (Some(p), Some(f)) if p != f => {
            return Err(ArgError::Usage("interval_ms and --interval differ".into()));
        }
        (p, f) => p.or(f),
    };
    let modes = [a.list, a.detect, a.once, a.restore].iter().filter(|x| **x).count();
    if modes > 1 {
        return Err(ArgError::Usage("use only one of --list, --detect, --once, --restore".into()));
    }
    if a.probe && !a.list {
        return Err(ArgError::Usage("--probe needs --list".into()));
    }
    if (a.write || a.force) && !a.detect {
        return Err(ArgError::Usage("--write and --force need --detect".into()));
    }
    if a.force && !a.write {
        return Err(ArgError::Usage("--force needs --write".into()));
    }
    if a.format.is_some() && !a.once {
        return Err(ArgError::Usage("--csv and --json need --once".into()));
    }
    if a.replay.is_some() && !cfg!(feature = "replay") {
        return Err(ArgError::Usage("--replay needs a build with the replay feature".into()));
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Result<Args, ArgError> {
        parse(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn no_arguments_is_the_default() {
        assert_eq!(p(&[]).unwrap(), Args::default());
    }

    #[test]
    fn interval_is_positional_or_a_flag() {
        assert_eq!(p(&["250"]).unwrap().interval_ms, Some(250));
        assert_eq!(p(&["-i", "500"]).unwrap().interval_ms, Some(500));
        assert_eq!(p(&["--interval=700"]).unwrap().interval_ms, Some(700));
        assert_eq!(p(&["500", "-i", "500"]).unwrap().interval_ms, Some(500));
        assert!(matches!(p(&["500", "-i", "600"]), Err(ArgError::Usage(_))));
        assert!(matches!(p(&["99"]), Err(ArgError::Usage(_))));
        assert!(matches!(p(&["500", "600"]), Err(ArgError::Usage(_))));
    }

    #[test]
    fn help_and_version_are_distinct() {
        assert_eq!(p(&["-h"]), Err(ArgError::Help));
        assert_eq!(p(&["--version"]), Err(ArgError::Version));
    }

    #[test]
    fn gpu_lists_take_numbers_and_bus_ids() {
        let a = p(&["--gpu", "1,3,0000:01:00.0"]).unwrap();
        assert_eq!(
            a.gpu.unwrap(),
            vec![
                GpuSel::Number(1),
                GpuSel::Number(3),
                GpuSel::Bus(PciBus::parse("0000:01:00.0").unwrap())
            ]
        );
        assert!(matches!(p(&["--gpu", "0"]), Err(ArgError::Usage(_))));
        assert!(matches!(p(&["--gpu", "x"]), Err(ArgError::Usage(_))));
        assert!(matches!(p(&["--gpu"]), Err(ArgError::Usage(_))));
    }

    #[test]
    fn mode_flags_are_exclusive_and_dependent() {
        assert!(p(&["--list", "--probe"]).is_ok());
        assert!(matches!(p(&["--probe"]), Err(ArgError::Usage(_))));
        assert!(matches!(p(&["--list", "--once"]), Err(ArgError::Usage(_))));
        assert!(p(&["--detect", "--write", "--force"]).is_ok());
        assert!(matches!(p(&["--write"]), Err(ArgError::Usage(_))));
        assert!(matches!(p(&["--detect", "--force"]), Err(ArgError::Usage(_))));
        assert_eq!(p(&["--once", "--json"]).unwrap().format, Some(Format::Json));
        assert!(matches!(p(&["--json"]), Err(ArgError::Usage(_))));
    }

    #[test]
    fn unknown_options_and_vendors_are_rejected() {
        assert!(matches!(p(&["--verbose"]), Err(ArgError::Usage(_))));
        assert!(matches!(p(&["--vendor", "intel"]), Err(ArgError::Usage(_))));
        assert_eq!(p(&["--vendor", "amd"]).unwrap().vendor, Some(Vendor::Amd));
    }
}
