//! Zero-fork Linux sysfs/procfs telemetry sensors & CPU topology discovery.
//! Pure Rust `std` — zero external dependencies.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::process::Command;

use crate::engine::TempTrend;
use crate::sysfs;

pub const LSP_FG_PATH: &str = "/data/system/hyperservo_fg";

#[derive(Debug, Clone)]
pub struct CpuPolicy {
    pub path: PathBuf,
    pub name: String,
    pub hw_max_khz: u64,
    pub avail_khz: Vec<u64>,
    pub related_cpus: Vec<u32>,
}

#[derive(Debug, Clone)]
pub struct CpuTopology {
    pub policies: Vec<CpuPolicy>, // sorted ascending by hw_max_khz
    pub eff_idx: usize,
    pub big_indices: Vec<usize>,
    pub prime_idx: usize,
    pub ok: bool,
    pub reason: String,
}

impl CpuTopology {
    pub fn invalid(reason: impl Into<String>) -> Self {
        Self {
            policies: Vec::new(),
            eff_idx: 0,
            big_indices: Vec::new(),
            prime_idx: 0,
            ok: false,
            reason: reason.into(),
        }
    }
}

/// Parse Linux CPU list format like `"0-3"`, `"0 1 2 3"`, `"0,2-3"`.
pub fn expand_cpu_list(raw: &str) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for tok in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        if let Some((a, b)) = t.split_once('-') {
            let start: u32 = a.trim().parse().ok()?;
            let end: u32 = b.trim().parse().ok()?;
            if start > end || end > 128 {
                return None;
            }
            for c in start..=end {
                out.push(c);
            }
        } else {
            let c: u32 = t.parse().ok()?;
            if c > 128 {
                return None;
            }
            out.push(c);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Discover and validate 2/3/4-cluster CPU topology under `cpubase`.
pub fn discover_cpu_topology(cpubase: &Path) -> CpuTopology {
    let rd = match fs::read_dir(cpubase) {
        Ok(r) => r,
        Err(_) => return CpuTopology::invalid("cpubase_unreadable"),
    };

    let mut policies = Vec::new();
    let mut seen_cpus: HashSet<u32> = HashSet::new();

    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("policy")
            || name.len() <= 6
            || !name[6..].bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let hw_max_khz = match sysfs::read_u64(path.join("cpuinfo_max_freq"))
            .filter(|&v| v > 0)
            .or_else(|| sysfs::read_u64(path.join("scaling_max_freq")).filter(|&v| v > 0))
            .or_else(|| {
                sysfs::read_trim(path.join("scaling_available_frequencies"))
                    .and_then(|s| s.split_whitespace().filter_map(|t| t.parse::<u64>().ok()).max())
                    .filter(|&v| v > 0)
            }) {
            Some(v) => v,
            None => continue,
        };
        let raw_cpus = sysfs::read_trim(path.join("related_cpus"))
            .or_else(|| sysfs::read_trim(path.join("affected_cpus")))
            .unwrap_or_default();
        let related_cpus = match expand_cpu_list(&raw_cpus) {
            Some(v) => v,
            None => return CpuTopology::invalid(format!("empty_or_bad_cpus:{}", name)),
        };
        for &cid in &related_cpus {
            if !seen_cpus.insert(cid) {
                return CpuTopology::invalid(format!("overlap_cpu_{}:{}", cid, name));
            }
        }
        let mut avail_khz: Vec<u64> = sysfs::read_trim(path.join("scaling_available_frequencies"))
            .map(|s| {
                s.split_whitespace()
                    .filter_map(|t| t.parse::<u64>().ok())
                    .collect()
            })
            .unwrap_or_default();
        avail_khz.sort_unstable();
        avail_khz.dedup();

        policies.push(CpuPolicy {
            path,
            name,
            hw_max_khz,
            avail_khz,
            related_cpus,
        });
    }

    let cnt = policies.len();
    if !(2..=4).contains(&cnt) {
        return CpuTopology::invalid(format!("policy_count_{}_expect_2_to_4", cnt));
    }

    policies.sort_by_key(|p| p.hw_max_khz);
    if policies[0].hw_max_khz >= policies[cnt - 1].hw_max_khz {
        return CpuTopology::invalid(format!(
            "indistinguishable_freq:{}_{}",
            policies[0].hw_max_khz,
            policies[cnt - 1].hw_max_khz
        ));
    }

    let eff_idx = 0;
    let prime_idx = cnt - 1;
    let big_indices = if cnt == 3 {
        vec![1]
    } else if cnt == 4 {
        vec![1, 2]
    } else {
        Vec::new()
    };

    let reason = format!(
        "ok({}c):{}/{}",
        cnt, policies[eff_idx].name, policies[prime_idx].name
    );

    CpuTopology {
        policies,
        eff_idx,
        big_indices,
        prime_idx,
        ok: true,
        reason,
    }
}

/// Zero-fork `/proc/stat` delta CPU utilization sampler with minimum interval guard & EMA smoothing.
#[derive(Debug, Default)]
pub struct CpuStatSampler {
    prev_total: u64,
    prev_idle: u64,
    initialized: bool,
    last_sample_at: Option<Instant>,
    last_util: u8,
    last_procs: u16,
    has_ema: bool,
}

impl CpuStatSampler {
    /// Minimum elapsed milliseconds between two `/proc/stat` delta reads to prevent 0-jiffy 0%/100% corruption.
    const MIN_INTERVAL_MS: u128 = 400;

    /// Reset sampling baseline (e.g. on screen-off -> screen-on wake) to avoid stale sleep-delta spikes.
    pub fn reset(&mut self) {
        self.initialized = false;
        self.prev_total = 0;
        self.prev_idle = 0;
        self.last_sample_at = None;
        self.last_util = 0;
        self.last_procs = 0;
        self.has_ema = false;
    }

    /// Pure delta + EMA helper (testable without `/proc/stat`).
    pub fn feed_raw(&mut self, total: u64, idle: u64, procs_running: u16, elapsed_ms: u128) -> (u8, u16) {
        if self.initialized && elapsed_ms < Self::MIN_INTERVAL_MS {
            return (self.last_util, procs_running.max(self.last_procs));
        }

        let util = if !self.initialized {
            self.initialized = true;
            0
        } else {
            let dt = total.saturating_sub(self.prev_total);
            let di = idle.saturating_sub(self.prev_idle);
            if dt > 0 {
                let busy = dt.saturating_sub(di);
                let raw_util = ((busy * 100) / dt).min(100) as u8;
                if self.has_ema {
                    ((raw_util as u16 * 6 + self.last_util as u16 * 4 + 5) / 10).min(100) as u8
                } else {
                    self.has_ema = true;
                    raw_util
                }
            } else {
                self.last_util
            }
        };

        self.prev_total = total;
        self.prev_idle = idle;
        self.last_util = util;
        self.last_procs = procs_running;
        (util, procs_running)
    }

    /// Sample overall CPU utilization (0..100) and `procs_running` from `/proc/stat`.
    pub fn sample(&mut self) -> (u8, u16) {
        let now = Instant::now();
        let elapsed_ms = self
            .last_sample_at
            .map(|t| now.saturating_duration_since(t).as_millis())
            .unwrap_or(Self::MIN_INTERVAL_MS);

        if self.initialized && elapsed_ms < Self::MIN_INTERVAL_MS {
            return (self.last_util, self.last_procs);
        }

        let raw = match fs::read_to_string("/proc/stat") {
            Ok(s) => s,
            Err(_) => return (self.last_util, self.last_procs),
        };
        let mut total = 0u64;
        let mut idle = 0u64;
        let mut procs_running = 0u16;

        for line in raw.lines() {
            if let Some(rest) = line.strip_prefix("cpu ") {
                let vals: Vec<u64> = rest
                    .split_whitespace()
                    .filter_map(|t| t.parse::<u64>().ok())
                    .collect();
                if vals.len() >= 4 {
                    total = vals.iter().sum();
                    idle = vals[3].saturating_add(*vals.get(4).unwrap_or(&0));
                }
            } else if let Some(rest) = line.strip_prefix("procs_running ") {
                procs_running = rest.trim().parse::<u16>().unwrap_or(0);
            }
        }

        self.last_sample_at = Some(now);
        self.feed_raw(total, idle, procs_running, elapsed_ms)
    }
}

/// Compute highest current frequency percentage (0..100) across `big` and `prime` clusters.
pub fn read_big_freq_pct(topo: &CpuTopology) -> u8 {
    if !topo.ok {
        return 0;
    }
    let mut best_pct = 0u8;
    let mut check_indices = topo.big_indices.clone();
    check_indices.push(topo.prime_idx);

    for idx in check_indices {
        if let Some(pol) = topo.policies.get(idx) {
            if pol.hw_max_khz > 0 {
                if let Some(cur) = sysfs::read_u64(pol.path.join("scaling_cur_freq")) {
                    let pct = ((cur * 100) / pol.hw_max_khz).min(100) as u8;
                    if pct > best_pct {
                        best_pct = pct;
                    }
                }
            }
        }
    }
    best_pct
}

fn read_devfreq_gpu_high(devfreq_dir: &Path) -> bool {
    let cur = match sysfs::read_u64(devfreq_dir.join("cur_freq")) {
        Some(v) if v > 0 => v,
        _ => return false,
    };
    let mut max_freq = sysfs::read_u64(devfreq_dir.join("max_freq")).unwrap_or(0);
    if let Some(avail) = sysfs::read_trim(devfreq_dir.join("available_frequencies")) {
        for tok in avail.split_whitespace() {
            if let Ok(v) = tok.parse::<u64>() {
                if v > max_freq {
                    max_freq = v;
                }
            }
        }
    }
    max_freq > 0 && (cur.saturating_mul(100) / max_freq) >= 55
}

/// Zero-fork GPU load (0..100) & high-freq indicator (MTK GED / QCOM KGSL / XRING & Mali devfreq).
pub fn read_gpu_telemetry() -> (u8, bool) {
    let mut freq_high = false;

    // Check QCOM KGSL freq
    if let (Some(cur), Some(max)) = (
        sysfs::read_u64("/sys/class/kgsl/kgsl-3d0/gpuclk"),
        sysfs::read_u64("/sys/class/kgsl/kgsl-3d0/max_gpuclk"),
    ) {
        if max > 0 && (cur * 100 / max) >= 45 {
            freq_high = true;
        }
    }

    // 1) MTK GED gpu_utilization
    if let Some(line) = sysfs::read_trim("/sys/kernel/ged/hal/gpu_utilization") {
        if let Some(tok) = line.split_whitespace().next() {
            if let Ok(v) = tok.parse::<u8>() {
                if v <= 100 {
                    return (v, freq_high || v >= 45);
                }
            }
        }
    }

    // 2) QCOM KGSL gpu_busy_percentage
    if let Some(line) = sysfs::read_trim("/sys/class/kgsl/kgsl-3d0/gpu_busy_percentage") {
        let cleaned = line.trim_end_matches('%').trim();
        if let Ok(v) = cleaned.parse::<u8>() {
            if v <= 100 {
                return (v, freq_high || v >= 45);
            }
        }
    }

    // 3) XRING O1 / Mali devfreq GPU frequency ratio fallback
    if !freq_high {
        let xring_gpufreq = Path::new("/sys/class/devfreq/gpufreq");
        if xring_gpufreq.exists() {
            freq_high = read_devfreq_gpu_high(xring_gpufreq);
        } else if let Ok(rd) = fs::read_dir("/sys/class/devfreq") {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.contains("gpu") || name.contains("mali") {
                    if read_devfreq_gpu_high(&entry.path()) {
                        freq_high = true;
                        break;
                    }
                }
            }
        }
    }

    (0, freq_high)
}

/// Thermal zone sampler with multi-zone max discovery and trend tracking.
#[derive(Debug, Default)]
pub struct ThermalSampler {
    cpu_zones: Vec<(PathBuf, String)>,
    prev_cpu_temp: Option<i32>,
    discovered: bool,
}

impl ThermalSampler {
    fn is_excluded_zone(low: &str) -> bool {
        const EXCLUDE: &[&str] = &[
            "lowtemp",
            "pause",
            "skin",
            "shell",
            "quiet",
            "modem",
            "pa_therm",
            "charger",
            "chg",
            "wifi",
            "wlan",
            "flash",
            "wireless",
            "conn",
            "battery",
            "batt",
            "bms",
            "usb",
            "cam",
            "display",
            "panel",
            "ddr",
            "ufs",
            "pmic",
            "xo_therm",
            "board",
            "ambient",
            "virtual",
            "step",
            "alarm",
            "gpu",
            "npu",
            "apu",
            "mdla",
            "vpu",
            "isp",
        ];
        EXCLUDE.iter().any(|k| low.contains(k))
    }

    fn discover_in_dir(&mut self, thermal_root: &Path) {
        if self.discovered {
            return;
        }
        self.discovered = true;
        let mut primary: Vec<(PathBuf, String)> = Vec::new();
        let mut fallback: Vec<(PathBuf, String)> = Vec::new();
        if let Ok(rd) = fs::read_dir(thermal_root) {
            let mut zones: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|s| s.starts_with("thermal_zone"))
                        .unwrap_or(false)
                })
                .collect();
            zones.sort();

            for zp in zones {
                let ztype = match sysfs::read_trim(zp.join("type")) {
                    Some(t) => t,
                    None => continue,
                };
                let low = ztype.to_ascii_lowercase();
                if Self::is_excluded_zone(&low) {
                    continue;
                }
                let temp_path = zp.join("temp");
                // Only keep zones that actually yield a plausible temperature
                let readable = sysfs::read_i64(&temp_path)
                    .and_then(Self::normalize_temp_c)
                    .is_some();
                if !readable {
                    continue;
                }
                if low.contains("soc_max") || low.contains("mtktscpu") || low.contains("cpu") {
                    primary.push((temp_path, ztype));
                } else if low.contains("soc")
                    || low.contains("tsens_tz_sensor0")
                    || low.contains("x86_pkg_temp")
                {
                    fallback.push((temp_path, ztype));
                }
            }
        }
        self.cpu_zones = if !primary.is_empty() {
            primary
        } else {
            fallback
        };
    }

    fn discover(&mut self) {
        self.discover_in_dir(Path::new("/sys/class/thermal"));
    }

    fn normalize_temp_c(raw: i64) -> Option<i32> {
        let c = if raw.abs() >= 1000 {
            (raw / 1000) as i32
        } else if raw.abs() >= 100 {
            (raw / 10) as i32
        } else {
            raw as i32
        };
        if (5..=125).contains(&c) {
            Some(c)
        } else {
            None
        }
    }

    fn read_max_cpu_temp(&self) -> Option<(i32, String)> {
        let mut best: Option<(i32, String)> = None;
        for (path, name) in &self.cpu_zones {
            if let Some(t) = sysfs::read_i64(path).and_then(Self::normalize_temp_c) {
                if best.as_ref().map(|(bt, _)| t > *bt).unwrap_or(true) {
                    best = Some((t, name.clone()));
                }
            }
        }
        best
    }

    /// Returns `(cpu_temp_c, temp_valid, zone_name, batt_temp_c, trend)`.
    pub fn sample(&mut self) -> (i32, bool, String, i32, TempTrend) {
        self.discover();

        let best_cpu = self.read_max_cpu_temp();
        let cpu_temp = best_cpu.as_ref().map(|(t, _)| *t);

        let batt_temp = sysfs::read_i64("/sys/class/power_supply/battery/temp")
            .and_then(Self::normalize_temp_c)
            .unwrap_or(0);

        let (temp_c, valid, zone) = match best_cpu {
            Some((t, name)) => (t, true, name),
            None => (0, false, "none".to_string()),
        };

        let trend = match (self.prev_cpu_temp, cpu_temp) {
            (Some(prev), Some(cur)) if cur >= prev + 2 => TempTrend::Rising,
            (Some(prev), Some(cur)) if cur <= prev - 2 => TempTrend::Falling,
            _ => TempTrend::Stable,
        };
        if cpu_temp.is_some() {
            self.prev_cpu_temp = cpu_temp;
        }

        (temp_c, valid, zone, batt_temp, trend)
    }
}

/// Zero-fork battery percentage (0..100) and charging status.
pub fn read_battery() -> (u8, bool) {
    let cap = sysfs::read_u64("/sys/class/power_supply/battery/capacity")
        .map(|v| v.min(100) as u8)
        .unwrap_or(80);
    let status = sysfs::read_trim("/sys/class/power_supply/battery/status").unwrap_or_default();
    let charging = status.eq_ignore_ascii_case("Charging")
        || status.eq_ignore_ascii_case("Full")
        || sysfs::read_u64("/sys/class/power_supply/usb/online").unwrap_or(0) == 1
        || sysfs::read_u64("/sys/class/power_supply/ac/online").unwrap_or(0) == 1;
    (cap, charging)
}

/// Zero-fork screen-on probe across all backlight / mi_display brightness sysfs nodes.
/// Returns `Some(true)` as soon as ANY node reads > 0 (never fooled by a dummy `lcd-backlight=0`
/// node on OLED/HyperOS phones), `Some(false)` if readable nodes exist and all read 0,
/// or `None` if no readable backlight node exists.
pub fn read_screen_on_fast() -> Option<bool> {
    let mut saw_zero = false;
    let direct_candidates = [
        "/sys/class/mi_display/disp-DSI-0/brightness_clone",
        "/sys/class/backlight/panel0-backlight/brightness",
        "/sys/class/backlight/panel0-backlight/actual_brightness",
        "/sys/class/leds/lcd-backlight/brightness",
        "/sys/class/backlight/mt6370_pmu_bled/brightness",
    ];
    for p in direct_candidates {
        if let Some(v) = sysfs::read_u64(p) {
            if v > 0 {
                return Some(true);
            }
            saw_zero = true;
        }
    }
    if let Ok(rd) = fs::read_dir("/sys/class/mi_display") {
        for entry in rd.flatten() {
            if let Some(v) = sysfs::read_u64(entry.path().join("brightness_clone")) {
                if v > 0 {
                    return Some(true);
                }
                saw_zero = true;
            }
        }
    }
    if let Ok(rd) = fs::read_dir("/sys/class/backlight") {
        for entry in rd.flatten() {
            for leaf in ["brightness", "actual_brightness"] {
                if let Some(v) = sysfs::read_u64(entry.path().join(leaf)) {
                    if v > 0 {
                        return Some(true);
                    }
                    saw_zero = true;
                }
            }
        }
    }
    if let Ok(rd) = fs::read_dir("/sys/class/leds") {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.contains("backlight") {
                if let Some(v) = sysfs::read_u64(entry.path().join("brightness")) {
                    if v > 0 {
                        return Some(true);
                    }
                    saw_zero = true;
                }
            }
        }
    }
    if saw_zero { Some(false) } else { None }
}

/// Authoritative screen-on detection: zero-fork fast path when any backlight node > 0;
/// when all backlight nodes read 0 (or none exist), double-checks via `dumpsys power`
/// so OLED/HyperOS panels whose sysfs brightness reads 0 are never misclassified as screen-off.
pub fn read_screen_on() -> bool {
    let fast = read_screen_on_fast();
    if fast == Some(true) {
        return true;
    }
    if let Ok(out) = Command::new("dumpsys").arg("power").output() {
        let s = String::from_utf8_lossy(&out.stdout);
        for line in s.lines() {
            if line.contains("mWakefulness=") {
                if line.contains("Awake") {
                    return true;
                }
                if line.contains("Asleep") || line.contains("Dozing") {
                    return false;
                }
            }
            if line.contains("Display Power: state=") {
                if line.contains("state=ON") {
                    return true;
                }
                if line.contains("state=OFF") || line.contains("state=DOZE") {
                    return false;
                }
            }
        }
    }
    fast.unwrap_or(true)
}

/// Read foreground package name:
/// 1. Zero-fork LSPosed channel `/data/system/hyperservo_fg` (`pkg|ts_ms`, 180s freshness)
/// 2. Fallback to `dumpsys window displays` (`mFocusedApp` -> `mCurrentFocus`)
/// Returns `(pkg, source_label)` where source is `"lsp"` or `"dumpsys"` or `"none"`.
/// 系统覆盖层/游戏工具箱/小窗/输入法等可能短暂抢走焦点的包名
pub fn is_overlay_pkg(pkg: &str) -> bool {
    matches!(
        pkg,
        "com.android.systemui"
            | "miui.systemui.plugin"
            | "com.miui.systemui.plugin"
            | "com.miui.controlcenter"
            | "com.miui.aod"
            | "com.xiaomi.misettings"
            | "com.miui.securitycenter"
            | "com.xiaomi.joyose"
            | "com.xiaomi.gamecenter.sdk.service"
            | "com.miui.freeform"
            | "com.miui.notification"
            | "com.android.permissioncontroller"
            | "com.google.android.permissioncontroller"
            | "com.lbe.security.miui"
            | "com.sohu.inputmethod.sogou.xiaomi"
            | "com.baidu.input_mi"
            | "com.iflytek.inputmethod.miui"
            | "com.google.android.inputmethod.latin"
            | "com.tencent.wetype"
    )
}

pub fn detect_freeform_hint(window_dump: &str) -> bool {
    window_dump.contains("freeform")
        || window_dump.contains("FreeForm")
        || window_dump.contains("windowingMode=5")
        || window_dump.contains("MiuiFreeForm")
}

pub fn read_foreground_pkg(allow_dumpsys: bool) -> (String, &'static str) {
    let (pkg, src, _) = read_foreground_pkg_ex(allow_dumpsys);
    (pkg, src)
}

/// 返回 (前台包名, 来源, 是否检测到小窗/自由窗口)
pub fn read_foreground_pkg_ex(allow_dumpsys: bool) -> (String, &'static str, bool) {
    if let Some(pkg) = read_lsp_fg(Path::new(LSP_FG_PATH)) {
        if !is_overlay_pkg(&pkg) {
            return (pkg, "lsp", false);
        }
        // LSPosed 通道停留在通知栏/控制中心遮罩包名时，允许回落 dumpsys 找回底层真实应用
        if !allow_dumpsys {
            return (pkg, "lsp", false);
        }
    }
    if !allow_dumpsys {
        return (String::new(), "none", false);
    }
    let (opt_pkg, has_floating) = read_dumpsys_fg_with_hint();
    if let Some(pkg) = opt_pkg {
        return (pkg, "dumpsys", has_floating);
    }
    (String::new(), "none", has_floating)
}

/// 当焦点被系统覆盖层/游戏工具箱/通知栏占用时，从底层可见 Activity 列表找回正在运行的目标包名
pub fn find_visible_resumed_pkgs() -> Vec<String> {
    let mut pkgs = Vec::new();
    if let Ok(out) = Command::new("dumpsys").args(["activity", "activities"]).output() {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if line.contains("topResumedActivity")
                || line.contains("mResumedActivity")
                || line.contains("ResumedActivity")
            {
                if let Some(pkg) = extract_pkg_from_dumpsys_line(line) {
                    if !is_overlay_pkg(&pkg) && !pkgs.contains(&pkg) {
                        pkgs.push(pkg);
                    }
                }
            }
        }
    }
    pkgs
}

pub fn read_lsp_fg(path: &Path) -> Option<String> {
    let raw = sysfs::read_trim(path)?;
    let (pkg, ts_str) = raw.split_once('|')?;
    let pkg = pkg.trim();
    if pkg.is_empty()
        || !pkg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
    {
        return None;
    }
    let ts_ms: u64 = ts_str.trim().parse().ok()?;
    let ts_s = ts_ms / 1000;
    let now_s = sysfs::now_epoch_sec();
    let up_s = sysfs::uptime_ms() / 1000;
    if ts_s < now_s.saturating_sub(up_s) {
        return None;
    }
    let age = now_s.saturating_sub(ts_s);
    if age > 180 {
        return None;
    }
    Some(pkg.to_string())
}

fn extract_pkg_from_dumpsys_line(line: &str) -> Option<String> {
    for tok in line.split(|c: char| c.is_whitespace() || c == '{' || c == '}' || c == ',') {
        if let Some((pkg, act)) = tok.split_once('/') {
            if !pkg.is_empty()
                && !act.is_empty()
                && pkg.contains('.')
                && pkg.as_bytes()[0].is_ascii_alphabetic()
                && pkg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
            {
                return Some(pkg.to_string());
            }
        }
    }
    None
}

fn parse_fg_from_window_dump(text: &str) -> Option<String> {
    for key in ["mFocusedApp", "mCurrentFocus"] {
        let mut fallback_overlay: Option<String> = None;
        for line in text.lines() {
            if line.contains(key) {
                if let Some(pkg) = extract_pkg_from_dumpsys_line(line) {
                    if !is_overlay_pkg(&pkg) {
                        return Some(pkg);
                    }
                    if fallback_overlay.is_none() {
                        fallback_overlay = Some(pkg);
                    }
                }
            }
        }
        if fallback_overlay.is_some() {
            return fallback_overlay;
        }
    }
    None
}

fn parse_fg_from_activity_dump(text: &str) -> Option<String> {
    for key in ["topResumedActivity", "mResumedActivity", "ResumedActivity"] {
        for line in text.lines() {
            if line.contains(key) {
                if let Some(pkg) = extract_pkg_from_dumpsys_line(line) {
                    if !is_overlay_pkg(&pkg) {
                        return Some(pkg);
                    }
                }
            }
        }
    }
    None
}

fn read_dumpsys_fg_with_hint() -> (Option<String>, bool) {
    let mut has_floating = false;
    // 1) dumpsys window displays (fast path)
    if let Ok(out) = Command::new("dumpsys").args(["window", "displays"]).output() {
        let text = String::from_utf8_lossy(&out.stdout);
        has_floating = detect_freeform_hint(&text);
        if let Some(pkg) = parse_fg_from_window_dump(&text) {
            if !is_overlay_pkg(&pkg) {
                return (Some(pkg), has_floating);
            }
            // 焦点被覆盖层/游戏工具箱占用时，优先向 activity activities 找底层真实应用
            if let Ok(aout) = Command::new("dumpsys").args(["activity", "activities"]).output() {
                let atext = String::from_utf8_lossy(&aout.stdout);
                if let Some(apkg) = parse_fg_from_activity_dump(&atext) {
                    return (Some(apkg), has_floating);
                }
            }
            return (Some(pkg), has_floating);
        }
    }
    // 2) dumpsys activity activities (topResumedActivity / mResumedActivity — HyperOS 4 / Android 17 最稳兜底)
    if let Ok(out) = Command::new("dumpsys").args(["activity", "activities"]).output() {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(pkg) = parse_fg_from_activity_dump(&text) {
            return (Some(pkg), has_floating);
        }
    }
    // 3) dumpsys window 兜底
    if let Ok(out) = Command::new("dumpsys").arg("window").output() {
        let text = String::from_utf8_lossy(&out.stdout);
        if !has_floating {
            has_floating = detect_freeform_hint(&text);
        }
        if let Some(pkg) = parse_fg_from_window_dump(&text) {
            return (Some(pkg), has_floating);
        }
    }
    // 4) dumpsys activity top 末级兜底
    if let Ok(out) = Command::new("dumpsys").args(["activity", "top"]).output() {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines().rev() {
            if line.contains("ACTIVITY ") {
                if let Some(pkg) = extract_pkg_from_dumpsys_line(line) {
                    return (Some(pkg), has_floating);
                }
            }
        }
    }
    (None, has_floating)
}

/// Detect whether the device is Redmi K70 Ultra / Xiaomi 14T Pro (rothko / 2407FRK8EC).
/// Invoked once at startup and cached.
pub fn detect_is_k70u() -> bool {
    let props = [
        "ro.product.device",
        "ro.product.vendor.device",
        "ro.product.model",
        "ro.product.name",
    ];
    for p in props {
        if let Ok(out) = Command::new("getprop").arg(p).output() {
            let s = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            if s.contains("rothko")
                || s.contains("2407frk8ec")
                || (s.contains("k70") && s.contains("ultra"))
                || (s.contains("14t") && s.contains("pro"))
            {
                return true;
            }
        }
    }
    false
}


/// Cached system Battery Saver detector (checks global low_power & MIUI POWER_SAVE_MODE_OPEN).
#[derive(Debug, Default)]
pub struct SysPowersaveSampler {
    last_check_s: u64,
    cached: bool,
}

impl SysPowersaveSampler {
    fn query_setting(ns: &str, key: &str) -> bool {
        Command::new("settings")
            .args(["get", ns, key])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim() == "1")
            .unwrap_or(false)
    }

    pub fn is_on(&mut self, now_s: u64) -> bool {
        if self.last_check_s > 0 && now_s.saturating_sub(self.last_check_s) < 15 {
            return self.cached;
        }
        self.last_check_s = now_s;
        let on = Self::query_setting("global", "low_power")
            || Self::query_setting("system", "POWER_SAVE_MODE_OPEN")
            || Self::query_setting("system", "power_supersave_mode_open");
        self.cached = on;
        on
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_cpu_list_parses_ranges_and_lists() {
        assert_eq!(expand_cpu_list("0-3"), Some(vec![0, 1, 2, 3]));
        assert_eq!(expand_cpu_list("4 5 6"), Some(vec![4, 5, 6]));
        assert_eq!(expand_cpu_list("7"), Some(vec![7]));
        assert_eq!(expand_cpu_list(""), None);
    }

    #[test]
    fn extract_pkg_from_dumpsys_works() {
        let line = "  mFocusedApp=ActivityRecord{1a2b u0 com.tencent.tmgp.sgame/.SGameActivity t12}";
        assert_eq!(
            extract_pkg_from_dumpsys_line(line).as_deref(),
            Some("com.tencent.tmgp.sgame")
        );
    }

    #[test]
    fn discover_3_cluster_topology() {
        let dir = std::env::temp_dir().join(format!("hs_topo_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (pol, maxf, cpus) in [
            ("policy0", "2000000", "0 1 2 3"),
            ("policy4", "2850000", "4 5 6"),
            ("policy7", "3400000", "7"),
        ] {
            let p = dir.join(pol);
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("cpuinfo_max_freq"), format!("{}\n", maxf)).unwrap();
            fs::write(p.join("related_cpus"), format!("{}\n", cpus)).unwrap();
            fs::write(
                p.join("scaling_available_frequencies"),
                format!("900000 1400000 {}\n", maxf),
            )
            .unwrap();
        }
        let topo = discover_cpu_topology(&dir);
        assert!(topo.ok, "topology should succeed: {}", topo.reason);
        assert_eq!(topo.policies.len(), 3);
        assert_eq!(topo.policies[topo.eff_idx].name, "policy0");
        assert_eq!(topo.big_indices, vec![1]);
        assert_eq!(topo.policies[topo.prime_idx].name, "policy7");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod cpu_reset_tests {
    use super::*;

    #[test]
    fn test_cpu_sampler_reset() {
        let mut s = CpuStatSampler::default();
        let (u1, _) = s.sample();
        assert_eq!(u1, 0);
        assert!(s.initialized);
        s.reset();
        assert!(!s.initialized);
        assert_eq!(s.prev_total, 0);
        assert_eq!(s.prev_idle, 0);
        let (u2, _) = s.sample();
        assert_eq!(u2, 0);
    }

    #[test]
    fn cpu_sampler_guards_short_interval_and_smooths_ema() {
        let mut sampler = CpuStatSampler::default();
        // Baseline
        assert_eq!(sampler.feed_raw(1000, 600, 2, 1000), (0, 2));
        // 2s later: dt=200, di=100 => 50%
        assert_eq!(sampler.feed_raw(1200, 700, 3, 2000), (50, 3));
        // <400ms immediate follow-up with 0-jiffy delta must keep cached 50% instead of corrupting to 0%/100%
        assert_eq!(sampler.feed_raw(1200, 700, 3, 5), (50, 3));
        assert_eq!(sampler.feed_raw(1201, 700, 3, 10), (50, 3));
        // Next normal 2s sample: dt=200, di=40 => raw 80%, EMA = (80*6 + 50*4 + 5)/10 = 68%
        assert_eq!(sampler.feed_raw(1400, 740, 4, 2000), (68, 4));
    }

    #[test]
    fn thermal_sampler_picks_hottest_cpu_zone_and_excludes_skin() {
        let dir = std::env::temp_dir().join(format!("hs_tz_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (zn, ztype, temp) in [
            ("thermal_zone0", "cpu-0-0", "42000"),
            ("thermal_zone1", "cpu-1-7-usr", "68000"),
            ("thermal_zone2", "cpu-skin-therm", "95000"),
            ("thermal_zone3", "gpu-0", "80000"),
        ] {
            let p = dir.join(zn);
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("type"), format!("{}\n", ztype)).unwrap();
            fs::write(p.join("temp"), format!("{}\n", temp)).unwrap();
        }
        let mut sampler = ThermalSampler::default();
        sampler.discover_in_dir(&dir);
        assert_eq!(sampler.cpu_zones.len(), 2);
        let best = sampler.read_max_cpu_temp().unwrap();
        assert_eq!(best, (68, "cpu-1-7-usr".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn devfreq_gpu_high_detects_xring_ratio() {
        let dir = std::env::temp_dir().join(format!("hs_gpudev_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("available_frequencies"), "300000000 600000000 1000000000\n").unwrap();
        fs::write(dir.join("cur_freq"), "600000000\n").unwrap();
        assert!(read_devfreq_gpu_high(&dir));
        fs::write(dir.join("cur_freq"), "300000000\n").unwrap();
        assert!(!read_devfreq_gpu_high(&dir));
        let _ = fs::remove_dir_all(&dir);
    }
}
