mod apply;
mod config;
mod daemon;
mod engine;
mod guard;
mod power;
mod sensor;
mod sysfs;
mod telemetry;

use std::env;
use std::path::Path;
use std::process;

use config::{AppRules, Config, Profile, CONTRACT_KEY_COUNT};
use engine::{DynamicEngine, TelemetrySnapshot};
use guard::GuardContext;

const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

fn print_usage() {
    println!("hyperservod {} (HyperServo native Rust core)", VERSION);
    println!("Usage:");
    println!("  hyperservod --version");
    println!("  hyperservod check-config <config.cfg>");
    println!("  hyperservod apply <balanced|powersave|performance|game_sustain|deep_sleep|boot>");
    println!("  hyperservod daemon");
    println!("  hyperservod telemetry");
    println!("  hyperservod status");
    println!("  hyperservod self-test");
}

fn run_self_test() -> i32 {
    let cfg = Config::default();
    let rules = AppRules::default();
    let mut eng = DynamicEngine::default();

    // 1) Launcher idle -> Powersave
    let s1 = TelemetrySnapshot {
        fg_pkg: "com.miui.home".to_string(),
        cpu_util: 15,
        big_freq_pct: 55,
        procs_running: 3,
        now_sec: 100,
        ..Default::default()
    };
    let d1 = eng.tick(&cfg, &rules, &s1);
    if d1.target != Profile::Powersave {
        eprintln!("FAIL[1]: launcher expected powersave, got {:?}", d1);
        return 1;
    }

    // 2) Game foreground -> Performance
    let s2 = TelemetrySnapshot {
        fg_pkg: "com.tencent.tmgp.sgame".to_string(),
        cpu_util: 70,
        now_sec: 103,
        ..Default::default()
    };
    let d2 = eng.tick(&cfg, &rules, &s2);
    if d2.target != Profile::Performance || d2.reason != "game" {
        eprintln!("FAIL[2]: game expected performance(game), got {:?}", d2);
        return 1;
    }

    // 3) Transient focus drop from game -> game_hold, then return to game -> game
    let s3 = TelemetrySnapshot {
        fg_pkg: "com.miui.home".to_string(),
        cpu_util: 30,
        now_sec: 106,
        ..Default::default()
    };
    let d3 = eng.tick(&cfg, &rules, &s3);
    if d3.target != Profile::Performance || d3.reason != "game_hold" {
        eprintln!("FAIL[3a]: game brief background expected game_hold, got {:?}", d3);
        return 1;
    }
    let s3b = TelemetrySnapshot {
        fg_pkg: "com.tencent.tmgp.sgame".to_string(),
        cpu_util: 68,
        now_sec: 109,
        ..Default::default()
    };
    let d3b = eng.tick(&cfg, &rules, &s3b);
    if d3b.target != Profile::Performance || d3b.reason != "game" {
        eprintln!("FAIL[3b]: game return expected performance(game), got {:?}", d3b);
        return 1;
    }

    // 4) Screen-off -> screen-on continuous toggle
    let s4_off = TelemetrySnapshot {
        screen_on: false,
        fg_pkg: String::new(),
        now_sec: 112,
        ..Default::default()
    };
    let d4_off = eng.tick(&cfg, &rules, &s4_off);
    if d4_off.target != Profile::Powersave || d4_off.reason != "screen" {
        eprintln!("FAIL[4a]: screen-off expected powersave(screen_off), got {:?}", d4_off);
        return 1;
    }
    let s4_on = TelemetrySnapshot {
        screen_on: true,
        fg_pkg: "com.tencent.tmgp.sgame".to_string(),
        cpu_util: 65,
        now_sec: 115,
        ..Default::default()
    };
    let d4_on = eng.tick(&cfg, &rules, &s4_on);
    if d4_on.target != Profile::Performance {
        eprintln!("FAIL[4b]: screen-on game resume expected performance, got {:?}", d4_on);
        return 1;
    }

    // 5) Thermal sensor temporarily unavailable -> no false thermal latch
    let s5 = TelemetrySnapshot {
        screen_on: true,
        fg_pkg: "com.tencent.tmgp.sgame".to_string(),
        cpu_util: 60,
        t_valid: false,
        t_cpu: 0,
        now_sec: 118,
        ..Default::default()
    };
    let d5 = eng.tick(&cfg, &rules, &s5);
    if d5.target != Profile::Performance {
        eprintln!("FAIL[5]: invalid thermal sensor should not falsely throttle, got {:?}", d5);
        return 1;
    }

    // 6) Config reload with invalid / conflicting bounds -> sanitized safely
    let bad_cfg = Config::parse("HARD_THERMAL_C=92\nHARD_THERMAL_GAME_C=80\nPOLL_SCREEN_ON=0\n");
    if bad_cfg.poll_screen_on < 3 || bad_cfg.hard_thermal_game_c <= bad_cfg.hard_thermal_c {
        eprintln!("FAIL[6]: config sanitization failed: {:?}", bad_cfg);
        return 1;
    }

    // 7) Apply failure must NOT mark target as applied & must back off cleanly
    let mut tracker = daemon::ApplyRetryTracker::default();
    assert!(tracker.should_apply(Profile::Balanced, false, false));
    tracker.record_outcome(Profile::Balanced, apply::ApplyOutcome::FullSuccess);
    assert!(tracker.should_apply(Profile::Performance, false, false));
    tracker.record_outcome(Profile::Performance, apply::ApplyOutcome::Failed);
    if tracker.last_applied != Some(Profile::Balanced) {
        eprintln!("FAIL[7]: failed apply overwrote last_applied");
        return 1;
    }
    tracker.record_outcome(Profile::Performance, apply::ApplyOutcome::FullSuccess);
    if tracker.last_applied != Some(Profile::Performance) {
        eprintln!("FAIL[7b]: recovery apply did not update last_applied");
        return 1;
    }

    // 8) ShellLinkTracker preserves pending Hz & cools down cleanly without losing retry
    let mut link_t = daemon::ShellLinkTracker::default();
    if !link_t.observe_hz(Some(120), false) {
        eprintln!("FAIL[8a]: expected hz transition");
        return 1;
    }
    link_t.record_exec(Profile::Performance, Some(120), &daemon::ShellLinkExec::Failed("exit=1".into()));
    if link_t.last_applied_hz.is_some() || link_t.pending.is_none() {
        eprintln!("FAIL[8b]: failed shell link falsified state");
        return 1;
    }
    link_t.record_exec(Profile::Performance, Some(120), &daemon::ShellLinkExec::Ok);
    if link_t.last_applied_hz != Some(120) || link_t.pending.is_some() {
        eprintln!("FAIL[8c]: recovered shell link did not commit state");
        return 1;
    }
    if apply::ApplyOutcome::Failed.is_effective()
        || !apply::ApplyOutcome::YieldedToOem.is_effective()
    {
        eprintln!("FAIL[8d]: ApplyOutcome effectiveness mismatch");
        return 1;
    }

    println!(
        "OK: hyperservod {} self-test passed (8/8 checks, contract_keys={}, launcher={}, game={})",
        VERSION,
        CONTRACT_KEY_COUNT,
        d1.target.as_str(),
        d2.target.as_str()
    );
    0
}

fn run_apply(profile_arg: &str) -> i32 {
    let mut ctx = GuardContext::from_env();
    let cfg = Config::from_file(&ctx.cfg_path()).unwrap_or_else(|_| {
        Config::from_file(&ctx.modroot.join("config.cfg")).unwrap_or_default()
    });
    ctx.log_enable = cfg.log_enable;

    let profile = match profile_arg {
        "boot" => Profile::Balanced,
        other => Profile::parse(other).unwrap_or(Profile::Balanced),
    };
    let is_k70u = sensor::detect_is_k70u();
    let ok = apply::apply_profile(&ctx, &cfg, profile, is_k70u);
    println!("{}", apply::format_apply_summary(&ctx, profile));
    if ok { 0 } else { 1 }
}

fn run_status() -> i32 {
    let ctx = GuardContext::from_env();
    let topo = sensor::discover_cpu_topology(&ctx.cpubase);
    let mut cpu = sensor::CpuStatSampler::default();
    let (_, procs) = cpu.sample();
    let big_pct = sensor::read_big_freq_pct(&topo);
    let (gpu_load, gpu_high) = sensor::read_gpu_telemetry();
    let mut therm = sensor::ThermalSampler::default();
    let (tc, tv, tz, bt, _) = therm.sample();
    let (bat, chg) = sensor::read_battery();
    let scr = sensor::read_screen_on();
    let (fg, fgsrc) = sensor::read_foreground_pkg(false);

    println!("hyperservod {} live sensor status:", VERSION);
    println!("  topology   : {} (ok={})", topo.reason, topo.ok);
    println!("  screen     : {}", if scr { "on" } else { "off" });
    println!("  battery    : {}% (charging={})", bat, chg);
    println!("  thermal    : {}C (valid={}, zone={}) | batt={}C", tc, tv, tz, bt);
    println!("  cpu/gpu    : procs={} big_freq={}% | gpu={}% high={}", procs, big_pct, gpu_load, gpu_high);
    println!("  foreground : {} (src={})", if fg.is_empty() { "none" } else { &fg }, fgsrc);
    0
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        process::exit(0);
    }

    match args[1].as_str() {
        "--version" | "-V" => {
            println!("hyperservod {}", VERSION);
        }
        "check-config" => {
            if args.len() < 3 {
                eprintln!("Usage: hyperservod check-config <config.cfg>");
                process::exit(2);
            }
            let path = Path::new(&args[2]);
            match Config::from_file(path) {
                Ok(cfg) => {
                    println!(
                        "OK: parsed {} (profile={}, auto_idle_down={}, gpu_bal_pct={}, thermal_guard={}C)",
                        path.display(),
                        cfg.profile.as_str(),
                        cfg.auto_idle_down,
                        cfg.gpu_balanced_pct,
                        cfg.thermal_guard_c
                    );
                }
                Err(e) => {
                    eprintln!("ERROR: {}", e);
                    process::exit(1);
                }
            }
        }
        "apply" => {
            let p = args.get(2).map(|s| s.as_str()).unwrap_or("balanced");
            process::exit(run_apply(p));
        }
        "daemon" => {
            let ctx = GuardContext::from_env();
            process::exit(daemon::run_daemon(ctx));
        }
        "telemetry" => {
            let ctx = GuardContext::from_env();
            println!("{}", telemetry::build_telemetry_json(&ctx));
        }
        "status" => {
            process::exit(run_status());
        }
        "self-test" => {
            process::exit(run_self_test());
        }
        other => {
            eprintln!("Unknown command: {}", other);
            print_usage();
            process::exit(2);
        }
    }
}
