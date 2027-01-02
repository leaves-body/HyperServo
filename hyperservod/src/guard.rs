//! Ownership tracking (`mine.*`), first-write backup (`backup.tsv`),
//! OEM thermal yield guard, and structured module/scene logging.
//! 100% file-format compatible with `common.sh`, `ctl.sh restore`, and `uninstall.sh`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::sysfs;

pub struct DirLockGuard {
    lock_dir: PathBuf,
    pid_file: PathBuf,
}

impl Drop for DirLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.pid_file);
        let _ = fs::remove_dir(&self.lock_dir);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    Ok(String),
    Clamped(String),
    Failed,
}

#[derive(Debug, Clone)]
pub struct GuardContext {
    pub rundir: PathBuf,
    pub modroot: PathBuf,
    pub cpubase: PathBuf,
    pub test_root: Option<String>,
    pub log_enable: bool,
    pub boot_id: String,
}

impl GuardContext {
    pub fn from_env() -> Self {
        let rundir = std::env::var("HYPERSERVO_RUNDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/data/adb/hyperservo"));
        let modroot = std::env::var("HYPERSERVO_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/data/adb/modules/hyperservo"));
        let cpubase = std::env::var("HYPERSERVO_CPUBASE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/sys/devices/system/cpu/cpufreq"));
        let test_root = std::env::var("HYPERSERVO_TEST_ROOT").ok();
        let boot_id = Self::read_boot_id();
        let _ = fs::create_dir_all(rundir.join("log"));
        let mut ctx = Self {
            rundir,
            modroot,
            cpubase,
            test_root,
            log_enable: false,
            boot_id,
        };
        ctx.sync_mine_boot();
        ctx
    }

    #[cfg(test)]
    pub fn for_test(base: &Path) -> Self {
        let rundir = base.join("rundir");
        let modroot = base.join("modroot");
        let cpubase = base.join("cpufreq");
        let _ = fs::create_dir_all(rundir.join("log"));
        let _ = fs::create_dir_all(&modroot);
        let _ = fs::create_dir_all(&cpubase);
        let mut ctx = Self {
            rundir,
            modroot,
            cpubase,
            test_root: Some(base.to_string_lossy().to_string()),
            log_enable: true,
            boot_id: "test-boot-1".to_string(),
        };
        ctx.sync_mine_boot();
        ctx
    }

    fn read_boot_id() -> String {
        if let Ok(env_bid) = std::env::var("HYPERSERVO_BOOT_ID") {
            if !env_bid.is_empty()
                && env_bid
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return env_bid;
            }
        }
        if let Some(bid) = sysfs::read_trim("/proc/sys/kernel/random/boot_id") {
            return bid;
        }
        "fallback_0".to_string()
    }

    pub fn cfg_path(&self) -> PathBuf {
        self.rundir.join("config.cfg")
    }

    pub fn app_cfg_path(&self) -> PathBuf {
        self.rundir.join("app_profiles.cfg")
    }

    pub fn backup_path(&self) -> PathBuf {
        self.rundir.join("backup.tsv")
    }

    pub fn log_path(&self) -> PathBuf {
        self.rundir.join("log").join("module.log")
    }

    pub fn scene_log_path(&self) -> PathBuf {
        self.rundir.join("log").join("scene.log")
    }

    pub fn state_path(&self) -> PathBuf {
        self.rundir.join("state")
    }

    pub fn scene_path(&self) -> PathBuf {
        self.rundir.join("scene")
    }

    pub fn pid_path(&self) -> PathBuf {
        self.rundir.join("scened.pid")
    }

    pub fn nodes_state_path(&self) -> PathBuf {
        self.rundir.join("nodes.state")
    }

    pub fn gpu_state_path(&self) -> PathBuf {
        self.rundir.join("gpu.state")
    }

    pub fn module_disabled(&self) -> bool {
        self.modroot.join("remove").exists()
            || self.modroot.join("disable").exists()
            || self.rundir.join("guard.disabled").exists()
            || self.rundir.join("user.disabled").exists()
            || self.rundir.join("disabled").exists()
    }

    /// Clear stale `mine.*` ownership files ONLY when `boot_id` explicitly changes across reboots.
    /// Aligned with Shell `common.sh`: uses `mine.boot_id`, and on upgrade first-run (empty/missing)
    /// only writes current `boot_id` without deleting existing `mine.*` ownership files.
    pub fn sync_mine_boot(&mut self) {
        let boot_file = self.rundir.join("mine.boot_id");
        let prev = sysfs::read_trim(&boot_file).unwrap_or_default();
        if prev.is_empty() {
            let _ = sysfs::write_atomic(&boot_file, &format!("{}\n", self.boot_id));
        } else if prev != self.boot_id {
            if let Ok(rd) = fs::read_dir(&self.rundir) {
                for entry in rd.flatten() {
                    let name = entry.file_name();
                    let s = name.to_string_lossy();
                    if s.starts_with("mine.") && s != "mine.boot_id" {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
            let _ = sysfs::write_atomic(&boot_file, &format!("{}\n", self.boot_id));
        }
    }

    /// Acquire shared directory mutex (`$RUNDIR/<name>`), compatible with Shell `apply.lock`.
    pub fn acquire_dir_lock(&self, name: &str, timeout_ms: u64) -> Option<DirLockGuard> {
        let lock_dir = self.rundir.join(name);
        let pid_file = lock_dir.join("pid");
        let my_pid = std::process::id().to_string();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            match fs::create_dir(&lock_dir) {
                Ok(()) => {
                    let _ = fs::write(&pid_file, format!("{}\n", my_pid));
                    return Some(DirLockGuard { lock_dir, pid_file });
                }
                Err(_) => {
                    // Check stale PID
                    if let Some(pid_s) = sysfs::read_trim(&pid_file) {
                        if let Ok(pid) = pid_s.parse::<u32>() {
                            if !Path::new(&format!("/proc/{}", pid)).exists() {
                                let _ = fs::remove_file(&pid_file);
                                let _ = fs::remove_dir(&lock_dir);
                                continue;
                            }
                        }
                    } else if let Ok(meta) = fs::metadata(&lock_dir) {
                        if let Ok(mod_t) = meta.modified() {
                            if mod_t.elapsed().unwrap_or_default().as_secs() > 15 {
                                let _ = fs::remove_dir(&lock_dir);
                                continue;
                            }
                        }
                    }
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
        }
    }

    fn mine_path(&self, key: &str) -> PathBuf {
        let sanitized: String = key
            .chars()
            .map(|c| if c == '/' || c == '.' { '_' } else { c })
            .collect();
        self.rundir.join(format!("mine.{}", sanitized))
    }

    pub fn mine_get(&self, key: &str) -> Option<u64> {
        sysfs::read_u64(self.mine_path(key))
    }

    pub fn mine_set(&self, key: &str, val: u64) {
        let p = self.mine_path(key);
        let _ = fs::write(p, format!("{}\n", val));
    }

    pub fn mine_del(&self, key: &str) {
        let _ = fs::remove_file(self.mine_path(key));
    }

    /// Look up the original pre-module value of `node_path` from `backup.tsv`.
    pub fn node_orig(&self, node_path: &str) -> Option<String> {
        let content = fs::read_to_string(self.backup_path()).ok()?;
        for line in content.lines() {
            if let Some((k, v)) = line.split_once('|') {
                if k == node_path {
                    return Some(v.trim_end_matches('\r').to_string());
                }
            }
        }
        None
    }

    /// Record original node value into `backup.tsv` before first write (never overwrites).
    pub fn node_backup(&self, node_path: &str) {
        if sysfs::is_writeonly(node_path) {
            return;
        }
        if self.node_orig(node_path).is_some() {
            return;
        }
        if let Some(val) = sysfs::read_trim(node_path) {
            if let Ok(mut f) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.backup_path())
            {
                let _ = writeln!(f, "{}|{}", node_path, val);
            }
        }
    }

    /// Safe kernel node write (`w()` equivalent):
    /// 1. Whitelist check
    /// 2. Skip if already equal (`norm_eq`)
    /// 3. Backup original value on first write (`backup.tsv`)
    /// 4. Write + readback verify (`Ok` vs `Clamped` vs `Failed`)
    pub fn write_node(&self, node_path: &str, val: &str) -> WriteOutcome {
        if !sysfs::node_allowed(node_path, self.test_root.as_deref()) {
            self.warn_always(&format!("拒绝写入白名单外节点: {}", node_path));
            return WriteOutcome::Failed;
        }
        if !Path::new(node_path).exists() {
            return WriteOutcome::Failed;
        }
        let writeonly = sysfs::is_writeonly(node_path);
        if !writeonly {
            if let Some(cur) = sysfs::read_trim(node_path) {
                if sysfs::norm_eq(&cur, val) {
                    return WriteOutcome::Ok(cur);
                }
            }
            self.node_backup(node_path);
        }
        if sysfs::write_raw(node_path, val).is_err() {
            return WriteOutcome::Failed;
        }
        if writeonly {
            return WriteOutcome::Ok(val.to_string());
        }
        match sysfs::read_trim(node_path) {
            Some(got) if sysfs::norm_eq(&got, val) => WriteOutcome::Ok(got),
            Some(got) => WriteOutcome::Clamped(got),
            None => WriteOutcome::Failed,
        }
    }

    /// Restore a node to its backed-up original value from `backup.tsv` (`rw()` equivalent).
    pub fn restore_node(&self, node_path: &str) -> bool {
        let orig = match self.node_orig(node_path) {
            Some(v) if !v.is_empty() => v,
            _ => return false,
        };
        matches!(
            self.write_node(node_path, &orig),
            WriteOutcome::Ok(_) | WriteOutcome::Clamped(_)
        )
    }

    fn append_rotated(path: &Path, line: &str, max_bytes: u64, keep_lines: usize) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{}", line);
        }
        if let Ok(meta) = fs::metadata(path) {
            if meta.len() > max_bytes {
                if let Ok(text) = fs::read_to_string(path) {
                    let lines: Vec<&str> = text.lines().collect();
                    let start = lines.len().saturating_sub(keep_lines);
                    let mut out = lines[start..].join("\n");
                    out.push('\n');
                    let _ = sysfs::write_atomic(path, &out);
                }
            }
        }
    }

    pub fn log_module(&self, tag: &str, msg: &str) {
        if !self.log_enable {
            return;
        }
        let ts = sysfs::format_md_hms(sysfs::now_epoch_sec());
        Self::append_rotated(
            &self.log_path(),
            &format!("{} [{}] {}", ts, tag, msg),
            262_144,
            400,
        );
    }

    /// Normal OEM-priority yield log (`[yield]`, respects `log_enable`, never alarms user as `[guard]`).
    pub fn log_yield(&self, msg: &str) {
        self.log_module("yield", msg);
    }

    pub fn warn_always(&self, msg: &str) {
        let ts = sysfs::format_md_hms(sysfs::now_epoch_sec());
        Self::append_rotated(
            &self.log_path(),
            &format!("{} [guard] {}", ts, msg),
            262_144,
            400,
        );
    }

    pub fn log_timing(&self, chain: &str, stage: &str, ms: u64, rc: i32) {
        let ts = sysfs::format_md_hms(sysfs::now_epoch_sec());
        Self::append_rotated(
            &self.log_path(),
            &format!(
                "{} [timing] chain={} stage={} ms={} rc={}",
                ts, chain, stage, ms, rc
            ),
            262_144,
            400,
        );
    }

    pub fn log_scene(&self, msg: &str) {
        if !self.log_enable {
            return;
        }
        let ts = sysfs::format_md_hms(sysfs::now_epoch_sec());
        Self::append_rotated(
            &self.scene_log_path(),
            &format!("{} {}", ts, msg),
            131_072,
            200,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "hyperservo_guard_{}_{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn first_write_backup_and_restore_preserves_original() {
        let dir = temp_dir("bak");
        let ctx = GuardContext::for_test(&dir);
        let node = dir.join("scaling_max_freq");
        fs::write(&node, "2000000\n").unwrap();

        let p = node.to_string_lossy().to_string();
        assert_eq!(ctx.write_node(&p, "1500000"), WriteOutcome::Ok("1500000".into()));
        // Second write must NOT overwrite original backup!
        assert_eq!(ctx.write_node(&p, "1200000"), WriteOutcome::Ok("1200000".into()));
        assert_eq!(ctx.node_orig(&p).as_deref(), Some("2000000"));

        assert!(ctx.restore_node(&p));
        assert_eq!(sysfs::read_trim(&node).as_deref(), Some("2000000"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mine_boot_sync_clears_stale_ownership_on_reboot() {
        let dir = temp_dir("boot");
        let mut ctx = GuardContext::for_test(&dir);
        ctx.mine_set("cpu.policy0", 1400000);
        assert_eq!(ctx.mine_get("cpu.policy0"), Some(1400000));

        ctx.boot_id = "test-boot-2".to_string();
        ctx.sync_mine_boot();
        assert_eq!(ctx.mine_get("cpu.policy0"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upgrade_first_run_missing_boot_id_preserves_mine() {
        let dir = temp_dir("boot_upgrade");
        let mut ctx = GuardContext::for_test(&dir);
        ctx.mine_set("cpu.policy0", 1400000);
        let _ = fs::remove_file(ctx.rundir.join("mine.boot_id"));
        ctx.sync_mine_boot();
        assert_eq!(ctx.mine_get("cpu.policy0"), Some(1400000));
        assert_eq!(sysfs::read_trim(&ctx.rundir.join("mine.boot_id")).as_deref(), Some("test-boot-1"));
        let _ = fs::remove_dir_all(&dir);
    }
}
