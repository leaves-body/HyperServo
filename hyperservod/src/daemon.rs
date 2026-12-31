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
        ctx.warn_always(&format!("配置校验: {}", w));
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
    let mut last_applied: Option<Profile> = None;
    let mut last_app_hz: Option<u32> = None;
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

        let (fg_rule, cur_app_hz) = if snap.fg_pkg.is_empty() {
            (None, None)
        } else {
            match rules.get(&snap.fg_pkg) {
                Some(r) => (Some(r.profile), r.refresh_hz),
                None => (None, None),
            }
        };
        let app_hz_changed = cur_app_hz != last_app_hz;
        let is_periodic_reapply = ticks_since_apply >= cfg.reapply_ticks.max(1);
        let need_apply = force_reapply
            || last_applied != Some(decision.target)
            || is_periodic_reapply;

        let mut linked_this_tick = false;
        let run_shell_link = |prof: Profile, hz: Option<u32>| {
            let ctl = ctx.modroot.join("bin").join("ctl.sh");
            if ctl.exists() {
                let mut cmd = Command::new("sh");
                cmd.arg(&ctl).arg("link").arg(prof.as_str());
                if let Some(h) = hz {
                    cmd.arg(h.to_string());
                }
                let _ = cmd.env("HYPERSERVO_ROOT", &ctx.modroot).status();
            }
        };

        if need_apply {
            let prev_applied = last_applied;
            let changed = prev_applied != Some(decision.target);
            let safe_thermal = t_valid
                && t_cpu < cfg.thermal_guard_c
                && (t_batt <= 0 || t_batt < cfg.game_batt_sustain_c);
            apply::apply_profile_with_thermal(&ctx, &cfg, decision.target, is_k70u, safe_thermal);
            last_applied = Some(decision.target);
            ticks_since_apply = 0;

            if changed {
                ctx.log_scene(&format!(
                    "{} ({}) scr={} bat={}% chg={} t={}C bt={}C cpu={}% gpu={}% fg={}",
                    decision.target.as_str(),
                    decision.reason,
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
            );
            let involves_game_or_deep = matches!(
                prev_applied,
                Some(Profile::Performance | Profile::GameSustain | Profile::DeepSleep)
            ) || in_game_profile
                || decision.target == Profile::DeepSleep;
            let need_shell_link = force_reapply
                || (changed && (involves_game_or_deep || cfg.refresh_enable))
                || (is_periodic_reapply && in_game_profile)
                || app_hz_changed;
            if need_shell_link {
                run_shell_link(decision.target, cur_app_hz);
                linked_this_tick = true;
            }
        } else {
            ticks_since_apply = ticks_since_apply.saturating_add(1);
        }

        if app_hz_changed {
            last_app_hz = cur_app_hz;
            if !linked_this_tick {
                run_shell_link(decision.target, cur_app_hz);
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

        write_scene_state(
            &ctx,
            decision.target,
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

        let poll_s: u64 = if screen_on {
            cfg.poll_screen_on.max(3) as u64
        } else if decision.target == Profile::DeepSleep {
            120
        } else {
            cfg.poll_screen_off.max(10) as u64
        };

        if screen_on {
            // P1 #7 + 热重载零延迟唤醒: 每 500ms 轻扫 reload.req/配置变更，每 2s 复查前台与高载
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
                if ctx.module_disabled()
                    || !sensor::read_screen_on()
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
                if sensor::read_screen_on()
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
