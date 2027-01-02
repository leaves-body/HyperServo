use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;

pub const CONTRACT_KEY_COUNT: usize = 81;
pub const BUILD_ID: &str = "20261231-b4";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Auto,
    Balanced,
    Powersave,
    Performance,
    GameSustain,
    DeepSleep,
}

impl Profile {
    pub fn as_str(self) -> &'static str {
        match self {
            Profile::Auto => "auto",
            Profile::Balanced => "balanced",
            Profile::Powersave => "powersave",
            Profile::Performance => "performance",
            Profile::GameSustain => "game_sustain",
            Profile::DeepSleep => "deep_sleep",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "auto" => Some(Profile::Auto),
            "balanced" => Some(Profile::Balanced),
            "powersave" => Some(Profile::Powersave),
            "performance" => Some(Profile::Performance),
            "game_sustain" => Some(Profile::GameSustain),
            "deep_sleep" => Some(Profile::DeepSleep),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRule {
    pub profile: Profile,
    pub refresh_hz: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct AppRules {
    pub map: HashMap<String, AppRule>,
}

impl AppRules {
    #[allow(dead_code)]
    pub fn parse(text: &str) -> Self {
        let mut map = HashMap::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((pkg, rhs)) = line.split_once('=') {
                let pkg = pkg.trim();
                if pkg.is_empty() {
                    continue;
                }
                let mut parts = rhs.trim().splitn(2, ':');
                let prof_s = parts.next().unwrap_or("");
                let hz_s = parts.next().unwrap_or("").trim();
                if let Some(profile) = Profile::parse(prof_s) {
                    if profile == Profile::Auto || profile == Profile::GameSustain {
                        continue;
                    }
                    let refresh_hz = if hz_s.is_empty() {
                        None
                    } else {
                        hz_s.parse::<u32>().ok().filter(|&h| h == 0 || (60..=165).contains(&h))
                    };
                    map.insert(pkg.to_string(), AppRule { profile, refresh_hz });
                }
            }
        }
        Self { map }
    }

    pub fn from_file(path: &Path) -> io::Result<Self> {
        let content = fs::read_to_string(path)?;
        Ok(Self::parse(&content))
    }

    pub fn get(&self, pkg: &str) -> Option<&AppRule> {
        self.map.get(pkg)
    }
}

/// Complete 81-key HyperServo configuration contract (v2.4.5-beta.9 parity).
#[derive(Debug, Clone)]
pub struct Config {
    pub profile: Profile,
    pub scene_enable: bool,
    pub night_enable: bool,
    pub night_start: u32,
    pub night_end: u32,
    pub low_battery: i32,
    pub charge_profile: Profile,
    pub screen_off_powersave: bool,
    pub screen_off_maint: bool,
    pub game_boost: bool,
    pub game_sticky_s: u32,
    pub game_pkgs: Vec<String>,
    pub thermal_guard_c: i32,
    pub hard_thermal_c: i32,
    pub hard_thermal_game_c: i32,
    pub hard_thermal_all_c: i32,
    pub chg_thermal_c: i32,
    pub bal_pct_big: u32,
    pub bal_pct_mid: u32,
    pub bal_pct_little: u32,
    pub pow_pct_big: u32,
    pub pow_pct_mid: u32,
    pub pow_pct_little: u32,
    pub cpu_floor_mhz: u32,
    pub ppm_lock: bool,
    pub powersave_up_rate_us: u32,
    pub game_unlock_120: bool,
    pub game_suppress_joyose: bool,
    pub game_refresh_hz: u32,
    pub perf_lock_hz: u32,
    pub game_sf_lock: bool,
    pub refresh_lock_scope: String,
    pub fence_batt_max_c: i32,
    pub chg_thermal_game_c: i32,
    pub refresh_enable: bool,
    pub refresh_powersave_hz: u32,
    pub anim_scale: String,
    pub scan_tweak: bool,
    pub log_enable: bool,
    pub poll_screen_on: u32,
    pub poll_screen_off: u32,
    pub daemon_settle_s: u32,
    pub cpuset_sysbg: String,
    pub reapply_ticks: u32,
    pub game_sustain_enable: bool,
    pub game_batt_sustain_c: i32,
    pub game_sustain_big_pct: u32,
    pub game_sustain_mid_pct: u32,
    pub game_sustain_little_pct: u32,
    pub game_sustain_gpu_pct: u32,
    pub gpu_ctrl: bool,
    pub gpu_powersave_pct: u32,
    pub gpu_balanced_pct: u32,
    pub gpu_game_max_mhz: u32,
    pub mtk_game_tune: bool,
    pub dev_mode: bool,
    pub fast_chg_enable: bool,
    pub fast_chg_max_c: i32,
    pub dev_therm_enable: bool,
    pub dev_cpu_enable: bool,
    pub dev_zram_enable: bool,
    pub zram_swappiness: u32,
    pub bypass_charge: bool,
    pub charge_limit_pct: u32,
    pub speed_mode_link: bool,
    pub smart_fps_off: bool,
    pub ddr_floor_boost: bool,
    pub qcom_gpu_tune: bool,
    pub qcom_bus_boost: bool,
    pub qcom_core_ctl: bool,
    pub kernel_trace_off: bool,
    pub auto_gpu_game: bool,
    pub auto_burst_boost: bool,
    pub night_smart_active: bool,
    pub auto_scene_sense: bool,
    pub auto_idle_down: bool,
    pub screen_off_deep: bool,
    pub screen_off_deep_chg: bool,
    pub screen_off_deep_delay_s: u32,
    pub screen_off_deep_chg_delay_s: u32,
    pub powersave_ultra: bool,
    pub unknown_keys: Vec<String>,
    pub config_warnings: Vec<String>,
}

const DEFAULT_GAME_PKGS: &str = "com.tencent.tmgp.codev,com.tencent.tmgp.sgame,com.tencent.tmgp.pubgmhd,com.tencent.tmgp.dfm,com.tencent.tmgp.cod,com.tencent.mf.uam,com.tencent.lolm,com.tencent.ig,com.tencent.tmgp.cf,com.tencent.KiHan,com.tencent.letsgo,com.levelinfinite.sgameGlobal,com.miHoYo.Yuanshen,com.miHoYo.GenshinImpact,com.miHoYo.hkrpg,com.miHoYo.Nap,com.miHoYo.bh3,com.kurogame.wutheringwaves.global,com.kurogame.wutheringwaves.mobile,com.netease.mrzh,com.netease.party,com.netease.yhtj,com.hypergryph.arknights,com.droiddeck.launcher.mali,com.mio.betterce,com.miHoYo.ys.bilibili,com.miHoYo.ys.mi,com.miHoYo.hkrpg.bilibili,com.HoYoverse.hkrpgoversea,com.miHoYo.Nap.bilibili,com.HoYoverse.Nap,com.miHoYo.enterprise.NGHSoD,com.miHoYo.bh3.bilibili,com.miHoYo.bh3.mi,com.kurogame.mingchao,com.kurogame.mingchao.bilibili,com.kurogame.haru.hero,com.tencent.jkchess,com.tencent.tmgp.speedmobile,com.netease.l22,com.netease.l22.mi,com.netease.nshm,com.netease.dwrg,com.hypergryph.arknights.bilibili";

impl Default for Config {
    fn default() -> Self {
        Self {
            profile: Profile::Auto,
            scene_enable: true,
            night_enable: true,
            night_start: 2330,
            night_end: 700,
            low_battery: 20,
            charge_profile: Profile::Balanced,
            screen_off_powersave: true,
            screen_off_maint: false,
            game_boost: true,
            game_sticky_s: 60,
            game_pkgs: split_csv(DEFAULT_GAME_PKGS),
            thermal_guard_c: 78,
            hard_thermal_c: 85,
            hard_thermal_game_c: 90,
            hard_thermal_all_c: 100,
            chg_thermal_c: 45,
            bal_pct_big: 60,
            bal_pct_mid: 65,
            bal_pct_little: 92,
            pow_pct_big: 45,
            pow_pct_mid: 50,
            pow_pct_little: 80,
            cpu_floor_mhz: 1400,
            ppm_lock: true,
            powersave_up_rate_us: 0,
            game_unlock_120: false,
            game_suppress_joyose: false,
            game_refresh_hz: 120,
            perf_lock_hz: 120,
            game_sf_lock: true,
            refresh_lock_scope: "game".to_string(),
            fence_batt_max_c: 45,
            chg_thermal_game_c: 50,
            refresh_enable: false,
            refresh_powersave_hz: 90,
            anim_scale: "0".to_string(),
            scan_tweak: true,
            log_enable: false,
            poll_screen_on: 15,
            poll_screen_off: 120,
            daemon_settle_s: 0,
            cpuset_sysbg: "auto".to_string(),
            reapply_ticks: 20,
            game_sustain_enable: true,
            game_batt_sustain_c: 45,
            game_sustain_big_pct: 90,
            game_sustain_mid_pct: 95,
            game_sustain_little_pct: 100,
            game_sustain_gpu_pct: 95,
            gpu_ctrl: true,
            gpu_powersave_pct: 45,
            gpu_balanced_pct: 70,
            gpu_game_max_mhz: 0,
            mtk_game_tune: true,
            dev_mode: false,
            fast_chg_enable: false,
            fast_chg_max_c: 42,
            dev_therm_enable: false,
            dev_cpu_enable: false,
            dev_zram_enable: false,
            zram_swappiness: 60,
            bypass_charge: false,
            charge_limit_pct: 0,
            speed_mode_link: false,
            smart_fps_off: true,
            ddr_floor_boost: false,
            qcom_gpu_tune: true,
            qcom_bus_boost: false,
            qcom_core_ctl: false,
            kernel_trace_off: false,
            auto_gpu_game: true,
            auto_burst_boost: true,
            night_smart_active: true,
            auto_scene_sense: true,
            auto_idle_down: true,
            screen_off_deep: false,
            screen_off_deep_chg: false,
            screen_off_deep_delay_s: 600,
            screen_off_deep_chg_delay_s: 1200,
            powersave_ultra: false,
            unknown_keys: Vec::new(),
            config_warnings: Vec::new(),
        }
    }
}

fn split_csv(s: &str) -> Vec<String> {
    s.split(',')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| p.to_string())
        .collect()
}

fn parse_bool(v: &str) -> bool {
    matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "on")
}

fn parse_u32_clamped(v: &str, min: u32, max: u32, fallback: u32) -> u32 {
    v.trim()
        .parse::<u32>()
        .map(|n| n.clamp(min, max))
        .unwrap_or(fallback)
}

fn parse_i32_clamped(v: &str, min: i32, max: i32, fallback: i32) -> i32 {
    v.trim()
        .parse::<i32>()
        .map(|n| n.clamp(min, max))
        .unwrap_or(fallback)
}

impl Config {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        Ok(Self::parse(&text))
    }

    pub fn parse(text: &str) -> Self {
        let mut cfg = Self::default();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v_raw)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v_raw.trim().trim_matches('"').trim_matches('\'');
            match k {
                "PROFILE" => {
                    if let Some(p) = Profile::parse(v) {
                        if p != Profile::GameSustain {
                            cfg.profile = p;
                        }
                    }
                }
                "SCENE_ENABLE" => cfg.scene_enable = parse_bool(v),
                "NIGHT_ENABLE" => cfg.night_enable = parse_bool(v),
                "NIGHT_START" => cfg.night_start = parse_u32_clamped(v, 0, 2359, cfg.night_start),
                "NIGHT_END" => cfg.night_end = parse_u32_clamped(v, 0, 2359, cfg.night_end),
                "LOW_BATTERY" => cfg.low_battery = parse_i32_clamped(v, 0, 50, cfg.low_battery),
                "CHARGE_PROFILE" => {
                    if let Some(p) = Profile::parse(v) {
                        if p != Profile::GameSustain {
                            cfg.charge_profile = p;
                        }
                    }
                }
                "SCREEN_OFF_POWERSAVE" => cfg.screen_off_powersave = parse_bool(v),
                "SCREEN_OFF_MAINT" => cfg.screen_off_maint = parse_bool(v),
                "GAME_BOOST" => cfg.game_boost = parse_bool(v),
                "GAME_STICKY_S" => cfg.game_sticky_s = parse_u32_clamped(v, 0, 600, cfg.game_sticky_s),
                "GAME_PKGS" => cfg.game_pkgs = split_csv(v),
                "THERMAL_GUARD_C" => cfg.thermal_guard_c = parse_i32_clamped(v, 50, 100, cfg.thermal_guard_c),
                "HARD_THERMAL_C" => cfg.hard_thermal_c = parse_i32_clamped(v, 55, 105, cfg.hard_thermal_c),
                "HARD_THERMAL_GAME_C" => cfg.hard_thermal_game_c = parse_i32_clamped(v, 60, 110, cfg.hard_thermal_game_c),
                "HARD_THERMAL_ALL_C" => cfg.hard_thermal_all_c = parse_i32_clamped(v, 70, 115, cfg.hard_thermal_all_c),
                "CHG_THERMAL_C" => cfg.chg_thermal_c = parse_i32_clamped(v, 0, 60, cfg.chg_thermal_c),
                "BAL_PCT_BIG" => cfg.bal_pct_big = parse_u32_clamped(v, 0, 100, cfg.bal_pct_big),
                "BAL_PCT_MID" => cfg.bal_pct_mid = parse_u32_clamped(v, 0, 100, cfg.bal_pct_mid),
                "BAL_PCT_LITTLE" => cfg.bal_pct_little = parse_u32_clamped(v, 0, 100, cfg.bal_pct_little),
                "POW_PCT_BIG" => cfg.pow_pct_big = parse_u32_clamped(v, 0, 100, cfg.pow_pct_big),
                "POW_PCT_MID" => cfg.pow_pct_mid = parse_u32_clamped(v, 0, 100, cfg.pow_pct_mid),
                "POW_PCT_LITTLE" => cfg.pow_pct_little = parse_u32_clamped(v, 0, 100, cfg.pow_pct_little),
                "CPU_FLOOR_MHZ" => cfg.cpu_floor_mhz = parse_u32_clamped(v, 0, 3000, cfg.cpu_floor_mhz),
                "PPM_LOCK" => cfg.ppm_lock = parse_bool(v),
                "POWERSAVE_UP_RATE_US" => cfg.powersave_up_rate_us = parse_u32_clamped(v, 0, 100000, cfg.powersave_up_rate_us),
                "GAME_UNLOCK_120" => cfg.game_unlock_120 = parse_bool(v),
                "GAME_SUPPRESS_JOYOSE" => cfg.game_suppress_joyose = parse_bool(v),
                "GAME_REFRESH_HZ" => cfg.game_refresh_hz = parse_u32_clamped(v, 0, 165, cfg.game_refresh_hz),
                "PERF_LOCK_HZ" => cfg.perf_lock_hz = parse_u32_clamped(v, 0, 165, cfg.perf_lock_hz),
                "GAME_SF_LOCK" => cfg.game_sf_lock = parse_bool(v),
                "REFRESH_LOCK_SCOPE" => {
                    cfg.refresh_lock_scope = if v == "global" { "global" } else { "game" }.to_string();
                }
                "FENCE_BATT_MAX_C" => cfg.fence_batt_max_c = parse_i32_clamped(v, 30, 55, cfg.fence_batt_max_c),
                "CHG_THERMAL_GAME_C" => cfg.chg_thermal_game_c = parse_i32_clamped(v, 0, 60, cfg.chg_thermal_game_c),
                "REFRESH_ENABLE" => cfg.refresh_enable = parse_bool(v),
                "REFRESH_POWERSAVE_HZ" => cfg.refresh_powersave_hz = parse_u32_clamped(v, 60, 165, cfg.refresh_powersave_hz),
                "ANIM_SCALE" => cfg.anim_scale = v.to_string(),
                "SCAN_TWEAK" => cfg.scan_tweak = parse_bool(v),
                "LOG_ENABLE" => cfg.log_enable = parse_bool(v),
                "POLL_SCREEN_ON" => cfg.poll_screen_on = parse_u32_clamped(v, 3, 60, cfg.poll_screen_on),
                "POLL_SCREEN_OFF" => cfg.poll_screen_off = parse_u32_clamped(v, 15, 600, cfg.poll_screen_off),
                "DAEMON_SETTLE_S" => cfg.daemon_settle_s = parse_u32_clamped(v, 0, 120, cfg.daemon_settle_s),
                "CPUSET_SYSBG" => cfg.cpuset_sysbg = v.to_string(),
                "REAPPLY_TICKS" => cfg.reapply_ticks = parse_u32_clamped(v, 1, 200, cfg.reapply_ticks),
                "GAME_SUSTAIN_ENABLE" => cfg.game_sustain_enable = parse_bool(v),
                "GAME_BATT_SUSTAIN_C" => cfg.game_batt_sustain_c = parse_i32_clamped(v, 35, 55, cfg.game_batt_sustain_c),
                "GAME_SUSTAIN_BIG_PCT" => cfg.game_sustain_big_pct = parse_u32_clamped(v, 0, 100, cfg.game_sustain_big_pct),
                "GAME_SUSTAIN_MID_PCT" => cfg.game_sustain_mid_pct = parse_u32_clamped(v, 0, 100, cfg.game_sustain_mid_pct),
                "GAME_SUSTAIN_LITTLE_PCT" => cfg.game_sustain_little_pct = parse_u32_clamped(v, 0, 100, cfg.game_sustain_little_pct),
                "GAME_SUSTAIN_GPU_PCT" => cfg.game_sustain_gpu_pct = parse_u32_clamped(v, 0, 100, cfg.game_sustain_gpu_pct),
                "GPU_CTRL" => cfg.gpu_ctrl = parse_bool(v),
                "GPU_POWERSAVE_PCT" => cfg.gpu_powersave_pct = parse_u32_clamped(v, 0, 100, cfg.gpu_powersave_pct),
                "GPU_BALANCED_PCT" => cfg.gpu_balanced_pct = parse_u32_clamped(v, 0, 100, cfg.gpu_balanced_pct),
                "GPU_GAME_MAX_MHZ" => cfg.gpu_game_max_mhz = parse_u32_clamped(v, 0, 3000, cfg.gpu_game_max_mhz),
                "MTK_GAME_TUNE" => cfg.mtk_game_tune = parse_bool(v),
                "DEV_MODE" => cfg.dev_mode = parse_bool(v),
                "FAST_CHG_ENABLE" => cfg.fast_chg_enable = parse_bool(v),
                "FAST_CHG_MAX_C" => cfg.fast_chg_max_c = parse_i32_clamped(v, 30, 50, cfg.fast_chg_max_c),
                "DEV_THERM_ENABLE" => cfg.dev_therm_enable = parse_bool(v),
                "DEV_CPU_ENABLE" => cfg.dev_cpu_enable = parse_bool(v),
                "DEV_ZRAM_ENABLE" => cfg.dev_zram_enable = parse_bool(v),
                "ZRAM_SWAPPINESS" => cfg.zram_swappiness = parse_u32_clamped(v, 0, 200, cfg.zram_swappiness),
                "BYPASS_CHARGE" => cfg.bypass_charge = false,
                "CHARGE_LIMIT_PCT" => cfg.charge_limit_pct = 0, // 已移除，契约占位恒 0
                "SPEED_MODE_LINK" => cfg.speed_mode_link = parse_bool(v),
                "SMART_FPS_OFF" => cfg.smart_fps_off = parse_bool(v),
                "DDR_FLOOR_BOOST" => cfg.ddr_floor_boost = parse_bool(v),
                "QCOM_GPU_TUNE" => cfg.qcom_gpu_tune = parse_bool(v),
                "QCOM_BUS_BOOST" => cfg.qcom_bus_boost = parse_bool(v),
                "QCOM_CORE_CTL" => cfg.qcom_core_ctl = parse_bool(v),
                "KERNEL_TRACE_OFF" => cfg.kernel_trace_off = parse_bool(v),
                "AUTO_GPU_GAME" => cfg.auto_gpu_game = parse_bool(v),
                "AUTO_BURST_BOOST" => cfg.auto_burst_boost = parse_bool(v),
                "NIGHT_SMART_ACTIVE" => cfg.night_smart_active = parse_bool(v),
                "AUTO_SCENE_SENSE" => cfg.auto_scene_sense = parse_bool(v),
                "AUTO_IDLE_DOWN" => cfg.auto_idle_down = parse_bool(v),
                "SCREEN_OFF_DEEP" => cfg.screen_off_deep = parse_bool(v),
                "SCREEN_OFF_DEEP_CHG" => cfg.screen_off_deep_chg = parse_bool(v),
                "SCREEN_OFF_DEEP_DELAY_S" => cfg.screen_off_deep_delay_s = parse_u32_clamped(v, 60, 7200, cfg.screen_off_deep_delay_s),
                "SCREEN_OFF_DEEP_CHG_DELAY_S" => cfg.screen_off_deep_chg_delay_s = parse_u32_clamped(v, 60, 7200, cfg.screen_off_deep_chg_delay_s),
                "POWERSAVE_ULTRA" => cfg.powersave_ultra = parse_bool(v),
                other => {
                    if !other.is_empty() && !cfg.unknown_keys.iter().any(|k| k == other) {
                        cfg.unknown_keys.push(other.to_string());
                    }
                }
            }
        }
        if cfg.hard_thermal_c >= cfg.hard_thermal_game_c {
            let fixed = (cfg.hard_thermal_c + 5)
                .min(cfg.hard_thermal_all_c.saturating_sub(2))
                .max(cfg.hard_thermal_c + 1);
            cfg.config_warnings.push(format!(
                "HARD_THERMAL_C({}) >= HARD_THERMAL_GAME_C({})，已自动提升游戏硬温控至 {}°C",
                cfg.hard_thermal_c, cfg.hard_thermal_game_c, fixed
            ));
            cfg.hard_thermal_game_c = fixed;
        }
        if cfg.game_sustain_enable
            && cfg.fence_batt_max_c > 0
            && cfg.fence_batt_max_c < cfg.game_batt_sustain_c
        {
            cfg.config_warnings.push(format!(
                "FENCE_BATT_MAX_C({}°C) < GAME_BATT_SUSTAIN_C({}°C)，边充边玩将自动在 {}°C 提前切入 GameSustain 稳帧",
                cfg.fence_batt_max_c,
                cfg.game_batt_sustain_c,
                cfg.fence_batt_max_c.max(42)
            ));
        }
        cfg
    }

    pub fn merge_extra_game_pkgs(&mut self, path: &Path) {
        if let Ok(content) = fs::read_to_string(path) {
            for line in content.lines() {
                for tok in line.split(',') {
                    let p = tok.trim();
                    if !p.is_empty() && !p.starts_with('#') && !self.game_pkgs.iter().any(|g| g == p) {
                        self.game_pkgs.push(p.to_string());
                    }
                }
            }
        }
    }

    pub fn is_game_pkg(&self, pkg: &str) -> bool {
        self.game_pkgs.iter().any(|g| g == pkg)
    }
}

pub fn is_camera_pkg(pkg: &str) -> bool {
    pkg == "com.android.camera"
        || pkg.starts_with("com.xiaomi.camera")
        || pkg.starts_with("com.google.android.GoogleCamera")
        || pkg == "org.codeaurora.snapcam"
}

pub fn is_nav_pkg(pkg: &str) -> bool {
    matches!(
        pkg,
        "com.autonavi.minimap"
            | "com.baidu.BaiduMap"
            | "com.tencent.map"
            | "com.google.android.apps.maps"
    )
}

pub fn is_video_pkg(pkg: &str) -> bool {
    matches!(
        pkg,
        "tv.danmaku.bili"
            | "com.youku.phone"
            | "com.qiyi.video"
            | "com.tencent.qqlive"
            | "com.hunantv.imgo.activity"
            | "com.miui.video"
            | "org.videolan.vlc"
            | "com.google.android.youtube"
            | "com.netflix.mediaclient"
    ) || pkg.starts_with("com.bilibili.")
        || pkg.starts_with("com.mxtech.videoplayer")
}

pub fn is_short_video_pkg(pkg: &str) -> bool {
    pkg.starts_with("com.ss.android.ugc.aweme")
        || matches!(
            pkg,
            "com.smile.gifmaker" | "com.kuaishou.nebula" | "com.ss.android.ugc.trill"
        )
}

pub fn is_light_pkg(pkg: &str) -> bool {
    pkg.is_empty()
        || pkg == "none"
        || pkg == "com.miui.home"
        || pkg.starts_with("com.android.launcher")
        || matches!(
            pkg,
            "com.android.settings"
                | "com.android.fileexplorer"
                | "com.miui.notes"
                | "com.miui.calculator"
                | "com.miui.weather2"
                | "com.android.incallui"
                | "com.android.packageinstaller"
        )
        || pkg.starts_with("com.google.android.inputmethod.")
        || pkg.starts_with("com.baidu.input")
        || pkg.starts_with("com.sohu.inputmethod.")
        || pkg.starts_with("com.iflytek.inputmethod")
}

pub fn is_non_game_pkg(pkg: &str) -> bool {
    if is_camera_pkg(pkg) || is_nav_pkg(pkg) || is_video_pkg(pkg) || is_short_video_pkg(pkg) || is_light_pkg(pkg) {
        return true;
    }
    matches!(
        pkg,
        "com.miui.gallery"
            | "com.tencent.mm"
            | "com.tencent.mobileqq"
            | "com.tencent.tim"
            | "com.whatsapp"
            | "com.discord"
            | "com.xingin.xhs"
            | "com.zhihu.android"
            | "com.coolapk.market"
            | "com.baidu.tieba"
            | "com.reddit.frontpage"
            | "com.twitter.android"
            | "com.taobao.taobao"
            | "com.jingdong.app.mall"
            | "com.xunmeng.pinduoduo"
            | "com.eg.android.AlipayGphone"
            | "me.ele"
            | "com.dianping.v1"
            | "com.taobao.idlefish"
            | "com.android.browser"
            | "com.mi.globalbrowser"
            | "com.android.chrome"
            | "com.microsoft.emmx"
            | "com.quark.browser"
            | "com.tencent.mtt"
            | "com.netease.cloudmusic"
            | "com.tencent.qqmusic"
            | "com.kugou.android"
            | "com.kuwo.player"
            | "com.spotify.music"
            | "com.dragon.read"
            | "com.qidian.QDReader"
            | "com.tencent.weread"
            | "com.xiaomi.market"
            | "com.android.vending"
            | "cn.wps.moffice_eng"
    ) || pkg.starts_with("org.telegram.messenger")
        || pkg.starts_with("com.sina.weibo")
        || pkg.starts_with("com.sankuai.meituan")
        || pkg.starts_with("com.chrome.")
        || pkg.starts_with("org.mozilla.firefox")
        || pkg.starts_with("mark.via")
        || pkg.starts_with("com.UCMobile")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_beta9_config_and_clamps_bounds() {
        let sample = "
# comment
PROFILE=auto
GPU_BALANCED_PCT=70
AUTO_IDLE_DOWN=0
POLL_SCREEN_ON=1
THERMAL_GUARD_C=999
UNKNOWN_FUTURE_KEY=abc
";
        let cfg = Config::parse(sample);
        assert_eq!(cfg.profile, Profile::Auto);
        assert_eq!(cfg.gpu_balanced_pct, 70);
        assert!(!cfg.auto_idle_down);
        assert_eq!(cfg.poll_screen_on, 3);
        assert_eq!(cfg.thermal_guard_c, 100);
    }

    #[test]
    fn parses_app_rules() {
        let rules = AppRules::parse("com.tencent.tmgp.codev=performance:120\ncom.tencent.mm=powersave\n");
        let r1 = rules.get("com.tencent.tmgp.codev").unwrap();
        assert_eq!(r1.profile, Profile::Performance);
        assert_eq!(r1.refresh_hz, Some(120));
        let r2 = rules.get("com.tencent.mm").unwrap();
        assert_eq!(r2.profile, Profile::Powersave);
        assert_eq!(r2.refresh_hz, None);
    }

    #[test]
    fn detects_and_sanitizes_conflicting_thermal_bounds() {
        let cfg = Config::parse("HARD_THERMAL_C=90\nHARD_THERMAL_GAME_C=85\nFENCE_BATT_MAX_C=42\nGAME_BATT_SUSTAIN_C=46\n");
        assert!(cfg.hard_thermal_game_c > cfg.hard_thermal_c);
        assert_eq!(cfg.config_warnings.len(), 2);
    }
}
