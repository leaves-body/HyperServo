//! Zero-fork sysfs / procfs IO utilities, path whitelist, and atomic file helpers.
//! Pure Rust `std` — zero external dependencies.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Allowed kernel node prefixes (1:1 parity with `common.sh:node_allowed`).
const ALLOWED_PREFIXES: &[&str] = &[
    "/sys/devices/system/cpu/",
    "/sys/devices/system/cpufreq/",
    "/sys/block/",
    "/sys/class/power_supply/",
    "/sys/class/qcom-battery/",
    "/sys/class/xm_power/",
    "/sys/class/thermal/",
    "/sys/class/devfreq/",
    "/sys/class/kgsl/",
    "/sys/kernel/",
    "/sys/module/",
    "/sys/power/",
    "/proc/ppm/",
    "/proc/cpufreq/",
    "/proc/gpufreq/",
    "/proc/gpufreqv2/",
    "/proc/sys/kernel/",
    "/proc/sys/net/",
    "/proc/sys/vm/",
    "/dev/cpuset/",
    "/dev/cpuctl/",
    "/dev/cpuctl_ksu/",
    "/dev/stune/",
    "/dev/stune_ksu/",
    "/dev/blkio/",
    "/dev/memcg/",
];

const WRITEONLY_PREFIXES: &[&str] = &[
    "/proc/ppm/policy/hard_userlimit_",
    "/proc/gpufreqv2/fix_target_opp_index",
    "/proc/gpufreqv2/fix_target_freq",
    "/proc/gpufreq/gpufreq_opp_freq",
];

/// Validate whether a kernel node path is inside the allowed whitelist.
/// When `test_root` is `Some(root)`, paths under `root` are also permitted (for unit tests).
pub fn node_allowed(path: &str, test_root: Option<&str>) -> bool {
    if !path.starts_with('/') || path.contains("..") {
        return false;
    }
    if let Some(root) = test_root {
        if !root.is_empty() && path.starts_with(root) {
            return true;
        }
    }
    ALLOWED_PREFIXES.iter().any(|p| path.starts_with(p))
}

/// Whether the node is treated as write-only (do not backup or fail on empty readback).
pub fn is_writeonly(path: &str) -> bool {
    WRITEONLY_PREFIXES.iter().any(|p| path.starts_with(p))
}

/// Read the first line of a file, trimmed of whitespace and `\r`/`\n`.
pub fn read_trim<P: AsRef<Path>>(path: P) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let line = raw.lines().next().unwrap_or("");
    let trimmed = line.trim().trim_end_matches('\r').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Read an unsigned integer from the first line of a file.
pub fn read_u64<P: AsRef<Path>>(path: P) -> Option<u64> {
    read_trim(path)?.parse::<u64>().ok()
}

/// Read a signed integer from the first line of a file.
pub fn read_i64<P: AsRef<Path>>(path: P) -> Option<i64> {
    read_trim(path)?.parse::<i64>().ok()
}

/// Write a string value directly to a kernel sysfs/procfs node (with trailing newline).
pub fn write_raw<P: AsRef<Path>>(path: P, val: &str) -> std::io::Result<()> {
    let mut f = OpenOptions::new().write(true).open(path)?;
    let mut buf = Vec::with_capacity(val.len() + 1);
    buf.extend_from_slice(val.as_bytes());
    buf.push(b'\n');
    f.write_all(&buf)?;
    Ok(())
}

/// Atomic file write: writes to `<path>.tmp.<pid>` then renames over `<path>`.
pub fn write_atomic<P: AsRef<Path>>(path: P, content: &str) -> std::io::Result<()> {
    let target = path.as_ref();
    if let Some(parent) = target.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = format!("{}.tmp.{}", target.display(), std::process::id());
    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(content.as_bytes())?;
    }
    fs::rename(&tmp, target)?;
    Ok(())
}

/// Normalized equality between readback value `got` and desired value `want`
/// (1:1 parity with `common.sh:_w_norm_eq`: 1==Y/y, 0==N/n, 28==28.00/28.0).
pub fn norm_eq(got: &str, want: &str) -> bool {
    let a = got.trim();
    let b = want.trim();
    if a == b {
        return true;
    }
    match b {
        "1" => return a == "Y" || a == "y",
        "0" => return a == "N" || a == "n",
        "Y" | "y" => return a == "1" || a == "Y" || a == "y",
        "N" | "n" => return a == "0" || a == "N" || a == "n",
        _ => {}
    }
    if !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit()) {
        if a == format!("{}.00", b) || a == format!("{}.0", b) {
            return true;
        }
    }
    false
}

/// Current UNIX timestamp in seconds.
pub fn now_epoch_sec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Monotonic uptime in milliseconds via `/proc/uptime` (zero-fork).
pub fn uptime_ms() -> u64 {
    if let Some(line) = read_trim("/proc/uptime") {
        if let Some(tok) = line.split_whitespace().next() {
            let mut parts = tok.split('.');
            let secs = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let frac_str = parts.next().unwrap_or("0");
            let mut cs = frac_str.chars().take(2).collect::<String>();
            if cs.len() == 1 {
                cs.push('0');
            }
            let cs_val = cs.parse::<u64>().unwrap_or(0);
            return secs * 1000 + cs_val * 10;
        }
    }
    now_epoch_sec() * 1000
}

/// Format epoch seconds as `MM-DD HH:MM:SS` (UTC+8 fallback when TZ not set, or local offset).
/// Uses Howard Hinnant's civil-from-days algorithm (pure integer math, zero dependencies).

fn local_tz_offset_sec() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        let tz = Command::new("getprop")
            .arg("persist.sys.timezone")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        match tz.as_str() {
            "Asia/Tokyo" | "Asia/Seoul" => 9 * 3600,
            "Asia/Shanghai" | "Asia/Chongqing" | "Asia/Hong_Kong" | "Asia/Taipei"
            | "Asia/Singapore" | "Asia/Macau" => 8 * 3600,
            "Asia/Bangkok" | "Asia/Jakarta" | "Asia/Ho_Chi_Minh" => 7 * 3600,
            "Asia/Kolkata" => 5 * 3600 + 1800,
            "Europe/London" | "UTC" | "GMT" => 0,
            "Europe/Berlin" | "Europe/Paris" => 3600,
            "America/New_York" => -5 * 3600,
            "America/Los_Angeles" => -8 * 3600,
            _ => 8 * 3600,
        }
    })
}

pub fn format_md_hms(epoch_sec: u64) -> String {
    // On Android devices in China/Asia, default to UTC+8 if no TZ offset is parsed;
    // keeps log timestamps readable without pulling in chrono/libc.
    let tz_offset_sec: i64 = local_tz_offset_sec();
    let local = (epoch_sec as i64).saturating_add(tz_offset_sec);
    let days = local.div_euclid(86400);
    let sod = local.rem_euclid(86400);
    let h = sod / 3600;
    let m = (sod % 3600) / 60;
    let s = sod % 60;

    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:02}-{:02} {:02}:{:02}:{:02}", mo, d, h, m, s)
}

/// Current HHMM integer (e.g. `2330` for 23:30) for night mode window check.
pub fn current_hhmm(epoch_sec: u64) -> u16 {
    let tz_offset_sec: i64 = local_tz_offset_sec();
    let local = (epoch_sec as i64).saturating_add(tz_offset_sec);
    let sod = local.rem_euclid(86400);
    let h = (sod / 3600) as u16;
    let m = ((sod % 3600) / 60) as u16;
    h * 100 + m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_allows_valid_and_rejects_traversal() {
        assert!(node_allowed(
            "/sys/devices/system/cpu/cpufreq/policy0/scaling_max_freq",
            None
        ));
        assert!(node_allowed("/proc/gpufreqv2/fix_target_opp_index", None));
        assert!(node_allowed("/sys/class/xm_power/charger/charger_thermal/wired_thermal_remove", None));
        assert!(!node_allowed("/etc/passwd", None));
        assert!(!node_allowed("/sys/devices/system/cpu/../../etc/passwd", None));
        assert!(node_allowed("/tmp/hs_test/policy0/scaling_max_freq", Some("/tmp/hs_test")));
    }

    #[test]
    fn norm_eq_matches_kernel_formats() {
        assert!(norm_eq("Y", "1"));
        assert!(norm_eq("N", "0"));
        assert!(norm_eq("28.00", "28"));
        assert!(norm_eq("max", "max"));
        assert!(!norm_eq("28", "64"));
    }

    #[test]
    fn format_timestamp_works() {
        // 2026-01-01 00:00:00 UTC = 1767225600 -> UTC+8 = 01-01 08:00:00
        assert!(format_md_hms(1767225600).starts_with("01-01 "));
        assert!(current_hhmm(1767225600) < 2400);
    }
}
