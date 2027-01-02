use crate::config::{
    is_camera_pkg, is_light_pkg, is_nav_pkg, is_non_game_pkg, is_short_video_pkg, is_video_pkg,
    AppRules, Config, Profile,
};

pub const SMART_LATCH_MAX_S: u64 = 90;
pub const PERF_COOLDOWN_S: u64 = 30;
pub const MIN_DWELL_BALANCED_S: u64 = 15;
pub const IDLE_DOWN_NORMAL_S: u64 = 25;
pub const IDLE_DOWN_SHORT_VIDEO_S: u64 = 30;
pub const HARD_THERMAL_HYST_C: i32 = 3;
pub const BATT_THERMAL_HYST_C: i32 = 2;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempTrend {
    Rising,
    Stable,
    Falling,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct TelemetrySnapshot {
    pub screen_on: bool,
    pub battery_pct: i32,
    pub plugged: bool,
    pub t_cpu: i32,
    pub t_batt: i32,
    pub t_valid: bool,
    pub t_batt_valid: bool,
    pub temp_trend: TempTrend,
    pub fg_pkg: String,
    pub cpu_util: i32,
    pub procs_running: i32,
    pub big_freq_pct: i32,
    pub gpu_load: i32,
    pub gpu_freq_known: bool,
    pub gpu_freq_high: bool,
    pub sys_powersave_on: bool,
    pub in_night_window: bool,
    pub now_sec: u64,
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            screen_on: true,
            battery_pct: 60,
            plugged: false,
            t_cpu: 42,
            t_batt: 30,
            t_valid: true,
            t_batt_valid: true,
            temp_trend: TempTrend::Stable,
            fg_pkg: String::new(),
            cpu_util: 10,
            procs_running: 2,
            big_freq_pct: 30,
            gpu_load: 15,
            gpu_freq_known: true,
            gpu_freq_high: false,
            sys_powersave_on: false,
            in_night_window: false,
            now_sec: 100,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub target: Profile,
    pub reason: &'static str,
}

impl Decision {
    pub fn is_game(&self) -> bool {
        matches!(self.reason, "game" | "game_hold" | "game_sustain" | "game_heat")
            || self.target == Profile::GameSustain
    }
}

#[derive(Debug, Clone)]
pub struct DynamicEngine {
    pub dyn_tier: Profile,
    pub dyn_reason: &'static str,
    pub prev_fg: String,
    pub dyn_up_hits: u32,
    pub dyn_down_hits: u32,
    pub dyn_hold_ticks: u32,
    pub dyn_warm_ticks: u32,
    pub burst_hits: u32,
    pub burst_since: u64,
    pub perf_cool_until: u64,
    pub low_batt_hit: bool,
    pub night_idle_hits: u32,
    pub video_idle_hits: u32,
    pub video_idle_active: bool,
    pub game_until: u64,
    pub hard_thermal_all_hit: bool,
    pub hard_thermal_daily_hit: bool,
    pub hard_thermal_game_hit: bool,
    pub hard_thermal_game_hits: u32,
    pub game_sustain_hit: bool,
    pub game_sustain_hits: u32,
    pub chg_hot_hit: bool,
    pub chg_game_hot_hit: bool,
    pub tier_changed_at: u64,
    pub low_since: u64,
}

impl Default for DynamicEngine {
    fn default() -> Self {
        Self {
            dyn_tier: Profile::Powersave,
            dyn_reason: "dyn_idle",
            prev_fg: String::new(),
            dyn_up_hits: 0,
            dyn_down_hits: 0,
            dyn_hold_ticks: 0,
            dyn_warm_ticks: 0,
            burst_hits: 0,
            burst_since: 0,
            perf_cool_until: 0,
            low_batt_hit: false,
            night_idle_hits: 0,
            video_idle_hits: 0,
            video_idle_active: false,
            game_until: 0,
            hard_thermal_all_hit: false,
            hard_thermal_daily_hit: false,
            hard_thermal_game_hit: false,
            hard_thermal_game_hits: 0,
            game_sustain_hit: false,
            game_sustain_hits: 0,
            chg_hot_hit: false,
            chg_game_hot_hit: false,
            tier_changed_at: 0,
            low_since: 0,
        }
    }
}

impl DynamicEngine {
    pub fn reset_screen_off(&mut self) {
        self.dyn_tier = Profile::Powersave;
        self.dyn_reason = "dyn_idle";
        self.dyn_up_hits = 0;
        self.dyn_down_hits = 0;
        self.dyn_hold_ticks = 0;
        self.dyn_warm_ticks = 0;
        self.burst_hits = 0;
        self.burst_since = 0;
        self.perf_cool_until = 0;
        self.night_idle_hits = 0;
        self.video_idle_hits = 0;
        self.video_idle_active = false;
        self.game_until = 0;
        self.hard_thermal_all_hit = false;
        self.hard_thermal_daily_hit = false;
        self.hard_thermal_game_hit = false;
        self.hard_thermal_game_hits = 0;
        self.game_sustain_hit = false;
        self.game_sustain_hits = 0;
        self.chg_hot_hit = false;
        self.chg_game_hot_hit = false;
        self.tier_changed_at = 0;
        self.low_since = 0;
    }

    fn eval_game_sustain(&mut self, cfg: &Config, snap: &TelemetrySnapshot) -> bool {
        if !cfg.game_sustain_enable {
            self.game_sustain_hit = false;
            self.game_sustain_hits = 0;
            return false;
        }
        let cpu_sustain_c = (cfg.hard_thermal_game_c - 4).max(cfg.thermal_guard_c + 4);
        let batt_sustain_c = if snap.plugged && cfg.fence_batt_max_c > 0 {
            cfg.game_batt_sustain_c.min(cfg.fence_batt_max_c.max(42))
        } else {
            cfg.game_batt_sustain_c
        };
        let cpu_hot = snap.t_valid && snap.t_cpu >= cpu_sustain_c;
        let batt_hot = snap.t_batt_valid && snap.t_batt >= batt_sustain_c;
        if cpu_hot || batt_hot {
            self.game_sustain_hits = self.game_sustain_hits.saturating_add(1);
            if self.game_sustain_hits >= 2 {
                self.game_sustain_hit = true;
            }
        } else {
            self.game_sustain_hits = 0;
            let cpu_cool = !snap.t_valid || snap.t_cpu <= cpu_sustain_c - HARD_THERMAL_HYST_C;
            let batt_cool = !snap.t_batt_valid || snap.t_batt <= batt_sustain_c - (BATT_THERMAL_HYST_C + 1);
            if cpu_cool && batt_cool {
                self.game_sustain_hit = false;
            }
        }
        self.game_sustain_hit
    }

    pub fn tick(&mut self, cfg: &Config, rules: &AppRules, snap: &TelemetrySnapshot) -> Decision {
        // 1) Manual fixed profile lock
        if cfg.profile != Profile::Auto {
            return Decision {
                target: cfg.profile,
                reason: "locked",
            };
        }

        // 2) System battery saver
        if snap.sys_powersave_on {
            return Decision {
                target: Profile::Powersave,
                reason: "sys_powersave",
            };
        }

        // 3) Hard thermal protection (always highest safety guard, 3C hysteresis)
        if snap.t_valid {
            if snap.t_cpu >= cfg.hard_thermal_all_c {
                self.hard_thermal_all_hit = true;
            } else if snap.t_cpu <= cfg.hard_thermal_all_c - HARD_THERMAL_HYST_C {
                self.hard_thermal_all_hit = false;
            }
            if self.hard_thermal_all_hit {
                return Decision {
                    target: Profile::Powersave,
                    reason: "hotall",
                };
            }
        }

        // 4) Screen off powersave
        if !snap.screen_on {
            self.reset_screen_off();
            if cfg.screen_off_powersave {
                return Decision {
                    target: Profile::Powersave,
                    reason: "screen",
                };
            }
            return Decision {
                target: Profile::Balanced,
                reason: "normal",
            };
        }

        let fg = snap.fg_pkg.as_str();
        let app_rule = rules.get(fg);
        let is_game = cfg.game_boost
            && (cfg.is_game_pkg(fg)
                || matches!(app_rule.map(|r| r.profile), Some(Profile::Performance)));
        let in_game_hold =
            cfg.game_boost && cfg.game_sticky_s > 0 && snap.now_sec < self.game_until;
        let is_game_ctx = is_game || in_game_hold;

        // Hard thermal protection (separate daily/game latches with 3C hysteresis;
        // prevents an 86C daily latch from leaking into a game at 88C when HARD_THERMAL_GAME_C=90C)
        if snap.t_valid {
            if snap.t_cpu >= cfg.hard_thermal_game_c {
                self.hard_thermal_game_hits = self.hard_thermal_game_hits.saturating_add(1);
                if self.hard_thermal_game_hits >= 2 {
                    self.hard_thermal_game_hit = true;
                }
            } else {
                self.hard_thermal_game_hits = 0;
                if snap.t_cpu <= cfg.hard_thermal_game_c - HARD_THERMAL_HYST_C {
                    self.hard_thermal_game_hit = false;
                }
            }
            if snap.t_cpu >= cfg.hard_thermal_c {
                self.hard_thermal_daily_hit = true;
            } else if snap.t_cpu <= cfg.hard_thermal_c - HARD_THERMAL_HYST_C {
                self.hard_thermal_daily_hit = false;
            }
            if is_game_ctx {
                if self.hard_thermal_game_hit {
                    return Decision {
                        target: Profile::Balanced,
                        reason: "game_heat",
                    };
                }
            } else if self.hard_thermal_daily_hit {
                return Decision {
                    target: Profile::Powersave,
                    reason: "hot",
                };
            }
        }

        // Charging-while-gaming hard battery thermal guard (CHG_THERMAL_GAME_C, 2C hysteresis)
        if !snap.plugged
            || cfg.chg_thermal_game_c <= 0
            || (snap.t_batt_valid && snap.t_batt <= cfg.chg_thermal_game_c - BATT_THERMAL_HYST_C)
        {
            self.chg_game_hot_hit = false;
        }
        if is_game_ctx && snap.plugged && cfg.chg_thermal_game_c > 0 && snap.t_batt_valid {
            if snap.t_batt >= cfg.chg_thermal_game_c {
                self.chg_game_hot_hit = true;
            }
            if self.chg_game_hot_hit {
                return Decision {
                    target: Profile::Powersave,
                    reason: "game_chg_hot",
                };
            }
        }

        // 5) Per-app explicit rule / game boost + GAME_STICKY_S 粘滞保持 (3-stage progressive GameSustain)
        if let Some(rule) = app_rule {
            if rule.profile == Profile::Performance {
                if cfg.game_sticky_s > 0 {
                    self.game_until = snap.now_sec.saturating_add(cfg.game_sticky_s as u64);
                }
                if self.eval_game_sustain(cfg, snap) {
                    return Decision {
                        target: Profile::GameSustain,
                        reason: "game_thermal",
                    };
                }
            }
            return Decision {
                target: rule.profile,
                reason: "app",
            };
        }
        if is_game {
            if cfg.game_sticky_s > 0 {
                self.game_until = snap.now_sec.saturating_add(cfg.game_sticky_s as u64);
            }
            if self.eval_game_sustain(cfg, snap) {
                return Decision {
                    target: Profile::GameSustain,
                    reason: "game_thermal",
                };
            }
            return Decision {
                target: Profile::Performance,
                reason: "game",
            };
        }
        if in_game_hold {
            if self.eval_game_sustain(cfg, snap) {
                return Decision {
                    target: Profile::GameSustain,
                    reason: "game_thermal",
                };
            }
            return Decision {
                target: Profile::Performance,
                reason: "game_hold",
            };
        }
        self.game_sustain_hit = false;
        self.game_sustain_hits = 0;

        // Update screen-on smart state machine counters
        self.update_dynamic_state(cfg, snap);

        // 6) Camera boost / video hardware-decode idle
        if cfg.game_boost && cfg.auto_scene_sense {
            if !self.low_batt_hit
                && is_camera_pkg(fg)
                && snap.t_valid
                && snap.t_cpu >= 0
                && snap.t_cpu < cfg.thermal_guard_c - 4
            {
                return Decision {
                    target: Profile::Performance,
                    reason: "camera",
                };
            }
            if self.video_idle_active {
                return Decision {
                    target: Profile::Powersave,
                    reason: "video",
                };
            }
        }

        // 7) Charging policy: hot battery -> powersave(chg_hot); idle screen-on fastchg -> powersave(fastchg);
        // active cool screen-on charging -> charge_profile (smooth instead of inverted cool=powersave/hot=balanced)
        if snap.plugged {
            if cfg.chg_thermal_c > 0 && snap.t_batt_valid {
                if snap.t_batt >= cfg.chg_thermal_c {
                    self.chg_hot_hit = true;
                } else if snap.t_batt <= cfg.chg_thermal_c - BATT_THERMAL_HYST_C {
                    self.chg_hot_hit = false;
                }
                if self.chg_hot_hit {
                    return Decision {
                        target: Profile::Powersave,
                        reason: "chg_hot",
                    };
                }
            }
            if cfg.dev_mode
                && cfg.fast_chg_enable
                && self.dyn_tier == Profile::Powersave
                && (!snap.t_batt_valid || snap.t_batt < cfg.fast_chg_max_c)
            {
                return Decision {
                    target: Profile::Powersave,
                    reason: "fastchg",
                };
            }
            if cfg.charge_profile != Profile::Auto {
                return Decision {
                    target: cfg.charge_profile,
                    reason: "charge",
                };
            }
        } else {
            self.chg_hot_hit = false;
        }

        // 8) Low battery (+3% hysteresis)
        if cfg.low_battery > 0 {
            if snap.battery_pct <= cfg.low_battery {
                self.low_batt_hit = true;
            } else if snap.battery_pct >= cfg.low_battery + 3 {
                self.low_batt_hit = false;
            }
            if self.low_batt_hit {
                return Decision {
                    target: Profile::Powersave,
                    reason: "lowbatt",
                };
            }
        } else {
            self.low_batt_hit = false;
        }

        // 9) Night window
        if cfg.night_enable && snap.in_night_window {
            if !cfg.night_smart_active {
                return Decision {
                    target: Profile::Powersave,
                    reason: "night",
                };
            }
            if self.night_idle_hits >= 2 {
                return Decision {
                    target: Profile::Powersave,
                    reason: "night_idle",
                };
            }
            if cfg.game_boost && cfg.auto_burst_boost && self.dyn_tier == Profile::Performance {
                return Decision {
                    target: Profile::Performance,
                    reason: self.dyn_reason,
                };
            }
            return Decision {
                target: Profile::Balanced,
                reason: "night_active",
            };
        }

        // 10) 3-tier dynamic state machine
        if cfg.game_boost {
            if cfg.auto_burst_boost && self.dyn_tier == Profile::Performance {
                return Decision {
                    target: Profile::Performance,
                    reason: self.dyn_reason,
                };
            }
            if cfg.auto_idle_down {
                if self.dyn_tier == Profile::Powersave {
                    return Decision {
                        target: Profile::Powersave,
                        reason: self.dyn_reason,
                    };
                }
                return Decision {
                    target: Profile::Balanced,
                    reason: self.dyn_reason,
                };
            }
        }

        Decision {
            target: Profile::Balanced,
            reason: "normal",
        }
    }

    fn update_dynamic_state(&mut self, cfg: &Config, snap: &TelemetrySnapshot) {
        let fg = snap.fg_pkg.as_str();

        if fg != self.prev_fg {
            self.night_idle_hits = 0;
            self.video_idle_hits = 0;
            self.video_idle_active = false;
            self.dyn_up_hits = 0;
            self.dyn_down_hits = 0;
            self.low_since = 0;
            self.prev_fg = fg.to_string();
            if cfg.auto_idle_down && !is_light_pkg(fg) && !is_video_pkg(fg) && !is_short_video_pkg(fg) {
                self.dyn_warm_ticks = 1;
            } else {
                self.dyn_warm_ticks = 0;
            }
        } else {
            if snap.cpu_util >= 0 && snap.cpu_util < 15 {
                self.night_idle_hits += 1;
            } else if snap.cpu_util >= 18 {
                self.night_idle_hits = 0;
            }
            if cfg.game_boost && cfg.auto_scene_sense && is_video_pkg(fg) {
                if snap.cpu_util >= 0 && snap.cpu_util < 35 {
                    self.video_idle_hits += 1;
                    if self.video_idle_hits >= 2 {
                        self.video_idle_active = true;
                    }
                } else if snap.cpu_util >= 42 {
                    self.video_idle_hits = 0;
                    self.video_idle_active = false;
                }
            } else {
                self.video_idle_hits = 0;
                self.video_idle_active = false;
            }
        }

        if !cfg.game_boost {
            self.burst_hits = 0;
            self.burst_since = 0;
            self.dyn_up_hits = 0;
            self.dyn_down_hits = 0;
            self.dyn_warm_ticks = 0;
            return;
        }

        let headroom = snap.t_valid
            && snap.t_cpu >= 0
            && snap.t_cpu < cfg.thermal_guard_c - 6
            && snap.temp_trend != TempTrend::Rising
            && (!snap.t_batt_valid || snap.t_batt < 43);

        let dyn_high = cfg.auto_burst_boost && !fg.is_empty() && !is_non_game_pkg(fg) && snap.cpu_util >= 75;

        let (dyn_med, dyn_med_need) = if is_video_pkg(fg) {
            (snap.cpu_util >= 42 || (snap.gpu_freq_high && snap.gpu_load >= 55), 2)
        } else if is_short_video_pkg(fg) {
            (
                snap.cpu_util >= 34
                    || (snap.big_freq_pct >= 78 && snap.cpu_util >= 22)
                    || snap.procs_running >= 6
                    || (snap.gpu_freq_high && snap.gpu_load >= 50),
                2,
            )
        } else if is_light_pkg(fg) {
            (snap.cpu_util >= 35 || (snap.gpu_freq_high && snap.gpu_load >= 55), 2)
        } else {
            (
                snap.cpu_util >= 30
                    || (snap.big_freq_pct >= 75 && snap.cpu_util >= 20)
                    || snap.procs_running >= 6
                    || snap.gpu_load >= 65
                    || (snap.gpu_freq_known && snap.gpu_freq_high && snap.gpu_load >= 45)
                    || (!snap.gpu_freq_known && snap.gpu_load >= 55),
                1,
            )
        };

        let dyn_low = if is_camera_pkg(fg) || is_nav_pkg(fg) {
            false
        } else if is_video_pkg(fg) || is_short_video_pkg(fg) {
            snap.cpu_util >= 0 && snap.cpu_util < 35 && (snap.gpu_load < 0 || snap.gpu_load < 35 || !snap.gpu_freq_high)
        } else {
            snap.cpu_util >= 0 && snap.cpu_util < 22 && (snap.gpu_load < 0 || snap.gpu_load < 30 || !snap.gpu_freq_high)
        };

        if !cfg.auto_idle_down && self.dyn_tier == Profile::Powersave {
            self.dyn_tier = Profile::Balanced;
            self.dyn_reason = "normal";
            self.dyn_up_hits = 0;
            self.dyn_down_hits = 0;
        }

        if cfg.auto_idle_down && self.dyn_warm_ticks > 0 {
            self.dyn_warm_ticks -= 1;
            if self.dyn_tier == Profile::Powersave {
                self.dyn_tier = Profile::Balanced;
                self.dyn_reason = "dyn_warm";
                self.dyn_hold_ticks = 1;
                self.dyn_up_hits = 0;
                self.dyn_down_hits = 0;
                self.tier_changed_at = snap.now_sec;
                self.low_since = 0;
            }
            return;
        }

        match self.dyn_tier {
            Profile::Powersave => {
                if dyn_med || dyn_high || is_nav_pkg(fg) {
                    self.dyn_up_hits += 1;
                    if is_nav_pkg(fg) || self.dyn_up_hits >= dyn_med_need {
                        self.dyn_tier = Profile::Balanced;
                        self.dyn_reason = "dyn_med";
                        self.dyn_hold_ticks = 2;
                        self.dyn_up_hits = 0;
                        self.dyn_down_hits = 0;
                        self.tier_changed_at = snap.now_sec;
                        self.low_since = 0;
                    }
                } else {
                    self.dyn_up_hits = 0;
                    self.dyn_reason = "dyn_idle";
                }
            }
            Profile::Balanced => {
                if self.dyn_hold_ticks > 0 {
                    self.dyn_hold_ticks -= 1;
                }
                if dyn_high && headroom && snap.now_sec >= self.perf_cool_until {
                    self.burst_hits += 1;
                    self.dyn_down_hits = 0;
                    if self.burst_hits >= 2 {
                        self.dyn_tier = Profile::Performance;
                        self.dyn_reason = "dyn_high";
                        self.burst_since = snap.now_sec;
                    }
                } else {
                    self.burst_hits = 0;
                    self.burst_since = 0;
                    if cfg.auto_idle_down && dyn_low {
                        if self.low_since == 0 {
                            self.low_since = snap.now_sec;
                        }
                        self.dyn_down_hits += 1;
                        let idle_need_s = if is_short_video_pkg(fg) {
                            IDLE_DOWN_SHORT_VIDEO_S
                        } else {
                            IDLE_DOWN_NORMAL_S
                        };
                        let dwelled_s = snap.now_sec.saturating_sub(self.tier_changed_at);
                        let low_s = snap.now_sec.saturating_sub(self.low_since);
                        if self.dyn_hold_ticks == 0
                            && self.dyn_down_hits >= 2
                            && dwelled_s >= MIN_DWELL_BALANCED_S
                            && low_s >= idle_need_s
                        {
                            self.dyn_tier = Profile::Powersave;
                            self.dyn_reason = "dyn_idle";
                            self.dyn_down_hits = 0;
                            self.dyn_up_hits = 0;
                            self.tier_changed_at = snap.now_sec;
                            self.low_since = 0;
                        }
                    } else {
                        self.low_since = 0;
                        self.dyn_down_hits = 0;
                        if dyn_med && self.dyn_reason != "dyn_warm" {
                            self.dyn_reason = "dyn_med";
                        }
                    }
                }
            }
            Profile::Performance => {
                let latch_expired = self.burst_since > 0 && snap.now_sec.saturating_sub(self.burst_since) >= SMART_LATCH_MAX_S;
                if !headroom || is_non_game_pkg(fg) || !cfg.auto_burst_boost {
                    self.dyn_tier = Profile::Balanced;
                    self.dyn_reason = "dyn_cool";
                    self.burst_hits = 0;
                    self.burst_since = 0;
                    self.dyn_hold_ticks = 2;
                    self.dyn_down_hits = 0;
                    self.perf_cool_until = snap.now_sec + PERF_COOLDOWN_S;
                } else if snap.cpu_util >= 0 && snap.cpu_util < 45 && (snap.gpu_load < 0 || snap.gpu_load < 45) {
                    self.dyn_down_hits += 1;
                    if self.dyn_down_hits >= 2 {
                        self.dyn_tier = Profile::Balanced;
                        self.dyn_reason = "dyn_med";
                        self.burst_hits = 0;
                        self.burst_since = 0;
                        self.dyn_hold_ticks = 2;
                        self.dyn_down_hits = 0;
                        self.perf_cool_until = snap.now_sec + PERF_COOLDOWN_S;
                    }
                } else if dyn_high {
                    self.burst_since = snap.now_sec;
                    self.dyn_down_hits = 0;
                    self.dyn_reason = "dyn_high";
                } else if latch_expired {
                    self.dyn_tier = Profile::Balanced;
                    self.dyn_reason = "dyn_med";
                    self.burst_hits = 0;
                    self.burst_since = 0;
                    self.dyn_hold_ticks = 2;
                    self.dyn_down_hits = 0;
                    self.perf_cool_until = snap.now_sec + PERF_COOLDOWN_S;
                }
            }
            _ => {
                self.dyn_tier = Profile::Balanced;
                self.dyn_reason = "normal";
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(fg: &str, cpu: i32, big: i32, procs: i32, now: u64) -> TelemetrySnapshot {
        TelemetrySnapshot {
            fg_pkg: fg.to_string(),
            cpu_util: cpu,
            big_freq_pct: big,
            procs_running: procs,
            now_sec: now,
            ..Default::default()
        }
    }

    #[test]
    fn launcher_wakeup_stays_powersave() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        let d = eng.tick(&cfg, &rules, &snap("com.miui.home", 20, 82, 3, 100));
        assert_eq!(d.target, Profile::Powersave);
        assert_eq!(d.reason, "dyn_idle");
    }

    #[test]
    fn dimensity_full_big_core_returns_to_powersave() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        // Switch to WeChat -> 1-tick dyn_warm
        let d1 = eng.tick(&cfg, &rules, &snap("com.tencent.mm", 18, 52, 4, 100));
        assert_eq!(d1.target, Profile::Balanced);
        assert_eq!(d1.reason, "dyn_warm");
        // Short 6s low-CPU window stays Balanced (anti-ping-pong dwell)
        let _ = eng.tick(&cfg, &rules, &snap("com.tencent.mm", 14, 52, 4, 103));
        let d_short = eng.tick(&cfg, &rules, &snap("com.tencent.mm", 12, 50, 3, 106));
        assert_eq!(d_short.target, Profile::Balanced);
        // Sustained >= 25s low-CPU drops cleanly to Powersave
        let d3 = eng.tick(&cfg, &rules, &snap("com.tencent.mm", 12, 50, 3, 132));
        assert_eq!(d3.target, Profile::Powersave);
        assert_eq!(d3.reason, "dyn_idle");
    }

    #[test]
    fn game_hold_inherits_game_thermal_threshold_and_sustain() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        // Enter Honor of Kings at 71C / 40C batt
        let mut s1 = snap("com.tencent.tmgp.sgame", 85, 80, 5, 1000);
        s1.t_cpu = 71;
        s1.t_batt = 40;
        s1.plugged = true;
        let d1 = eng.tick(&cfg, &rules, &s1);
        assert_eq!(d1.target, Profile::Performance);

        // Open QQ floating window while CPU=88C (between 85C daily and 90C game) & batt=42C:
        // Must NOT drop to powersave(hot); should smoothly enter GameSustain keeping 120Hz fence.
        let mut s2 = snap("com.tencent.mobileqq", 90, 80, 5, 1010);
        s2.t_cpu = 88;
        s2.t_batt = 45;
        s2.plugged = true;
        // 1st hot tick is debounced (stays Performance)
        assert_eq!(eng.tick(&cfg, &rules, &s2).target, Profile::Performance);
        s2.now_sec = 1013;
        let d2 = eng.tick(&cfg, &rules, &s2);
        assert_eq!(d2.target, Profile::GameSustain);
        assert_eq!(d2.reason, "game_thermal");
        assert!(d2.is_game());
    }

    #[test]
    fn hard_thermal_has_3c_hysteresis() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        let mut s = snap("com.tencent.tmgp.sgame", 90, 95, 6, 1000);
        s.t_cpu = 90;
        // 1st tick debounced, 2nd consecutive tick latches game_heat (Balanced, not cliff Powersave)
        assert_eq!(eng.tick(&cfg, &rules, &s).reason, "game");
        s.now_sec = 1003;
        let d_hot = eng.tick(&cfg, &rules, &s);
        assert_eq!(d_hot.reason, "game_heat");
        assert_eq!(d_hot.target, Profile::Balanced);
        // 88C is still within 3C hysteresis band -> remains game_heat
        s.t_cpu = 88;
        s.now_sec = 1005;
        assert_eq!(eng.tick(&cfg, &rules, &s).reason, "game_heat");
        // 87C (90 - 3) exits hard thermal; after 2 sustain ticks enters GameSustain (since 87 >= 86)
        s.t_cpu = 87;
        s.now_sec = 1010;
        let _ = eng.tick(&cfg, &rules, &s);
        s.now_sec = 1013;
        assert_eq!(eng.tick(&cfg, &rules, &s).target, Profile::GameSustain);
        // 82C exits GameSustain back to full Performance
        s.t_cpu = 82;
        s.now_sec = 1020;
        assert_eq!(eng.tick(&cfg, &rules, &s).target, Profile::Performance);
    }

    #[test]
    fn charging_policy_is_cool_smooth_and_hot_throttled() {
        let mut cfg = Config::default();
        cfg.dev_mode = true;
        cfg.fast_chg_enable = true;
        cfg.fast_chg_max_c = 42;
        cfg.chg_thermal_c = 45;
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();

        // Active use while plugged & cool (36C): Balanced (charge), not inverted powersave
        let mut s_active = snap("com.tencent.mm", 45, 70, 4, 100);
        s_active.plugged = true;
        s_active.t_batt = 36;
        let d1 = eng.tick(&cfg, &rules, &s_active);
        assert_eq!(d1.target, Profile::Balanced);
        assert_eq!(d1.reason, "charge");

        // Battery heats up to CHG_THERMAL_C (45C): drops to powersave (chg_hot) with 2C hysteresis
        s_active.t_batt = 45;
        s_active.now_sec = 120;
        assert_eq!(eng.tick(&cfg, &rules, &s_active).reason, "chg_hot");
        s_active.t_batt = 44;
        s_active.now_sec = 125;
        assert_eq!(eng.tick(&cfg, &rules, &s_active).reason, "chg_hot");
        s_active.t_batt = 43;
        s_active.now_sec = 130;
        assert_eq!(eng.tick(&cfg, &rules, &s_active).reason, "charge");
    }

    #[test]
    fn short_video_requires_30s_idle_before_powersave() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        // Promote Kuaishou to Balanced via two medium-load ticks
        let _ = eng.tick(&cfg, &rules, &snap("com.smile.gifmaker", 40, 60, 4, 100));
        let d_up = eng.tick(&cfg, &rules, &snap("com.smile.gifmaker", 40, 60, 4, 103));
        assert_eq!(d_up.target, Profile::Balanced);
        // Low load for 20s stays Balanced
        let _ = eng.tick(&cfg, &rules, &snap("com.smile.gifmaker", 10, 30, 2, 110));
        let d_hold = eng.tick(&cfg, &rules, &snap("com.smile.gifmaker", 10, 30, 2, 125));
        assert_eq!(d_hold.target, Profile::Balanced);
        // After >= 30s continuous low load (from t=110 -> t=145), drops to Powersave
        let d_idle = eng.tick(&cfg, &rules, &snap("com.smile.gifmaker", 10, 30, 2, 145));
        assert_eq!(d_idle.target, Profile::Powersave);
        assert_eq!(d_idle.reason, "dyn_idle");
    }

    #[test]
    fn douyin_swipe_stays_powersave_and_live_bumps_balanced() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        let d1 = eng.tick(&cfg, &rules, &snap("com.ss.android.ugc.aweme", 25, 48, 3, 100));
        assert_eq!(d1.target, Profile::Powersave);
        let _ = eng.tick(&cfg, &rules, &snap("com.ss.android.ugc.aweme", 38, 60, 4, 103));
        let d3 = eng.tick(&cfg, &rules, &snap("com.ss.android.ugc.aweme", 38, 60, 4, 106));
        assert_eq!(d3.target, Profile::Balanced);
    }

    #[test]
    fn wechat_heavy_spike_never_enters_performance() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        for t in 0..5 {
            let d = eng.tick(&cfg, &rules, &snap("com.tencent.mm", 88, 95, 7, 100 + t * 3));
            assert_ne!(d.target, Profile::Performance);
        }
    }

    #[test]
    fn heavy_render_promotes_and_steps_down_on_thermal_rising() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        let _ = eng.tick(&cfg, &rules, &snap("com.lemon.lv", 82, 95, 6, 100));
        let _ = eng.tick(&cfg, &rules, &snap("com.lemon.lv", 82, 95, 6, 103));
        let d3 = eng.tick(&cfg, &rules, &snap("com.lemon.lv", 82, 95, 6, 106));
        assert_eq!(d3.target, Profile::Performance);
        assert_eq!(d3.reason, "dyn_high");

        let mut hot = snap("com.lemon.lv", 82, 95, 6, 109);
        hot.temp_trend = TempTrend::Rising;
        let d4 = eng.tick(&cfg, &rules, &hot);
        assert_eq!(d4.target, Profile::Balanced);
        assert_eq!(d4.reason, "dyn_cool");
    }

    #[test]
    fn performance_onboarding_disables_powersave_floor() {
        let mut cfg = Config::default();
        cfg.auto_idle_down = false;
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        for t in 0..4 {
            let d = eng.tick(&cfg, &rules, &snap("com.tencent.mm", 5, 15, 1, 100 + t * 3));
            assert_eq!(d.target, Profile::Balanced);
        }
    }

    #[test]
    fn hard_thermal_overrides_everything() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        let mut s = snap("com.tencent.tmgp.sgame", 90, 99, 8, 100);
        s.t_cpu = 92;
        assert_eq!(eng.tick(&cfg, &rules, &s).target, Profile::Performance);
        s.now_sec = 103;
        let d = eng.tick(&cfg, &rules, &s);
        assert_eq!(d.target, Profile::Balanced);
        assert_eq!(d.reason, "game_heat");
        // Extreme 100C hard_thermal_all_c still forces immediate Powersave
        s.t_cpu = 100;
        s.now_sec = 106;
        let d_all = eng.tick(&cfg, &rules, &s);
        assert_eq!(d_all.target, Profile::Powersave);
        assert_eq!(d_all.reason, "hotall");
    }

    #[test]
    fn low_battery_hysteresis_works() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        let mut s = snap("com.tencent.mm", 40, 80, 5, 100);
        s.battery_pct = 20;
        assert_eq!(eng.tick(&cfg, &rules, &s).reason, "lowbatt");
        s.battery_pct = 22;
        assert_eq!(eng.tick(&cfg, &rules, &s).reason, "lowbatt");
        s.battery_pct = 23;
        assert_ne!(eng.tick(&cfg, &rules, &s).reason, "lowbatt");
    }

    #[test]
    fn game_sticky_holds_performance_across_transient_focus_drop() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        let s1 = snap("com.tencent.tmgp.sgame", 55, 60, 40, 1000);
        let d1 = eng.tick(&cfg, &rules, &s1);
        assert_eq!(d1.target, Profile::Performance);
        assert_eq!(d1.reason, "game");

        let s2 = snap("com.miui.home", 55, 20, 10, 1010);
        let d2 = eng.tick(&cfg, &rules, &s2);
        assert_eq!(d2.target, Profile::Performance);
        assert_eq!(d2.reason, "game_hold");

        let s3 = snap("com.miui.home", 55, 20, 10, 1070);
        let d3 = eng.tick(&cfg, &rules, &s3);
        assert_ne!(d3.target, Profile::Performance);
    }

    #[test]
    fn daily_hot_latch_does_not_leak_into_game_below_game_limit() {
        let cfg = Config::default();
        let rules = AppRules::default();
        let mut eng = DynamicEngine::default();
        // Daily app hits 86C -> triggers daily hot latch
        let mut s1 = snap("com.tencent.mm", 60, 70, 4, 100);
        s1.t_cpu = 86;
        assert_eq!(eng.tick(&cfg, &rules, &s1).reason, "hot");
        // User launches Honor of Kings at 88C (< 90C game hard limit): must NOT be stuck in game_heat
        let mut s2 = snap("com.tencent.tmgp.sgame", 85, 80, 5, 105);
        s2.t_cpu = 88;
        assert_eq!(eng.tick(&cfg, &rules, &s2).target, Profile::Performance);
        s2.now_sec = 108;
        let d2 = eng.tick(&cfg, &rules, &s2);
        assert_eq!(d2.target, Profile::GameSustain);
        assert_eq!(d2.reason, "game_thermal");
    }
}
