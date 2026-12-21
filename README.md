# xgtop

Terminal dashboard for the GPUs of one Linux host. NVIDIA through NVML today,
AMD through amdsmi later. Runs as your user. No network access. Optional setuid
helper for power limit and clock offset changes.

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

Fits 80x24, where the header drops the OS line and the key hints. With 2 to 6
GPUs it opens in the overview: one panel per GPU in up to 3 columns, or one line
per GPU when panels do not fit.

```
┌────────────────── > gpu2 GTX 1080 Ti 0000:02:00.0 ┐
│ util [███████░░░░░]  61%  vram [█░░░░░░░]  24%    │
│ power 136/250 W  temp 61 C  fan 38%  gr 1683      │
│ pcie gen3 x16  rx 412 tx 37 MB/s  thr none  P2    │
└───────────────────────────────────────────────────┘

  > gpu1 GTX 1080 Ti     61%  vram 24%  136/250 W  61 C  fan 38%  none
    gpu2 GTX 1080 Ti      0%  vram  1%   11/250 W  34 C  fan 23%  idle
```

## Budget

1 Hz refresh, 80x26, 60 s average, `scripts/budget.sh`.

| Case | CPU, both threads | Resident memory | Threads |
|---|---|---|---|
| 1 GPU, GTX 1080 Ti, `ultradian-server` | not measured yet | not measured yet | |
| 6 GPUs, replay backend, x86_64 container | 0.07 % of one core | 3.8 MiB | 2 |
| 1 GPU, replay backend, x86_64 container | 0.07 % of one core | 3.3 MiB | 2 |

CI fails the 6-GPU replay case above 3 % or 25 MiB.

| Stripped binary | x86_64 | aarch64 |
|---|---|---|
| `xgtop` | 1,181,472 bytes | 1,013,680 bytes |
| `xgtop-helper` | 498,936 bytes | 419,288 bytes |

Reproduce on a GPU host:

```bash
BUDGET_SECS=60 scripts/budget.sh
```

With the replay backend and 6 GPUs:

```bash
cargo build --release --locked --features replay
scripts/fleet.sh 6 > /tmp/fleet6.jsonl
XGTOP=target/release/xgtop scripts/budget.sh --replay /tmp/fleet6.jsonl
```

## Install

Needs Linux 5.3 or newer, glibc 2.28 or newer, and an NVIDIA driver that ships
`libnvidia-ml.so.1`. Pascal cards need the 580 driver branch.

### From a release

```bash
curl -fsSL https://raw.githubusercontent.com/aetelierxyz/xgtop/main/install.sh | sh
```

Downloads the binary for your architecture, checks its SHA-256 against the
published checksum and installs it to `~/.local/bin/xgtop`. Override with
`XGTOP_PREFIX`, `XGTOP_TAG`, `XGTOP_REPO` or `XGTOP_BASE`.

With the clock helper, which uses `sudo`:

```bash
curl -fsSL https://raw.githubusercontent.com/aetelierxyz/xgtop/main/install.sh | sh -s -- --with-helper
```

This also creates group `xgtop`, installs `/usr/local/libexec/xgtop/xgtop-helper`
as `root:xgtop 4750`, adds you to the group and writes `/etc/xgtop/helper.toml`
if it does not exist. Log in again for the group to apply.

The same by hand:

```bash
curl -fsSLO https://github.com/aetelierxyz/xgtop/releases/latest/download/xgtop-x86_64-unknown-linux-gnu
curl -fsSLO https://github.com/aetelierxyz/xgtop/releases/latest/download/xgtop-x86_64-unknown-linux-gnu.sha256
sha256sum -c xgtop-x86_64-unknown-linux-gnu.sha256
```

### Debian and Ubuntu

```bash
sudo apt install ./xgtop_0.1.0-1_amd64.deb
sudo usermod -aG xgtop "$USER"
```

The package installs both binaries. Its postinst creates group `xgtop` and sets
`root:xgtop 4750` on `/usr/libexec/xgtop/xgtop-helper` through
`dpkg-statoverride`. `/etc/xgtop/helper.toml` is a conffile.

### From source

```bash
cargo install --git https://github.com/aetelierxyz/xgtop --locked xgtop
```

This installs `xgtop` only, not the helper.

### Clone and run

```bash
git clone https://github.com/aetelierxyz/xgtop
cd xgtop
cargo build --release --locked
./target/release/xgtop
```

## Run

```bash
xgtop
ssh ultradian-server -t xgtop
xgtop 2000
xgtop --gpu 1,3
xgtop --list
xgtop --once --csv
xgtop --once --json
```

The TUI needs a terminal on stdin and stdout and exits with status 2 otherwise.
`--list`, `--detect`, `--once` and `--restore` need none.

| Flag | Effect |
|---|---|
| `interval_ms`, `-i, --interval <ms>` | refresh period, minimum 100, default 1000 |
| `-c, --config <path>` | config file |
| `--auto` | auto mode, ignore `[[gpu]]` entries |
| `-g, --gpu <list>` | select by number or PCI bus: `1,3` or `0000:01:00.0` |
| `--vendor <v>` | `nvidia` or `amd` |
| `-l, --list` | detected GPUs, capabilities, driver check |
| `--probe` | with `--list`, also run the helper setter probe |
| `--detect` | print the detected setup as a manual config |
| `--write`, `--force` | with `--detect`, write the config file |
| `--once` | sample twice, one interval apart, print the second sample |
| `--csv`, `--json` | `--once` format, CSV by default |
| `--restore` | restore every GPU with a clock baseline |
| `--no-actions` | start with kill and clock disabled |

Exit codes: 0 ok, 1 runtime or config error, 2 usage error or no terminal, 3 no
GPU found.

## Keys

| Key | Action |
|---|---|
| `q`, `Ctrl-C`, `Esc` | quit, asking to restore clocks when this session changed them |
| `r` | refresh now |
| `1` to `6` | focus GPU N |
| `Tab`, `o` | toggle overview and focus, overview |
| `←` `→` `↑` `↓`, `Enter` | overview: move the cursor, focus that GPU |
| `↑` `↓` `PgUp` `PgDn` `Home` `End` | focus: select a process |
| `s` | process sort: VRAM, SM, CPU, PID |
| `k`, `K` | end the selected process with `kill_signal` or `SIGKILL`, own processes only |
| `+`, `-`, `=` | clock up, down, restore on the focused GPU |
| `?` | help |

Every modal takes `y` to confirm and `n` or `Esc` to cancel.

## Metrics

| Row | NVML source | What it tells you |
|---|---|---|
| util | `utilization_rates`, encoder, decoder | Share of time a kernel ran. Low while a job runs means it waits on input, CPU or PCIe |
| vram | `memory_info` | Headroom before the next allocation fails |
| mem-busy | `utilization_rates().memory` | Share of time device memory was read or written. Not a bandwidth figure |
| power | `power_usage`, `power_management_limit` | Draw against the limit. At the limit with `sw-power`, the card is power bound |
| temp | `temperature`, slowdown and shutdown thresholds | Distance to thermal slowdown. The bar is current over slowdown |
| fan | `fan_speed`, `fan_speed_rpm` | Cooling effort. 100 % and rising temperature means the cooler is the limit |
| clocks | `clock_info`, `max_clock_info`, `performance_state` | Current against maximum. Low clocks under load point at a throttle reason |
| pcie | link gen and width, `pcie_throughput`, `pcie_replay_counter` | A link below its maximum, or rising replays, slows host transfers |
| throttle | `current_throttle_reasons`, `violation_status`, critical Xid events, ECC | Why clocks are held down, for how long per interval, and the last hardware error |
| ctl | clock strategy, power limit, VF offset, persistence | What `+` and `-` will change. `*` marks a saved baseline |
| processes | running compute and graphics processes, `process_utilization_stats`, `/proc` | Who holds VRAM and SM time, with CPU % and RSS from `/proc/<pid>` |

PCIe RX and TX are one 20 ms NVML window each, labelled `(20 ms)`. A field the
GPU does not support shows `--`. The host line shows load, PSI `some avg10` for
cpu, memory and io, RAM used and the busiest block device.

Each value is sampled at the rate it changes: utilisation, memory, power,
clocks, temperature, throttle reasons and processes every interval; PCIe
throughput, fan, P-state and limits every second interval; ECC and thresholds
every tenth. NVML calls run on a sampler thread, so a slow call never blocks the
keyboard.

## Configuration

Without a config file xgtop detects every GPU at start, up to 6, numbered in
PCI bus order. `xgtop --detect` prints that result as a manual config;
`xgtop --detect --write` saves it to `~/.config/xgtop/config.toml`.

```toml
[general]
mode = "manual"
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
```

Unknown keys are errors. In manual mode a listed GPU that is missing is an
error unless the entry has `optional = true`.

## Clock control

`+` and `-` move the focused GPU one step, `=` restores the saved baseline. The
first key per GPU runs `xgtop-helper probe`, which decides the strategy:

| Strategy | Step |
|---|---|
| `locked` | one bin of the maximum locked graphics clock. Volta and newer, only with `allow_locked = true` |
| `offset+power` | offset back toward 0, then power limit by 5 % of default, then offset by 15 MHz |
| `power` | power limit by 5 % of default |
| `none` | `clock control unsupported` |

On a GTX 1080 Ti the strategy is `offset+power` when the driver accepts VF
offset writes, else `power`. With the default `offset_max_mhz = 0`, `+` only
raises the power limit.

The helper enforces, whatever xgtop asks:

- no change on a GPU running another user's compute or graphics process, except
  graphics processes of root and of `allow_uids`
- no step up under `sw-thermal` or `hw-thermal`, or within 5 C of slowdown
- values clamped to `/etc/xgtop/helper.toml` and to the NVML constraints
- the first change since boot saves the power limit and offset to
  `/run/xgtop/<bus>.baseline`, and `restore` puts those values back

`/etc/xgtop/helper.toml`, read only when owned by root and not group or world
writable:

```toml
offset_max_mhz = 0
offset_min_mhz = -200
allow_uids = []
allow_locked = false
```

`power_max_w` and `power_min_w` narrow the NVML power range further. Quitting
after a change asks to restore; TERM, HUP, INT and QUIT restore before exit.
After `kill -9`, the next start shows `clock changes active` and
`xgtop --restore` puts the baselines back. Each set is logged to `authpriv`
syslog as an `intent` line and a `result` line.

## Verifying what it does

The claims below are properties you can check yourself.

### 1. Network, processes and writes

```bash
strace -f -o /tmp/xgtop.trace xgtop
```

Quit with `q`, then:

```bash
grep -cE 'AF_INET|AF_INET6|AF_PACKET' /tmp/xgtop.trace
grep -E '\b(socket|socketpair|connect)\(' /tmp/xgtop.trace
grep -cE '\bexecve\(' /tmp/xgtop.trace
grep 'openat(' /tmp/xgtop.trace | grep -v O_RDONLY
grep -oE '\bwrite\([0-9]+' /tmp/xgtop.trace | sort | uniq -c
```

Expected: `0` network sockets. The `AF_UNIX` sockets are crossterm's
`socketpair` for resize wakeups, the helper's connection to `/dev/log` after a
clock key, and any local socket NVML opens to `nvidia-persistenced`. `1`
`execve`, xgtop itself, plus one per helper call. Opens without `O_RDONLY` are
only the `/dev/nvidia*` nodes NVML drives with `ioctl`. Writes go to the
terminal, to the self-pipe that wakes the UI thread, and to crossterm's
`socketpair` on resize.

List every path it opens:

```bash
grep -oE 'openat\(AT_FDCWD, "[^"]+"' /tmp/xgtop.trace | cut -d'"' -f2 | sort -u
```

With the replay backend in a container, that list is the C library, `/dev/tty`,
`/etc/os-release`, `/proc/loadavg`, `/proc/meminfo`, `/proc/pressure/*`,
`/proc/diskstats`, `/sys/block`, `/run/xgtop`, `/proc/<pid>/status` and the
recording. On a GPU host NVML adds `libnvidia-ml.so.1` and `/dev/nvidia*`.

### 2. Check the dependency tree for advisories

```bash
cargo install cargo-audit && cargo audit
```

The release dependency set is `ratatui` with default features off, `libc`,
`nvml-wrapper`, and `toml` with `serde` for the config. `serde_json` is only in
builds with the `replay` feature. No HTTP client, no TLS stack, no async
runtime.

### 3. Verify a downloaded binary

```bash
sha256sum -c xgtop-x86_64-unknown-linux-gnu.sha256
gh attestation verify xgtop-x86_64-unknown-linux-gnu --repo aetelierxyz/xgtop
```

Releases are built by `.github/workflows/release.yml` and carry a signed SLSA
provenance attestation naming the commit and workflow that produced them.

### 4. Reproduce the binary yourself

```bash
git clone https://github.com/aetelierxyz/xgtop
cd xgtop
python3 -m venv /tmp/zig
/tmp/zig/bin/pip install ziglang==0.13.0 cargo-zigbuild==0.25.1
PATH="/tmp/zig/bin:$PATH" cargo zigbuild --release --locked --workspace --target x86_64-unknown-linux-gnu.2.28
```

`--locked` builds against the committed `Cargo.lock`. `.2.28` pins the glibc
symbol versions, so the binary runs on glibc 2.28 and newer. Check it:

```bash
readelf -W -V target/x86_64-unknown-linux-gnu/release/xgtop | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1
```

### What it needs, and what it does not

xgtop runs as an unprivileged user with no capabilities. NVML needs read and
write access to `/dev/nvidia*`, which the driver grants to every user by
default. Kill sends signals only to your own processes, through a pidfd, after
a `y`. As root, including under `sudo`, kill is disabled.

Only `xgtop-helper` is privileged. It is a separate binary with no TUI, config
or serde crates. Before it loads NVML it closes inherited file descriptors,
clears the environment, sets `umask 077` and resets signal state. It takes one
command per run, `probe`, `power`, `offset`, `locked` or `restore`, and prints
one line. Only members of group `xgtop` can run it.

## Test

```bash
cargo test --workspace --features replay
```

The NVML backend sits behind a trait with fake and replay backends, so the tests
pass on any Linux host without a GPU. UI views are compared cell by cell with
the mockups above.

On a GPU host, the NVML test runs as your user:

```bash
cargo test -p xgtop -- --ignored
```

The helper tests change the power limit of the first NVML device and put it back,
so they need root:

```bash
bin=$(cargo test -p xgtop-helper --no-run 2>&1 | grep -o 'target/debug/deps/xgtop_helper-[0-9a-f]*')
sudo "$bin" --ignored
```

Record a replay fixture:

```bash
for i in $(seq 60); do xgtop --once --json; done > tests/replay/ultradian-1080ti.jsonl
```

## License

MIT. The host parsers for load, PSI, meminfo and diskstats are adapted from
citop, Apache-2.0.
