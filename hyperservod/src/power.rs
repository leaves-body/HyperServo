//! Native Rust power, deep-sleep & developer thermal sconfig subsystem:
//! - 3-Tier Universal Constant-Temp Fast-Charge (`FAST_CHG_ENABLE` / `FAST_CHG_MAX_C`):
//!   - Tier 1: HyperOS `xm_power` (`wired_thermal_remove`)
//!   - Tier 2: Xiaomi `charge_control_limit` + `thermal_message/sconfig`
//!   - Tier 3: Universal auto-fallback (`night_charging=0` + bounded `constant_charge_current` lift)
//! - Developer thermal sconfig override (`DEV_MODE=1 && DEV_THERM_ENABLE=1` in-game `sconfig=10`)
//! - Deep-sleep Doze (`dumpsys deviceidle force-idle` / `unforce`)
//! Note: Bypass charging was intentionally removed per project decision.
//! 100% compatible with `backup.tsv`, `fast_chg.active`, `dev_therm.active`, and `deep_sleep.active`.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::config::{Config, Profile};
use crate::guard::{GuardContext, WriteOutcome};
use crate::sysfs;

const FAST_CHG_XM_REMOVE: &str = "/sys/class/xm_power/charger/charger_thermal/wired_thermal_remove";
const FAST_CHG_SCONFIG: &str = "/sys/class/thermal/thermal_message/sconfig";
const FAST_CHG_CCL: &str = "/sys/class/power_supply/battery/charge_control_limit";
const FAST_CHG_NIGHT_BATT: &str = "/sys/class/power_supply/battery/night_charging";
const FAST_CHG_NIGHT_QCOM: &str = "/sys/class/qcom-battery/night_charging";
const FAST_CHG_CURR: &str = "/sys/class/power_supply/battery/constant_charge_current";
const FAST_CHG_CURR_MAX: &str = "/sys/class/power_supply/battery/constant_charge_current_max";

#[derive(Debug, Default)]
pub struct PowerController {
    pub fast_chg_hot: bool,
    pub fast_chg_active: bool,
    pub fast_chg_tier: u8,
    pub dev_therm_sconfig_active: bool,
    pub deep_sleep_active: bool,
}

impl PowerController {
    fn restore_single_node(ctx: &GuardContext, node: &str, default_val: Option<&str>) -> bool {
        if !Path::new(node).exists() {
            return true;
        }
        if ctx.node_orig(node).is_some() {
            return ctx.restore_node(node);
        }
        if let Some(def) = default_val {
            if let Some(cur) = sysfs::read_trim(node) {
                if sysfs::norm_eq(&cur, def) {
                    return true;
                }
            }
            ctx.warn_always(&format!(
                "快充/温控节点缺少原值备份且当前非默认({})，保留标记待重试: {}",
                def, node
            ));
            return false;
        }
        // Node was never backed up (never written by us)
        true
    }

    pub fn restore_fast_chg(&mut self, ctx: &GuardContext) -> bool {
        self.fast_chg_active = false;
        self.fast_chg_tier = 0;
        let stamp = ctx.rundir.join("fast_chg.active");
        if !stamp.exists() {
            return true;
        }
        let ok_xm = Self::restore_single_node(ctx, FAST_CHG_XM_REMOVE, Some("0"));
        let ok_sc = if self.dev_therm_sconfig_active {
            // sconfig is currently owned by dev thermal override; do not clobber it here.
            true
        } else {
            Self::restore_single_node(ctx, FAST_CHG_SCONFIG, Some("0"))
        };
        let ok_ccl = Self::restore_single_node(ctx, FAST_CHG_CCL, Some("0"));
        let ok_nb = Self::restore_single_node(ctx, FAST_CHG_NIGHT_BATT, None);
        let ok_nq = Self::restore_single_node(ctx, FAST_CHG_NIGHT_QCOM, None);
        let ok_cc = Self::restore_single_node(ctx, FAST_CHG_CURR, None);
        if ok_xm && ok_sc && ok_ccl && ok_nb && ok_nq && ok_cc {
            let _ = fs::remove_file(&stamp);
            true
        } else {
            false
        }
    }

    /// Tick 3-tier universal constant-temp fast charge (`FAST_CHG_ENABLE` / `FAST_CHG_MAX_C`).
    #[allow(clippy::too_many_arguments)]
    pub fn tick_fast_chg(
        &mut self,
        ctx: &GuardContext,
        cfg: &Config,
        plugged: bool,
        screen_on: bool,
        cap: u8,
        batt_temp_c: i32,
        is_game: bool,
    ) {
        if !cfg.dev_mode
            || !cfg.fast_chg_enable
            || !plugged
            || cap >= 99
            || is_game
            || batt_temp_c <= 0
        {
            self.fast_chg_hot = false;
            self.restore_fast_chg(ctx);
            return;
        }
        let max_c = cfg.fast_chg_max_c.clamp(38, 46);
        let stamp = ctx.rundir.join("fast_chg.active");

        if batt_temp_c >= max_c {
            self.fast_chg_hot = true;
            self.restore_fast_chg(ctx);
            return;
        } else if self.fast_chg_hot && batt_temp_c <= max_c - 2 {
            self.fast_chg_hot = false;
        }

        if self.fast_chg_hot {
            return;
        }

        let mut tier_used: u8 = 0;

        // Tier 1: HyperOS xm_power wired_thermal_remove
        if Path::new(FAST_CHG_XM_REMOVE).exists() {
            if matches!(
                ctx.write_node(FAST_CHG_XM_REMOVE, "1"),
                WriteOutcome::Ok(_) | WriteOutcome::Clamped(_)
            ) {
                tier_used = 1;
            }
        }

        // Tier 2: Xiaomi charge_control_limit + thermal_message/sconfig
        let (ccl_tgt, sc_tgt) = if !screen_on {
            (0u64, "10")
        } else if batt_temp_c < max_c - 3 {
            (0u64, "6")
        } else {
            (1u64, "6")
        };
        let mut tier2_ok = false;
        if Path::new(FAST_CHG_CCL).exists() {
            if let Some(cur) = sysfs::read_u64(FAST_CHG_CCL) {
                ctx.node_backup(FAST_CHG_CCL);
                if ctx.node_orig(FAST_CHG_CCL).is_some() {
                    if cur > ccl_tgt {
                        if matches!(
                            ctx.write_node(FAST_CHG_CCL, &ccl_tgt.to_string()),
                            WriteOutcome::Ok(_) | WriteOutcome::Clamped(_)
                        ) {
                            tier2_ok = true;
                        }
                    } else {
                        tier2_ok = true;
                    }
                }
            }
        }
        if Path::new(FAST_CHG_SCONFIG).exists() {
            if matches!(
                ctx.write_node(FAST_CHG_SCONFIG, sc_tgt),
                WriteOutcome::Ok(_) | WriteOutcome::Clamped(_)
            ) {
                tier2_ok = true;
            }
        }
        if tier_used == 0 && tier2_ok {
            tier_used = 2;
        }

        // Tier 3: Universal auto-fallback when Tier 1 & Tier 2 both unavailable/unwritable
        if tier_used == 0 {
            let mut tier3_ok = false;
            for night_node in [FAST_CHG_NIGHT_BATT, FAST_CHG_NIGHT_QCOM] {
                if Path::new(night_node).exists() {
                    if let Some(cur) = sysfs::read_trim(night_node) {
                        if !sysfs::norm_eq(&cur, "0") {
                            if matches!(
                                ctx.write_node(night_node, "0"),
                                WriteOutcome::Ok(_) | WriteOutcome::Clamped(_)
                            ) {
                                tier3_ok = true;
                            }
                        } else {
                            tier3_ok = true;
                        }
                    }
                }
            }
            if Path::new(FAST_CHG_CURR).exists() && Path::new(FAST_CHG_CURR_MAX).exists() {
                if let (Some(cur_ua), Some(max_ua)) = (
                    sysfs::read_u64(FAST_CHG_CURR),
                    sysfs::read_u64(FAST_CHG_CURR_MAX),
                ) {
                    if (1_500_000..=25_000_000).contains(&max_ua) {
                        let tgt_ua = if !screen_on {
                            max_ua
                        } else if batt_temp_c < max_c - 3 {
                            (max_ua * 85) / 100
                        } else {
                            (max_ua * 65) / 100
                        };
                        ctx.node_backup(FAST_CHG_CURR);
                        if ctx.node_orig(FAST_CHG_CURR).is_some() {
                            if cur_ua < tgt_ua {
                                if matches!(
                                    ctx.write_node(FAST_CHG_CURR, &tgt_ua.to_string()),
                                    WriteOutcome::Ok(_) | WriteOutcome::Clamped(_)
                                ) {
                                    tier3_ok = true;
                                }
                            } else {
                                tier3_ok = true;
                            }
                        }
                    }
                }
            }
            if tier3_ok {
                tier_used = 3;
            }
        }

        if tier_used > 0 {
            if !self.fast_chg_active || self.fast_chg_tier != tier_used {
                let tier_name = match tier_used {
                    1 => "Tier1(xm_power)",
                    2 => "Tier2(sconfig/ccl)",
                    _ => "Tier3(通用电流)",
                };
                ctx.log_module(
                    "power",
                    &format!(
                        "恒温快充已激活 [{}] scr={} batt={}C/<{}C",
                        tier_name,
                        if screen_on { "on" } else { "off" },
                        batt_temp_c,
                        max_c
                    ),
                );
            }
            self.fast_chg_active = true;
            self.fast_chg_tier = tier_used;
            let _ = sysfs::write_atomic(&stamp, &format!("{}\n", tier_used));
        } else {
            self.fast_chg_active = false;
            self.fast_chg_tier = 0;
        }
    }

    /// Developer thermal override (`DEV_MODE=1 && DEV_THERM_ENABLE=1`):
    /// Switch `thermal_message/sconfig` to `10` (evaluation/relaxed thermal profile) during
    /// in-game `Performance` below user-configured thermal walls, and restore immediately on
    /// thermal trigger, game exit, or dev thermal disable.
    #[allow(clippy::too_many_arguments)]
    pub fn tick_dev_thermal_sconfig(
        &mut self,
        ctx: &GuardContext,
        cfg: &Config,
        is_game: bool,
        target: Profile,
        t_valid: bool,
        t_cpu: i32,
        t_batt: i32,
    ) {
        let want_active = cfg.dev_mode
            && cfg.dev_therm_enable
            && is_game
            && target == Profile::Performance
            && (!t_valid || t_cpu < cfg.hard_thermal_game_c)
            && (t_batt <= 0 || t_batt < cfg.chg_thermal_game_c);

        let stamp = ctx.rundir.join("dev_therm.active");
        if want_active {
            if Path::new(FAST_CHG_SCONFIG).exists() {
                if matches!(
                    ctx.write_node(FAST_CHG_SCONFIG, "10"),
                    WriteOutcome::Ok(_) | WriteOutcome::Clamped(_)
                ) {
                    if !self.dev_therm_sconfig_active {
                        ctx.log_module(
                            "thermal",
                            &format!(
                                "开发者温控接管: sconfig=10 (游戏性能档 t={}C/<{}C bt={}C)",
                                t_cpu, cfg.hard_thermal_game_c, t_batt
                            ),
                        );
                    }
                    self.dev_therm_sconfig_active = true;
                    let _ = sysfs::write_atomic(&stamp, "1\n");
                }
            }
        } else if self.dev_therm_sconfig_active || stamp.exists() {
            self.restore_dev_thermal_sconfig(ctx);
        }
    }

    pub fn restore_dev_thermal_sconfig(&mut self, ctx: &GuardContext) -> bool {
        let stamp = ctx.rundir.join("dev_therm.active");
        self.dev_therm_sconfig_active = false;
        if !stamp.exists() {
            return true;
        }
        // If fast_chg currently owns sconfig, just release our stamp without clobbering fast_chg.
        if self.fast_chg_active {
            let _ = fs::remove_file(&stamp);
            return true;
        }
        let ok = Self::restore_single_node(ctx, FAST_CHG_SCONFIG, Some("0"));
        if ok {
            let _ = fs::remove_file(&stamp);
        }
        ok
    }

    /// Enter Deep Doze (`dumpsys deviceidle force-idle`).
    pub fn enter_deep_sleep(&mut self, ctx: &GuardContext) {
        if self.deep_sleep_active {
            return;
        }
        let stamp = ctx.rundir.join("deep_sleep.active");
        if Command::new("dumpsys")
            .args(["deviceidle", "force-idle"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            let _ = sysfs::write_atomic(&stamp, "1\n");
            self.deep_sleep_active = true;
        }
    }

    /// Exit Deep Doze (`dumpsys deviceidle unforce`), keeping stamp on failure for retry.
    pub fn exit_deep_sleep(&mut self, ctx: &GuardContext) -> bool {
        let stamp = ctx.rundir.join("deep_sleep.active");
        if !self.deep_sleep_active && !stamp.exists() {
            return true;
        }
        let ok = Command::new("dumpsys")
            .args(["deviceidle", "unforce"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            let _ = fs::remove_file(&stamp);
            self.deep_sleep_active = false;
        } else {
            ctx.warn_always("深睡退出 unforce 失败，保留 deep_sleep.active 待重试");
        }
        ok
    }

    /// Cleanly restore all power/doze/dev-thermal states on daemon exit or module disable.
    pub fn restore_all(&mut self, ctx: &GuardContext) {
        self.fast_chg_hot = false;
        let _ = self.restore_fast_chg(ctx);
        let _ = self.restore_dev_thermal_sconfig(ctx);
        let _ = self.exit_deep_sleep(ctx);
    }
}
