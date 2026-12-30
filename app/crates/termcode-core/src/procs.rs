//! Process figures for the resource viewer: every process's parent, name, CPU and memory, plus
//! GPU use and dedicated GPU memory on Windows. A `Sampler` is kept between samples (CPU and GPU
//! use are rates: two readings apart). `Sample::tree` gives a process and all it started, so a
//! tab's figures are its shell or Claude plus everything below it.
//!
//! Windows: a Toolhelp snapshot (pid, parent, name), GetProcessTimes and the process memory
//! counters (private bytes), and the "GPU Engine" / "GPU Process Memory" performance counters
//! (what Task Manager shows; Windows 10 1709+). Linux: /proc (CPU time, resident memory); no GPU
//! figures per process there.
//!
//! The whole PC (`Pc`, read by a `PcSampler` only while the Resources view shows): CPU use, all
//! cores and each, the CPU's temperature, and each graphics card's use, memory and temperature.
//! Linux: /proc/stat, hwmon (or thermal zones), `nvidia-smi`, amdgpu's sysfs files. Windows:
//! NtQuerySystemInformation, the GPU counters above, DXGI for each card's memory, `nvidia-smi`
//! for an NVIDIA card's temperature (the CPU's needs admin rights there: not read).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// One process in a sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Proc {
    pub ppid: u32,
    pub name: String,
    /// Share of the whole machine since the last sample, 0–100 (all cores together).
    pub cpu: f64,
    /// Bytes: private bytes on Windows, resident memory on Linux.
    pub mem: u64,
    /// The busiest GPU engine's use, 0–100 (Windows; None before the second sample).
    pub gpu: Option<f64>,
    /// Dedicated GPU memory in bytes (Windows).
    pub vram: Option<u64>,
}

/// Figures summed over some processes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Totals {
    pub cpu: f64,
    pub mem: u64,
    pub gpu: Option<f64>,
    pub vram: Option<u64>,
    pub count: usize,
}

/// Every process at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    pub procs: HashMap<u32, Proc>,
}

impl Sample {
    /// `root` and every process below it (children, their children, …), root first. Empty when
    /// `root` isn't running.
    pub fn tree(&self, root: u32) -> Vec<u32> {
        if !self.procs.contains_key(&root) {
            return Vec::new();
        }
        let mut kids: HashMap<u32, Vec<u32>> = HashMap::new();
        for (&pid, p) in &self.procs {
            if pid != p.ppid {
                kids.entry(p.ppid).or_default().push(pid);
            }
        }
        let (mut out, mut seen, mut todo) = (Vec::new(), HashSet::new(), vec![root]);
        while let Some(pid) = todo.pop() {
            // A recycled pid can make a loop of parents: each process once.
            if !seen.insert(pid) {
                continue;
            }
            out.push(pid);
            if let Some(k) = kids.get(&pid) {
                let mut k = k.clone();
                k.sort_unstable_by(|a, b| b.cmp(a));
                todo.extend(k);
            }
        }
        out
    }

    /// The figures of `pids` added up. GPU use adds up too (capped at 100), as each process's is
    /// its own engine's share.
    pub fn total(&self, pids: &[u32]) -> Totals {
        let mut t = Totals::default();
        for p in pids.iter().filter_map(|pid| self.procs.get(pid)) {
            t.cpu += p.cpu;
            t.mem += p.mem;
            if let Some(g) = p.gpu {
                t.gpu = Some((t.gpu.unwrap_or(0.0) + g).min(100.0));
            }
            if let Some(v) = p.vram {
                t.vram = Some(t.vram.unwrap_or(0) + v);
            }
            t.count += 1;
        }
        t
    }
}

/// Takes samples; keeps the last CPU times (and on Windows the GPU counters) between them.
pub struct Sampler {
    last: HashMap<u32, Duration>,
    at: Option<Instant>,
    cores: f64,
    #[cfg(windows)]
    gpu: Option<win::Gpu>,
}

impl Default for Sampler {
    fn default() -> Self {
        Sampler::new()
    }
}

impl Sampler {
    pub fn new() -> Sampler {
        Sampler {
            last: HashMap::new(),
            at: None,
            cores: std::thread::available_parallelism().map_or(1, |n| n.get()) as f64,
            #[cfg(windows)]
            gpu: win::Gpu::open(),
        }
    }

    /// Every process now. CPU use is since the previous sample (0 on the first).
    pub fn sample(&mut self) -> Sample {
        let now = Instant::now();
        let wall = self.at.map(|a| now - a);
        self.at = Some(now);
        let raw = raw_procs();
        #[cfg(windows)]
        let (gpu, vram) = self.gpu.as_mut().map(win::Gpu::read).unwrap_or_default();
        let mut procs = HashMap::with_capacity(raw.len());
        let mut last = HashMap::with_capacity(raw.len());
        for r in raw {
            let cpu = match (wall, self.last.get(&r.pid)) {
                (Some(w), Some(&before)) if w > Duration::ZERO && r.cpu >= before => {
                    (r.cpu - before).as_secs_f64() / (w.as_secs_f64() * self.cores) * 100.0
                }
                _ => 0.0,
            };
            last.insert(r.pid, r.cpu);
            #[cfg(windows)]
            let (g, v) =
                (gpu.as_ref().map(|m| m.get(&r.pid).copied().unwrap_or(0.0)), vram.as_ref().map(|m| m.get(&r.pid).copied().unwrap_or(0)));
            #[cfg(not(windows))]
            let (g, v) = (None, None);
            procs.insert(r.pid, Proc { ppid: r.ppid, name: r.name, cpu: cpu.min(100.0), mem: r.mem, gpu: g, vram: v });
        }
        self.last = last;
        Sample { procs }
    }
}

/// The machine's memory, in bytes. `free` / `limit` is what programs can still be given: on
/// Windows the commit limit (RAM plus page file), which, once reached, makes allocations fail
/// ("the paging file is too small"); on Linux the available RAM plus free swap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Memory {
    pub free: u64,
    pub limit: u64,
    /// The PC's RAM.
    pub ram: u64,
    /// RAM programs can still be given without swapping or paging: Linux's MemAvailable,
    /// Windows' available physical memory (the memory guard's "free memory").
    pub avail: u64,
}

impl Memory {
    /// Nearly out: under 6% of the limit or 1 GiB left.
    pub fn low(&self) -> bool {
        self.free < (self.limit / 100 * 6).max(1 << 30)
    }

    /// Clearly out of it again (well above `low`, so the warning doesn't flicker).
    pub fn recovered(&self) -> bool {
        self.free > (self.limit / 100 * 12).max(2 << 30)
    }

    /// Too little to start a Claude (a session takes 0.3–0.9 GB): under 768 MiB.
    pub fn too_low_to_start(&self) -> bool {
        self.free < 768 << 20
    }
}

/// The machine's memory now; None where it can't be read.
pub fn memory() -> Option<Memory> {
    #[cfg(windows)]
    return win::memory();
    #[cfg(target_os = "linux")]
    return std::fs::read_to_string("/proc/meminfo").ok().and_then(|m| meminfo(&m));
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

/// /proc/meminfo's MemAvailable + SwapFree of MemTotal + SwapTotal.
#[cfg(any(target_os = "linux", test))]
fn meminfo(text: &str) -> Option<Memory> {
    let kb = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse::<u64>().ok());
    let (total, avail) = (kb("MemTotal")?, kb("MemAvailable")?);
    let (swap, swap_free) = (kb("SwapTotal").unwrap_or(0), kb("SwapFree").unwrap_or(0));
    Some(Memory { free: (avail + swap_free) * 1024, limit: (total + swap) * 1024, ram: total * 1024, avail: avail * 1024 })
}

/// When the PC last started, in Unix seconds: Linux's /proc/stat `btime`; Windows, now minus
/// the time since boot (GetTickCount64). None where it can't be read. Tells "throbac crashed"
/// from "the PC restarted" (a run whose last sign of life is older than this).
pub fn boot_time() -> Option<u64> {
    #[cfg(windows)]
    return win::boot_time();
    #[cfg(target_os = "linux")]
    return std::fs::read_to_string("/proc/stat").ok().and_then(|s| btime(&s));
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

/// /proc/stat's `btime` line.
#[cfg(any(target_os = "linux", test))]
fn btime(stat: &str) -> Option<u64> {
    stat.lines().find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok())
}

/// Every running process's name, by pid (one snapshot).
pub fn names() -> HashMap<u32, String> {
    raw_procs().into_iter().map(|r| (r.pid, r.name)).collect()
}

/// The process using the most memory: its name and bytes (the low-memory warning names it).
pub fn biggest() -> Option<(String, u64)> {
    let mut by_name: HashMap<String, u64> = HashMap::new();
    // A program in several processes (After Effects, a browser) counts as one.
    for r in raw_procs() {
        let name = r.name.trim_end_matches(".exe").trim_end_matches(".com").to_owned();
        *by_name.entry(name).or_default() += r.mem;
    }
    by_name.into_iter().max_by_key(|(_, m)| *m)
}

/// The longest command line `cmdline` gives (a tooltip, not a log).
#[cfg(any(target_os = "linux", test))]
const CMDLINE_MAX: usize = 600;

/// A process's command line ("node /usr/bin/claude --resume …"), for the Resources view's
/// hover. Linux: /proc/<pid>/cmdline. Elsewhere None (the view shows the name).
pub fn cmdline(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    return std::fs::read(format!("/proc/{pid}/cmdline")).ok().and_then(|raw| args_line(&raw));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// /proc's NUL-separated arguments as one line, cut to `CMDLINE_MAX` chars; None when empty (a
/// kernel thread, a zombie).
#[cfg(any(target_os = "linux", test))]
fn args_line(raw: &[u8]) -> Option<String> {
    let args: Vec<String> = raw.split(|&b| b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    if args.is_empty() {
        return None;
    }
    let line = args.join(" ");
    Some(if line.chars().count() > CMDLINE_MAX { line.chars().take(CMDLINE_MAX - 1).chain(['…']).collect() } else { line })
}

/// What the OS reports for one process.
struct Raw {
    pid: u32,
    ppid: u32,
    name: String,
    /// CPU time used so far (user + kernel).
    cpu: Duration,
    mem: u64,
}

/// Ends a process (not its children). Used by the viewer's End process.
pub fn end_process(pid: u32) -> std::io::Result<()> {
    #[cfg(windows)]
    return win::terminate(pid);
    #[cfg(unix)]
    {
        let out = std::process::Command::new("kill").arg(pid.to_string()).stdin(std::process::Stdio::null()).output()?;
        if out.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_owned())) }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        Err(std::io::Error::other("not supported here"))
    }
}

/// Kills `child`; on Windows with everything it started. A `.cmd` there (Claude Code from npm) is
/// cmd.exe with node.exe below it: killing only cmd.exe leaves node running and holding the pipes
/// open, so whoever waits for their end waits for good.
pub fn kill(child: &mut std::process::Child) -> std::io::Result<()> {
    #[cfg(windows)]
    win::end_tree(child.id());
    child.kill()
}

/// `root` and every process started under it, from (pid, parent's pid, start time) rows. A pid is
/// handed out again once its process is gone, so a row counts as a child only when it isn't older
/// than its parent: else it is a stranger whose own parent had that pid before.
#[cfg(any(windows, test))]
fn started_under(root: u32, all: &[(u32, u32, Option<u64>)]) -> Vec<u32> {
    let born = |pid: u32| all.iter().find(|p| p.0 == pid).and_then(|p| p.2);
    let mut out = vec![root];
    let mut i = 0;
    while let Some(&parent) = out.get(i) {
        for &(pid, ppid, at) in all {
            if ppid == parent && at.is_some() && at >= born(parent) && !out.contains(&pid) {
                out.push(pid);
            }
        }
        i += 1;
    }
    out
}

// ---- The whole PC: CPU, temperatures, graphics cards (the Resources view's summary) ----------

/// One graphics card's figures.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuStat {
    /// What matches it between sources: on Windows its adapter as the GPU counters name it
    /// ("luid_0x00000000_0x0000d1a3"), on Linux "nvidia 0", "card1".
    pub key: String,
    /// "Quadro P1000"; empty when unknown.
    pub name: String,
    /// Use, 0–100 (Windows: its busiest engine, as Task Manager shows).
    pub busy: Option<f64>,
    /// Dedicated memory in use and in all, in bytes.
    pub used: Option<u64>,
    pub total: Option<u64>,
    /// °C.
    pub temp: Option<f64>,
}

/// The whole PC beyond its memory, at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pc {
    /// All cores together, 0–100; None before a second reading.
    pub cpu: Option<f64>,
    /// Each logical core, 0–100, in order (empty before a second reading).
    pub cores: Vec<f64>,
    /// The CPU's temperature, °C (Linux).
    pub cpu_temp: Option<f64>,
    pub gpus: Vec<GpuStat>,
}

/// CPU time so far, in the OS's units: busy and in all.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Ticks {
    busy: u64,
    total: u64,
}

/// All cores' CPU time and each core's (by its number).
#[derive(Debug, Clone, Default, PartialEq)]
struct CpuTimes {
    all: Ticks,
    cores: Vec<(usize, Ticks)>,
}

/// Use between two readings, 0–100; None when no time passed or the counters went back.
fn busy_pct(before: Ticks, after: Ticks) -> Option<f64> {
    let total = after.total.checked_sub(before.total).filter(|&t| t > 0)?;
    let busy = after.busy.checked_sub(before.busy)?;
    Some((busy as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
}

/// All cores' use and each core's between two readings; a core missing from the first one (just
/// brought online) or whose counters went back shows 0.
fn cpu_use(before: &CpuTimes, after: &CpuTimes) -> (Option<f64>, Vec<f64>) {
    let cores = after
        .cores
        .iter()
        .map(|(n, t)| before.cores.iter().find(|(m, _)| m == n).and_then(|(_, b)| busy_pct(*b, *t)).unwrap_or(0.0))
        .collect();
    (busy_pct(before.all, after.all), cores)
}

/// /proc/stat's `cpu` lines (user nice system idle iowait irq softirq steal …, in ticks): busy is
/// everything but idle and iowait. Guest time is already inside user, so only the first 8 count.
#[cfg(any(target_os = "linux", test))]
fn proc_stat_cpu(stat: &str) -> Option<CpuTimes> {
    let mut all = None;
    let mut cores = Vec::new();
    for line in stat.lines() {
        let Some(rest) = line.strip_prefix("cpu") else { continue };
        // "cpu  2255 34 …" (all cores) or "cpu3 1132 34 …".
        let id = rest.split(' ').next().unwrap_or("");
        let f: Vec<u64> = rest[id.len()..].split_whitespace().take(8).map_while(|v| v.parse().ok()).collect();
        if f.len() < 4 {
            continue;
        }
        let total: u64 = f.iter().sum();
        let idle = f[3] + f.get(4).copied().unwrap_or(0);
        let t = Ticks { busy: total.saturating_sub(idle), total };
        match id {
            "" => all = Some(t),
            n => {
                if let Ok(n) = n.parse() {
                    cores.push((n, t));
                }
            }
        }
    }
    cores.sort_by_key(|c| c.0);
    Some(CpuTimes { all: all?, cores })
}

/// The CPU time so far, all cores and each; None where it can't be read.
fn cpu_times() -> Option<CpuTimes> {
    #[cfg(target_os = "linux")]
    return std::fs::read_to_string("/proc/stat").ok().and_then(|s| proc_stat_cpu(&s));
    #[cfg(windows)]
    return win::cpu_times();
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

/// A temperature sensor: its chip (hwmon's `name`, or a thermal zone's `type`), its label, and
/// the file its reading (millidegrees) is in.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq)]
struct Sensor {
    chip: String,
    label: String,
    path: std::path::PathBuf,
}

/// Chips that are never the CPU: graphics cards, drives, wifi, batteries, memory, chipsets,
/// network cards.
#[cfg(any(target_os = "linux", test))]
fn not_cpu(chip: &str) -> bool {
    let c = chip.to_ascii_lowercase();
    const NOT: [&str; 20] = [
        "amdgpu",
        "radeon",
        "nouveau",
        "nvidia",
        "i915",
        "xe",
        "nvme",
        "drivetemp",
        "iwlwifi",
        "ath",
        "mt7",
        "rtw",
        "brcm",
        "bat",
        "spd",
        "jc42",
        "pch_",
        "r8169",
        "igc",
        "ucsi",
    ];
    NOT.iter().any(|p| c.starts_with(p))
}

/// The sensors whose hottest sensible reading is the CPU's temperature, the first of these
/// found: Intel's package (coretemp "Package id N"), AMD's control temperature (k10temp /
/// zenpower "Tctl", else "Tdie"), either chip's sensors, a sensor labelled for the CPU (a board's
/// "CPUTIN", a laptop's "CPU"), a CPU thermal chip, every sensor of a chip that isn't something
/// else (a drive, a graphics card, wifi). Thermal zones only when hwmon has none of these: the
/// CPU package's, one named for the CPU, the board's (acpitz).
#[cfg(any(target_os = "linux", test))]
fn cpu_sensors(hwmon: &[Sensor], zones: &[Sensor]) -> Vec<std::path::PathBuf> {
    let intel = |s: &Sensor| s.chip == "coretemp";
    let amd = |s: &Sensor| s.chip == "k10temp" || s.chip == "zenpower";
    let label = |s: &Sensor| s.label.to_ascii_lowercase();
    let sensors: [&dyn Fn(&Sensor) -> bool; 8] = [
        &|s| intel(s) && label(s).starts_with("package id"),
        &|s| amd(s) && label(s) == "tctl",
        &|s| amd(s) && label(s) == "tdie",
        &intel,
        &amd,
        &|s| label(s).starts_with("cpu") || label(s).starts_with("peci"),
        &|s| matches!(s.chip.as_str(), "cpu_thermal" | "cpu-thermal" | "soc_thermal" | "cpu"),
        &|s| !not_cpu(&s.chip),
    ];
    let zone = |s: &Sensor| s.chip.to_ascii_lowercase();
    let in_zones: [&dyn Fn(&Sensor) -> bool; 3] =
        [&|s| zone(s) == "x86_pkg_temp", &|s| ["cpu", "soc", "pkg"].iter().any(|w| zone(s).contains(w)), &|s| zone(s) == "acpitz"];
    let tries = sensors.iter().map(|t| (hwmon, t)).chain(in_zones.iter().map(|t| (zones, t)));
    for (list, keep) in tries {
        let v: Vec<std::path::PathBuf> = list.iter().filter(|s| keep(s)).map(|s| s.path.clone()).collect();
        if !v.is_empty() {
            return v;
        }
    }
    Vec::new()
}

/// A reading a CPU or GPU could really be at (some sensors give 0, -273 or 127 when absent).
fn sensible(c: f64) -> bool {
    (5.0..=115.0).contains(&c)
}

/// The hottest sensible reading of `paths` (millidegrees files), in °C.
#[cfg(target_os = "linux")]
fn hottest(paths: &[std::path::PathBuf]) -> Option<f64> {
    paths.iter().filter_map(|p| read_trim(p)?.parse::<f64>().ok()).map(|m| m / 1000.0).filter(|&c| sensible(c)).reduce(f64::max)
}

#[cfg(target_os = "linux")]
fn read_trim(p: impl AsRef<std::path::Path>) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned())
}

/// Every hwmon temperature sensor (names and labels only: no reading taken, so a drive's isn't
/// woken).
#[cfg(target_os = "linux")]
fn hwmon_sensors() -> Vec<Sensor> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/sys/class/hwmon") else { return out };
    let mut dirs: Vec<std::path::PathBuf> = dir.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs {
        let chip = read_trim(d.join("name")).unwrap_or_default();
        out.extend(temp_inputs(&d).into_iter().map(|(path, label)| Sensor { chip: chip.clone(), label, path }));
    }
    out
}

/// A hwmon folder's temperature inputs (temp1_input, …) with their labels ("" when none).
#[cfg(target_os = "linux")]
fn temp_inputs(dir: &std::path::Path) -> Vec<(std::path::PathBuf, String)> {
    let Ok(files) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = files
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("temp") && n.ends_with("_input"))
        .collect();
    names.sort();
    names.into_iter().map(|n| (dir.join(&n), read_trim(dir.join(n.replace("_input", "_label"))).unwrap_or_default())).collect()
}

/// The thermal zones (/sys/class/thermal), their type as the chip.
#[cfg(target_os = "linux")]
fn thermal_zones() -> Vec<Sensor> {
    let Ok(dir) = std::fs::read_dir("/sys/class/thermal") else { return Vec::new() };
    let mut out: Vec<Sensor> = dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("thermal_zone")))
        .filter_map(|p| Some(Sensor { chip: read_trim(p.join("type"))?, label: String::new(), path: p.join("temp") }))
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// "card0", "card12": a graphics card, not one of its outputs ("card0-DP-1").
#[cfg(any(target_os = "linux", test))]
fn is_card(name: &str) -> bool {
    name.strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// An AMD card's files (amdgpu): its device folder and its temperature's.
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct Card {
    key: String,
    name: String,
    dev: std::path::PathBuf,
    temp: Option<std::path::PathBuf>,
}

/// The cards whose driver gives their use or memory in sysfs (amdgpu); their temperature is
/// their hwmon's "edge" sensor, else its first.
#[cfg(target_os = "linux")]
fn sysfs_cards() -> Vec<Card> {
    let Ok(dir) = std::fs::read_dir("/sys/class/drm") else { return Vec::new() };
    let mut names: Vec<String> = dir.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| is_card(n)).collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|key| {
            let dev = std::path::Path::new("/sys/class/drm").join(&key).join("device");
            if !dev.join("gpu_busy_percent").exists() && !dev.join("mem_info_vram_total").exists() {
                return None;
            }
            let mut temps: Vec<(std::path::PathBuf, String)> =
                std::fs::read_dir(dev.join("hwmon")).into_iter().flatten().flatten().flat_map(|h| temp_inputs(&h.path())).collect();
            let edge = temps.iter().position(|(_, l)| l == "edge").unwrap_or(0);
            let temp = (!temps.is_empty()).then(|| temps.swap_remove(edge).0);
            let name = if read_trim(dev.join("vendor")).as_deref() == Some("0x1002") { format!("AMD ({key})") } else { key.clone() };
            Some(Card { key, name, dev, temp })
        })
        .collect()
}

/// A PCI device the kernel has powered down until used (a laptop's idle graphics card): reading
/// its figures would wake it.
#[cfg(target_os = "linux")]
fn asleep(dev: &std::path::Path) -> bool {
    read_trim(dev.join("power/runtime_status")).as_deref() == Some("suspended")
}

#[cfg(target_os = "linux")]
impl Card {
    /// Its figures now; None while it's asleep.
    fn read(&self) -> Option<GpuStat> {
        if asleep(&self.dev) {
            return None;
        }
        let num = |f: &str| read_trim(self.dev.join(f))?.parse::<u64>().ok();
        Some(GpuStat {
            key: self.key.clone(),
            name: self.name.clone(),
            busy: num("gpu_busy_percent").map(|v| (v as f64).min(100.0)),
            used: num("mem_info_vram_used"),
            total: num("mem_info_vram_total").filter(|&t| t > 0),
            temp: self.temp.as_ref().and_then(|t| hottest(std::slice::from_ref(t))),
        })
    }
}

/// Every NVIDIA card is powered down (a laptop's, idle): nvidia-smi would wake it, so it isn't
/// run. False when there are none or this can't be told.
#[cfg(target_os = "linux")]
fn nvidia_asleep() -> bool {
    let Ok(dir) = std::fs::read_dir("/sys/bus/pci/drivers/nvidia") else { return false };
    let devs: Vec<std::path::PathBuf> = dir.flatten().filter(|e| e.file_name().to_string_lossy().contains(':')).map(|e| e.path()).collect();
    !devs.is_empty() && devs.iter().all(|d| asleep(d))
}

/// nvidia-smi failed or isn't there: not tried again this run.
static SMI_GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How long nvidia-smi may take (its first run can wake the driver).
const SMI_WAIT: Duration = Duration::from_secs(3);

/// Each NVIDIA card's figures from nvidia-smi; none once it has failed this run.
fn nvidia_smi() -> Vec<GpuStat> {
    use std::sync::atomic::Ordering::Relaxed;
    if SMI_GONE.load(Relaxed) {
        return Vec::new();
    }
    #[cfg(target_os = "linux")]
    if nvidia_asleep() {
        return Vec::new();
    }
    match run_smi() {
        Some(v) if !v.is_empty() => v,
        _ => {
            SMI_GONE.store(true, Relaxed);
            Vec::new()
        }
    }
}

/// Runs nvidia-smi once (no console window on Windows), ended after `SMI_WAIT`.
fn run_smi() -> Option<Vec<GpuStat>> {
    use std::io::Read;
    use std::process::Stdio;
    // `platform::background`, not `command`: that one looks for claude on Windows first.
    let mut cmd = std::process::Command::new("nvidia-smi");
    let mut child = crate::platform::background(&mut cmd)
        .args(["--query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu,name", "--format=csv,noheader,nounits"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let until = Instant::now() + SMI_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            Ok(Some(_)) => return None,
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    Some(nvidia(&out))
}

/// nvidia-smi's lines, one a card: use %, memory used and in all (MiB), °C, name ("0, 790, 4096,
/// 40, Quadro P1000"). A field it can't give reads "[N/A]" (or "[Not Supported]"): left empty.
fn nvidia(text: &str) -> Vec<GpuStat> {
    let num = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0);
    let mib = |s: &str| num(s).map(|v| (v * 1024.0 * 1024.0) as u64);
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .filter_map(|(i, line)| {
            let f: Vec<&str> = line.splitn(5, ',').map(str::trim).collect();
            if f.len() < 4 {
                return None;
            }
            let g = GpuStat {
                key: format!("nvidia {i}"),
                name: f.get(4).map_or_else(String::new, |s| (*s).to_owned()),
                busy: num(f[0]).map(|v| v.min(100.0)),
                used: mib(f[1]),
                total: mib(f[2]).filter(|&t| t > 0),
                temp: num(f[3]).filter(|&c| sensible(c)),
            };
            (g.busy.is_some() || g.used.is_some() || g.temp.is_some()).then_some(g)
        })
        .collect()
}

/// The GPU counters' adapter in an instance name ("pid_1234_luid_0x00000000_0x0000D1A3_phys_0_eng_3_
/// engtype_3D", "luid_0x00000000_0x0000D1A3_phys_0"): "luid_0x00000000_0x0000d1a3", as DXGI's
/// adapter is keyed (linked parts of one adapter, phys_0 and phys_1, count as one).
#[cfg(any(windows, test))]
fn adapter_key(instance: &str) -> Option<String> {
    let rest = instance.split_once("luid_")?.1;
    let luid = rest.split_once("_phys_").map_or(rest, |(l, _)| l);
    Some(format!("luid_{}", luid.to_ascii_lowercase()))
}

/// Each adapter's use from the "GPU Engine" instances' figures (%): each engine's use summed over
/// the processes on it, then the adapter's busiest engine (Task Manager's GPU figure), at most 100.
#[cfg(any(windows, test))]
fn adapter_busy(items: &[(String, f64)]) -> HashMap<String, f64> {
    let mut engines: HashMap<(String, &str), f64> = HashMap::new();
    for (name, v) in items {
        let (Some(adapter), Some(engine)) =
            (adapter_key(name), name.split_once("_phys_").map(|(_, e)| e.split_once("_engtype_").map_or(e, |(e, _)| e)))
        else {
            continue;
        };
        *engines.entry((adapter, engine)).or_default() += v;
    }
    let mut out: HashMap<String, f64> = HashMap::new();
    for ((adapter, _), v) in engines {
        let e = out.entry(adapter).or_default();
        *e = e.max(v.min(100.0));
    }
    out
}

/// A card's name as both DXGI and nvidia-smi give it: "NVIDIA Quadro P1000" and "Quadro P1000"
/// are the same card.
#[cfg(any(windows, test))]
fn card_name(name: &str) -> String {
    let n = name.trim().to_ascii_lowercase();
    n.strip_prefix("nvidia ").unwrap_or(&n).trim().to_owned()
}

/// `extra`'s figures added where `cards` lacks them, each to the first card not yet given one
/// that `same` matches. Cards `extra` has that `cards` lacks are added only when `cards` is
/// empty (the other source failed); otherwise they'd show twice.
#[cfg(any(windows, test))]
fn merge_cards(cards: &mut Vec<GpuStat>, extra: Vec<GpuStat>, same: impl Fn(&GpuStat, &GpuStat) -> bool) {
    if cards.is_empty() {
        *cards = extra;
        return;
    }
    let mut taken = vec![false; cards.len()];
    for e in extra {
        let Some(i) = (0..cards.len()).find(|&i| !taken[i] && same(&cards[i], &e)) else { continue };
        taken[i] = true;
        let c = &mut cards[i];
        c.busy = c.busy.or(e.busy);
        c.used = c.used.or(e.used);
        c.total = c.total.or(e.total);
        c.temp = c.temp.or(e.temp);
        if c.name.is_empty() {
            c.name = e.name;
        }
    }
}

/// Reads the whole PC (`Pc`) for the Resources view. Made when the view opens (it finds the
/// sensors and cards then, from their names: cheap) and dropped when it closes, so none of this
/// runs while it's shut.
pub struct PcSampler {
    last: Option<CpuTimes>,
    #[cfg(target_os = "linux")]
    cpu_temp: Vec<std::path::PathBuf>,
    #[cfg(target_os = "linux")]
    cards: Vec<Card>,
    #[cfg(windows)]
    gpu: Option<win::Gpu>,
    /// DXGI's cards (name, dedicated memory), found once.
    #[cfg(windows)]
    adapters: Vec<GpuStat>,
}

impl Default for PcSampler {
    fn default() -> Self {
        PcSampler::new()
    }
}

impl PcSampler {
    /// Finds the sensors and cards and takes a first CPU reading (use needs two).
    pub fn new() -> PcSampler {
        #[cfg(windows)]
        let mut gpu = win::Gpu::open();
        #[cfg(windows)]
        if let Some(g) = gpu.as_mut() {
            // Engine use is a rate: this first collection starts it.
            g.totals();
        }
        PcSampler {
            last: cpu_times(),
            #[cfg(target_os = "linux")]
            cpu_temp: cpu_sensors(&hwmon_sensors(), &thermal_zones()),
            #[cfg(target_os = "linux")]
            cards: sysfs_cards(),
            #[cfg(windows)]
            gpu,
            #[cfg(windows)]
            adapters: win::adapters(),
        }
    }

    /// The PC now; CPU use since the last reading. Runs nvidia-smi once (off the UI thread).
    pub fn read(&mut self) -> Pc {
        let now = cpu_times();
        let (cpu, cores) = match (&self.last, &now) {
            (Some(a), Some(b)) => cpu_use(a, b),
            _ => (None, Vec::new()),
        };
        self.last = now;
        Pc { cpu, cores, cpu_temp: self.cpu_temp(), gpus: self.gpus() }
    }

    fn cpu_temp(&self) -> Option<f64> {
        #[cfg(target_os = "linux")]
        return hottest(&self.cpu_temp);
        #[cfg(not(target_os = "linux"))]
        None
    }

    fn gpus(&mut self) -> Vec<GpuStat> {
        #[cfg(target_os = "linux")]
        return nvidia_smi().into_iter().chain(self.cards.iter().filter_map(Card::read)).collect();
        #[cfg(windows)]
        return self.win_gpus();
        #[cfg(not(any(windows, target_os = "linux")))]
        Vec::new()
    }

    /// DXGI's cards, given the GPU counters' use and memory in use (by adapter), then
    /// nvidia-smi's temperature (by name).
    #[cfg(windows)]
    fn win_gpus(&mut self) -> Vec<GpuStat> {
        let mut cards = self.adapters.clone();
        let counters = self.gpu.as_mut().map(win::Gpu::totals).unwrap_or_default();
        merge_cards(&mut cards, counters, |a, b| a.key == b.key);
        merge_cards(&mut cards, nvidia_smi(), |a, b| card_name(&a.name) == card_name(&b.name));
        cards
    }
}

#[cfg(windows)]
fn raw_procs() -> Vec<Raw> {
    win::processes()
}

#[cfg(target_os = "linux")]
fn raw_procs() -> Vec<Raw> {
    // Clock ticks a second (USER_HZ) and the page size: Linux's usual values.
    const TICKS: f64 = 100.0;
    const PAGE: u64 = 4096;
    let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
    dir.filter_map(|e| {
        let pid: u32 = e.ok()?.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // "pid (comm) state ppid …": comm may hold spaces and parentheses, so cut at the last ')'.
        let (head, rest) = stat.rsplit_once(')')?;
        let name = head.split_once('(')?.1.to_owned();
        let f: Vec<&str> = rest.split_whitespace().collect();
        let ppid = f.get(1)?.parse().ok()?;
        let ticks = f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?;
        let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
        let mem = statm.split_whitespace().nth(1)?.parse::<u64>().ok()? * PAGE;
        Some(Raw { pid, ppid, name, cpu: Duration::from_secs_f64(ticks as f64 / TICKS), mem })
    })
    .collect()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn raw_procs() -> Vec<Raw> {
    Vec::new()
}

#[cfg(windows)]
mod win {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::time::Duration;

    use super::Raw;

    type Handle = *mut c_void;
    const INVALID_HANDLE: Handle = -1isize as Handle;
    const TH32CS_SNAPPROCESS: u32 = 0x2;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_TERMINATE: u32 = 0x1;

    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        ppid: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MemoryCounters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MemoryStatus {
        length: u32,
        load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }

    /// GlobalMemoryStatusEx's commit figures (its "page file" ones are the commit limit and
    /// what's left of it).
    pub fn memory() -> Option<super::Memory> {
        let mut m = MemoryStatus { length: std::mem::size_of::<MemoryStatus>() as u32, ..Default::default() };
        // SAFETY: `m` is a MEMORYSTATUSEX with its length set.
        let ok = unsafe { GlobalMemoryStatusEx(&mut m) } != 0;
        ok.then_some(super::Memory { free: m.avail_page_file, limit: m.total_page_file, ram: m.total_phys, avail: m.avail_phys })
    }

    /// Now minus the milliseconds since Windows started.
    pub fn boot_time() -> Option<u64> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        // SAFETY: no arguments; reads a counter.
        let up = unsafe { GetTickCount64() } / 1000;
        now.checked_sub(up)
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
        fn GetTickCount64() -> u64;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn CloseHandle(h: Handle) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn GetProcessTimes(p: Handle, created: *mut FileTime, exited: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
        fn K32GetProcessMemoryInfo(p: Handle, counters: *mut MemoryCounters, size: u32) -> i32;
        fn TerminateProcess(p: Handle, code: u32) -> i32;
    }

    fn hundred_ns(t: FileTime) -> Duration {
        Duration::from_nanos(((u64::from(t.high) << 32) | u64::from(t.low)) * 100)
    }

    /// Every process from a Toolhelp snapshot, with its CPU time and private bytes where the
    /// process can be opened (protected system processes give zeros).
    pub fn processes() -> Vec<Raw> {
        let mut out = Vec::new();
        // SAFETY: the snapshot handle is checked and closed; `entry` is sized as the API asks.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE || snap.is_null() {
                return out;
            }
            let mut entry: ProcessEntry = std::mem::zeroed();
            entry.size = std::mem::size_of::<ProcessEntry>() as u32;
            let mut ok = Process32FirstW(snap, &mut entry);
            while ok != 0 {
                let len = entry.exe.iter().position(|&c| c == 0).unwrap_or(entry.exe.len());
                let name = String::from_utf16_lossy(&entry.exe[..len]);
                let (cpu, mem) = usage(entry.pid);
                out.push(Raw { pid: entry.pid, ppid: entry.ppid, name, cpu, mem });
                ok = Process32NextW(snap, &mut entry);
            }
            CloseHandle(snap);
        }
        out
    }

    /// A process's CPU time (user + kernel) and private bytes; zeros when it can't be opened.
    fn usage(pid: u32) -> (Duration, u64) {
        // SAFETY: the handle is checked and closed; out-structs are owned and sized.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return (Duration::ZERO, 0);
            }
            let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
            let cpu = if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 { hundred_ns(k) + hundred_ns(u) } else { Duration::ZERO };
            let mut m = MemoryCounters { cb: std::mem::size_of::<MemoryCounters>() as u32, ..Default::default() };
            let mem = if K32GetProcessMemoryInfo(h, &mut m, m.cb) != 0 { m.private as u64 } else { 0 };
            CloseHandle(h);
            (cpu, mem)
        }
    }

    pub fn terminate(pid: u32) -> std::io::Result<()> {
        // SAFETY: the handle is checked and closed.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if h.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let ok = TerminateProcess(h, 1);
            let err = std::io::Error::last_os_error();
            CloseHandle(h);
            if ok == 0 { Err(err) } else { Ok(()) }
        }
    }

    /// Ends `root` and everything it started, `root` first (it can't start more then).
    pub fn end_tree(root: u32) {
        let all: Vec<_> = processes().iter().map(|r| (r.pid, r.ppid, started(r.pid))).collect();
        for pid in super::started_under(root, &all) {
            let _ = terminate(pid);
        }
    }

    /// When a process started, in Windows' 100 ns units; None when it can't be opened.
    fn started(pid: u32) -> Option<u64> {
        // SAFETY: the handle is checked and closed; the out-structs are owned.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
            let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
            CloseHandle(h);
            ok.then_some((u64::from(c.high) << 32) | u64::from(c.low))
        }
    }

    /// A figure per process id.
    pub type PerPid<T> = HashMap<u32, T>;

    // The performance counters Task Manager's GPU columns come from.
    type Query = isize;
    type Counter = isize;
    const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
    const PDH_FMT_LARGE: u32 = 0x0000_0400;
    const PDH_FMT_NOCAP100: u32 = 0x0000_8000;
    const PDH_MORE_DATA: u32 = 0x8000_07D2;

    /// PDH_FMT_COUNTERVALUE_ITEM_W on 64-bit Windows: the instance name, the status, then the
    /// value (a double or an i64 by the format asked for).
    #[repr(C)]
    struct Item {
        name: *const u16,
        status: u32,
        value: u64,
    }

    #[link(name = "pdh")]
    unsafe extern "system" {
        fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut Query) -> u32;
        fn PdhAddEnglishCounterW(query: Query, path: *const u16, user: usize, counter: *mut Counter) -> u32;
        fn PdhCollectQueryData(query: Query) -> u32;
        fn PdhGetFormattedCounterArrayW(counter: Counter, format: u32, bytes: *mut u32, count: *mut u32, items: *mut Item) -> u32;
        fn PdhCloseQuery(query: Query) -> u32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// The GPU counters, open across samples (engine use is a rate between two collections).
    pub struct Gpu {
        query: Query,
        engines: Counter,
        memory: Counter,
        /// Each adapter's dedicated memory in use: a process figure above its adapter's is a
        /// counter glitch (say, 120 GB for one process on a 1 GB card) and is left out.
        adapters: Counter,
        collected: bool,
    }

    // SAFETY: the handles are only used from one thread at a time (the sampler's).
    unsafe impl Send for Gpu {}

    impl Drop for Gpu {
        fn drop(&mut self) {
            // SAFETY: the query was opened by `open` and is closed once.
            unsafe { PdhCloseQuery(self.query) };
        }
    }

    impl Gpu {
        /// None when the counters aren't there (older Windows, no WDDM 2 GPU driver).
        pub fn open() -> Option<Gpu> {
            // SAFETY: out-params are owned; the query is closed on failure.
            unsafe {
                let mut query = 0;
                if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                    return None;
                }
                let (mut engines, mut memory, mut adapters) = (0, 0, 0);
                let a = PdhAddEnglishCounterW(query, wide(r"\GPU Engine(*)\Utilization Percentage").as_ptr(), 0, &mut engines);
                let b = PdhAddEnglishCounterW(query, wide(r"\GPU Process Memory(*)\Dedicated Usage").as_ptr(), 0, &mut memory);
                let c = PdhAddEnglishCounterW(query, wide(r"\GPU Adapter Memory(*)\Dedicated Usage").as_ptr(), 0, &mut adapters);
                if a != 0 || b != 0 || c != 0 {
                    PdhCloseQuery(query);
                    return None;
                }
                Some(Gpu { query, engines, memory, adapters, collected: false })
            }
        }

        /// Per process: the busiest engine type's use (%) and the dedicated memory (bytes).
        /// GPU use is None on the first reading.
        pub fn read(&mut self) -> (Option<PerPid<f64>>, Option<PerPid<u64>>) {
            // SAFETY: the query and counters are open.
            if unsafe { PdhCollectQueryData(self.query) } != 0 {
                return (None, None);
            }
            let first = !self.collected;
            self.collected = true;
            let adapters: HashMap<String, u64> = array(self.adapters, PDH_FMT_LARGE).unwrap_or_default().into_iter().collect();
            let memory = array(self.memory, PDH_FMT_LARGE).map(|items| {
                let mut m: HashMap<u32, u64> = HashMap::new();
                for (name, v) in items {
                    // "pid_1234_luid_…_phys_0": its adapter is "luid_…_phys_0".
                    let adapter = name.split_once("_luid_").map(|(_, rest)| format!("luid_{rest}"));
                    let cap = adapter.and_then(|a| adapters.get(&a).copied());
                    if let Some(pid) = pid_of(&name)
                        && cap.is_none_or(|cap| v <= cap)
                    {
                        *m.entry(pid).or_default() += v;
                    }
                }
                m
            });
            if first {
                return (None, memory);
            }
            let engines = array(self.engines, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100).map(|items| {
                // Summed per engine type ("engtype_3D", "engtype_Copy", …), then the busiest.
                let mut by_type: HashMap<(u32, String), f64> = HashMap::new();
                for (name, v) in items {
                    let ty = name.rsplit_once("engtype_").map_or("", |(_, t)| t).to_owned();
                    if let Some(pid) = pid_of(&name) {
                        *by_type.entry((pid, ty)).or_default() += f64::from_bits(v);
                    }
                }
                let mut m: HashMap<u32, f64> = HashMap::new();
                for ((pid, _), v) in by_type {
                    let e = m.entry(pid).or_default();
                    *e = e.max(v.min(100.0));
                }
                m
            });
            (engines, memory)
        }

        /// Each adapter's use (its busiest engine; None on the first collection) and dedicated
        /// memory in use, keyed as `adapter_key` gives (the Resources view's summary, on its own
        /// query while the view shows).
        pub fn totals(&mut self) -> Vec<super::GpuStat> {
            // SAFETY: the query and counters are open.
            if unsafe { PdhCollectQueryData(self.query) } != 0 {
                return Vec::new();
            }
            let first = !self.collected;
            self.collected = true;
            let mut used: HashMap<String, u64> = HashMap::new();
            for (name, v) in array(self.adapters, PDH_FMT_LARGE).unwrap_or_default() {
                if let Some(k) = super::adapter_key(&name) {
                    *used.entry(k).or_default() += v;
                }
            }
            let busy = if first {
                HashMap::new()
            } else {
                let items: Vec<(String, f64)> = array(self.engines, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(n, v)| (n, f64::from_bits(v)))
                    .collect();
                super::adapter_busy(&items)
            };
            let mut keys: Vec<&String> = used.keys().chain(busy.keys()).collect();
            keys.sort();
            keys.dedup();
            keys.into_iter()
                .map(|k| super::GpuStat { key: k.clone(), busy: busy.get(k).copied(), used: used.get(k).copied(), ..Default::default() })
                .collect()
        }
    }

    /// SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: one logical processor's times (100 ns units;
    /// kernel time includes idle time). 48 bytes.
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct ProcessorTimes {
        idle: i64,
        kernel: i64,
        user: i64,
        dpc: i64,
        interrupt: i64,
        interrupts: u32,
    }

    const _: () = assert!(std::mem::size_of::<ProcessorTimes>() == 48);

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, written: *mut u32) -> i32;
    }

    /// Each logical processor's busy and total time (this processor group's: up to 64).
    pub fn cpu_times() -> Option<super::CpuTimes> {
        const PROCESSOR_PERFORMANCE: u32 = 8;
        let mut buf = vec![ProcessorTimes::default(); 256];
        let mut written = 0u32;
        let size = std::mem::size_of::<ProcessorTimes>();
        // SAFETY: the buffer is owned and `len` bytes long; `written` says how much was filled.
        let status =
            unsafe { NtQuerySystemInformation(PROCESSOR_PERFORMANCE, buf.as_mut_ptr().cast(), (buf.len() * size) as u32, &mut written) };
        if status < 0 {
            return None;
        }
        let n = (written as usize / size).min(buf.len());
        let cores: Vec<(usize, super::Ticks)> = buf[..n]
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let total = (t.kernel.max(0) as u64).saturating_add(t.user.max(0) as u64);
                (i, super::Ticks { busy: total.saturating_sub(t.idle.max(0) as u64), total })
            })
            .collect();
        let all = cores.iter().fold(super::Ticks::default(), |a, (_, t)| super::Ticks { busy: a.busy + t.busy, total: a.total + t.total });
        (!cores.is_empty()).then_some(super::CpuTimes { all, cores })
    }

    /// A COM interface id.
    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    /// IDXGIFactory1.
    const IID_DXGI_FACTORY1: Guid =
        Guid { data1: 0x770a_ae78, data2: 0xf26f, data3: 0x4dba, data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87] };

    /// DXGI_ADAPTER_DESC1.
    #[repr(C)]
    struct AdapterDesc {
        description: [u16; 128],
        vendor: u32,
        device: u32,
        subsys: u32,
        revision: u32,
        dedicated_video: usize,
        dedicated_system: usize,
        shared_system: usize,
        luid_low: u32,
        luid_high: i32,
        flags: u32,
    }

    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

    #[link(name = "dxgi")]
    unsafe extern "system" {
        fn CreateDXGIFactory1(riid: *const Guid, factory: *mut *mut c_void) -> i32;
    }

    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    type EnumAdapters1 = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type GetDesc1 = unsafe extern "system" fn(*mut c_void, *mut AdapterDesc) -> i32;

    /// A COM object's method: slot `i` of its vtable.
    ///
    /// SAFETY: `obj` is a live COM object whose interface has a method at slot `i`.
    unsafe fn slot(obj: *mut c_void, i: usize) -> *const c_void {
        unsafe { *(*(obj as *const *const *const c_void)).add(i) }
    }

    /// Each hardware graphics card DXGI lists (not the software renderer): its name and dedicated
    /// memory, keyed as the GPU counters key its adapter. Read once when the view opens.
    pub fn adapters() -> Vec<super::GpuStat> {
        let mut out = Vec::new();
        // SAFETY: plain COM through the vtables of IDXGIFactory1 (IUnknown::Release at slot 2,
        // EnumAdapters1 at 12) and IDXGIAdapter1 (Release 2, GetDesc1 10); each object got is
        // released once; `desc` is a DXGI_ADAPTER_DESC1.
        unsafe {
            let mut factory: *mut c_void = std::ptr::null_mut();
            if CreateDXGIFactory1(&IID_DXGI_FACTORY1, &mut factory) < 0 || factory.is_null() {
                return out;
            }
            let enum_adapters = std::mem::transmute::<*const c_void, EnumAdapters1>(slot(factory, 12));
            for i in 0..16 {
                let mut adapter: *mut c_void = std::ptr::null_mut();
                if enum_adapters(factory, i, &mut adapter) < 0 || adapter.is_null() {
                    break;
                }
                let get_desc = std::mem::transmute::<*const c_void, GetDesc1>(slot(adapter, 10));
                let mut desc: AdapterDesc = std::mem::zeroed();
                if get_desc(adapter, &mut desc) >= 0 && desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE == 0 {
                    let len = desc.description.iter().position(|&c| c == 0).unwrap_or(desc.description.len());
                    out.push(super::GpuStat {
                        key: format!("luid_0x{:08x}_0x{:08x}", desc.luid_high as u32, desc.luid_low),
                        name: String::from_utf16_lossy(&desc.description[..len]).trim().to_owned(),
                        total: (desc.dedicated_video > 0).then_some(desc.dedicated_video as u64),
                        ..Default::default()
                    });
                }
                std::mem::transmute::<*const c_void, Release>(slot(adapter, 2))(adapter);
            }
            std::mem::transmute::<*const c_void, Release>(slot(factory, 2))(factory);
        }
        out
    }

    /// "pid_1234_luid_…" → 1234.
    fn pid_of(instance: &str) -> Option<u32> {
        instance.strip_prefix("pid_")?.split('_').next()?.parse().ok()
    }

    /// A wildcard counter's instances: (name, raw value bits).
    fn array(counter: Counter, format: u32) -> Option<Vec<(String, u64)>> {
        // SAFETY: first call asks for the size; the buffer is u64-aligned and that big; names
        // point into the same buffer and are read before it's dropped.
        unsafe {
            let (mut bytes, mut count) = (0u32, 0u32);
            let r = PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, std::ptr::null_mut());
            if r != PDH_MORE_DATA || bytes == 0 {
                return (r == 0).then(Vec::new);
            }
            let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
            let items = buf.as_mut_ptr().cast::<Item>();
            if PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, items) != 0 {
                return None;
            }
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let it = &*items.add(i);
                if it.status != 0 || it.name.is_null() {
                    continue;
                }
                let len = (0..).take_while(|&k| *it.name.add(k) != 0).count();
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(it.name, len));
                out.push((name, it.value));
            }
            Some(out)
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn instance_pids() {
            assert_eq!(super::pid_of("pid_1234_luid_0x00000000_0x0000D1A3_phys_0_eng_0_engtype_3D"), Some(1234));
            assert_eq!(super::pid_of("_Total"), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_levels() {
        let gb = 1u64 << 30;
        let m = meminfo(
            "MemTotal:       16000000 kB\nMemFree: 1 kB\nMemAvailable:    4000000 kB\nSwapTotal:  2000000 kB\nSwapFree: 1000000 kB\n",
        )
        .unwrap();
        assert_eq!((m.free, m.limit, m.avail), (5_000_000 * 1024, 18_000_000 * 1024, 4_000_000 * 1024));
        assert!(!m.low() && m.recovered());
        // Near the commit limit: 54.6 GB limit, 0.4 GB left.
        let out = Memory { free: 4 * gb / 10, limit: 546 * gb / 10, ram: 36 * gb, avail: gb };
        assert!(out.low() && !out.recovered() && out.too_low_to_start());
        let tight = Memory { free: 3 * gb, limit: 546 * gb / 10, ram: 36 * gb, avail: gb };
        assert!(tight.low() && !tight.recovered() && !tight.too_low_to_start());
        assert!(meminfo("nothing").is_none());
        if let Some(now) = memory() {
            assert!(now.free <= now.limit && now.limit > 0 && now.avail <= now.ram);
        }
    }

    #[test]
    fn boot_and_names() {
        assert_eq!(btime("cpu  1 2 3\nbtime 1764669600\nprocesses 9\n"), Some(1_764_669_600));
        assert_eq!(btime("cpu 1\n"), None);
        if let Some(b) = boot_time() {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
            assert!(b <= now && b > 1_500_000_000, "booted in the past");
        }
        assert!(names().contains_key(&std::process::id()), "this test's own process");
    }

    #[test]
    fn command_lines() {
        assert_eq!(args_line(b"node\0/usr/bin/claude\0--resume\0abc\0"), Some("node /usr/bin/claude --resume abc".to_owned()));
        assert_eq!(args_line(b""), None, "a kernel thread has none");
        let long = args_line(&[b'x'; 2000]).unwrap();
        assert_eq!((long.chars().count(), long.ends_with('…')), (CMDLINE_MAX, true));
        if cfg!(target_os = "linux") {
            assert!(cmdline(std::process::id()).is_some(), "this test's own command line");
        } else {
            assert_eq!(cmdline(std::process::id()), None);
        }
    }

    fn p(ppid: u32, cpu: f64, mem: u64) -> Proc {
        Proc { ppid, name: String::new(), cpu, mem, gpu: None, vram: None }
    }

    #[test]
    fn a_stranger_with_a_reused_parent_is_not_killed() {
        // cmd.exe (10) started node (20), which started a shell (30).
        let all = [(1, 0, Some(1)), (10, 1, Some(100)), (20, 10, Some(101)), (30, 20, Some(102)), (40, 20, Some(5)), (50, 20, None)];
        assert_eq!(started_under(10, &all), [10, 20, 30], "40 is older than its \"parent\", 50 can't be read");
        assert_eq!(started_under(30, &all), [30]);
        assert_eq!(started_under(99, &all), [99], "already gone");
        assert_eq!(started_under(7, &[(7, 8, Some(1)), (8, 7, Some(1))]), [7, 8], "a loop ends");
    }

    #[test]
    fn trees_and_totals() {
        let s = Sample {
            procs: HashMap::from([(1, p(0, 1.0, 10)), (2, p(1, 2.0, 20)), (3, p(2, 3.0, 30)), (4, p(9, 4.0, 40)), (5, p(5, 0.0, 1))]),
        };
        assert_eq!(s.tree(1), [1, 2, 3]);
        assert_eq!(s.tree(4), [4]);
        assert!(s.tree(42).is_empty(), "not running");
        assert_eq!(s.tree(5), [5], "its own parent: no loop");
        let t = s.total(&s.tree(1));
        assert_eq!((t.cpu, t.mem, t.count, t.gpu), (6.0, 60, 3, None));
    }

    /// By hand: `cargo test -p termcode-core gpu_users -- --ignored --nocapture` lists processes
    /// using the GPU or its memory now.
    #[test]
    #[ignore]
    fn gpu_users() {
        let mut s = Sampler::new();
        s.sample();
        std::thread::sleep(Duration::from_millis(1000));
        let mut v: Vec<_> = s.sample().procs.into_iter().filter(|(_, p)| p.gpu.unwrap_or(0.0) > 0.0 || p.vram.unwrap_or(0) > 0).collect();
        v.sort_by_key(|(_, p)| std::cmp::Reverse(p.vram));
        for (pid, p) in v.iter().take(12) {
            println!(
                "{pid:>6} {:<24} gpu {:>5.1}% vram {:>6} MB cpu {:>5.1}% mem {:>6} MB",
                p.name,
                p.gpu.unwrap_or(0.0),
                p.vram.unwrap_or(0) >> 20,
                p.cpu,
                p.mem >> 20
            );
        }
        assert!(!v.is_empty() || !cfg!(windows), "some process uses the GPU on Windows");
    }

    #[test]
    fn cpu_use_from_proc_stat() {
        let a = proc_stat_cpu(
            "cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0 0 0\nintr 1 2\nbtime 1\n",
        )
        .unwrap();
        assert_eq!((a.all, a.cores.len()), (Ticks { busy: 200, total: 1000 }, 2));
        // cpu0 busy all the time since, cpu1 idle (iowait counts as idle); guest time (the 9th
        // field) is inside user already, so not added again.
        let b = proc_stat_cpu("cpu  200 0 100 880 20 0 0 0 50 0\ncpu0 150 0 50 400 0 0 0 0 50 0\ncpu1 50 0 50 480 20 0 0 0 0 0\n").unwrap();
        assert_eq!(cpu_use(&a, &b), (Some(50.0), vec![100.0, 0.0]));
        // No time passed for a core, or a core just brought online: 0.
        let c = proc_stat_cpu("cpu  300 0 100 980 20 0 0 0\ncpu0 150 0 50 400 0 0 0 0\ncpu1 50 0 50 480 20 0 0 0\ncpu7 1 0 0 1 0 0 0 0\n")
            .unwrap();
        assert_eq!(cpu_use(&b, &c), (Some(50.0), vec![0.0, 0.0, 0.0]));
        assert_eq!(busy_pct(Ticks { busy: 5, total: 10 }, Ticks { busy: 4, total: 20 }), None, "counters went back");
        assert!(proc_stat_cpu("intr 1\n").is_none());
        let d = proc_stat_cpu("cpu  1 0 0 1\ncpu10 1 0 0 1\ncpu2 1 0 0 1\n").unwrap();
        assert_eq!(d.cores.iter().map(|c| c.0).collect::<Vec<_>>(), [2, 10], "by number, not by text");
        if cfg!(any(target_os = "linux", windows)) {
            assert!(cpu_times().is_some_and(|t| !t.cores.is_empty() && t.all.total > 0));
        }
    }

    #[test]
    fn nvidia_smi_lines() {
        let mib = 1u64 << 20;
        // An nvidia-smi line (a Quadro P1000, which printed no name), with a name added last
        // as throbac's query asks.
        assert_eq!(
            nvidia("0, 790, 4096, 40, Quadro P1000\n"),
            [GpuStat {
                key: "nvidia 0".into(),
                name: "Quadro P1000".into(),
                busy: Some(0.0),
                used: Some(790 * mib),
                total: Some(4096 * mib),
                temp: Some(40.0)
            }]
        );
        assert_eq!(nvidia("0, 790, 4096, 40").first().map(|g| g.name.as_str()), Some(""), "no name");
        let two = nvidia("12, 1024, 8192, 65, NVIDIA GeForce RTX 3070\n[N/A], 300, 6144, [Not Supported], Quadro P2000, rev b\n");
        assert_eq!((two.len(), two[0].busy, two[0].name.as_str()), (2, Some(12.0), "NVIDIA GeForce RTX 3070"));
        assert_eq!(
            (two[1].busy, two[1].temp, two[1].used, two[1].name.as_str(), two[1].key.as_str()),
            (None, None, Some(300 * mib), "Quadro P2000, rev b", "nvidia 1")
        );
        assert!(nvidia("").is_empty());
        assert!(nvidia("NVIDIA-SMI has failed because it couldn't communicate with the NVIDIA driver.\n").is_empty());
        assert!(nvidia("[N/A], [N/A], [N/A], [N/A], Tesla\n").is_empty(), "nothing readable");
    }

    fn sensor(chip: &str, label: &str, path: &str) -> Sensor {
        Sensor { chip: chip.into(), label: label.into(), path: path.into() }
    }

    #[test]
    fn cpu_temperature_sensor() {
        let pick = |hw: &[Sensor], zones: &[Sensor]| {
            cpu_sensors(hw, zones).into_iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        let nvme = sensor("nvme", "Composite", "nvme");
        let intel = [
            nvme.clone(),
            sensor("coretemp", "Core 0", "core0"),
            sensor("coretemp", "Package id 0", "package"),
            sensor("acpitz", "", "acpi"),
        ];
        assert_eq!(pick(&intel, &[]), ["package"]);
        let amd = [sensor("amdgpu", "edge", "gpu"), sensor("k10temp", "Tccd1", "ccd1"), sensor("k10temp", "Tctl", "tctl")];
        assert_eq!(pick(&amd, &[]), ["tctl"]);
        // No package or Tctl: all of the chip's sensors (the hottest is shown).
        assert_eq!(pick(&[sensor("coretemp", "Core 0", "c0"), sensor("coretemp", "Core 1", "c1")], &[]), ["c0", "c1"]);
        // A board's CPU sensor; else any that isn't a drive's, a graphics card's or wifi's.
        assert_eq!(pick(&[nvme.clone(), sensor("nct6775", "SYSTIN", "sys"), sensor("nct6775", "CPUTIN", "cpu")], &[]), ["cpu"]);
        assert_eq!(
            pick(&[nvme.clone(), sensor("amdgpu", "edge", "gpu"), sensor("iwlwifi_1", "", "wifi"), sensor("acpitz", "", "acpi")], &[]),
            ["acpi"]
        );
        // Only drives and cards in hwmon: the thermal zones, the CPU package's first.
        let zones = [sensor("acpitz", "", "zone0"), sensor("x86_pkg_temp", "", "zone1")];
        assert_eq!(pick(std::slice::from_ref(&nvme), &zones), ["zone1"]);
        assert_eq!(pick(&[nvme], &zones[..1]), ["zone0"]);
        assert!(pick(&[], &[]).is_empty());
        assert!(sensible(45.0) && !sensible(0.0) && !sensible(127.0) && !sensible(-273.0));
        assert!(is_card("card0") && is_card("card12") && !is_card("card0-DP-1") && !is_card("card") && !is_card("renderD128"));
    }

    #[test]
    fn windows_gpu_counters() {
        let k = "luid_0x00000000_0x0000d1a3";
        assert_eq!(adapter_key("pid_1234_luid_0x00000000_0x0000D1A3_phys_0_eng_3_engtype_3D").as_deref(), Some(k));
        assert_eq!(adapter_key("luid_0x00000000_0x0000D1A3_phys_1").as_deref(), Some(k), "linked parts are one card");
        assert_eq!(adapter_key("_Total"), None);
        let items: Vec<(String, f64)> = [
            ("pid_1_luid_0x00000000_0x0000D1A3_phys_0_eng_0_engtype_3D", 30.0),
            ("pid_2_luid_0x00000000_0x0000D1A3_phys_0_eng_0_engtype_3D", 25.0),
            ("pid_2_luid_0x00000000_0x0000D1A3_phys_0_eng_5_engtype_Copy", 70.0),
            ("pid_3_luid_0x00000000_0x0000BEEF_phys_0_eng_0_engtype_3D", 10.0),
            ("pid_3_luid_0x00000000_0x0000BEEF_phys_0_eng_1_engtype_VideoDecode", 80.0),
            ("pid_4_luid_0x00000000_0x0000BEEF_phys_0_eng_1_engtype_VideoDecode", 80.0),
        ]
        .iter()
        .map(|(n, v)| ((*n).to_owned(), *v))
        .collect();
        let busy = adapter_busy(&items);
        assert_eq!(busy[k], 70.0, "the busiest engine (3D: 55, Copy: 70), not their sum");
        assert_eq!(busy["luid_0x00000000_0x0000beef"], 100.0, "at most 100");
    }

    #[test]
    fn cards_merged_from_each_source() {
        let card = |key: &str, name: &str| GpuStat { key: key.into(), name: name.into(), ..GpuStat::default() };
        let by_name = |a: &GpuStat, b: &GpuStat| card_name(&a.name) == card_name(&b.name);
        // DXGI's cards, then the GPU counters' figures by adapter.
        let mut cards =
            vec![GpuStat { total: Some(4 << 30), ..card("luid_a", "NVIDIA Quadro P1000") }, card("luid_b", "Intel(R) UHD Graphics 630")];
        merge_cards(
            &mut cards,
            vec![GpuStat { busy: Some(12.0), used: Some(1 << 30), ..card("luid_a", "") }, card("luid_gone", "")],
            |a, b| a.key == b.key,
        );
        assert_eq!(
            (cards.len(), cards[0].busy, cards[0].used),
            (2, Some(12.0), Some(1 << 30)),
            "a counter without a DXGI card isn't added"
        );
        // nvidia-smi by name: its temperature added, the counters' figures kept.
        merge_cards(
            &mut cards,
            vec![GpuStat { busy: Some(99.0), temp: Some(51.0), total: Some(1), ..card("nvidia 0", "Quadro P1000") }],
            by_name,
        );
        assert_eq!((cards[0].temp, cards[0].busy, cards[0].total, cards[1].temp), (Some(51.0), Some(12.0), Some(4 << 30), None));
        // DXGI failed: the other source's cards as they are.
        let mut none = Vec::new();
        merge_cards(&mut none, vec![card("nvidia 0", "Quadro P1000")], by_name);
        assert_eq!(none.len(), 1);
        // Two of the same card: each nvidia-smi line to its own.
        let mut twins = vec![card("a", "NVIDIA RTX 4090"), card("b", "NVIDIA RTX 4090")];
        merge_cards(
            &mut twins,
            vec![
                GpuStat { temp: Some(40.0), ..card("n0", "NVIDIA RTX 4090") },
                GpuStat { temp: Some(60.0), ..card("n1", "NVIDIA RTX 4090") },
            ],
            by_name,
        );
        assert_eq!((twins[0].temp, twins[1].temp), (Some(40.0), Some(60.0)));
    }

    /// By hand: `cargo test -p termcode-core pc_now -- --ignored --nocapture` prints what the
    /// Resources view's summary reads (runs nvidia-smi where there is one).
    #[test]
    #[ignore]
    fn pc_now() {
        let mut s = PcSampler::new();
        std::thread::sleep(Duration::from_millis(500));
        let pc = s.read();
        println!(
            "cpu {:?} cores {:?} cpu temp {:?}",
            pc.cpu.map(|c| c.round()),
            pc.cores.iter().map(|c| c.round()).collect::<Vec<_>>(),
            pc.cpu_temp
        );
        for g in &pc.gpus {
            println!("{g:?}");
        }
        assert!(pc.cpu.is_some() || !cfg!(any(target_os = "linux", windows)));
    }

    /// This test's own process shows up, with memory, and a busy loop shows CPU use.
    #[test]
    fn samples_this_process() {
        let mut s = Sampler::new();
        let me = std::process::id();
        let first = s.sample();
        assert!(first.procs.get(&me).is_some_and(|p| p.mem > 0), "own process with memory");
        let until = Instant::now() + Duration::from_millis(300);
        let mut x = 0u64;
        while Instant::now() < until {
            x = x.wrapping_add(1);
        }
        std::hint::black_box(x);
        let second = s.sample();
        assert!(second.procs[&me].cpu > 0.0, "busy loop shows CPU use");
    }
}
