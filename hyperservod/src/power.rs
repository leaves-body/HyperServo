//! Native Rust power & deep-sleep subsystem:
//! - Constant-temp fast-charge (`FAST_CHG_ENABLE` / `FAST_CHG_MAX_C`) dual-node (`charge_control_limit` + `sconfig`)
//! - Deep-sleep Doze (`dumpsys deviceidle force-idle` / `unforce`)
//! Note: Bypass charging was intentionally removed per project decision.
//! 100% compatible with `backup.tsv`, `fast_chg.active`, and `deep_sleep.active`.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::config::Config;
use crate::guard::{GuardContext, WriteOutcome};
use crate::sysfs;

const FAST_CHG_SCONFIG: &str = "/sys/class/thermal/thermal_message/sconfig";
const FAST_CHG_CCL: &str = "/sys/class/power_supply/battery/charge_control_limit";

#[derive(Debug, Default)]
pub struct PowerController {
    pub fast_chg_hot: bool,
    pub deep_sleep_active: bool,
}

impl PowerController {
    fn restore_single_node(ctx: &GuardContext, node: &str) -> bool {
        if !Path::new(node).exists() {
            return true;
        }
        if ctx.node_orig(node).is_some() {
            return ctx.restore_node(node);
        }
        // Missing backup: only succeed if node is already at default ("0"); otherwise fail & keep stamp.
        if let Some(cur) = sysfs::read_trim(node) {
            if sysfs::norm_eq(&cur, "0") {
                return true;
            }
        }
        ctx.warn_always(&format!(
            "快充节点缺少原值备份且当前非默认(0)，保留标记待重试: {}",
            node
        ));
        false
    }

    pub fn restore_fast_chg(&mut self, ctx: &GuardContext) -> bool {
        let stamp = ctx.rundir.join("fast_chg.active");
        if !stamp.exists() {
            return true;
        }
        let ok_sc = Self::restore_single_node(ctx, FAST_CHG_SCONFIG);
        let ok_ccl = Self::restore_single_node(ctx, FAST_CHG_CCL);
        if ok_sc && ok_ccl {
            let _ = fs::remove_file(&stamp);
            true
        } else {
            false
        }
    }

    /// Tick constant-temp fast charge (`FAST_CHG_ENABLE` / `FAST_CHG_MAX_C`), dual-node aligned with Shell.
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

        if !self.fast_chg_hot {
            let (ccl_tgt, sc_tgt) = if !screen_on {
                (0u64, "10")
            } else if batt_temp_c < max_c - 3 {
                (0u64, "6")
            } else {
                (1u64, "6")
            };
            let mut applied = false;
            if Path::new(FAST_CHG_CCL).exists() {
                if let Some(cur) = sysfs::read_u64(FAST_CHG_CCL) {
                    ctx.node_backup(FAST_CHG_CCL);
                    if ctx.node_orig(FAST_CHG_CCL).is_some() {
                        if cur > ccl_tgt {
                            if matches!(
                                ctx.write_node(FAST_CHG_CCL, &ccl_tgt.to_string()),
                                WriteOutcome::Ok(_) | WriteOutcome::Clamped(_)
                            ) {
                                applied = true;
                            }
                        } else {
                            applied = true;
                        }
                    }
                }
            }
            if Path::new(FAST_CHG_SCONFIG).exists() {
                if matches!(
                    ctx.write_node(FAST_CHG_SCONFIG, sc_tgt),
                    WriteOutcome::Ok(_) | WriteOutcome::Clamped(_)
                ) {
                    applied = true;
                }
            }
            if applied {
                let _ = sysfs::write_atomic(&stamp, "1\n");
            }
        }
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

    /// Cleanly restore all power/doze states on daemon exit or module disable.
    pub fn restore_all(&mut self, ctx: &GuardContext) {
        self.fast_chg_hot = false;
        let _ = self.restore_fast_chg(ctx);
        let _ = self.exit_deep_sleep(ctx);
    }
}
