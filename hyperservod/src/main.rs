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

const VERSION: &str = "v3.0.0";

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
        eprintln!("FAIL: launcher expected powersave, got {:?}", d1);
        return 1;
    }

    let s2 = TelemetrySnapshot {
        fg_pkg: "com.tencent.tmgp.sgame".to_string(),
        cpu_util: 70,
        now_sec: 103,
        ..Default::default()
    };
    let d2 = eng.tick(&cfg, &rules, &s2);
    if d2.target != Profile::Performance || d2.reason != "game" {
        eprintln!("FAIL: game expected performance(game), got {:?}", d2);
        return 1;
    }

    println!(
        "OK: hyperservod {} self-test passed (contract_keys={}, launcher={}, game={})",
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
