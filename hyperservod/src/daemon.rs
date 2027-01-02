//! Native Rust scene daemon (`hyperservod daemon`).
//! Zero-fork hot loop: reads `/proc/stat`, `cpufreq`, GPU, thermal, battery, backlight,
//! and LSPosed foreground file directly in-process; writes `$RUNDIR/scene` atomically
//! with 100% beta9 App field parity; hot-reloads `config.cfg` on mtime change.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime};

use crate::apply;
use crate::config::{AppRules, Config, Profile};
use crate::engine::{DynamicEngine, TelemetrySnapshot, TempTrend};
use crate::guard::GuardContext;
use crate::power::PowerController;
use crate::sensor::{self, CpuStatSampler, SysPowersaveSampler, ThermalSampler};
use crate::sysfs;

struct DaemonLock {
    lock_dir: PathBuf,
    pid_file: PathBuf,
    pid: u32,
}

impl DaemonLock {
    fn acquire(ctx: &GuardContext) -> Result<Self, String> {
        let lock_dir = ctx.rundir.join("scened.lock");
        let pid_file = ctx.pid_path();
        let pid = std::process::id();

        if fs::create_dir(&lock_dir).is_err() {
            let owner_pid = sysfs::read_u64(lock_dir.join("pid"))
                .or_else(|| sysfs::read_u64(&pid_file));
            let alive = owner_pid
                .map(|p| Path::new(&format!("/proc/{}", p)).exists())
                .unwrap_or(false);
            if alive {
                return Err(format!(
                    "daemon already running (pid={})",
                    owner_pid.unwrap_or(0)
                ));
            }
            // Prevent concurrent startup race where another daemon just mkdir'd lock_dir
            // and has not written its pid file yet (<3s old).
            if owner_pid.is_none() {
                if let Ok(age) = fs::metadata(&lock_dir)
                    .and_then(|m| m.modified())
                    .and_then(|t| SystemTime::now().duration_since(t).map_err(std::io::Error::other))
                {
                    if age < Duration::from_secs(3) {
                        return Err("daemon startup already in progress".to_string());
                    }
                }
            }
            let _ = fs::remove_dir_all(&lock_dir);
            fs::create_dir(&lock_dir)
                .map_err(|e| format!("failed to acquire scened.lock: {}", e))?;
        }

        let pid_str = format!("{}\n", pid);
        let _ = fs::write(lock_dir.join("pid"), &pid_str);
        let _ = sysfs::write_atomic(&pid_file, &pid_str);
        Ok(Self {
            lock_dir,
            pid_file,
            pid,
        })
    }
}

impl Drop for DaemonLock {
    fn drop(&mut self) {
        if sysfs::read_u64(self.lock_dir.join("pid")) == Some(self.pid as u64) {
            let _ = fs::remove_file(self.lock_dir.join("pid"));
            let _ = fs::remove_dir(&self.lock_dir);
        }
        if sysfs::read_u64(&self.pid_file) == Some(self.pid as u64) {
            let _ = fs::remove_file(&self.pid_file);
        }
    }
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

fn load_config_and_rules(ctx: &GuardContext) -> (Config, AppRules) {
    let mut cfg = Config::from_file(&ctx.cfg_path()).unwrap_or_else(|_| {
        Config::from_file(&ctx.modroot.join("config.cfg")).unwrap_or_default()
    });
    cfg.merge_extra_game_pkgs(&ctx.rundir.join("game_pkgs.txt"));
    let rules = AppRules::from_file(&ctx.app_cfg_path()).unwrap_or_default();
    (cfg, rules)
}

#[allow(clippy::too_many_arguments)]
fn write_scene_state(
    ctx: &GuardContext,
    profile: Profile,
    snap: &TelemetrySnapshot,
    fgsrc: &str,
    fg_rule: Option<Profile>,
    reason: &str,
    thermal_state: &str,
    temp_zone: &str,
    temp_hard: i32,
    is_game: bool,
    game_hold: bool,
    locked: bool,
) {
    let trend_str = match snap.temp_trend {
        TempTrend::Rising => "rising",
        TempTrend::Falling => "falling",
        TempTrend::Stable => "stable",
        TempTrend::Unknown => "unknown",
    };
    let fg_display = if snap.fg_pkg.is_empty() {
        "none"
    } else {
        snap.fg_pkg.as_str()
    };
    let fg_rule_str = fg_rule.map(|p| p.as_str()).unwrap_or("none");
    let updated = sysfs::format_md_hms(snap.now_sec);

    let body = format!(
        "profile={}\nscreen={}\nbattery={}\ncharging={}\ntemp={}\ntemp_valid={}\ntemp_zone={}\ntemp_hard={}\ntemp_batt={}\nforeground={}\nfgsrc={}\nfg_rule={}\nnight={}\ngame={}\ngame_hold={}\nlocked={}\nreason={}\nhyperservo_thermal_state={}\ntemp_trend={}\ncpu_util={}\ngpu_load={}\nupdated={}\n",
        profile.as_str(),
        if snap.screen_on { "on" } else { "off" },
        snap.battery_pct,
        if snap.plugged { 1 } else { 0 },
        snap.t_cpu,
        if snap.t_valid { 1 } else { 0 },
        temp_zone,
        temp_hard,
        snap.t_batt,
        fg_display,
        fgsrc,
        fg_rule_str,
        if snap.in_night_window { 1 } else { 0 },
        if is_game { 1 } else { 0 },
        if game_hold { 1 } else { 0 },
        if locked { 1 } else { 0 },
        reason,
        thermal_state,
        trend_str,
        snap.cpu_util,
        snap.gpu_load,
        updated
    );
    let _ = sysfs::write_atomic(ctx.scene_path(), &body);
}

fn is_in_night_window(cfg: &Config, hhmm: u32) -> bool {
    if !cfg.night_enable {
        return false;
    }
    if cfg.night_start <= cfg.night_end {
        hhmm >= cfg.night_start && hhmm < cfg.night_end
    } else {
        hhmm >= cfg.night_start || hhmm < cfg.night_end
    }
}

/// Run the native Rust scene daemon until disabled or `SCENE_ENABLE=0`.
/// Bounded retry & reconciliation tracker that distinguishes all 4 `ApplyOutcome` states:
/// - `FullSuccess` / `YieldedToOem`: settled, no retry (OEM thermal yield is intentional).
/// - `PartialSuccess`: records `last_applied` (core profile active) while scheduling up to 3
///   bounded reconciliation retries (`1 -> 3 -> 8` ticks) so transient auxiliary failures recover.
/// - `Failed`: preserves previous `last_applied` and retries with `0 -> 1 -> 4` tick backoff.
#[derive(Debug, Default)]
pub(crate) struct ApplyRetryTracker {
    pub last_applied: Option<Profile>,
    pub last_outcome: Option<apply::ApplyOutcome>,
    pub retry_target: Option<Profile>,
    pub fail_streak: u8,
    pub backoff_ticks: u32,
    pub reconciling_partial: bool,
}

impl ApplyRetryTracker {
    const MAX_PARTIAL_RETRIES: u8 = 3;

    pub fn should_apply(
        &mut self,
        target: Profile,
        force_reapply: bool,
        is_periodic_reapply: bool,
    ) -> bool {
        // A forced reload supersedes any old retry schedule. Periodic refreshes
        // must not bypass an active retry's backoff.
        if force_reapply {
            self.backoff_ticks = 0;
            self.retry_target = None;
            self.fail_streak = 0;
            self.reconciling_partial = false;
            return true;
        }
        if self.retry_target == Some(target) {
            if self.backoff_ticks > 0 {
                self.backoff_ticks -= 1;
                return false;
            }
            return true;
        }
        // A different target must never inherit the previous target's retry.
        if self.retry_target.is_some() {
            self.retry_target = None;
            self.fail_streak = 0;
            self.backoff_ticks = 0;
            self.reconciling_partial = false;
        }
        self.last_applied != Some(target) || is_periodic_reapply
    }

    /// Returns `(target_changed_from_prev_applied, fail_streak, next_backoff_ticks)`.
    pub fn record_outcome(
        &mut self,
        target: Profile,
        outcome: apply::ApplyOutcome,
    ) -> (bool, u8, u32) {
        self.last_outcome = Some(outcome);
        match outcome {
            apply::ApplyOutcome::FullSuccess | apply::ApplyOutcome::YieldedToOem => {
                let changed = self.last_applied != Some(target);
                self.last_applied = Some(target);
                self.reconciling_partial = false;
                self.retry_target = None;
                self.fail_streak = 0;
                self.backoff_ticks = 0;
                (changed, 0, 0)
            }
            apply::ApplyOutcome::PartialSuccess => {
                self.reconciling_partial = true;
                let changed = self.last_applied != Some(target);
                self.last_applied = Some(target);
                if self.retry_target == Some(target) {
                    self.fail_streak = self.fail_streak.saturating_add(1);
                } else {
                    self.retry_target = Some(target);
                    self.fail_streak = 1;
                }
                if self.fail_streak <= Self::MAX_PARTIAL_RETRIES {
                    self.backoff_ticks = match self.fail_streak {
                        1 => 1,
                        2 => 3,
                        _ => 8,
                    };
                } else {
                    // Exhausted bounded partial retries; stop until periodic reapply / reload / target change
                    self.retry_target = None;
                    self.reconciling_partial = false;
                    self.backoff_ticks = 0;
                }
                (changed, self.fail_streak, self.backoff_ticks)
            }
            apply::ApplyOutcome::Failed => {
                if self.retry_target == Some(target) {
                    self.fail_streak = self.fail_streak.saturating_add(1);
                } else {
                    self.retry_target = Some(target);
                    self.fail_streak = 1;
                }
                // A failed reconciliation is still pending even when the last
                // applied profile already equals the target. Bound the entire
                // partial-success chain, including subsequent hard failures.
                if self.reconciling_partial && self.fail_streak > Self::MAX_PARTIAL_RETRIES {
                    self.retry_target = None;
                    self.reconciling_partial = false;
                    self.backoff_ticks = 0;
                    return (false, self.fail_streak, 0);
                }
                self.backoff_ticks = match self.fail_streak {
                    0 | 1 => 0,
                    2 => 1,
                    _ => 4,
                };
                (false, self.fail_streak, self.backoff_ticks)
            }
        }
    }
}

/// Execution outcome of `ctl.sh link`, separating missing script from success and runtime failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShellLinkExec {
    Ok,
    MissingScript(String),
    Failed(String),
}

/// Bounded cooldown tracker for `ctl.sh link` Shell linkage.
/// - Never drops `pending` or falsifies `last_applied_hz` on repeated failure.
/// - Always validates `pending` against current `(profile, hz)` before retrying: if the target
///   changed while waiting in cooldown, discards the stale task and regenerates for current state.
#[derive(Debug, Default)]
pub(crate) struct ShellLinkTracker {
    pub last_applied_hz: Option<u32>,
    pub last_observed_hz: Option<u32>,
    pub pending: Option<(Profile, Option<u32>)>,
    pub fail_streak: u8,
    pub cooldown_ticks: u32,
    pub missing_script_logged: bool,
}

impl ShellLinkTracker {
    /// Observe current desired app Hz; returns `true` only when the desired Hz transitioned.
    pub fn observe_hz(&mut self, cur_hz: Option<u32>, force_reset: bool) -> bool {
        let transitioned = cur_hz != self.last_observed_hz;
        if transitioned || force_reset {
            self.last_observed_hz = cur_hz;
            self.fail_streak = 0;
            self.cooldown_ticks = 0;
        }
        transitioned
    }

    /// Check whether a pending retry should execute now for `(cur_prof, cur_hz)`.
    /// If the stored pending task is stale (different profile or Hz), drops the stale task
    /// and immediately regenerates a fresh linkage request for `(cur_prof, cur_hz)`.
    pub fn resolve_pending_retry(
        &mut self,
        cur_prof: Profile,
        cur_hz: Option<u32>,
    ) -> Option<(Profile, Option<u32>)> {
        let (pend_prof, pend_hz) = self.pending?;
        if (pend_prof, pend_hz) != (cur_prof, cur_hz) {
            self.pending = Some((cur_prof, cur_hz));
            self.fail_streak = 0;
            self.cooldown_ticks = 0;
            return Some((cur_prof, cur_hz));
        }
        if self.cooldown_ticks > 0 {
            self.cooldown_ticks -= 1;
            return None;
        }
        Some((cur_prof, cur_hz))
    }

    pub fn record_exec(
        &mut self,
        prof: Profile,
        hz: Option<u32>,
        res: &ShellLinkExec,
    ) -> (u8, u32) {
        match res {
            ShellLinkExec::Ok => {
                self.last_applied_hz = hz;
                self.pending = None;
                self.fail_streak = 0;
                self.cooldown_ticks = 0;
                self.missing_script_logged = false;
                (0, 0)
            }
            ShellLinkExec::MissingScript(_) => {
                // Keep pending & do not falsify last_applied_hz; use longer cooldown (12 ticks)
                self.pending = Some((prof, hz));
                self.fail_streak = self.fail_streak.saturating_add(1);
                self.cooldown_ticks = 12;
                (self.fail_streak, self.cooldown_ticks)
            }
            ShellLinkExec::Failed(_) => {
                self.pending = Some((prof, hz));
                self.fail_streak = self.fail_streak.saturating_add(1);
                self.cooldown_ticks = match self.fail_streak {
                    0 | 1 => 0,
                    2 => 1,
                    _ => 6,
                };
                (self.fail_streak, self.cooldown_ticks)
            }
        }
    }
}

pub fn run_daemon(mut ctx: GuardContext) -> i32 {
    if ctx.module_disabled() {
        return 0;
    }

    let _lock = match DaemonLock::acquire(&ctx) {
        Ok(l) => l,
        Err(e) => {
            ctx.warn_always(&format!("hyperservod daemon 退出: {}", e));
            return 1;
        }
    };

    let is_k70u = sensor::detect_is_k70u();
    let (mut cfg, mut rules) = load_config_and_rules(&ctx);
    ctx.log_enable = cfg.log_enable;
    if !cfg.unknown_keys.is_empty() {
        ctx.warn_always(&format!("config.cfg 含未知配置键(已忽略): {}", cfg.unknown_keys.join(", ")));
    }
    for w in &cfg.config_warnings {
        if w.starts_with("FENCE_BATT_MAX_C(") {
            ctx.log_module("info", &format!("温控策略提示: {}", w));
        } else {
            ctx.warn_always(&format!("配置校验: {}", w));
        }
    }
    let mut cfg_mtime = file_mtime(&ctx.cfg_path());
    let mut rules_mtime = file_mtime(&ctx.app_cfg_path());

    if cfg.daemon_settle_s > 0 {
        let up_s = sysfs::uptime_ms() / 1000;
        if up_s < 120 {
            thread::sleep(Duration::from_secs(cfg.daemon_settle_s.min(15) as u64));
        }
    }

    let topo = sensor::discover_cpu_topology(&ctx.cpubase);
    let mut cpu_sampler = CpuStatSampler::default();
    let mut thermal_sampler = ThermalSampler::default();
    let mut sys_ps_sampler = SysPowersaveSampler::default();
    let mut engine = DynamicEngine::default();

    let _ = cpu_sampler.sample();

    let mut power = PowerController::default();
    let mut apply_tracker = ApplyRetryTracker::default();
    let mut shell_link = ShellLinkTracker::default();
    let mut prev_global_sf = false;
    let mut ticks_since_apply: u32 = 0;
    let mut screen_off_since: Option<u64> = None;
    let mut was_screen_on: bool = sensor::read_screen_on();
    let mut wake_cpu_override: Option<(u8, u16)> = None;

    ctx.log_module(
        "daemon",
        &format!(
            "hyperservod daemon started (pid={}, build={}, k70u={}, topo={})",
            std::process::id(),
            crate::config::BUILD_ID,
            is_k70u,
            topo.reason
        ),
    );

    loop {
        if ctx.module_disabled() {
            power.restore_all(&ctx);
            ctx.log_module("daemon", "检测到模块停用标记，调用 ctl.sh restore 后退出");
            let ctl = ctx.modroot.join("bin").join("ctl.sh");
            if ctl.exists() {
                let _ = Command::new("sh")
                    .arg(&ctl)
                    .arg("restore")
                    .env("HYPERSERVO_ROOT", &ctx.modroot)
                    .status();
            }
            break;
        }

        let reload_req_path = ctx.rundir.join("reload.req");
        let mut force_reapply = false;
        let has_reload_req = reload_req_path.exists();
        if has_reload_req {
            let _ = fs::remove_file(&reload_req_path);
            force_reapply = true;
        }
        let cur_cfg_mt = file_mtime(&ctx.cfg_path());
        if cur_cfg_mt != cfg_mtime || has_reload_req {
            cfg_mtime = cur_cfg_mt;
            let (new_cfg, _) = load_config_and_rules(&ctx);
            cfg = new_cfg;
            ctx.log_enable = cfg.log_enable;
            force_reapply = true;
            ctx.log_module("daemon", "热重载 config.cfg 完成");
        }
        let cur_rules_mt = file_mtime(&ctx.app_cfg_path());
        if cur_rules_mt != rules_mtime || has_reload_req {
            rules_mtime = cur_rules_mt;
            if let Ok(r) = AppRules::from_file(&ctx.app_cfg_path()) {
                rules = r;
            }
            force_reapply = true;
        }

        if !cfg.scene_enable {
            power.restore_all(&ctx);
            let fixed = if cfg.profile == Profile::Auto {
                Profile::Balanced
            } else {
                cfg.profile
            };
            apply::apply_profile(&ctx, &cfg, fixed, is_k70u);
            ctx.log_scene(&format!(
                "SCENE_ENABLE=0，应用固定档位({})后退出",
                fixed.as_str()
            ));
            break;
        }

        let now_s = sysfs::now_epoch_sec();
        let screen_on = sensor::read_screen_on();
        if !was_screen_on && screen_on {
            cpu_sampler.reset();
            wake_cpu_override = None;
        }
        was_screen_on = screen_on;
        let (battery_pct, plugged) = sensor::read_battery();
        let (t_cpu, t_valid, temp_zone, t_batt, temp_trend) = thermal_sampler.sample();
        let (cpu_util, procs_running) = match wake_cpu_override.take() {
            Some(v) => v,
            None => cpu_sampler.sample(),
        };
        let big_freq_pct = sensor::read_big_freq_pct(&topo);
        let (gpu_load, gpu_freq_high) = sensor::read_gpu_telemetry();

        let (mut fg_pkg, mut fgsrc, has_floating) = if screen_on {
            sensor::read_foreground_pkg_ex(true)
        } else {
            (String::new(), "screen_off", false)
        };
        let fg_already_perf = !fg_pkg.is_empty()
            && (cfg.is_game_pkg(&fg_pkg)
                || matches!(rules.get(&fg_pkg).map(|r| r.profile), Some(Profile::Performance)));
        if screen_on
            && !fg_already_perf
            && (fg_pkg.is_empty()
                || sensor::is_overlay_pkg(&fg_pkg)
                || fg_pkg == "com.hyperservo.app"
                || has_floating)
        {
            for vp in sensor::find_visible_resumed_pkgs() {
                let vp_is_perf = cfg.is_game_pkg(&vp)
                    || matches!(rules.get(&vp).map(|r| r.profile), Some(Profile::Performance));
                if vp_is_perf {
                    fg_pkg = vp;
                    fgsrc = "visible_game";
                    break;
                }
            }
        }

        let hhmm = sysfs::current_hhmm(now_s) as u32;
        let in_night_window = is_in_night_window(&cfg, hhmm);
        let snap = TelemetrySnapshot {
            screen_on,
            battery_pct: battery_pct as i32,
            plugged,
            t_cpu,
            t_batt,
            t_valid,
            t_batt_valid: t_batt > 0,
            temp_trend,
            fg_pkg,
            cpu_util: cpu_util as i32,
            procs_running: procs_running as i32,
            big_freq_pct: big_freq_pct as i32,
            gpu_load: gpu_load as i32,
            gpu_freq_known: true,
            gpu_freq_high,
            sys_powersave_on: sys_ps_sampler.is_on(now_s),
            in_night_window,
            now_sec: now_s,
        };

        let mut decision = engine.tick(&cfg, &rules, &snap);

        if !screen_on {
            let start = *screen_off_since.get_or_insert(now_s);
            let elapsed = now_s.saturating_sub(start);
            if cfg.profile == Profile::Auto {
                if !plugged && cfg.screen_off_deep && elapsed >= cfg.screen_off_deep_delay_s as u64
                {
                    decision.target = Profile::DeepSleep;
                    decision.reason = "deep_sleep";
                    power.enter_deep_sleep(&ctx);
                } else if plugged
                    && cfg.screen_off_deep_chg
                    && elapsed >= cfg.screen_off_deep_chg_delay_s as u64
                {
                    decision.target = Profile::DeepSleep;
                    decision.reason = "deep_sleep_chg";
                    power.enter_deep_sleep(&ctx);
                }
            }
        } else {
            screen_off_since = None;
            power.exit_deep_sleep(&ctx);
        }

        let is_game_now = decision.is_game();
        power.tick_fast_chg(&ctx, &cfg, plugged, screen_on, battery_pct, t_batt, is_game_now);
        power.tick_dev_thermal_sconfig(
            &ctx,
            &cfg,
            is_game_now,
            decision.target,
            t_valid,
            t_cpu,
            t_batt,
        );

        let (fg_rule, cur_app_hz) = if snap.fg_pkg.is_empty() {
            (None, None)
        } else {
            match rules.get(&snap.fg_pkg) {
                Some(r) => (Some(r.profile), r.refresh_hz),
                None => (None, None),
            }
        };
        // Preserve refresh fence when game steps down to Balanced on game_heat
        let eff_link_hz = if decision.reason == "game_heat"
            && cur_app_hz.is_none()
            && cfg.game_sf_lock
            && cfg.perf_lock_hz >= 60
        {
            Some(cfg.perf_lock_hz as u32)
        } else {
            cur_app_hz
        };
        let app_hz_transition = shell_link.observe_hz(eff_link_hz, force_reapply);
        let dev_therm_reassert = cfg.dev_mode
            && cfg.dev_therm_enable
            && is_game_now
            && decision.target == Profile::Performance
            && topo.ok
            && topo.policies.iter().any(|pol| {
                sysfs::read_u64(pol.path.join("scaling_max_freq"))
                    .map(|cur| cur > 0 && cur < pol.hw_max_khz)
                    .unwrap_or(false)
            });
        let is_periodic_reapply = ticks_since_apply >= cfg.reapply_ticks.max(1);
        let need_apply = apply_tracker.should_apply(
            decision.target,
            force_reapply || dev_therm_reassert,
            is_periodic_reapply,
        );

        let global_sf_active = screen_on
            && cfg.game_sf_lock
            && cfg.perf_lock_hz >= 60
            && cfg.refresh_lock_scope == "global"
            && decision.target != Profile::DeepSleep;
        let global_sf_transition = global_sf_active != prev_global_sf;
        prev_global_sf = global_sf_active;
        let mut link_attempted_this_tick = false;
        let run_shell_link = |prof: Profile, hz: Option<u32>| -> ShellLinkExec {
            let ctl = ctx.modroot.join("bin").join("ctl.sh");
            if !ctl.exists() {
                return ShellLinkExec::MissingScript(ctl.to_string_lossy().into_owned());
            }
            let mut cmd = Command::new("sh");
            cmd.arg(&ctl).arg("link").arg(prof.as_str());
            if let Some(h) = hz {
                cmd.arg(h.to_string());
            }
            match cmd.env("HYPERSERVO_ROOT", &ctx.modroot).status() {
                Ok(st) if st.success() => ShellLinkExec::Ok,
                Ok(st) => ShellLinkExec::Failed(format!("exit={}", st.code().unwrap_or(-1))),
                Err(e) => ShellLinkExec::Failed(format!("spawn={}", e)),
            }
        };

        let handle_shell_link_exec =
            |tracker: &mut ShellLinkTracker, prof: Profile, hz: Option<u32>, res: ShellLinkExec| -> bool {
                let (streak, cd) = tracker.record_exec(prof, hz, &res);
                match res {
                    ShellLinkExec::Ok => true,
                    ShellLinkExec::MissingScript(path) => {
                        if !tracker.missing_script_logged {
                            tracker.missing_script_logged = true;
                            ctx.log_module(
                                "guard",
                                &format!(
                                    "Shell 联动脚本缺失（{}），模块可能安装不完整，联动未执行",
                                    path
                                ),
                            );
                        }
                        false
                    }
                    ShellLinkExec::Failed(reason) => {
                        ctx.log_module(
                            "guard",
                            &format!(
                                "Shell 联动 ctl.sh link {} 失败 ({}, streak={}, 退避 {} 轮后重试)",
                                prof.as_str(),
                                reason,
                                streak,
                                cd
                            ),
                        );
                        false
                    }
                }
            };

        if need_apply {
            // A periodic attempt starts a new interval even if it fails; pending
            // retries retain their own backoff and must not be forced every tick.
            if is_periodic_reapply {
                ticks_since_apply = 0;
            }
            let prev_applied = apply_tracker.last_applied;
            let safe_thermal = t_valid
                && t_cpu < cfg.thermal_guard_c
                && (t_batt <= 0 || t_batt < cfg.game_batt_sustain_c);
            let outcome = apply::apply_profile_with_thermal_outcome(
                &ctx,
                &cfg,
                decision.target,
                is_k70u,
                safe_thermal,
            );
            let (changed, fail_streak, next_backoff) =
                apply_tracker.record_outcome(decision.target, outcome);
            if outcome.is_effective() {
                if outcome.is_settled() {
                    ticks_since_apply = 0;
                } else {
                    ticks_since_apply = ticks_since_apply.saturating_add(1);
                    if next_backoff > 0 {
                        ctx.log_module(
                            "guard",
                            &format!(
                                "档位 {} 部分生效 [partial_success]（第 {} 次对账，{} 轮后自动复查）",
                                decision.target.as_str(),
                                fail_streak,
                                next_backoff
                            ),
                        );
                    }
                }
                if changed {
                    shell_link.fail_streak = 0;
                    shell_link.cooldown_ticks = 0;
                    ctx.log_scene(&format!(
                        "{} ({}) [{}] scr={} bat={}% chg={} t={}C bt={}C cpu={}% gpu={}% fg={}",
                        decision.target.as_str(),
                        decision.reason,
                        outcome.as_str(),
                        if screen_on { "on" } else { "off" },
                        battery_pct,
                        if plugged { 1 } else { 0 },
                        t_cpu,
                        t_batt,
                        cpu_util,
                        gpu_load,
                        if snap.fg_pkg.is_empty() {
                            "none"
                        } else {
                            &snap.fg_pkg
                        }
                    ));
                }
                // 热路径收口：纯日常 powersave <-> balanced 切换且未开启全局刷新率联动时，
                // 跳过 ctl.sh link Shell fork，将日常切档延迟保持在 ~10ms 级；
                // P2: 游戏/稳帧态周期 reapply 时同步触发 link 重申刷新率围栏（对抗 PowerKeeper 暗切 60Hz）
                let in_game_profile = matches!(
                    decision.target,
                    Profile::Performance | Profile::GameSustain
                ) || decision.reason == "game_heat";
                let involves_game_or_deep = matches!(
                    prev_applied,
                    Some(Profile::Performance | Profile::GameSustain | Profile::DeepSleep)
                ) || in_game_profile
                    || decision.target == Profile::DeepSleep;
                let need_shell_link = force_reapply
                    || (changed && (involves_game_or_deep || cfg.refresh_enable || global_sf_active))
                    || (is_periodic_reapply && (in_game_profile || global_sf_active))
                    || app_hz_transition
                    || global_sf_transition;
                if need_shell_link {
                    let res = run_shell_link(decision.target, eff_link_hz);
                    link_attempted_this_tick = true;
                    handle_shell_link_exec(&mut shell_link, decision.target, eff_link_hz, res);
                }
            } else {
                ticks_since_apply = ticks_since_apply.saturating_add(1);
                ctx.log_module(
                    "guard",
                    &format!(
                        "档位 {} 应用失败 [{}]（保留上次已生效状态 {:?}，streak={}，退避 {} 轮后重试）",
                        decision.target.as_str(),
                        outcome.as_str(),
                        apply_tracker.last_applied.map(|p| p.as_str()),
                        fail_streak,
                        next_backoff
                    ),
                );
            }
        } else {
            ticks_since_apply = ticks_since_apply.saturating_add(1);
        }

        if !link_attempted_this_tick {
            let link_req = if app_hz_transition || global_sf_transition {
                Some((decision.target, eff_link_hz))
            } else {
                shell_link.resolve_pending_retry(decision.target, eff_link_hz)
            };
            if let Some((link_prof, link_hz)) = link_req {
                let res = run_shell_link(link_prof, link_hz);
                handle_shell_link_exec(&mut shell_link, link_prof, link_hz, res);
            }
        }
        let is_game = decision.is_game();
        let game_hold = decision.reason == "game_hold";
        let locked = cfg.profile != Profile::Auto;
        let thermal_state = if !t_valid {
            "sensor_unknown"
        } else if decision.target == Profile::GameSustain {
            "game_sustain"
        } else if decision.reason.contains("thermal")
            || matches!(
                decision.reason,
                "hot" | "hotall" | "game_heat" | "chg_hot" | "game_chg_hot"
            )
        {
            "protection"
        } else {
            "normal"
        };
        let temp_hard = if is_game
            || matches!(decision.reason, "game_heat" | "game_chg_hot")
        {
            cfg.hard_thermal_game_c
        } else {
            cfg.hard_thermal_c
        };

        let effective_profile = apply_tracker.last_applied.unwrap_or(decision.target);
        write_scene_state(
            &ctx,
            effective_profile,
            &snap,
            fgsrc,
            fg_rule,
            decision.reason,
            thermal_state,
            &temp_zone,
            temp_hard,
            is_game,
            game_hold,
            locked,
        );

        let game_thermal_watch = is_game
            && ((t_valid && t_cpu >= cfg.hard_thermal_game_c - 6)
                || (t_batt >= 0 && t_batt >= cfg.game_batt_sustain_c - 2));
        let dev_therm_watch = cfg.dev_mode
            && cfg.dev_therm_enable
            && is_game
            && decision.target == Profile::Performance;
        let fast_chg_watch = power.fast_chg_active && !power.fast_chg_hot;
        let poll_s: u64 = if screen_on {
            if game_thermal_watch || dev_therm_watch || fast_chg_watch {
                (cfg.poll_screen_on.max(3) as u64).min(5)
            } else {
                cfg.poll_screen_on.max(3) as u64
            }
        } else if fast_chg_watch {
            5
        } else if decision.target == Profile::DeepSleep {
            120
        } else {
            cfg.poll_screen_off.max(10) as u64
        };

        if screen_on {
            // P1 #7 + 热重载零延迟唤醒: 每 500ms 轻扫 reload.req/配置变更，每 2s 复查前台与高载
            // 仅当 sysfs 背光本轮确实 >0 时才在 500ms 快循环中用零 fork 背光判息屏；
            // 若面板 sysfs 恒为 0（仅靠 dumpsys 确认亮屏），避免每 500ms 反复唤醒或调用 dumpsys
            let sysfs_backlight_active = sensor::read_screen_on_fast() == Some(true);
            let total_ms = poll_s * 1000;
            let mut slept_ms = 0u64;
            let mut watch_ms = 0u64;
            let mut dumpsys_watch_ms = 0u64;
            let mut watch_gpu_hits = 0u8;
            while slept_ms < total_ms {
                let step_ms = (total_ms - slept_ms).min(500);
                thread::sleep(Duration::from_millis(step_ms));
                slept_ms += step_ms;
                watch_ms += step_ms;
                dumpsys_watch_ms += step_ms;
                let fast_off = sysfs_backlight_active
                    && sensor::read_screen_on_fast() == Some(false);
                if ctx.module_disabled()
                    || (fast_off && !sensor::read_screen_on())
                    || reload_req_path.exists()
                    || file_mtime(&ctx.cfg_path()) != cfg_mtime
                    || file_mtime(&ctx.app_cfg_path()) != rules_mtime
                {
                    break;
                }
                if watch_ms >= 2000 && slept_ms < total_ms {
                    watch_ms = 0;
                    let (q_cpu, q_procs) = cpu_sampler.sample();
                    let (q_gpu, _) = sensor::read_gpu_telemetry();
                    // 优先读零开销 LSPosed 前台文件；无 LSPosed 时按负载动态节流 dumpsys：
                    // 活跃/切应用(>=25%)每 4s 查一次，轻载/静态页面每 8s 查一次，避免每 2s 唤醒 system_server
                    let (mut q_fg, _) = sensor::read_foreground_pkg(false);
                    if q_fg.is_empty() {
                        let dumpsys_iv_ms = if q_cpu >= 25 || q_gpu >= 25 { 4000 } else { 8000 };
                        if dumpsys_watch_ms >= dumpsys_iv_ms {
                            dumpsys_watch_ms = 0;
                            let (dfg, _) = sensor::read_foreground_pkg(true);
                            q_fg = dfg;
                        }
                    } else {
                        dumpsys_watch_ms = 0;
                    }
                    let q_is_overlay = !q_fg.is_empty() && sensor::is_overlay_pkg(&q_fg);
                    // 游戏中下滑通知栏/控制中心不把遮罩包名当成「切离游戏」触发降档；
                    // 非游戏态下若之前停在遮罩/空前台，收到有效前台则立即唤醒复核
                    let fg_switched = !q_fg.is_empty()
                        && !q_is_overlay
                        && q_fg != snap.fg_pkg;
                    if fg_switched {
                        wake_cpu_override = Some((q_cpu, q_procs));
                        break;
                    }
                    if q_gpu >= 60 {
                        watch_gpu_hits = watch_gpu_hits.saturating_add(1);
                    } else {
                        watch_gpu_hits = 0;
                    }
                    let should_wake = match decision.target {
                        Profile::Powersave => {
                            q_cpu >= 45 || (q_gpu >= 60 && q_cpu >= 20) || watch_gpu_hits >= 2
                        }
                        Profile::Balanced => q_cpu >= 75,
                        _ => false,
                    };
                    if should_wake {
                        wake_cpu_override = Some((q_cpu, q_procs));
                        break;
                    }
                }
            }
        } else {
            let mut slept = 0u64;
            while slept < poll_s {
                let step = (poll_s - slept).min(3);
                thread::sleep(Duration::from_secs(step));
                slept += step;
                if sensor::read_screen_on_fast() == Some(true)
                    || ctx.module_disabled()
                    || reload_req_path.exists()
                    || file_mtime(&ctx.cfg_path()) != cfg_mtime
                {
                    break;
                }
            }
        }
    }

    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::ApplyOutcome;

    #[test]
    fn apply_retry_tracker_handles_all_four_outcomes_distinctly() {
        let mut t = ApplyRetryTracker::default();
        assert!(t.should_apply(Profile::Balanced, false, false));
        assert_eq!(t.record_outcome(Profile::Balanced, ApplyOutcome::FullSuccess), (true, 0, 0));
        assert_eq!(t.last_applied, Some(Profile::Balanced));
        assert!(!t.should_apply(Profile::Balanced, false, false));

        // OEM thermal yield is settled and must NEVER trigger failure retries
        assert_eq!(t.record_outcome(Profile::Powersave, ApplyOutcome::YieldedToOem), (true, 0, 0));
        assert_eq!(t.last_applied, Some(Profile::Powersave));
        assert!(!t.should_apply(Profile::Powersave, false, false));

        // PartialSuccess records last_applied AND schedules bounded reconciliation retry (1 -> 3 -> 8)
        assert_eq!(t.record_outcome(Profile::Performance, ApplyOutcome::PartialSuccess), (true, 1, 1));
        assert_eq!(t.last_applied, Some(Profile::Performance));
        assert!(!t.should_apply(Profile::Performance, false, false)); // skip 1 tick
        assert!(t.should_apply(Profile::Performance, false, false));  // reconcile attempt
        assert_eq!(t.record_outcome(Profile::Performance, ApplyOutcome::FullSuccess), (false, 0, 0));
        assert!(!t.should_apply(Profile::Performance, false, false));

        // Hard Failed preserves last_applied and backs off (0 -> 1 -> 4)
        assert_eq!(t.record_outcome(Profile::Balanced, ApplyOutcome::Failed), (false, 1, 0));
        assert_eq!(t.last_applied, Some(Profile::Performance));
        assert!(t.should_apply(Profile::Balanced, false, false));
        assert_eq!(t.record_outcome(Profile::Balanced, ApplyOutcome::Failed), (false, 2, 1));
        assert!(!t.should_apply(Profile::Balanced, false, false));
        assert!(t.should_apply(Profile::Balanced, true, false)); // force_reapply overrides backoff
    }

    #[test]
    fn partial_then_failed_keeps_reconciliation_pending() {
        let mut t = ApplyRetryTracker::default();
        t.record_outcome(Profile::Performance, ApplyOutcome::PartialSuccess);
        assert!(!t.should_apply(Profile::Performance, false, false));
        assert!(t.should_apply(Profile::Performance, false, false));
        t.record_outcome(Profile::Performance, ApplyOutcome::Failed);
        assert!(!t.should_apply(Profile::Performance, false, false));
        assert!(t.should_apply(Profile::Performance, false, false));
        t.record_outcome(Profile::Performance, ApplyOutcome::FullSuccess);
        assert!(!t.should_apply(Profile::Performance, false, false));
    }

    #[test]
    fn partial_chain_is_bounded_and_periodic_respects_backoff() {
        let mut t = ApplyRetryTracker::default();
        t.record_outcome(Profile::Performance, ApplyOutcome::PartialSuccess);
        assert!(!t.should_apply(Profile::Performance, false, true));
        assert!(t.should_apply(Profile::Performance, false, false));
        t.record_outcome(Profile::Performance, ApplyOutcome::Failed);
        assert!(!t.should_apply(Profile::Performance, false, false));
        assert!(t.should_apply(Profile::Performance, false, false));
        t.record_outcome(Profile::Performance, ApplyOutcome::Failed);
        for _ in 0..4 { assert!(!t.should_apply(Profile::Performance, false, false)); }
        assert!(t.should_apply(Profile::Performance, false, false));
        t.record_outcome(Profile::Performance, ApplyOutcome::Failed);
        assert!(!t.should_apply(Profile::Performance, false, false));
        assert!(t.should_apply(Profile::Performance, false, true));
    }

    #[test]
    fn retry_target_change_and_force_clear_old_chain() {
        let mut t = ApplyRetryTracker::default();
        t.record_outcome(Profile::Performance, ApplyOutcome::PartialSuccess);
        assert!(t.should_apply(Profile::Balanced, false, false));
        assert_eq!(t.retry_target, None);
        t.record_outcome(Profile::Balanced, ApplyOutcome::Failed);
        assert!(t.should_apply(Profile::Balanced, true, false));
        assert_eq!(t.fail_streak, 0);
        t.record_outcome(Profile::Balanced, ApplyOutcome::YieldedToOem);
        assert!(!t.should_apply(Profile::Balanced, false, false));
    }

    #[test]
    fn shell_link_tracker_discards_stale_profile_and_handles_missing_script() {
        let mut s = ShellLinkTracker::default();
        assert!(s.observe_hz(Some(120), false));
        assert_eq!(
            s.record_exec(Profile::Performance, Some(120), &ShellLinkExec::Failed("exit=1".into())),
            (1, 0)
        );
        assert_eq!(s.last_applied_hz, None);
        assert_eq!(
            s.resolve_pending_retry(Profile::Performance, Some(120)),
            Some((Profile::Performance, Some(120)))
        );

        // Fail twice more -> cooldown=6
        assert_eq!(
            s.record_exec(Profile::Performance, Some(120), &ShellLinkExec::Failed("exit=1".into())),
            (2, 1)
        );
        assert_eq!(
            s.record_exec(Profile::Performance, Some(120), &ShellLinkExec::Failed("exit=1".into())),
            (3, 6)
        );
        assert_eq!(s.resolve_pending_retry(Profile::Performance, Some(120)), None);

        // Target changes while in cooldown (left game -> Powersave/None):
        // must discard stale (Performance, 120) and immediately regenerate (Powersave, None)!
        assert_eq!(
            s.resolve_pending_retry(Profile::Powersave, None),
            Some((Profile::Powersave, None))
        );
        assert_eq!(s.fail_streak, 0);

        // MissingScript is NOT treated as Ok and does not falsify last_applied_hz
        assert_eq!(
            s.record_exec(
                Profile::Powersave,
                None,
                &ShellLinkExec::MissingScript("/missing/ctl.sh".into())
            ),
            (1, 12)
        );
        assert_eq!(s.pending, Some((Profile::Powersave, None)));

        // Recovery clears pending and commits last_applied_hz
        assert_eq!(s.record_exec(Profile::Powersave, Some(90), &ShellLinkExec::Ok), (0, 0));
        assert_eq!(s.last_applied_hz, Some(90));
        assert_eq!(s.pending, None);
    }
}
