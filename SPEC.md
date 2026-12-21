# xgtop specification, v0.1.0

Status: revision 3, accepted. Implementation on the v0.1.0 branch.

## 1. Scope

| Item | v0.1.0 | Later |
|---|---|---|
| Purpose | Terminal dashboard for GPUs on a single host, in the style of citop | |
| Vendors | NVIDIA through NVML | AMD through amdsmi, then Intel, Apple |
| OS | Linux 5.3 or newer, glibc 2.28 or newer, x86_64 and aarch64 | |
| Hosts | Local host only | Remote host, still one host per instance |
| GPUs | 1 to 6 per instance, mixed vendor and model, numbered 1 to 6 | |
| First target | GTX 1080 Ti, Pascal GP102, NVIDIA driver 580, on `ultradian-server` | |
| Language | Rust, edition 2024, ratatui with the crossterm backend | |
| Privilege | Runs as an unprivileged user | |
| Output | TUI, plus one-shot CSV or JSON on stdout | Continuous headless exporter |
| Host context | One line: load, PSI, RAM, disk I/O | |
| Actions | Kill own process, clock up, down and restore per GPU | |
| Delivery | Release candidates `v0.1.0-rc.N` from the PR branch, then one PR to `main` tagged `v0.1.0` | |

Out of scope for v0.1.0: AMD backend code, MIG, NVLink, vGPU, history graphs, logging to file, network access of any kind, Prometheus exporter, Windows, macOS.

## 2. Reference: citop parity

xgtop inherits these properties from `github.com/convergentist/citop`:

| citop property | xgtop rule |
|---|---|
| Single binary, `opt-level = "z"`, fat LTO, 1 codegen unit, `panic = "abort"`, stripped | Same release profile, for both binaries |
| Bordered panels, title right-aligned, DarkGray borders, Gray keys | Same styles, same `meter` and `kv` row shapes |
| Meter `label [bar] NN%  detail`, Green under 60, Yellow 60 to 84, Red 85 and up | Same thresholds |
| Missing value renders `--`, never an error | Same, for every metric |
| Fits 80x24, header collapses below 26 rows, key hints at 26 rows and up | Same, row budgets in §10.2 |
| Positional `interval_ms`, minimum 100, default 1000 | Same, plus `-i/--interval` |
| `q`, `Esc`, `Ctrl-C` quit, `r` refresh now | Same, with a restore prompt when this session changed clocks |
| Exit 2 when stdin or stdout is not a terminal | Same for the TUI. `--list`, `--detect`, `--once`, `--restore` need no terminal |
| Signal handlers restore the terminal on TERM, HUP, INT, QUIT | Same, after restoring changed clocks, §9.2 |
| Single thread | Deviation: one UI thread and one sampler thread, §3.1, because NVML calls block |
| Redraw only when dirty | Same |
| Per-metric sampling cadence | Same idea, §5 |
| Files opened once, re-read with `pread` | Same for `/proc` and `/sys` |
| Host parsers for load, PSI, meminfo, diskstats | Reused from citop, Apache-2.0 |
| No network, no writes | No network. xgtop writes only the config on `--detect --write`. The helper writes `/run/xgtop/` |
| No child processes | One exception: `xgtop-helper`, only on a clock key, `--list --probe` or `--restore` |
| Parsers take byte slices, tested on fixtures | Same. NVML behind a trait with fake and replay backends |
| Binary size guard in CI | Same, for both binaries, §11 |
| Release by tag, SHA-256 files, SLSA attestation, `install.sh` | Same, §11 |
| README "Verifying what it does" | Same, strace checks adjusted for NVML and the helper, §13 |

## 3. Architecture

```
xgtop
├── main        args, terminal setup, signal handlers, self-pipe, UI loop
├── app         App state, focus, GPU cursor, process selection, modals
├── sampler     sampler thread, schedule, snapshots, helper calls
├── config      TOML load, validation, merge with detection, --detect output
├── detect      backend enumeration, PCI identity, arch, sysfs driver check
├── backend     traits GpuBackend and GpuDevice, shared types
│   ├── nvml    nvml-wrapper implementation
│   ├── fake    deterministic fixtures, tests only
│   └── replay  JSON Lines from --once --json, feature replay
├── caps        capability map per vendor and arch
├── host        load, PSI, RAM, disk I/O, from citop
├── procs       per-GPU process rows, /proc owner, CPU %, RSS, kill
├── clock       ladder, strategy, helper client, baseline state
├── output      --once CSV and JSON writers
├── ui          layouts, panels, modals, footer
└── fmt         units, bars, truncation

xgtop-helper    separate package and setuid binary, §9.3
```

### 3.1 Threads

| Thread | Owns | Never does |
|---|---|---|
| UI | terminal, crossterm events, App state, kill through pidfd | call NVML, spawn or wait on the helper |
| Sampler | NVML handle, every `GpuDevice`, host sources, helper calls | touch the terminal |

- The sampler runs on its own `interval_ms` schedule. Each round builds one owned `Snapshot`, sends it over `std::sync::mpsc`, then writes one byte to a self-pipe.
- The UI thread blocks in `poll(2)` on the terminal fd and the self-pipe. On wake it drains crossterm events with zero-timeout polls and the snapshot channel with `try_recv`, keeping the newest snapshot. `SIGWINCH` interrupts `poll(2)` and is drained the same way. No periodic wake-ups beyond one per snapshot and one per input.
- Commands from UI to sampler go over a second channel: `Refresh`, `Probe(bus)`, `Clock(bus, step)`, `Restore(bus)`, `Shutdown`.
- A helper call blocks only the sampler. The `ctl` row shows `applying` until the result arrives in the next snapshot.
- A GPU whose newest sample is older than 2 intervals shows `stale` in its panel title.

### 3.2 Backend trait

```rust
pub trait GpuBackend: Send + Sync {
    fn vendor(&self) -> Vendor;
    fn version(&self) -> BackendVersion;
    fn devices(&self) -> Result<Vec<DeviceIdentity>, BackendError>;
    fn open(&self, id: &DeviceIdentity) -> Result<Box<dyn GpuDevice>, BackendError>;
}

pub trait GpuDevice: Send {
    fn identity(&self) -> &DeviceIdentity;
    fn capabilities(&self) -> &Capabilities;
    fn sample(&mut self, set: MetricSet, out: &mut Sample) -> Result<(), BackendError>;
    fn processes(&mut self, out: &mut Vec<GpuProcess>) -> Result<(), BackendError>;
    fn events(&mut self, out: &mut Vec<GpuEvent>) -> Result<(), BackendError>;
    fn clock_state(&mut self) -> Result<Option<ClockState>, BackendError>;
}

pub enum Vendor {
    Nvidia,
    Amd,
}

pub enum BackendError {
    NotSupported,
    NoPermission,
    GpuLost,
    LibraryUnavailable(String),
    Transient(String),
}
```

- NVML ownership: `static NVML: OnceLock<Nvml>` is set once, so every handle is `Device<'static>` and fits `Box<dyn GpuDevice>`. `Nvml` and `Device` are `Send + Sync` in nvml-wrapper 0.13 (`lib.rs:219`, `device.rs:81-84`).
- `DeviceIdentity`: vendor, PCI bus id `DDDD:BB:DD.F`, PCI vendor:device id, subsystem id, UUID, name, arch, display number 1 to 6.
- Per-field rule: a field that fails in a round is `None` in `Sample`, and `sample` still returns `Ok`. `Err` means the whole device failed.
- `NotSupported` from the start-up probe removes that field for the session.
- `Err(GpuLost)` marks the panel `lost` and stops sampling it. `Err(LibraryUnavailable)` marks every panel of that backend `backend unavailable`. No in-process re-initialisation: restart xgtop after recovery.
- Backends are cargo features: `nvml` default on, `amdsmi` reserved and empty, `replay` off in releases. The AMD backend later fills the same traits with no UI or config change.

### 3.3 Dependencies

| Crate | Use | Note |
|---|---|---|
| `ratatui` | TUI | `default-features = false`, `features = ["crossterm"]`, as citop |
| `libc` | termios, signals, `poll`, `pipe2`, `syscall`, `getuid` | as citop |
| `nvml-wrapper` | NVML | 0.13.x, loads `libnvidia-ml.so.1` with `dlopen` at runtime |
| `toml` + `serde` | config | only deviation from citop's no-serialization rule, limited to config |
| `serde_json` | replay backend | only with feature `replay`, never in a release binary |

- `pidfd_open` and `pidfd_send_signal` go through `libc::syscall(libc::SYS_pidfd_open, ...)` and `libc::syscall(libc::SYS_pidfd_send_signal, ...)`. The glibc wrappers exist only from `GLIBC_2.36`, above the 2.28 floor.
- `--once` CSV and JSON are written by hand in `output`.
- No async runtime, no HTTP, no TLS, no logging framework.

## 4. Metrics

Top 10 metric groups per GPU. The key is used in config `metrics = [...]`, in `--once` output and in the UI.

| # | Key | Shown as | NVML source | GTX 1080 Ti |
|---|---|---|---|---|
| 1 | `util` | GPU busy %, encoder %, decoder % | `utilization_rates().gpu`, `encoder_utilization`, `decoder_utilization` | yes |
| 2 | `vram` | used / total, % | `memory_info` | yes, 11 GiB |
| 3 | `mem_busy` | memory controller busy % | `utilization_rates().memory` | yes |
| 4 | `power` | draw / limit W, %, energy since start | `power_usage`, `power_management_limit`, `total_energy_consumption` | draw and limit yes. Energy is Volta+, shown `--` |
| 5 | `temp` | GPU C, slowdown and shutdown thresholds | `temperature(Gpu)`, `temperature_threshold` | GPU edge only. No hotspot, no memory temp |
| 6 | `clocks` | graphics, SM, memory MHz, current / max, P-state | `clock_info`, `max_clock_info`, `performance_state` | yes |
| 7 | `fan` | % per fan, RPM where available | `num_fans`, `fan_speed`, `fan_speed_rpm` | % yes, RPM probed |
| 8 | `procs` | PID, user, type C/G, VRAM, SM %, CPU %, RSS, command | `running_compute_processes`, `running_graphics_processes`, `process_utilization_stats`, `/proc/<pid>/stat`, `/proc/<pid>/statm` | yes |
| 9 | `pcie` | link gen x width current / max, RX and TX MB/s, replay counter | `current_pcie_link_gen/width`, `max_pcie_link_gen/width`, `pcie_throughput`, `pcie_replay_counter` | Gen3 x16, throughput yes |
| 10 | `throttle` | active reasons, violation ms per interval, last critical Xid, ECC | `current_throttle_reasons`, `supported_throttle_reasons`, `violation_status`, `register_events(CRITICAL_XID_ERROR)`, `total_ecc_errors` | reasons yes. Violation and Xid probed. ECC `--` |

Control row `ctl`, not a metric group: clock strategy, power limit, VF offset (`gpc_clock_vf_offset`), persistence mode (`is_in_persistent_mode`), `*` when a baseline file exists.

Rules:

- `mem_busy` is the share of the sample period during which device memory was read or written. No bandwidth figure is derived from it.
- `pcie` RX and TX are each one 20 ms NVML window (`device.rs:3090`). The UI labels them `(20 ms)`. `--once` names them `pcie_rx_mbs_20ms` and `pcie_tx_mbs_20ms`.
- `procs` SM %: the sampler keeps `last_seen_timestamp` per GPU and passes it to `process_utilization_stats`. A PID listed by the running-process calls but absent from the utilization samples is 0 % for that window. `--` only before the first window.
- `procs` CPU % is the `utime + stime` delta over the interval, 100 % per core. RSS is `statm` resident pages times page size.
- `throttle` reason names: `idle`, `app-clk`, `sw-power`, `hw-slow`, `sync-boost`, `sw-thermal`, `hw-thermal`, `hw-power-brake`, `display-clk`. `none` when the set is empty.
- Violation: deltas of `violation_status(Power)` and `violation_status(SyncBoost)` per interval, in ms, so a throttle shorter than one interval still shows. NVML does not report thermal violation time.
- Xid: one `EventSet` per GPU for `CRITICAL_XID_ERROR`, drained with `wait(0)` every round. The last code and its age show in the throttle row and as a status line. `NotSupported` renders `xid --`.
- Process user and command come from `/proc/<pid>/status` and `/proc/<pid>/cmdline`.
- PID namespace: when the inode of `/proc/self/ns/pid` is not 4026531836, the initial namespace, process rows show NVML's PID with user and command `?`, and kill is disabled.

Host line, when `[general] host = true`: load 1, 5, 15; PSI `some avg10` for cpu, memory, io; RAM used % as `MemTotal - MemAvailable`; utilisation of the busiest block device. Parsers from citop `cpu.rs`, `psi.rs`, `mem.rs`.

Header: hostname, OS, kernel, arch, driver version (`sys_driver_version`), NVML version (`sys_nvml_version`), CUDA driver version, GPU count.

## 5. Sampling and budget

Interval = `interval_ms`, default 1000 ms.

| Data | Cadence |
|---|---|
| util, mem_busy, power, clocks, temp, throttle reasons, violation, Xid drain | every interval |
| vram, processes, process SM %, process CPU % and RSS | every interval |
| pcie throughput | every second interval, at least 500 ms apart |
| fan, P-state, power limit, VF offset, persistence mode | every second interval |
| ECC, replay counter, thresholds | every tenth interval |
| host RAM, disk I/O | every interval |
| host load, PSI | every second interval |
| identity, max clocks, link max, capabilities | once at start |

- One NVML handle per process, kept for the session.
- A PCIe round for 6 GPUs costs about 240 ms of sampler time and no UI time.

Budget targets, revised after the first measurement:

| Case | CPU, both threads | RSS |
|---|---|---|
| 1 GPU, 1 Hz, idle, `ultradian-server` | under 1.5 % of one core | under 20 MB |
| 6 GPUs, 1 Hz, replay backend in CI | under 3 % of one core | under 25 MB |

The replay case measures xgtop's own cost, not NVML's. Method: `scripts/budget.sh`, citop's `/proc/<pid>/stat` `utime + stime` over 60 s, plus `VmRSS` from `/proc/<pid>/status`. Results go in README.

## 6. Configuration

### 6.1 Modes

| Mode | Trigger | Behavior |
|---|---|---|
| `auto` | default, no config file, or `--auto` | Enumerate every compiled backend at launch. Identify each GPU by PCI bus id. Resolve vendor, model, arch, capabilities. Take up to 6 in PCI bus order |
| `manual` | `mode = "manual"` in config | Use only `[[gpu]]` entries, in file order. A listed PCI bus that is absent is an error at start, exit 1, unless `optional = true` on that entry |

- Display numbers 1 to 6 follow PCI bus order in `auto` and file order in `manual`.
- More than 6 GPUs in `auto`: start with the first 6, show a warning line, `--gpu` selects others.
- In `manual`, a missing vendor library disables only the panels of that vendor, shown `backend unavailable`.
- Config wins over detection for display fields (`name`, `metrics`). Identity fields (`vendor`, `pci_bus`) must match hardware or the entry is rejected.

### 6.2 File

Path: `$XDG_CONFIG_HOME/xgtop/config.toml`, else `~/.config/xgtop/config.toml`. Overridden by `--config`.

```toml
[general]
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
```

Validation, all at load. Errors name the file, line and key:

| Key | Rule |
|---|---|
| `mode` | `auto` or `manual` |
| `interval_ms` | integer, 100 or more |
| `max_gpus` | 1 to 6 |
| `layout` | `auto`, `stack`, `line` |
| `host` | boolean |
| `[[gpu]]` count | 1 to 6 in `manual`, 0 to 6 in `auto` where entries act as overrides |
| `pci_bus` | `DDDD:BB:DD.F` hex, unique, normalised to lower case |
| `vendor` | `nvidia` or `amd` |
| `arch` | known value for the vendor, §7, or `auto` |
| `backend` | `nvml` for nvidia, `amdsmi` for amd |
| `metrics` | subset of the 10 keys, order sets row order |
| `kill_signal` | `TERM` or `KILL`, used by `k` |

Unknown keys are errors. Clock limits are never in the user config, §9.3.

### 6.3 Detect

`xgtop --detect` prints the auto result as a valid `manual` config to stdout. `--detect --write` writes it to the config path and refuses to overwrite without `--force`.

## 7. Capability map and driver check

Static table keyed by vendor and arch, overridden by runtime probes.

| Arch key | PCI families | Notes for v0.1.0 |
|---|---|---|
| `maxwell` | GM1xx, GM2xx | listed, untested |
| `pascal` | GP10x | first target. No ECC on GeForce, no hotspot or memory temp, no MIG, no NVLink on GeForce, no locked or application clocks on GeForce, no energy counter |
| `volta` | GV100 | listed, untested |
| `turing` | TU1xx | listed, untested |
| `ampere` | GA10x | listed, untested |
| `ada` | AD10x | listed, untested |
| `hopper` | GH100 | listed, untested |
| `blackwell` | GB10x, GB20x | listed, untested |
| `rdna2`, `rdna3`, `cdna2`, `cdna3` | AMD | reserved for the amdsmi backend |

- Arch comes from `Device::architecture()`, with the PCI device id as fallback.
- Getter probe, at start, unprivileged: each getter is called once. `NotSupported` disables it. `--list` and `--detect` print the result.
- Setter probe: `xgtop-helper probe <bus>`, §9.3, runs on the first clock key of the session for that GPU, or for every GPU with `xgtop --list --probe`. Until then `ctl` shows `unprobed`.
- Driver check: every PCI function in `/sys/bus/pci/devices` with vendor `0x10de` and class `0x03xxxx` that NVML does not enumerate is reported by `--list` and as a header warning, with the loaded driver version from `/sys/module/nvidia/version`: `0000:01:00.0 10de:1b06 not handled by driver 590.xx; Maxwell, Pascal and Volta need branch 580`.

Driver note: NVIDIA's 580 branch is the last with Pascal support, and Pascal needs the proprietary kernel modules. `ultradian-server` stays on 580.x, §14.

## 8. CLI and headless output

```
xgtop [interval_ms] [options]
```

| Flag | Effect |
|---|---|
| `interval_ms` | positional refresh, minimum 100, default 1000 |
| `-i, --interval <ms>` | same as positional, error if both are given and differ |
| `-c, --config <path>` | config file |
| `--auto` | force auto mode, ignore `[[gpu]]` identity entries |
| `-g, --gpu <list>` | select by display number or PCI bus: `1,3` or `0000:01:00.0` |
| `--vendor <v>` | restrict to `nvidia` or `amd` |
| `-l, --list` | print detected GPUs, identity, capabilities, driver check, exit |
| `--probe` | with `--list`, also run the helper setter probe per GPU |
| `--detect` | print manual config, exit |
| `--write`, `--force` | with `--detect` |
| `--once` | sample twice, one interval apart, print the second sample, exit |
| `--csv`, `--json` | `--once` format, CSV by default |
| `--restore` | run `xgtop-helper restore` for every GPU with a baseline file, exit |
| `--no-actions` | start with kill and clock disabled |
| `-h, --help` | usage |
| `-V, --version` | `xgtop <ver> <arch> <os>`, plus backend versions found |

`--once --csv`: one header row, then one row per GPU. Empty field for a missing value. `ts` is RFC 3339 UTC. `throttle` joins reason names with `+`.

```
ts,gpu,pci_bus,name,util_pct,enc_pct,dec_pct,vram_used_mib,vram_total_mib,mem_busy_pct,power_w,power_limit_w,temp_c,gr_mhz,sm_mhz,mem_mhz,pstate,fan_pct,pcie_gen,pcie_width,pcie_rx_mbs_20ms,pcie_tx_mbs_20ms,throttle,viol_power_ms,viol_sync_ms,xid_last
```

`--once --json`: JSON Lines. First line `{"kind":"host",...}` with the host fields. Then one line per GPU, `{"kind":"gpu",...}`, with the CSV keys, `null` for missing, and a `procs` array of `pid`, `user`, `uid`, `type`, `vram_mib`, `sm_pct`, `cpu_pct`, `rss_mib`, `command`. GPU lines add `vendor`, `arch`, `state` (`ok`, `lost`, `unavailable`) and the slow fields: `temp_slow_c`, `temp_shut_c`, `gr_max_mhz`, `sm_max_mhz`, `mem_max_mhz`, `pcie_max_gen`, `pcie_max_width`, `pcie_replay`, `power_default_w`, `power_min_w`, `power_max_w`, `energy_j`, `fan_rpm`, `vf_offset_mhz`, `persistence`, `ecc_uncorrected`. The replay backend reads this format.

Exit codes: 0 ok, 1 runtime or config error, 2 usage error or no terminal for the TUI, 3 no GPU found.

## 9. Actions

### 9.1 Kill process

- Target: the selected row in the process table of the focused GPU.
- Disabled, with the reason in the status line, when xgtop's real or effective UID is 0, when it runs outside the initial PID namespace, when `[actions] kill = false`, or when `pidfd_open` returns `ENOSYS` (Linux before 5.3).
- Sequence on `k`:
  1. `pidfd_open(pid, 0)` by raw syscall.
  2. Read `/proc/<pid>/status`. Require the real `Uid` to equal xgtop's real UID.
  3. `pidfd_send_signal(pidfd, 0, NULL, 0)`. Success proves the process read in step 2 is the one the pidfd holds. `ESRCH` reports `gone`.
  4. Modal: `kill <pid> <command> on gpu<N> with SIG<sig>? y/n`.
  5. On `y`: `pidfd_send_signal(pidfd, sig, NULL, 0)`.
- Rows of other users render dim. `k` on them reports `denied: not your process`.
- `k` uses `kill_signal`, `K` always uses `SIGKILL`.
- Result line: `sent`, `gone`, `denied`, `failed: <errno>`.

### 9.2 Clock up, down, restore

Keys, identical for every GPU, acting on the focused GPU:

| Key | Effect |
|---|---|
| `+` | one step up |
| `-` | one step down |
| `=` | restore the baseline |

Flow:

1. The first clock key of the session for a GPU runs `probe`. Strategy and limits come from its answer.
2. The modal names the GPU and both values: `gpu1 GTX 1080 Ti 0000:01:00.0  power 250 -> 263 W  offset +0 -> +0 MHz  y/n`. With persistence mode off it adds `persist off: may revert when the driver unloads`.
3. On `y`, the sampler runs the helper. The result shows in the status line and the `ctl` row.

Strategy, from `probe`, first match wins:

| Strategy | Requires | Step up | Step down |
|---|---|---|---|
| `locked` | Volta or newer, `allow_locked = true` in `helper.toml`, locked graphics clocks writable | raise max locked graphics clock one bin | lower it one bin |
| `offset+power` | VF offset and power limit writable | ladder below | ladder below |
| `power` | power limit writable | +5 % of default, up to `power_max_w` | −5 % of default, down to `power_min_w` |
| `none` | nothing writable | `clock control unsupported` | `clock control unsupported` |

`offset+power` ladder:

- Up: offset below 0, then +15 MHz toward 0. Else power below `power_max_w`, then +5 % of default. Else offset below `offset_max_mhz`, then +15 MHz.
- Down: offset above 0, then −15 MHz toward 0. Else power above `power_min_w`, then −5 % of default. Else offset above `offset_min_mhz`, then −15 MHz.

GTX 1080 Ti: `offset+power` when the probe shows the VF offset writable, else `power`. With the default `offset_max_mhz = 0`, `+` only raises the power limit until an admin raises the cap.

Safety rules, enforced by the helper:

| Rule | Behavior |
|---|---|
| Other users' work | refuse any set on a GPU with a compute or graphics process owned by another UID. Graphics processes of UID 0 and of UIDs in `allow_uids` do not block |
| Thermal | refuse a step up while `sw-thermal` or `hw-thermal` is active, or within 5 C of the slowdown threshold |
| Limits | clamp to `/etc/xgtop/helper.toml` and to `power_management_limit_constraints` |
| Baseline | before the first set on a GPU since boot, save its power limit and offset to `/run/xgtop/<bus>.baseline`. `restore` sets those values and deletes the file, so a limit set by an admin before the first change survives |

Restore on exit:

- `q`, `Ctrl-C`, or `Esc` at top level, after this session changed clocks: modal `restore clocks on N GPUs? y restore and quit, k keep and quit, n stay`.
- TERM, HUP, INT, QUIT: the handler sets a flag and writes to the self-pipe. The UI thread restores every GPU this session changed, within 5 s, resets the terminal, and exits with `128 + signal`. A second signal exits at once, citop style.
- After a crash or `kill -9`, changes stay until `xgtop --restore` or reboot. At start, any `/run/xgtop/*.baseline` sets `*` in `ctl` and the header warns `clock changes active`.
- `/run` is tmpfs, and NVML power limits do not survive a reboot or driver unload (`device.rs:5610`), so baselines and changes end together.

### 9.3 Helper `xgtop-helper`

| Item | Rule |
|---|---|
| Package | separate workspace package, no TUI, config or serde crates |
| Install | `/usr/libexec/xgtop/xgtop-helper`, owner `root:xgtop`, mode `4750`. Only members of group `xgtop` can run it |
| Discovery | xgtop looks only at that path and `/usr/local/libexec/xgtop/xgtop-helper`, never `PATH` |
| Commands | `probe <bus>`, `power <bus> <mW>`, `offset <bus> <MHz>`, `locked <bus> <min> <max>`, `restore <bus>`. One shot, no daemon, no stdin |
| Start-up, in order, before `Nvml::init` | read `std::env::args_os`, reject non-ASCII or over 32 bytes per argument; make sure fds 0 to 2 are open, else open `/dev/null`; close fds 3 and up; `clearenv()`; `umask(0o077)`; unblock all signals and reset handlers to default; `openlog("xgtop-helper", LOG_PID, LOG_AUTHPRIV)` |
| syslog | the fixed ident also avoids the CVE-2023-6246 path in glibc `__vsyslog_internal` |
| Library | `libnvidia-ml.so.1` by name. Secure-execution mode makes the loader ignore `LD_*` |
| Device | addressed by PCI bus through `device_by_pci_bus_id`, unknown bus rejected |
| Config | `/etc/xgtop/helper.toml`, read only when owned by root and not group or world writable, else defaults. Flat `key = value` lines, hand-written parser |
| Defaults | `offset_max_mhz = 0`, `offset_min_mhz = -200`, `power_max_w` and `power_min_w` from NVML constraints, `allow_uids = []`, `allow_locked = false`. The locked-clock probe resets locked clocks, so it runs only with `allow_locked = true` and reports `locked=not_probed` otherwise |
| `probe` | for each control: read the current value, write the same value back, record `ok`, `not_supported` or `no_permission`. Prints strategy, limits and caps |
| Audit | an `intent` line before each set and a `result` line after: caller UID, bus, action, old and new value. A caller that kills the helper mid-call still leaves `intent` |
| Baseline files | `/run/xgtop/` mode `0755`, files `0644` via `fchmod`, written to a temporary name and renamed |
| Output | one line on stdout, `ok key=value ...` or `err <code> <text>`, exit 0 or 1 |

Without the helper installed, clock keys show `helper not installed`. The rest of xgtop is unaffected.

## 10. UI

### 10.1 Views

| View | Entered by | Content |
|---|---|---|
| Overview | default with 2 or more GPUs, `o`, `Tab` | one panel or line per GPU, cursor on the focused GPU |
| Focus | default with 1 GPU, `1` to `6`, `Enter`, `Tab` | one GPU: metric rows, `ctl` row, process table |
| Help | `?` | key list overlay |

GPUs are numbered 1 to 6 everywhere: panel titles `gpu1`, keys `1` to `6`, `--gpu 1,3`, the `gpu` column of `--once`. Internal indices are never shown.

### 10.2 Row budgets

| Height | Header | Hint row |
|---|---|---|
| under 26 rows | 2 lines: title, host | none |
| 26 rows and up | 3 lines: title, OS and versions, host | 1 line |

- Focus view: GPU panel 12 rows, 10 content rows plus borders. The process panel takes the rest: 10 rows, the column header and 7 processes, at 80x24 and at 80x26.
- Inner width at 80 columns is 76. Meter rows use a 30-cell bar and at most 27 columns of detail.

Overview layout for `layout = "auto"`:

1. `columns = min(n, clamp(floor(width / 53), 1, 3))`, `rows = ceil(n / columns)`.
2. Panels when `header + rows × 5 + hint ≤ height`. Panels stretch to fill the width.
3. Else one line per GPU, at most 76 columns.

`layout = "stack"` forces one column and falls back to lines. `layout = "line"` always uses lines.

| Terminal | 2 GPUs | 3 to 4 GPUs | 5 to 6 GPUs |
|---|---|---|---|
| 80x24, 80x26 | stacked panels | stacked panels | one line each |
| 120x40 | 2 columns | 2×2 | 2 columns, 3 rows |
| 160x50 and wider | 2 columns | 3 columns | 3×2 |

### 10.3 Focus view, 80x26, GTX 1080 Ti

```
  xgtop  ultradian-server  driver 580.95.05  cuda 13.0  gpus 1
  Ubuntu 24.04.3 LTS 6.8.0-90-generic x86_64  nvml 12.580.95.05
  load 0.95 0.34 0.18  psi cpu 0.00 mem 0.00 io 2.79  ram 13%  disk-io 4%
┌──────────────────────────────────────── gpu1 GTX 1080 Ti 0000:01:00.0 pascal ┐
│ util      [██████████████████░░░░░░░░░░░░]  61%  enc 0%  dec 0%              │
│ vram      [███████░░░░░░░░░░░░░░░░░░░░░░░]  24%  2.6 / 11.0 GiB              │
│ mem-busy  [█████░░░░░░░░░░░░░░░░░░░░░░░░░]  17%  time reading/writing        │
│ power     [████████████████░░░░░░░░░░░░░░]  54%  136 / 250 W                 │
│ temp      [████████████████████░░░░░░░░░░]  67%  61 C  slow 91  shut 96      │
│ fan       [███████████░░░░░░░░░░░░░░░░░░░]  38%  RPM --                      │
│ clocks    gr 1683/1911  sm 1683/1911  mem 5505/5505 MHz  P2                  │
│ pcie      gen3 x16 of gen3 x16  rx 412 tx 37 MB/s (20 ms)  replay 0          │
│ throttle  none  viol pwr 0 ms  sync 0 ms  xid --  ecc --                     │
│ ctl       offset+power  pl 250 W  off +0 MHz  persist on                     │
└──────────────────────────────────────────────────────────────────────────────┘
┌─────────────────────────────────────────────────── processes gpu1  sort vram ┐
│     PID USER     T  VRAM   SM   CPU   RSS  COMMAND                           │
│ > 41123 dev      C  2.4G  58%  102%  3.1G  python train.py --epochs 40       │
│    1711 root     G  112M   0%    1%   88M  /usr/lib/xorg/Xorg                │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
└──────────────────────────────────────────────────────────────────────────────┘
  q quit  1-6 gpu  tab view  k kill  +/- clock  = reset  ? help
```

Temperature bar: current over the slowdown threshold. Row order: meter rows in `metrics` order, then the text rows `clocks`, `pcie`, `throttle`, then `ctl`.

### 10.4 Overview panel, 53 columns, focused

```
┌────────────────── > gpu2 GTX 1080 Ti 0000:02:00.0 ┐
│ util [███████░░░░░]  61%  vram [█░░░░░░░]  24%    │
│ power 136/250 W  temp 61 C  fan 38%  gr 1683      │
│ pcie gen3 x16  rx 412 tx 37 MB/s  thr none  P2    │
└───────────────────────────────────────────────────┘
```

The focused panel has `>` in its title and a Cyan border.

### 10.5 Overview lines

```
  > gpu1 GTX 1080 Ti     61%  vram 24%  136/250 W  61 C  fan 38%  none
    gpu2 GTX 1080 Ti      0%  vram  1%   11/250 W  34 C  fan 23%  idle
    gpu3 RX 7900 XTX     --   backend unavailable
```

### 10.6 Hint row

| Width | Hints |
|---|---|
| under 96 columns | `q quit  1-6 gpu  tab view  k kill  +/- clock  = reset  ? help` |
| 96 columns and up | `q quit  r refresh  1-6 gpu  tab view  ↑↓ select  s sort  k kill  +/- clock  = reset  ? help` |

### 10.7 Keys

| Key | Action |
|---|---|
| `q`, `Ctrl-C` | quit, with the restore modal when this session changed clocks |
| `Esc` | close a modal or help. At top level, same as `q` |
| `r` | refresh now |
| `1` to `6` | focus GPU N |
| `Tab` | toggle overview and focus |
| `o` | overview |
| `←` `→` `↑` `↓`, `Enter` | overview: move the GPU cursor, focus it |
| `↑` `↓` `PgUp` `PgDn` `Home` `End` | focus: process selection |
| `s` | cycle process sort: VRAM, SM, CPU, PID |
| `k`, `K` | kill selected with `kill_signal`, with `SIGKILL` |
| `+`, `-`, `=` | clock up, down, restore on the focused GPU |
| `?` | help |

Modal rule, for every modal: `y` confirms, `n` or `Esc` cancels, all other keys are ignored. The quit modal adds `k` for keep and quit.

## 11. Build and distribution

| Item | Rule |
|---|---|
| Workspace | packages `xgtop` and `xgtop-helper` |
| Targets | `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` |
| Linking | all Rust code static, glibc dynamic, floor 2.28 via `cargo zigbuild --target <t>.2.28`. NVML by `dlopen` at runtime |
| Runtime deps | Linux 5.3 or newer, glibc 2.28 or newer, NVIDIA driver with `libnvidia-ml.so.1` |
| `ci.yml`, every PR and push to `main` | fmt; clippy `-D warnings`; tests with the fake and replay backends on GitHub-hosted `ubuntu-24.04` and `ubuntu-24.04-arm`; `cargo zigbuild --release` for both targets at `.2.28`; GLIBC check: the highest `GLIBC_` version in `readelf -W -V` is 2.28 or lower for both binaries; `cargo deb` for both targets; `install.sh` against the built files in `almalinux:8`, glibc 2.28, and the `.deb` in `ubuntu:22.04`; the 6-GPU replay budget; `--help` and `--version` smoke on both targets; size guard on both stripped binaries, limits set from the first build plus 10 % |
| `release.yml`, on `v*` tags | the `ci.yml` checks, then SHA-256 per file, `SHA256SUMS`, SLSA attestation, GitHub release with `xgtop-<target>`, `xgtop-helper-<target>` and a `.deb` per arch. `-rc.N` tags publish as pre-releases |
| `install.sh` | as citop: arch detect, checksum, `xgtop` to `~/.local/bin`. Overrides `XGTOP_REPO`, `XGTOP_TAG`, `XGTOP_PREFIX`, `XGTOP_BASE`; `XGTOP_BASE=file://...` is how CI tests it. `--with-helper` with sudo installs the helper to `/usr/local/libexec/xgtop/`, creates group `xgtop`, adds the caller and writes the default `/etc/xgtop/helper.toml` |
| `.deb` | both binaries. postinst creates group `xgtop` and sets `root:xgtop 4750` on the helper. `helper.toml` is a conffile |
| Homebrew | tap `aetelierxyz/homebrew-tap`, Linux formula, `xgtop` only. Helper steps printed as a caveat |
| apt repository | after v0.1.0 |
| `cargo install` | `cargo install --git https://github.com/aetelierxyz/xgtop --locked xgtop`. The helper is not installed this way |

## 12. Testing

| Layer | How |
|---|---|
| Unit | config parse and validation, PCI bus parse, capability selection, clock ladder with negative offsets and caps, kill sequence against a spawned child, `--once` CSV and JSON, layout breakpoints, hint row widths, citop-style row budget tests |
| Fake backend | fixtures for 1, 2, 4, 6 GPUs, mixed vendor, a lost GPU, all-`None` samples, a foreign PID namespace |
| Replay backend | JSON Lines recorded on `ultradian-server` with `xgtop --once --json`, replayed for UI snapshots and the 6-GPU budget. 6-GPU fixtures reuse the recording with new bus ids, `scripts/fleet.sh N`. Until the hardware recording exists, `tests/replay/synthetic-1080ti.jsonl` stands in |
| UI snapshot | ratatui `TestBackend`, 1 to 6 GPUs at 80x24, 80x26, 120x40, 200x50 |
| Helper | argument parser, `helper.toml` parser, clamp, ladder, ownership and thermal rules behind a mock NVML trait. Setter tests `#[ignore]`, run on hardware with sudo |
| Hardware | manual, by the user over SSH from the Mac on `ultradian-server`: `cargo test -- --ignored`, then §13 |

Recording:

```sh
for i in $(seq 60); do xgtop --once --json; done > tests/replay/ultradian-1080ti.jsonl
```

## 13. Acceptance

Run on each `v0.1.0-rc.N` on `ultradian-server`. `v0.1.0` is tagged only after an rc passes every item.

1. `xgtop --list` shows each GTX 1080 Ti with bus id, `pascal`, its capabilities and a clean driver check. `xgtop --list --probe` shows the clock strategy.
2. `xgtop --detect` output loads back with `--config` in `manual` mode unchanged.
3. The TUI at 80x24 and 80x26 shows all 10 metric groups and the `ctl` row for one GPU, unsupported values as `--`, nothing clipped.
4. Under the same steady CUDA load each run, `xgtop --once --csv` and `nvidia-smi --query-gpu=utilization.gpu,memory.used,power.draw,temperature.gpu,clocks.gr,clocks.mem,fan.speed,pcie.link.gen.current,pcie.link.width.current --format=csv,noheader,nounits`, taken within 1 s, agree: util ±5 pp, VRAM ±64 MiB, power ±5 W, temp ±1 C, clocks ±15 MHz, fan ±2 pp, PCIe link exact.
5. A CUDA job owned by the user appears with VRAM, SM %, CPU % and RSS.
6. `k` then `y` ends that job. `k` on a root process is refused. Under `sudo`, kill is disabled.
7. With the helper, `+` and `-` change the power limit, confirmed by `nvidia-smi -q -d POWER`. The offset changes only after raising `offset_max_mhz`, confirmed by `nvidia-smi -q -d CLOCK`. `=` restores the baseline, including an admin limit set before the first change.
8. Quitting after a change prompts restore. Closing the SSH session restores. After `kill -9` of xgtop, the next start warns `clock changes active` and `xgtop --restore` restores.
9. With another user's CUDA job on the GPU, the helper refuses changes.
10. Without the helper, clock keys report `helper not installed` and nothing else changes.
11. `sudo strace -f -u <user> -o /tmp/xgtop.trace xgtop`: no `AF_INET`, `AF_INET6` or `AF_PACKET` sockets; `execve` only for xgtop and, after a clock key, `xgtop-helper`; `AF_UNIX` only for crossterm's resize `socketpair`, the helper's connection to `/dev/log` and any NVML connection to `nvidia-persistenced`.
12. `scripts/budget.sh` results meet §5 for 1 GPU on hardware and 6 GPUs with replay. Numbers recorded in README.
13. Replay snapshots for 2 to 6 GPUs match at every §10 size, `--gpu 2` selects one GPU, and a lost GPU renders `lost`.
14. The rc artifacts install and run through `install.sh`, the `.deb` and `cargo install ... xgtop`.

## 14. Operational notes

- xgtop keeps NVML open, which holds `/dev/nvidia*`. Quit it before `rmmod nvidia` or a driver upgrade.
- With persistence mode off, power limits revert when the driver unloads. Run `nvidia-persistenced` on `ultradian-server`.
- Pin the driver to 580 with `apt-mark hold` on the proprietary 580 packages. 590 and newer drop Pascal, and the open kernel modules never supported it.
- Clock changes and their baselines end at reboot.

## 15. Open items

| Item | Decision needed by |
|---|---|
| Whether GP102 accepts VF offset writes on driver 580 | first `xgtop --list --probe` on hardware |
| Whether violation time and critical Xid events work on GeForce Pascal | first hardware run |
| GPU count and bus ids on `ultradian-server` | first hardware run |
| Budget targets in §5 | first measurement |
| Homebrew tap repository | before release |
| License, Apache-2.0 as citop | before release |
