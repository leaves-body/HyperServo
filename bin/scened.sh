#!/system/bin/sh
# ==========================================================
#  scened.sh - 场景引擎（轻量守护进程）
#  判定依据：时段 / 屏幕 / 电量 / 充电 / 温度(CPU+电池) / 分应用策略 / 前台游戏
#  档位优先级：
#    锁定档 > 绝对温度兜底 > 游戏/性能应用(粘滞) > CPU/电池温度保护 >
#    分应用(省电/均衡) > 充电 > 低电量 > 息屏/夜间 > 均衡
# ==========================================================
MODDIR=${0%/*}
export HYPERSERVO_ROOT=$(dirname "$MODDIR")
. "$MODDIR/common.sh"
CTL="$MODDIR/ctl.sh"

# beta.2：可中断睡眠——sleep 放后台 + wait，TERM/INT/HUP trap 先 kill 睡眠子进程
# 再清理退出，daemon_stop 不再等满一整个 sleep 切片（息屏切片最长 20s）。
_sleep_pid=''
isleep() {
  case "$1" in ''|0) return 0 ;; esac
  sleep "$1" &
  _sleep_pid=$!
  wait "$_sleep_pid" 2>/dev/null
  _sleep_pid=''
  return 0
}

# v2.2.2：启动前先校验停用标记，避免停用状态下仍等待开机或创建锁
module_disabled && exit 0

# v2.2.6：非目标机型不启动守护（所有场景写入一并跳过）
if ! device_ok; then
  slog "机型不匹配，场景守护退出（未写入任何参数）"
  exit 0
fi

# --- 严格原子单实例（杜绝多守护并发打架）---
LOCKD=$RUNDIR/scened.lock
_scened_alive() {
  [ -n "$1" ] && kill -0 "$1" 2>/dev/null && [ -r "/proc/$1/cmdline" ] && \
    tr '\0' ' ' < "/proc/$1/cmdline" 2>/dev/null | grep -Eq '(^|/)(sh|mksh|bash|ash) .*scened\.sh( |$)'
}
if ! mkdir "$LOCKD" 2>/dev/null; then
  _tries=0
  while [ "$_tries" -lt 20 ]; do
    old=$(head -n 1 "$LOCKD/pid" 2>/dev/null | tr -cd '0-9')
    [ -n "$old" ] || old=$(head -n 1 "$PIDF" 2>/dev/null | tr -cd '0-9')
    if [ -n "$old" ]; then
      _scened_alive "$old" && exit 0
      break
    fi
    _lm=$(stat -c %Y "$LOCKD" 2>/dev/null)
    _ln=$(date +%s 2>/dev/null)
    case "$_lm:$_ln" in
      *[!0-9:]*) break ;;
      *) [ $((_ln - _lm)) -ge 3 ] && break ;;
    esac
    isleep 0.1
    _tries=$((_tries + 1))
  done
  old=$(head -n 1 "$LOCKD/pid" 2>/dev/null | tr -cd '0-9')
  [ -n "$old" ] || old=$(head -n 1 "$PIDF" 2>/dev/null | tr -cd '0-9')
  _scened_alive "$old" && exit 0
  rm -f "$LOCKD/pid" 2>/dev/null
  rmdir "$LOCKD" 2>/dev/null
  mkdir "$LOCKD" 2>/dev/null || exit 0
fi
printf '%s\n' "$$" > "$LOCKD/pid" 2>/dev/null || { rmdir "$LOCKD" 2>/dev/null; exit 0; }
printf '%s\n' "$$" > "$PIDF" 2>/dev/null
_scened_cleaned=0
_scened_cleanup() {
  [ "$_scened_cleaned" = "1" ] && return 0
  _scened_cleaned=1
  _cleanup_rc=0
  deep_sleep_unforce >/dev/null 2>&1 || { slog "守护退出时 Deep Doze/后台扫描还原未确认，已保留状态标记"; _cleanup_rc=1; }
  bypass_and_fastchg_restore >/dev/null 2>&1 || { slog "守护退出时旁路/快充还原未确认，已保留状态标记"; _cleanup_rc=1; }
  _cur_pid=$(head -n 1 "$PIDF" 2>/dev/null | tr -cd '0-9')
  _lock_pid=$(head -n 1 "$LOCKD/pid" 2>/dev/null | tr -cd '0-9')
  if [ "$_cur_pid" = "$$" ] || [ "$_lock_pid" = "$$" ] || { [ -z "$_cur_pid" ] && [ -z "$_lock_pid" ]; }; then
    rm -f "$PIDF" "$LOCKD/pid" 2>/dev/null
    rmdir "$LOCKD" 2>/dev/null
  fi
  return "$_cleanup_rc"
}
# 保留原退出码：EXIT 时先捕获 $? 再清理，原码非零不被清理的成功吞掉；
# 原码为 0 但清理还原失败时报 1；信号退出按 128+信号号
trap '_trap_rc=$?; _scened_cleanup || { [ "$_trap_rc" -eq 0 ] && _trap_rc=1; }; exit "$_trap_rc"' EXIT
_scened_signal() {
  [ -n "${_sleep_pid:-}" ] && kill "$_sleep_pid" 2>/dev/null
  _sleep_pid=''
  _scened_cleanup
  exit "$1"
}
trap '_scened_signal 143' TERM
trap '_scened_signal 130' INT
trap '_scened_signal 129' HUP

# --- 等 framework（late_start 拉起）---
i=0
while [ "$(getprop sys.boot_completed 2>/dev/null)" != "1" ] && [ "$i" -lt 90 ]; do
  module_disabled && exit 0
  isleep 2
  i=$((i + 1))
done
module_disabled && exit 0
# beta.2：启动 settle 可配置 DAEMON_SETTLE_S（0-15，默认 0）——已开机完成的重载路径
# 不再固定 sleep 3 拖慢保存后首 tick apply；等过 framework 的冷启动路径保底 2s
# 让系统服务稳定（原固定 15s），用户可在 config.cfg 调大。
_settle=$(num "$(cfg_get DAEMON_SETTLE_S 0)")
[ "$_settle" -lt 0 ] && _settle=0
[ "$_settle" -gt 15 ] && _settle=15
if [ "$i" -gt 0 ] && [ "$_settle" -lt 2 ]; then _settle=2; fi
[ "$_settle" -gt 0 ] && isleep "$_settle"
slog "守护启动 pid=$$"

# 前台应用：优先 LSP 实时通道（Xposed FgHook 直写文件，毫秒级、零 dumpsys），
# 文件非本次开机写入或不存在时回退 dumpsys 轮询（v2.0.8 路径不变，完全向后兼容）
LSP_FG=/data/system/hyperservo_fg

# 读 LSP 前台文件（格式: 包名|毫秒时间戳）。
# 有效性口径 = 本次开机以来写入（ts >= 开机时刻）：
# 模块停用/卸载/重启后残留的旧文件自动失效，安全回退 dumpsys，绝不会拿陈旧包名误判。
lsp_fg() {
  [ -r "$LSP_FG" ] || return 1
  _p=''; _ts=''
  IFS='|' read -r _p _ts < "$LSP_FG" 2>/dev/null || true
  _p=${_p%%${_CR}*}; _ts=${_ts%%${_CR}*}
  case "$_p" in ''|*[!A-Za-z0-9._]*) return 1 ;; esac
  case "$_ts" in ''|*[!0-9]*) return 1 ;; esac
  _now=$(date +%s 2>/dev/null)
  case "$_now" in ''|*[!0-9]*) return 1 ;; esac
  _up=$(cut -d. -f1 /proc/uptime 2>/dev/null)
  case "$_up" in ''|*[!0-9]*) _up=0 ;; esac
  _ts_s=$((_ts / 1000))
  [ "$_ts_s" -ge $((_now - _up)) ] || return 1
  # v2.1.11：新鲜度校验（超过 180s 未刷新则视为通道陈旧/失效，自动回退 dumpsys，防止 FgHook 失效后长期卡死性能档）
  _age=$((_now - _ts_s))
  [ "$_age" -lt 0 ] && _age=0
  [ "$_age" -le 180 ] || return 1
  printf '%s' "$_p"
}

# 校验指定包名进程是否仍在运行（防止息屏后游戏被杀、解锁桌面未触发 activityResumed 时误判）
pkg_alive() {
  [ -n "$1" ] || return 1
  if command -v pidof >/dev/null 2>&1; then
    pidof "$1" >/dev/null 2>&1 && return 0
  fi
  ps -A -o ARGS 2>/dev/null | grep -Fqx "$1"
}

# 瞬态系统覆盖层/小窗/游戏侧边栏：这些窗口获得焦点时不代表退出游戏
is_overlay_pkg() {
  case "$1" in
    com.android.systemui|miui.systemui.plugin|com.miui.systemui.plugin|com.miui.controlcenter|com.miui.aod|com.miui.securitycenter|com.xiaomi.gamecenter|com.xiaomi.joyose|com.hyperservo.app|com.android.permissioncontroller|com.miui.freeform|com.miui.notification)
      return 0 ;;
  esac
  return 1
}

# 非游戏系统/桌面/社交/短视频/购物/浏览器/影音包：避免 GPU 自动游戏识别与突发升档误判日常应用
is_non_game_pkg() {
  is_overlay_pkg "$1" && return 0
  is_camera_pkg "$1" && return 0
  is_nav_pkg "$1" && return 0
  is_video_pkg "$1" && return 0
  case "$1" in
    com.miui.home|com.android.launcher*|com.android.settings|com.miui.gallery|com.hyperservo.app|com.miui.securitycenter|com.android.incallui|com.android.packageinstaller|    com.google.android.inputmethod.*|com.baidu.input*|com.sohu.inputmethod.*|com.iflytek.inputmethod*|    com.tencent.mm|com.tencent.mobileqq|com.tencent.tim|org.telegram.messenger*|com.whatsapp|com.discord|    com.xingin.xhs|com.sina.weibo*|com.zhihu.android|com.coolapk.market|com.baidu.tieba|com.reddit.frontpage|com.twitter.android|    com.ss.android.ugc.aweme*|com.smile.gifmaker|com.kuaishou.nebula|com.ss.android.ugc.trill|    com.taobao.taobao|com.jingdong.app.mall|com.xunmeng.pinduoduo|com.eg.android.AlipayGphone|com.sankuai.meituan*|me.ele|com.dianping.v1|com.taobao.idlefish|    com.android.browser|com.mi.globalbrowser|com.android.chrome|com.chrome.*|com.microsoft.emmx|org.mozilla.firefox*|mark.via*|com.quark.browser|com.UCMobile*|com.tencent.mtt|    com.netease.cloudmusic|com.tencent.qqmusic|com.kugou.android|com.kuwo.player|com.spotify.music|    com.dragon.read|com.qidian.QDReader|com.tencent.weread|com.miui.notes|com.miui.calculator|com.android.fileexplorer|com.miui.weather2|com.xiaomi.market|com.android.vending|cn.wps.moffice_eng)
      return 0 ;;
  esac
  return 1
}

is_camera_pkg() {
  case "$1" in
    com.android.camera|com.xiaomi.camera*|com.google.android.GoogleCamera*|org.codeaurora.snapcam) return 0 ;;
  esac
  return 1
}

is_nav_pkg() {
  case "$1" in
    com.autonavi.minimap|com.baidu.BaiduMap|com.tencent.map|com.google.android.apps.maps) return 0 ;;
  esac
  return 1
}

is_video_pkg() {
  case "$1" in
    tv.danmaku.bili|com.bilibili.*|com.youku.phone|com.qiyi.video|com.tencent.qqlive|com.hunantv.imgo.activity|com.miui.video|org.videolan.vlc|com.mxtech.videoplayer*|com.google.android.youtube|com.netflix.mediaclient) return 0 ;;
  esac
  return 1
}

is_short_video_pkg() {
  case "$1" in
    com.ss.android.ugc.aweme*|com.smile.gifmaker|com.kuaishou.nebula|com.ss.android.ugc.trill) return 0 ;;
  esac
  return 1
}

# 极轻系统应用/桌面：切前台时不触发 balanced 预热，避免桌面/文件等瞬时飙功耗
is_light_pkg() {
  case "$1" in
    ''|none|com.miui.home|com.android.launcher*|com.android.settings|com.android.fileexplorer|com.miui.notes|com.miui.calculator|com.miui.weather2|com.android.incallui|com.android.packageinstaller|com.google.android.inputmethod.*|com.baidu.input*|com.sohu.inputmethod.*|com.iflytek.inputmethod*) return 0 ;;
  esac
  return 1
}

# 零 fork 读取 /proc/stat 计算两周期 CPU 总利用率 (0..100，首轮返回 -1) 并顺带解析 procs_running
sample_cpu_util() {
  _sc_lbl='' _sc_u=0 _sc_n=0 _sc_s=0 _sc_i=0 _sc_io=0 _sc_irq=0 _sc_sirq=0 _sc_st=0 _sc_rest=''
  _sc_got_cpu=0
  procs_running=-1
  [ -r /proc/stat ] || { cpu_util=-1; return 1; }
  while read -r _sc_k _sc_a _sc_b _sc_c _sc_d _sc_e _sc_f _sc_g _sc_h _sc_tail; do
    if [ "$_sc_got_cpu" = "0" ] && [ "$_sc_k" = "cpu" ]; then
      _sc_u=$_sc_a; _sc_n=$_sc_b; _sc_s=$_sc_c; _sc_i=$_sc_d
      _sc_io=$_sc_e; _sc_irq=$_sc_f; _sc_sirq=$_sc_g; _sc_st=$_sc_h
      _sc_got_cpu=1
    elif [ "$_sc_k" = "procs_running" ]; then
      case "$_sc_a" in ''|*[!0-9]*) ;; *) procs_running=$_sc_a ;; esac
      break
    fi
  done < /proc/stat 2>/dev/null
  [ "$_sc_got_cpu" = "1" ] || { cpu_util=-1; return 1; }
  case "$_sc_u" in ''|*[!0-9]*) cpu_util=-1; return 1 ;; esac
  _sc_tot=$((_sc_u + _sc_n + _sc_s + _sc_i + _sc_io + _sc_irq + _sc_sirq + _sc_st))
  _sc_idle=$((_sc_i + _sc_io))
  if [ "${prev_cpu_tot:-0}" -gt 0 ] && [ "$_sc_tot" -gt "$prev_cpu_tot" ]; then
    _sc_dt=$((_sc_tot - prev_cpu_tot))
    _sc_di=$((_sc_idle - prev_cpu_idle))
    [ "$_sc_di" -lt 0 ] && _sc_di=0
    [ "$_sc_di" -gt "$_sc_dt" ] && _sc_di=$_sc_dt
    cpu_util=$(( (_sc_dt - _sc_di) * 100 / _sc_dt ))
  else
    cpu_util=-1
  fi
  prev_cpu_tot=$_sc_tot
  prev_cpu_idle=$_sc_idle
  return 0
}

# 启动时自动探测大核/超大核 cpufreq policy（兼容高通/天玑多簇，无硬编码）
detect_big_policies() {
  BIG_POLICIES=''
  _bp_max=0
  _bp_all=''
  _bp_cnt=0
  for _bp_d in /sys/devices/system/cpu/cpufreq/policy*; do
    [ -r "$_bp_d/cpuinfo_max_freq" ] && [ -r "$_bp_d/scaling_cur_freq" ] || continue
    read -r _bp_f < "$_bp_d/cpuinfo_max_freq" 2>/dev/null || continue
    case "$_bp_f" in ''|*[!0-9]*) continue ;; esac
    [ "$_bp_f" -gt 0 ] || continue
    _bp_cnt=$((_bp_cnt + 1))
    [ "$_bp_f" -gt "$_bp_max" ] && _bp_max=$_bp_f
    _bp_all="${_bp_all} ${_bp_d}:${_bp_f}"
  done
  [ "$_bp_max" -le 0 ] && return 1
  _bp_th=$((_bp_max * 75 / 100))
  for _bp_item in $_bp_all; do
    _bp_f=${_bp_item##*:}
    if [ "$_bp_cnt" -le 1 ] || [ "$_bp_f" -ge "$_bp_th" ]; then
      BIG_POLICIES="${BIG_POLICIES} ${_bp_item}"
    fi
  done
  BIG_POLICIES=${BIG_POLICIES# }
  return 0
}

# 零 fork 采样大核/超大核实际频率占比 (0..100，用于识别单核满载 UI 卡顿)
sample_big_cluster_freq_pct() {
  big_freq_pct=-1
  [ -n "${BIG_POLICIES:-}" ] || return 1
  _bf_best=-1
  for _bf_item in $BIG_POLICIES; do
    _bf_d=${_bf_item%:*}
    _bf_m=${_bf_item##*:}
    [ -r "$_bf_d/scaling_cur_freq" ] || continue
    read -r _bf_c < "$_bf_d/scaling_cur_freq" 2>/dev/null || continue
    case "$_bf_c" in ''|*[!0-9]*) continue ;; esac
    [ "$_bf_m" -gt 0 ] || continue
    _bf_p=$((_bf_c * 100 / _bf_m))
    [ "$_bf_p" -gt 100 ] && _bf_p=100
    [ "$_bf_p" -gt "$_bf_best" ] && _bf_best=$_bf_p
  done
  big_freq_pct=$_bf_best
  return 0
}

# 将任意 Hz/kHz/MHz 数值归一化到 MHz
_gpu_to_mhz() {
  case "$1" in ''|*[!0-9]*) return 1 ;; esac
  [ "$1" -gt 0 ] 2>/dev/null || return 1
  if [ "$1" -gt 10000000 ]; then printf '%s' $(( $1 / 1000000 ))
  elif [ "$1" -gt 10000 ]; then printf '%s' $(( $1 / 1000 ))
  else printf '%s' "$1"
  fi
}

# 轻量读取 GPU 实时负载百分比与频率状态 (gpu_load=0..100, gpu_freq_known=0/1, gpu_freq_high=0/1)
# 避免骁龙/天玑 GPU 处于 280MHz 等最低频时仅因相对占用高被误判为 3D 游戏
sample_gpu_load_pct() {
  gpu_load=-1
  gpu_freq_known=0
  gpu_freq_high=0
  _gl_raw=''; _gf_cur=0; _gf_max=0

  # 1) 读取当前/最高频率（兼容 KGSL、天玑 gpufreqv2、通用 devfreq）
  if [ -r /sys/class/kgsl/kgsl-3d0/gpuclk ]; then
    read -r _gf_c < /sys/class/kgsl/kgsl-3d0/gpuclk 2>/dev/null || _gf_c=0
    _gf_cur=$(_gpu_to_mhz "$_gf_c" 2>/dev/null) || _gf_cur=0
    if [ -r /sys/class/kgsl/kgsl-3d0/max_gpuclk ]; then
      read -r _gf_m < /sys/class/kgsl/kgsl-3d0/max_gpuclk 2>/dev/null || _gf_m=0
      _gf_max=$(_gpu_to_mhz "$_gf_m" 2>/dev/null) || _gf_max=0
    fi
  elif [ -r /proc/gpufreqv2/gpufreq_status ]; then
    _gf_c=$(awk '/cur_freq|freq/{for(i=1;i<=NF;i++) if($i~/^[0-9]+$/ && $i>100000){print $i; exit}}' /proc/gpufreqv2/gpufreq_status 2>/dev/null)
    _gf_cur=$(_gpu_to_mhz "$_gf_c" 2>/dev/null) || _gf_cur=0
  fi
  if [ "${_gf_cur:-0}" -le 0 ]; then
    for _gl_d in /sys/class/devfreq/*gpu* /sys/class/devfreq/*mali* /sys/class/devfreq/*gpufreq* /sys/class/devfreq/*kgsl*; do
      if [ -r "$_gl_d/cur_freq" ]; then
        read -r _gf_c < "$_gl_d/cur_freq" 2>/dev/null || _gf_c=0
        _gf_cur=$(_gpu_to_mhz "$_gf_c" 2>/dev/null) || _gf_cur=0
        if [ -r "$_gl_d/max_freq" ]; then
          read -r _gf_m < "$_gl_d/max_freq" 2>/dev/null || _gf_m=0
          _gf_max=$(_gpu_to_mhz "$_gf_m" 2>/dev/null) || _gf_max=0
        fi
        [ "${_gf_cur:-0}" -gt 0 ] && break
      fi
    done
  fi
  if [ "${_gf_cur:-0}" -gt 0 ]; then
    gpu_freq_known=1
    if [ "$_gf_cur" -ge 450 ]; then
      gpu_freq_high=1
    elif [ "${_gf_max:-0}" -gt 0 ] && [ $((_gf_cur * 100 / _gf_max)) -ge 45 ]; then
      gpu_freq_high=1
    fi
  fi

  # 2) 读取 GPU 利用率
  if [ -r /sys/kernel/ged/hal/gpu_utilization ]; then
    read -r _gl_raw _ < /sys/kernel/ged/hal/gpu_utilization 2>/dev/null || _gl_raw=''
    case "$_gl_raw" in ''|*[!0-9]*) ;; *) [ "$_gl_raw" -le 100 ] && { gpu_load=$_gl_raw; return 0; } ;; esac
  fi
  if [ -r /sys/class/kgsl/kgsl-3d0/gpu_busy_percentage ]; then
    read -r _gl_raw < /sys/class/kgsl/kgsl-3d0/gpu_busy_percentage 2>/dev/null || _gl_raw=''
    _gl_raw=${_gl_raw%%%*}; _gl_raw=${_gl_raw##* }
    case "$_gl_raw" in ''|*[!0-9]*) ;; *) [ "$_gl_raw" -le 100 ] && { gpu_load=$_gl_raw; return 0; } ;; esac
  fi
  if [ "${_gf_cur:-0}" -gt 0 ] && [ "${_gf_max:-0}" -gt 0 ]; then
    gpu_load=$((_gf_cur * 100 / _gf_max))
    [ "$gpu_load" -gt 100 ] && gpu_load=100
    return 0
  fi
  return 1
}

# 当焦点被控制中心/小窗/游戏工具箱占用时，从底层可见窗口找回正在运行的游戏包名
fg_visible_game() {
  _vlist=$(dmps activity activities 2>/dev/null     | grep -E 'topResumedActivity|mResumedActivity|ResumedActivity'     | grep -oE '[A-Za-z][A-Za-z0-9._]*/[A-Za-z0-9._]+'     | cut -d/ -f1)
  for _vp in $_vlist; do
    [ -z "$_vp" ] && continue
    is_overlay_pkg "$_vp" && continue
    if [ "$(app_rule "$_vp" 2>/dev/null)" = "performance" ] && pkg_alive "$_vp"; then
      printf '%s' "$_vp"
      return 0
    fi
  done
  return 1
}

fg_pkg() {
  # 1) LSP 实时通道：FgHook 在 activityResumed 时直写，免 binder/dumpsys（传 dumpsys_only 时跳过）
  if [ "$1" != "dumpsys_only" ]; then
    p=$(lsp_fg 2>/dev/null) || p=''
    [ -n "$p" ] && { printf '%s' "$p"; return 0; }
  fi
  # 2) 优先 mFocusedApp 再退回 mCurrentFocus，防止游戏侧边栏/悬浮窗抢焦点
  p=$(dmps window displays \
    | grep -E 'mFocusedApp' \
    | grep -oE '[A-Za-z][A-Za-z0-9._]*/[A-Za-z0-9._]+' \
    | head -n 1 | cut -d/ -f1)
  [ -n "$p" ] && { printf '%s' "$p"; return 0; }
  p=$(dmps window displays \
    | grep -E 'mCurrentFocus' \
    | grep -oE '[A-Za-z][A-Za-z0-9._]*/[A-Za-z0-9._]+' \
    | head -n 1 | cut -d/ -f1)
  [ -n "$p" ] && { printf '%s' "$p"; return 0; }
  p=$(dmps window \
    | grep -E 'mCurrentFocus|mFocusedApp' \
    | grep -oE '[A-Za-z][A-Za-z0-9._]*/[A-Za-z0-9._]+' \
    | head -n 1 | cut -d/ -f1)
  [ -n "$p" ] && { printf '%s' "$p"; return 0; }
  p=$(dmps activity activities \
    | grep -E 'topResumedActivity|mResumedActivity' \
    | grep -oE '[A-Za-z][A-Za-z0-9._]*/[A-Za-z0-9._]+' \
    | head -n 1 | cut -d/ -f1)
  [ -n "$p" ] && { printf '%s' "$p"; return 0; }
  dmps activity top \
    | grep -E 'ACTIVITY ' \
    | tail -n 1 \
    | grep -oE '[A-Za-z][A-Za-z0-9._]*/[A-Za-z0-9._]+' \
    | head -n 1 | cut -d/ -f1
}

# 分应用策略查询：先查 app_profiles.cfg，再查 GAME_PKGS / game_pkgs.txt
app_rule() {
  pkg=$1
  [ -z "$pkg" ] && return 1
  if [ -f "$APPCFG" ]; then
    r=$(awk -F'=' -v p="$pkg" '$1==p {v=$2} END {print v}' "$APPCFG" 2>/dev/null | tr -d '\r ')
    r=${r%%:*}
    case "$r" in
      performance|balanced|powersave) printf '%s' "$r"; return 0 ;;
    esac
  fi
  if is_on "$(cfg_get GAME_BOOST 1)"; then
    list=$(cfg_get GAME_PKGS 'com.tencent.tmgp.codev,com.tencent.tmgp.sgame,com.tencent.tmgp.pubgmhd,com.tencent.tmgp.dfm,com.tencent.tmgp.cod,com.tencent.mf.uam,com.tencent.lolm,com.tencent.ig,com.tencent.tmgp.cf,com.tencent.KiHan,com.tencent.letsgo,com.levelinfinite.sgameGlobal,com.miHoYo.Yuanshen,com.miHoYo.GenshinImpact,com.miHoYo.hkrpg,com.miHoYo.Nap,com.miHoYo.bh3,com.kurogame.wutheringwaves.global,com.kurogame.wutheringwaves.mobile,com.netease.mrzh,com.netease.party,com.netease.yhtj,com.hypergryph.arknights,com.droiddeck.launcher.mali,com.mio.betterce,com.miHoYo.ys.bilibili,com.miHoYo.ys.mi,com.miHoYo.hkrpg.bilibili,com.HoYoverse.hkrpgoversea,com.miHoYo.Nap.bilibili,com.HoYoverse.Nap,com.miHoYo.enterprise.NGHSoD,com.miHoYo.bh3.bilibili,com.miHoYo.bh3.mi,com.kurogame.mingchao,com.kurogame.mingchao.bilibili,com.kurogame.haru.hero,com.tencent.jkchess,com.tencent.tmgp.speedmobile,com.netease.l22,com.netease.l22.mi,com.netease.nshm,com.netease.dwrg,com.hypergryph.arknights.bilibili')
    if [ -f "$RUNDIR/game_pkgs.txt" ]; then
      extra=$(tr '\n' ',' < "$RUNDIR/game_pkgs.txt" | tr -d '\r')
      list="$list,$extra"
    fi
    case ",$list," in
      *",$pkg,"*) printf 'performance'; return 0 ;;
    esac
  fi
  return 1
}

# 分应用刷新率策略查询：返回 0（强制不锁）/ 60|90|120|144|165 / 空（继承全局）
app_hz_rule() {
  pkg=$1
  [ -z "$pkg" ] && return 1
  [ -f "$APPCFG" ] || return 1
  _raw=$(awk -F'=' -v p="$pkg" '$1==p {v=$2} END {print v}' "$APPCFG" 2>/dev/null | tr -d '\r ')
  case "$_raw" in
    *:*)
      _hz=${_raw#*:}
      case "$_hz" in
        0|60|90|120|144|165) printf '%s' "$_hz"; return 0 ;;
      esac
      ;;
  esac
  return 1
}


# ---- 开发者模式：恒温充电加速（跨机型适配：亮屏温和提速 / 息屏更高提速，超温/充满/拔线/进游戏立即还原）----
FAST_CHG_SCONFIG=/sys/class/thermal/thermal_message/sconfig
FAST_CHG_CCL=/sys/class/power_supply/battery/charge_control_limit
fast_chg_active=0
fast_chg_hot=0

_fc_restore_node() {
  _fn=$1
  [ -f "$_fn" ] || return 0
  _fo=$(node_orig "$_fn" 2>/dev/null) || _fo=''
  case "$_fo" in
    ''|*[!0-9-]*)
      # 缺原值备份不得判成功：当前值=默认(0)才可清标记，否则保留待重试
      _fc_cur=''
      if [ -r "$_fn" ]; then
        _w_read_trim "$_fn"
        _fc_cur=$_W_READ_VAL
      fi
      if [ -n "$_fc_cur" ] && _w_norm_eq "$_fc_cur" "0"; then
        return 0
      fi
      slog "恒温快充还原暂缓: $_fn 缺原值备份且当前值=${_fc_cur:-未知}≠默认0，保留 fast_chg.active"
      return 1
      ;;
  esac
  if ! printf '%s
' "$_fo" > "$_fn" 2>/dev/null; then
    slog "恒温快充还原写入失败: $_fn，保留 fast_chg.active"
    return 1
  fi
  if [ -r "$_fn" ]; then
    _w_read_trim "$_fn"
    if [ -n "$_W_READ_VAL" ] && ! _w_norm_eq "$_W_READ_VAL" "$_fo"; then
      slog "恒温快充还原回读不符: $_fn 期望 $_fo 实读 $_W_READ_VAL，保留 fast_chg.active"
      return 1
    fi
  fi
  return 0
}

fast_chg_restore() {
  if [ "${fast_chg_active:-0}" = "1" ] || [ -f "$RUNDIR/fast_chg.active" ]; then
    _fr_fail=0
    _fc_restore_node "$FAST_CHG_CCL" || _fr_fail=1
    _fc_restore_node "$FAST_CHG_SCONFIG" || _fr_fail=1
    if [ "$_fr_fail" = "1" ]; then
      return 1
    fi
    fast_chg_active=0
    rm -f "$RUNDIR/fast_chg.active" 2>/dev/null
  fi
  return 0
}


# P1-2: 旁路供电与充电上限已永久移除（保留 common.sh 还原侧清理历史残留）

fast_chg_tick() {
  _fc_chg=$1; _fc_tb=$2; _fc_game=$3; _fc_scr=$4; _fc_cap=$5
  if ! is_on "$(cfg_get DEV_MODE 0)" || ! is_on "$(cfg_get FAST_CHG_ENABLE 0)"; then
    fast_chg_hot=0
    fast_chg_restore || slog "恒温快充还原未确认，保留标记待下 tick 重试"
    return 0
  fi
  if ! is_plugged "$_fc_chg"; then
    fast_chg_hot=0
    fast_chg_restore || slog "恒温快充还原未确认，保留标记待下 tick 重试"
    return 0
  fi
  # 与充满状态 / 充电上限停充互斥，避免停充后仍把亮屏按在省电档
  _fc_c=$(num "$_fc_cap")
  case "$_fc_chg" in
    Full|full)
      fast_chg_hot=0
      fast_chg_restore || slog "恒温快充还原未确认，保留标记待下 tick 重试"
      return 0
      ;;
  esac
  if [ "$_fc_c" -ge 99 ]; then
    fast_chg_hot=0
    fast_chg_restore || slog "恒温快充还原未确认，保留标记待下 tick 重试"
    return 0
  fi
  if [ "$_fc_game" = "1" ]; then
    fast_chg_hot=0
    fast_chg_restore || slog "恒温快充还原未确认，保留标记待下 tick 重试"
    return 0
  fi
  _fc_tb=$(num "$_fc_tb")
  if [ "$_fc_tb" -le 0 ]; then
    fast_chg_hot=0
    fast_chg_restore || slog "恒温快充还原未确认，保留标记待下 tick 重试"
    return 0
  fi
  _fmax=$(num "$(cfg_get FAST_CHG_MAX_C 42)")
  [ "$_fmax" -lt 38 ] && _fmax=38
  [ "$_fmax" -gt 46 ] && _fmax=46
  if [ "$_fc_tb" -ge "$_fmax" ]; then
    fast_chg_hot=1
    fast_chg_restore || slog "恒温快充还原未确认，保留标记待下 tick 重试"
    return 0
  elif [ "$_fc_tb" -le $((_fmax - 2)) ]; then
    fast_chg_hot=0
  fi
  if [ "${fast_chg_hot:-0}" = "0" ]; then
    _fc_applied=0
    # 跨机型阶梯提速：
    # - 息屏（scr=off）：无屏幕/前台发热，charge_control_limit 拉回 0、sconfig=10（更高放宽）
    # - 亮屏（scr=on）：温和提速防烫手，凉爽区(<上限-3°C) ccl=0，温热区 ccl=1（防原厂砍到 7W），sconfig=6
    if [ "$_fc_scr" = "off" ]; then
      _fc_ccl_tgt=0
      _fc_sc_tgt=10
    else
      if [ "$_fc_tb" -lt $((_fmax - 3)) ]; then
        _fc_ccl_tgt=0
      else
        _fc_ccl_tgt=1
      fi
      _fc_sc_tgt=6
    fi
    # 节点 A：跨平台通用 charge_control_limit（仅在存在、可写且为合法整数时操作）
    if [ -w "$FAST_CHG_CCL" ]; then
      _ccl_cur=''
      [ -r "$FAST_CHG_CCL" ] && { _w_read_trim "$FAST_CHG_CCL"; _ccl_cur=$_W_READ_VAL; }
      case "$_ccl_cur" in
        ''|*[!0-9]*) ;;
        *)
          if node_backup "$FAST_CHG_CCL" >/dev/null 2>&1; then
            # 每轮维持（防止 mi_thermald 在亮屏/温升时把限流档位刷回去）
            if [ "$_ccl_cur" -gt "$_fc_ccl_tgt" ]; then
              if printf '%s
' "$_fc_ccl_tgt" > "$FAST_CHG_CCL" 2>/dev/null; then
                _fc_applied=1
              fi
            else
              _fc_applied=1
            fi
          fi
          ;;
      esac
    fi
    # 节点 B：小米/红米/POCO 通用 thermal_message/sconfig（每轮维持）
    if [ -w "$FAST_CHG_SCONFIG" ]; then
      if node_backup "$FAST_CHG_SCONFIG" >/dev/null 2>&1; then
        if printf '%s
' "$_fc_sc_tgt" > "$FAST_CHG_SCONFIG" 2>/dev/null; then
          _fc_applied=1
        fi
      else
        slog "恒温快充原值备份失败，本 tick 不写入 sconfig（pending，下 tick 重试）"
      fi
    fi
    if [ "$_fc_applied" = "1" ]; then
      fast_chg_active=1
      printf '1
' > "$RUNDIR/fast_chg.active" 2>/dev/null
    fi
  fi
}

is_charging() {
  case "$1" in
    Charging|charging|Full|full|"Not charging") return 0 ;;
    *) return 1 ;;
  esac
}

# v2.2.6：是否接入电源（不再只看 battery status）。
# input_suspend/charge_disable 暂停充电时 status 可能变成 Not charging/Discharging，
# 只看 status 会让旁路/充电上限在阈值附近反复通断。
is_plugged() {
  is_charging "$1" && return 0
  for f in /sys/class/power_supply/usb/online /sys/class/power_supply/ac/online /sys/class/power_supply/wireless/online /sys/class/power_supply/wls/online /sys/class/power_supply/dc/online; do
    [ -r "$f" ] || continue
    IFS= read -r _pl < "$f" 2>/dev/null || continue
    [ "${_pl%%${_CR}*}" = "1" ] && return 0
  done
  return 1
}

# decide 直接写全局 TARGET

# v2.4.5-beta.7：通用音频播放检测（跨芯片：先查标准 ALSA PCM RUNNING，缺失再兜底 dumpsys audio）
audio_playing_any() {
  for _pcm in /proc/asound/card*/pcm*/sub*/status; do
    [ -r "$_pcm" ] || continue
    case "$(head -n 1 "$_pcm" 2>/dev/null)" in
      *RUNNING*) return 0 ;;
    esac
  done
  if command -v dumpsys >/dev/null 2>&1; then
    dumpsys audio 2>/dev/null | grep -qE 'state:started|isMusicActive=true' && return 0
  fi
  return 1
}

screen_off_since=0
deep_sleep_active=0
pre_off_fg=''

decide() {
  TARGET=balanced
  REASON=auto
  locked=$(cfg_get PROFILE auto)
  locked_target=''
  case "$locked" in
    balanced|powersave|performance) locked_target=$locked ;;
  esac

  # 1a) 真安全兜底（全量传感器 100°C，防烧，无回差）——正常永远打不到，
  #     PA/充电IC 误报（80-90°C）不再能触发降档
  allh=$(num "$(cfg_get HARD_THERMAL_ALL_C 100)")
  if [ "$allh" -gt 0 ] && [ "$t_hard" -ge "$allh" ]; then
    fast_chg_restore >/dev/null 2>&1 || true
    TARGET=powersave; REASON=hotall; return 0
  fi

  # 充电辅助（恒温快充/旁路供电）先执行，保证手动锁档时也能正常响应旁路与充电上限
  is_game_pre=0
  [ "$scr" = "on" ] && { [ "$fg_rule" = "performance" ] || [ "$game_hold" -gt 0 ] || [ "$locked_target" = "performance" ]; } && is_game_pre=1
  fast_chg_tick "$chg" "$t_batt" "$is_game_pre" "$scr" "$cap"

  # 1b) CPU 口径硬温控（带 3°C 回差防抖；手动锁档亦受硬温控与充电温控保护防过热）
  #     根因修复（v2.0.2）：旧版拿 t_hard（全量传感器，含 5G modem PA/充电IC）跟 80°C 比——
  #     PA 在 5G 下常年 80°C+，导致亮屏后每 tick 被拍回省电（切不回均衡）、
  #     卡省电档任务拖长平均功耗反升。现在只看 CPU/SoC/GPU 口径（t_cpu）。
  #     游戏中放宽到 HARD_THERMAL_GAME_C + 退出后 60s 宽限（防阈值跳变误触发）
  hard=$(num "$(cfg_get HARD_THERMAL_C 85)")
  _now_s=$(date +%s 2>/dev/null)
  case "$_now_s" in ''|*[!0-9]*) _now_s=0 ;; esac
  if [ "$scr" = "on" ] && [ "$game_hold" -gt 0 ]; then
    [ "$_now_s" -gt 0 ] && last_game_ts=$_now_s
    gh=$(num "$(cfg_get HARD_THERMAL_GAME_C 90)")
    [ "$gh" -gt 0 ] && hard=$gh
  elif [ "${last_game_ts:-0}" -gt 0 ] && [ "$_now_s" -gt 0 ] && [ $((_now_s - last_game_ts)) -lt 60 ]; then
    # 退出游戏后按真实时间保持 60s 放宽，不再按 tick 数（POLL_SCREEN_ON 可变）
    gh=$(num "$(cfg_get HARD_THERMAL_GAME_C 90)")
    [ "$gh" -gt 0 ] && hard=$gh
  fi
  if [ "$hard" -gt 0 ]; then
    if [ "${t_valid:-0}" = "1" ] && [ "$t_cpu" -ge 0 ]; then
      if [ "$t_cpu" -ge $((hard + 8)) ]; then
        # 极端高温（超阈值+8°C）立即触发兜底
        hard_hot_hits=2
        hard_hot=1
      elif [ "$t_cpu" -ge "$hard" ]; then
        # 连续 2 次采样命中才触发，过滤天玑/骁龙全大核切应用瞬时结温尖峰
        hard_hot_hits=$(( ${hard_hot_hits:-0} + 1 ))
        [ "$hard_hot_hits" -ge 2 ] && hard_hot=1
      elif [ "$t_cpu" -le $((hard - 3)) ]; then
        hard_hot_hits=0
        hard_hot=0
      else
        hard_hot_hits=0
      fi
    fi
    # v2.2.5: t_valid=0 时绝不清除已有 hard_hot 闩锁
    if [ "${hard_hot:-0}" = "1" ]; then TARGET=powersave; REASON=hot; return 0; fi
  else
    hard_hot=0
    hard_hot_hits=0
  fi

  # 2) 充电电池温控：边充边玩电池过 46°C 很常见，旧版直接拍进省电档
  #    (CPU 50%/GPU 55%)，120 帧游戏被压到 60 上下（v2.0.15 修复）。
  #    游戏中改为 game_sustain 温和限频；电池 >=CHG_THERMAL_GAME_C(默认50)
  #    仍进 sustain，>=55°C 真危险才进省电档。非游戏保持原保护不变。
  cth=$(num "$(cfg_get CHG_THERMAL_C 45)")
  if [ "$cth" -gt 0 ] && is_plugged "$chg"; then
    if [ "${t_batt_valid:-0}" = "1" ]; then
      if [ "$t_batt" -gt "$cth" ]; then
        chg_hot=1
      elif [ "$t_batt" -le $((cth - 2)) ]; then
        chg_hot=0
      fi
    fi
    if [ "${chg_hot:-0}" = "1" ]; then
      _ctg=$(num "$(cfg_get CHG_THERMAL_GAME_C 50)")
      [ "$_ctg" -le 0 ] && _ctg=50
      if [ "${t_batt_valid:-0}" != "1" ]; then
        # 无法确认电池温度时保持保守保护，绝不按“冷”处理
        TARGET=powersave; REASON=chgheat_unknown; return 0
      fi
      if [ "$is_game_pre" = "1" ] && [ "$t_batt" -lt $((_ctg + 5)) ] && is_on "$(cfg_get GAME_SUSTAIN_ENABLE 1)"; then
        TARGET=game_sustain; REASON=chgheat_game; return 0
      fi
      if [ "$scr" = "on" ] && [ -z "$locked_target" ] && ! sys_powersave_on && is_on "$(cfg_get GAME_BOOST 1)" && is_on "$(cfg_get AUTO_SCENE_SENSE 1)" && [ -z "$fg_rule" ] && is_nav_pkg "$fg" && [ "$t_batt" -lt $((_ctg + 5)) ] && is_on "$(cfg_get GAME_SUSTAIN_ENABLE 1)"; then
        TARGET=game_sustain; REASON=chgheat_nav; return 0
      fi
      TARGET=powersave; REASON=chgheat; return 0
    fi
  else
    chg_hot=0
  fi

  # 普通温度保护回差（4°C）+ 连续 2 次防抖 + 电池温度联合门控：
  # 机身冰凉（电池 <40°C）时过滤全大核瞬时结温毛刺，仅当机身确实温热或 CPU 持续极高（>=guard+8）时触发
  guard=$(num "$(cfg_get THERMAL_GUARD_C 78)")
  if [ "$guard" -gt 0 ]; then
    if [ "${t_valid:-0}" = "1" ] && [ "$t_cpu" -ge 0 ]; then
      _g_hit=0
      if [ "$t_cpu" -ge $((guard + 8)) ]; then
        _g_hit=1
      elif [ "$t_cpu" -ge "$guard" ]; then
        if [ "${t_batt_valid:-0}" != "1" ] || [ "$t_batt" -ge 40 ]; then
          _g_hit=1
        fi
      fi
      if [ "$_g_hit" = "1" ]; then
        guard_hot_hits=$(( ${guard_hot_hits:-0} + 1 ))
        [ "$guard_hot_hits" -ge 2 ] && guard_hot=1
      elif [ "$t_cpu" -le $((guard - 4)) ] || { [ "${t_batt_valid:-0}" = "1" ] && [ "$t_batt" -le 38 ] && [ "$t_cpu" -lt $((guard + 5)) ]; }; then
        guard_hot_hits=0
        guard_hot=0
      else
        guard_hot_hits=0
      fi
    fi
    # v2.2.5: t_valid=0 时绝不清除已有 guard_hot 闩锁
  else
    guard_hot=0
    guard_hot_hits=0
  fi

  # 游戏电池温度前置稳帧门（默认 >45°C 开启，降至 <=45°C 立即恢复正常）
  gbs=$(num "$(cfg_get GAME_BATT_SUSTAIN_C 45)")
  if [ "$gbs" -gt 0 ]; then
    if [ "${t_batt_valid:-0}" = "1" ]; then
      if [ "$t_batt" -gt "$gbs" ]; then batt_sustain_hot=1
      else batt_sustain_hot=0
      fi
    fi
  else
    batt_sustain_hot=0
  fi

  # 手动锁档同样受温度保护约束（硬温控与充电温控已在上方优先执行）；
  # 手锁 performance 达 78°C CPU 或 46°C 电池时先走温和 game_sustain 而不是骤降 powersave。
  if [ -n "$locked_target" ]; then
    if [ "$locked_target" = "performance" ]; then
      if [ "${batt_sustain_hot:-0}" = "1" ] && is_on "$(cfg_get GAME_SUSTAIN_ENABLE 1)"; then
        TARGET=game_sustain; REASON=game_thermal; return 0
      fi
      if [ "${gbs:-0}" -le 0 ] && [ "${guard_hot:-0}" = "1" ]; then
        if is_on "$(cfg_get GAME_SUSTAIN_ENABLE 1)"; then
          TARGET=game_sustain; REASON=game_thermal; return 0
        fi
        TARGET=powersave; REASON=heat_locked; return 0
      fi
    elif [ "${guard_hot:-0}" = "1" ] && [ "$locked_target" != "powersave" ]; then
      TARGET=powersave; REASON=heat_locked; return 0
    fi
    if [ "${t_valid:-0}" != "1" ] && [ "$locked_target" = "performance" ]; then
      if is_on "$(cfg_get GAME_SUSTAIN_ENABLE 1)"; then
        TARGET=game_sustain; REASON=sensor_unknown; return 0
      fi
      TARGET=balanced; REASON=sensor_unknown; return 0
    fi
    TARGET=$locked_target; REASON=locked; return 0
  fi

  # 2b) 系统省电模式守卫：用户开启系统省电/超级省电时，绝不拉起性能档或强锁高刷对抗系统
  if sys_powersave_on; then
    TARGET=powersave; REASON=sys_powersave; return 0
  fi

  # 3) 游戏/性能应用：普通温度阈值触发温和 game_sustain，而不是骤降到 powersave。
  #    仍由上面的硬温控与原厂 Thermal HAL 保留最终安全控制权。
  is_game=0
  [ "$scr" = "on" ] && { [ "$fg_rule" = "performance" ] || [ "$game_hold" -gt 0 ]; } && is_game=1
  if [ "$is_game" = "1" ]; then
    if [ "${t_valid:-0}" != "1" ]; then
      if is_on "$(cfg_get GAME_SUSTAIN_ENABLE 1)"; then
        TARGET=game_sustain; REASON=sensor_unknown; return 0
      fi
      TARGET=balanced; REASON=sensor_unknown; return 0
    fi
    if [ "${batt_sustain_hot:-0}" = "1" ]; then
      if is_on "$(cfg_get GAME_SUSTAIN_ENABLE 1)"; then
        TARGET=game_sustain; REASON=game_thermal; return 0
      fi
      TARGET=powersave; REASON=game_heat; return 0
    fi
    # 仅在关闭电池温度门(GAME_BATT_SUSTAIN_C=0)时才退回按 CPU 78°C 降档，
    # 避免天玑 9300+ 游戏瞬时 78-85°C 结温在电池仅 42°C 时误触发降档
    if [ "${gbs:-0}" -le 0 ] && [ "${guard_hot:-0}" = "1" ]; then
      if is_on "$(cfg_get GAME_SUSTAIN_ENABLE 1)"; then
        TARGET=game_sustain; REASON=game_thermal; return 0
      fi
      TARGET=powersave; REASON=game_heat; return 0
    fi
    TARGET=performance; REASON=game; return 0
  fi
  if [ "${guard_hot:-0}" = "1" ]; then TARGET=powersave; REASON=heat; return 0; fi

  # 4) 分应用显式策略（省电/均衡）
  if [ "$scr" = "on" ] && [ -n "$fg_rule" ]; then
    case "$fg_rule" in
      powersave|balanced) TARGET=$fg_rule; REASON=app; return 0 ;;
    esac
  fi

  # 4b) 场景感知（相机瞬时性能 / 视频硬解省电；受 GAME_BOOST 父开关门控，优先于充电与夜间默认档位）
  # beta.7：相机不越低电量保护——电量 <= LOW_BATTERY（或低电量回差闩锁未解除）时不升 performance，
  # 落到下方低电量判定进 powersave。
  _cam_low=$(num "$(cfg_get LOW_BATTERY 20)")
  _cam_low_block=0
  if [ "$_cam_low" -gt 0 ]; then
    if [ "$cap" -le "$_cam_low" ]; then
      _cam_low_block=1
    elif [ "${low_hit:-0}" = "1" ] && [ "$cap" -lt $((_cam_low + 3)) ]; then
      _cam_low_block=1
    fi
  fi
  if [ "$scr" = "on" ] && [ -z "$fg_rule" ] && is_on "$(cfg_get GAME_BOOST 1)" && is_on "$(cfg_get AUTO_SCENE_SENSE 1)"; then
    if [ "$_cam_low_block" != "1" ] && is_camera_pkg "$fg" && [ "${t_valid:-0}" = "1" ] && [ "$t_cpu" -ge 0 ] && [ "$t_cpu" -lt $((guard - 4)) ]; then
      TARGET=performance; REASON=camera; return 0
    fi
    if [ "${video_idle_active:-0}" = "1" ]; then
      TARGET=powersave; REASON=video; return 0
    fi
  fi

  # 5) 充电（息屏时优先尊重息屏省电，避免插电睡觉被默认 CHARGE_PROFILE=balanced 截胡）
  if is_plugged "$chg"; then
    if [ "$scr" = "off" ] && is_on "$(cfg_get SCREEN_OFF_POWERSAVE 1)"; then
      TARGET=powersave; REASON=screen; return 0
    fi
    if is_on "$(cfg_get DEV_MODE 0)" && is_on "$(cfg_get FAST_CHG_ENABLE 0)" && [ "${fast_chg_active:-0}" = "1" ] && [ "${fast_chg_hot:-0}" = "0" ]; then
      TARGET=powersave; REASON=fastchg; return 0
    fi
    cp=$(cfg_get CHARGE_PROFILE balanced)
    case "$cp" in
      balanced|powersave|performance)
        TARGET=$cp
        REASON=charge
        return 0
        ;;
      auto)
        # auto=充电不锁档：继续走下方低电量/息屏/夜间自动判定，不落 balanced 挡住它们
        ;;
      *)
        TARGET=balanced
        REASON=charge
        return 0
        ;;
    esac
  fi

  # 6) 低电量（带 3% 回差：≤阈值进省电，≥阈值+3 恢复，防止临界电量反复切档）
  low=$(num "$(cfg_get LOW_BATTERY 20)")
  if [ "$low" -gt 0 ]; then
    if [ "$cap" -le "$low" ]; then
      low_hit=1
    elif [ "$cap" -ge $((low + 3)) ]; then
      low_hit=0
    fi
    if [ "${low_hit:-0}" = "1" ]; then TARGET=powersave; REASON=lowbatt; return 0; fi
  else
    low_hit=0
  fi

  # 7) 息屏 / 夜间（支持夜间亮屏活跃不误降频）
  if [ "$scr" = "off" ] && is_on "$(cfg_get SCREEN_OFF_POWERSAVE 1)"; then
    TARGET=powersave; REASON=screen; return 0
  fi
  if is_on "$(cfg_get NIGHT_ENABLE 1)" && in_night_window; then
    if [ "$scr" = "off" ] || ! is_on "$(cfg_get NIGHT_SMART_ACTIVE 1)"; then
      TARGET=powersave; REASON=night; return 0
    fi
    if [ "${night_idle_hits:-0}" -ge 2 ]; then
      TARGET=powersave; REASON=night_idle; return 0
    fi
    if is_on "$(cfg_get GAME_BOOST 1)" && is_on "$(cfg_get AUTO_BURST_BOOST 1)" && [ "${burst_active:-0}" = "1" ]; then
      TARGET=performance; REASON=burst; return 0
    fi
    TARGET=balanced; REASON=night_active; return 0
  fi
  # 8) 三档动态调度状态机（受 GAME_BOOST 父开关门控）：
  #    AUTO_IDLE_DOWN=1：平常 powersave 底档 → 中载 balanced → 重载 performance
  #    AUTO_IDLE_DOWN=0：日常 balanced 底档（不落省电） → 重载 performance
  if [ "$scr" = "on" ] && is_on "$(cfg_get GAME_BOOST 1)"; then
    if is_on "$(cfg_get AUTO_BURST_BOOST 1)" && [ "${dyn_tier:-powersave}" = "performance" ]; then
      TARGET=performance; REASON=${dyn_reason:-dyn_high}; return 0
    fi
    if is_on "$(cfg_get AUTO_IDLE_DOWN 1)" && [ -z "$fg_rule" ]; then
      if [ "${dyn_tier:-powersave}" = "powersave" ]; then
        TARGET=powersave; REASON=${dyn_reason:-dyn_idle}; return 0
      fi
      TARGET=balanced; REASON=${dyn_reason:-dyn_med}; return 0
    fi
  fi
  TARGET=balanced
  REASON=normal
}

# v2.0.17：检测到停用（管理器拨开关 / ctl.sh disable / 待卸载）先全量还原
# 再退出。直接调 restore_all 而不走 ctl.sh restore，避免 daemon_stop 把
# 守护自己杀掉导致还原中断。还原是幂等的，重复执行无副作用。
shutdown_restore() {
  deep_sleep_unforce
  slog "检测到模块停用，还原全部改动后守护退出"
  _sr_rc=0
  bypass_and_fastchg_restore >/dev/null 2>&1 || _sr_rc=1
  if restore_all >/dev/null 2>&1; then
    rm -f "$RUNDIR/refresh.stamp" "$RUNDIR/gpu.state" 2>/dev/null
  else
    _sr_rc=1
    slog "停用还原未完全成功，保留 refresh.stamp / gpu.state / settings.bak 等恢复依据"
  fi
  rm -f "$PIDF" 2>/dev/null
  exit "$_sr_rc"
}

GSTICK=120
REAP=20

tick=0
last=''
_fence_hot_prev=0
_hot_gate_logged=0
game_hold=0
fg=''
fg_rule=''
last_game_pkg=''
t_cpu=-1
t_hard=0
t_batt=0
t_batt_valid=0
t_valid=0
last_game_ts=0
t_zone=none
_sensor_warned=0
chg_hot=0
guard_hot=0
guard_hot_hits=0
hard_hot=0
hard_hot_hits=0
batt_sustain_hot=0
low_hit=0
scr_last=''
hard_hot=0
REASON=auto
force_reapply=0
last_maint=0
prev_cpu_tot=0
prev_cpu_idle=0
cpu_util=-1
gpu_load=-1
gpu_game_hits=0
gpu_game_active=0
gpu_game_pkg=''
burst_hits=0
burst_active=0
burst_ticks=0
burst_since=0
gpu_game_since=0
# 智能调度闩锁最大保持时长（秒）：中间负载区（burst CPU 55-87% /
# GPU 游戏识别 45-74%）既不续期也不回落，旧逻辑可永久闩在性能档。
# 90s 足够覆盖应用冷启动/关卡加载的中间负载平台（亮屏轮询 3-15s，
# 约 6-30 个周期），超时回落后须重新连续命中才再升档；真正高负载
# （CPU>=88% / GPU heavy）每周期续期，不受此上限影响。
SMART_LATCH_MAX_S=90
_smart_now() {
  _SMART_NOW=$(date +%s 2>/dev/null)
  case "$_SMART_NOW" in ''|*[!0-9]*) _SMART_NOW=0 ;; esac
}
# $1=闩锁续期时刻；中间负载区调用，超时返回 0（_SMART_NOW 为当前时刻）
_latch_timed_out() {
  _smart_now
  [ "${1:-0}" -gt 0 ] 2>/dev/null && [ "$_SMART_NOW" -gt 0 ] && \
    [ $((_SMART_NOW - $1)) -ge "$SMART_LATCH_MAX_S" ]
}
night_idle_hits=0
prev_fg_smart=''
apply_fail_cnt=0
apply_fail_target=''
fg_burst_polls=0
prev_fg_poll=''
video_idle_hits=0
video_idle_active=0
day_idle_hits=0
procs_running=-1
big_freq_pct=-1
BIG_POLICIES=''
dyn_tier=powersave
dyn_reason=dyn_idle
dyn_up_hits=0
dyn_down_hits=0
dyn_hold_ticks=0
dyn_warm_ticks=0
dyn_perf_cool_until=0
detect_big_policies >/dev/null 2>&1 || true

_boot_id_cached
while :; do
  module_disabled && shutdown_restore

  # 每轮重读配置：WebUI/ctl.sh 改配置后立即生效，不再残留旧的 BYPASS_CHG 等值
  cfg_load
  if ! is_on "$(cfg_get SCENE_ENABLE 1)"; then
    # v2.2.6：场景引擎关闭后先还原旁路/快充，再固定到 PROFILE 档并退出
    _se_rc=0
    # 退出守护前先解除深睡（Deep Doze force-idle + 后台扫描还原），不靠
    # EXIT trap 兜底顺序：固定档 apply 前就清掉，避免深睡残留压住固定档；
    # 失败保留 stamp、记退出码非零，不假报已退出干净。
    if deep_sleep_unforce >/dev/null 2>&1; then
      deep_sleep_active=0
    else
      slog "SCENE_ENABLE=0，退出前解除深睡失败，保留 deep_sleep/deep_scan stamp 待重试"
      _se_rc=1
    fi
    bypass_and_fastchg_restore >/dev/null 2>&1 || _se_rc=1
    _fixed_prof=$(cfg_get PROFILE auto)
    case "$_fixed_prof" in
      balanced|powersave|performance) ;;
      *) _fixed_prof=balanced ;;
    esac
    sh "$CTL" apply "$_fixed_prof" >/dev/null 2>&1 || _se_rc=1
    if [ "$_se_rc" -eq 0 ]; then
      slog "SCENE_ENABLE=0，已还原旁路/快充并应用固定档位($_fixed_prof)后退出"
    else
      slog "SCENE_ENABLE=0，退出前还原旁路/快充或应用固定档位($_fixed_prof)存在失败"
    fi
    exit "$_se_rc"
  fi
  GSTICK=$(num "$(cfg_get GAME_STICKY_S 60)")
  [ "$GSTICK" -lt 0 ] && GSTICK=0
  REAP=$(num "$(cfg_get REAPPLY_TICKS 20)")
  [ "$REAP" -lt 1 ] && REAP=20

  scr=$(screen_state)
  cap=$(num "$(battery_cap)")
  chg=$(battery_status)

  # 亮屏瞬间 = 新会话：重置温度/电量闩锁，防止昨晚闩住的省电档被陈旧值带进白天
  if [ "$scr" = "on" ] && [ "$scr_last" != "on" ]; then
    guard_hot=0; guard_hot_hits=0; batt_sustain_hot=0; low_hit=0; chg_hot=0; hard_hot=0; hard_hot_hits=0; game_hold=0
    gpu_game_hits=0; gpu_game_active=0; gpu_game_pkg=''
    burst_hits=0; burst_active=0; burst_ticks=0; burst_since=0; gpu_game_since=0; night_idle_hits=0; video_idle_hits=0; video_idle_active=0; day_idle_hits=0
    fg_burst_polls=3
    force_reapply=1
    slog "屏幕点亮，重置温度/电量与智能调度闩锁"
  fi
  scr_last=$scr

  # 温度：每 tick 单次遍历采样（<5ms）。绝不能只在亮屏采——
  # 否则息屏期间 t_cpu 冻结在睡前高温旧值，早晨被闩锁卡死在省电档（v1.1.3 根因修复）
  tr_out=$(temp_report_detail)
  set -- $tr_out
  t_cpu=${1:--1}
  t_hard=$(num "${2:-0}")
  t_valid=$(num "${3:-0}")
  t_zone=${4:-none}
  case "$t_cpu" in
    -1) t_valid=0 ;;
    ''|*[!0-9]*) t_cpu=-1; t_valid=0 ;;
  esac
  if [ "$t_valid" = "1" ] && [ "$t_cpu" -gt 0 ]; then
    temp_trend=stable
    if [ "${prev_cpu:-0}" -gt 0 ]; then
      if [ "$t_cpu" -ge $((prev_cpu + 2)) ]; then temp_trend=rising
      elif [ "$t_cpu" -le $((prev_cpu - 2)) ]; then temp_trend=falling
      fi
    fi
    prev_cpu=$t_cpu
    if [ "${_sensor_warned:-0}" = "1" ]; then
      _sensor_warned=0
      slog "CPU 温度传感器已恢复: ${t_cpu}C (zone=$t_zone)"
    fi
  else
    temp_trend=unknown
    if [ "${_sensor_warned:-0}" != "1" ]; then
      _sensor_warned=1
      slog "CPU 温度传感器不可用(zone=$t_zone)，保留现有温控闩锁并阻止激进拉升"
    fi
  fi
  t_batt=$(num "$(batt_temp_c)")
  if batt_temp_valid; then t_batt_valid=1; else t_batt_valid=0; fi

  # 前台应用与分应用策略
  if [ "$scr" = "on" ]; then
    # 两级识别：LSP 毫秒级通道优先，拿不到再走 ps 预筛 + dumpsys 兜底（fgsrc 供遥测/管理器显示）
    fg=$(lsp_fg 2>/dev/null) || fg=''
    if [ -n "$fg" ]; then
      fgsrc=lsp
      fg_rule=$(app_rule "$fg" 2>/dev/null)
      # v2.2.4：若 LSP 残留包名命中任意分应用档位/刷新率规则但进程已被杀，降级回 dumpsys 核实
      _lsp_hz=$(app_hz_rule "$fg" 2>/dev/null)
      if { [ -n "$fg_rule" ] || [ -n "$_lsp_hz" ]; } && ! pkg_alive "$fg"; then
        fg=''
        fg_rule=''
      fi
    fi
    if [ -z "$fg" ]; then
      fg=$(fg_pkg dumpsys_only)
      if [ -n "$fg" ]; then
        fgsrc=poll
      else
        fg=''
        fgsrc=idle
      fi
      fg_rule=$(app_rule "$fg" 2>/dev/null)
    fi
    # 下拉状态栏/开游戏侧边栏/开小窗(含 HyperServo 自身)时，穿透识别底层仍在运行的游戏，避免误掉回均衡档
    if [ "$fg_rule" != "performance" ] && is_overlay_pkg "$fg"; then
      _ug=$(fg_visible_game 2>/dev/null) || _ug=''
      if [ -z "$_ug" ] && [ -n "$last_game_pkg" ] && [ "$game_hold" -gt 0 ] && pkg_alive "$last_game_pkg"; then
        _ug=$last_game_pkg
      fi
      if [ -n "$_ug" ]; then
        fg=$_ug
        fg_rule=performance
      fi
    fi
    if [ "$fg_rule" = "performance" ]; then
      if [ "$game_hold" -le 0 ]; then slog "识别到性能/游戏前台: $fg"; fi
      last_game_pkg=$fg
      game_hold=$GSTICK
    else
      if [ "$fg_rule" = "powersave" ] || [ "$fg_rule" = "balanced" ]; then
        game_hold=0
      fi
      if [ -n "$last_game_pkg" ] && ! pkg_alive "$last_game_pkg"; then
        last_game_pkg=''
        game_hold=0
      fi
    fi
  else
    fg=''
    fg_rule=''
    fgsrc=off
  fi

  # 智能自动调度采样：CPU 利用率/活跃队列 + 大核频占比 + GPU 负载 + 三档动态状态机
  if [ "$scr" = "on" ]; then
    sample_cpu_util >/dev/null 2>&1 || true
    sample_big_cluster_freq_pct >/dev/null 2>&1 || true
    if [ "$(cfg_get PROFILE auto)" = "auto" ] && is_on "$(cfg_get GAME_BOOST 1)"; then
      sample_gpu_load_pct >/dev/null 2>&1 || true
    else
      gpu_load=-1; gpu_freq_known=0; gpu_freq_high=0
    fi

    # ① GPU 负载自动识别未收录游戏（必须频率已拉升 + 持续高占用连续 3 次，防低频 280MHz 刷信息流误判）
    if [ "$(cfg_get PROFILE auto)" = "auto" ] && is_on "$(cfg_get GAME_BOOST 1)" && is_on "$(cfg_get AUTO_GPU_GAME 1)" && [ -n "$fg" ] && [ -z "$fg_rule" ] && ! is_non_game_pkg "$fg"; then
      if [ "$fg" != "$gpu_game_pkg" ]; then
        gpu_game_hits=0; gpu_game_active=0; gpu_game_pkg=$fg; gpu_game_since=0
      fi
      _gpu_heavy=0
      if [ "${gpu_freq_known:-0}" = "1" ]; then
        [ "${gpu_freq_high:-0}" = "1" ] && [ "$gpu_load" -ge 75 ] && _gpu_heavy=1
      else
        [ "$gpu_load" -ge 85 ] && _gpu_heavy=1
      fi
      if [ "$_gpu_heavy" = "1" ]; then
        gpu_game_hits=$((gpu_game_hits + 1))
        if [ "$gpu_game_hits" -ge 3 ]; then
          if [ "$gpu_game_active" != "1" ]; then
            gpu_game_active=1
            slog "GPU 负载自动识别未收录游戏: $fg (gpu=${gpu_load}%, freq_high=${gpu_freq_high:-0})"
          fi
          _smart_now; gpu_game_since=$_SMART_NOW
        fi
      elif [ "$gpu_load" -ge 0 ] && { [ "$gpu_load" -lt 45 ] || { [ "${gpu_freq_known:-0}" = "1" ] && [ "${gpu_freq_high:-0}" != "1" ]; }; }; then
        [ "$gpu_game_hits" -gt 0 ] && gpu_game_hits=$((gpu_game_hits - 1))
        if [ "$gpu_game_hits" -le 0 ]; then gpu_game_active=0; gpu_game_since=0; fi
      elif [ "$gpu_game_active" = "1" ]; then
        if _latch_timed_out "$gpu_game_since"; then
          gpu_game_active=0; gpu_game_hits=0; gpu_game_since=0
          slog "GPU 游戏识别闩锁超时(${SMART_LATCH_MAX_S}s 中间负载)，回落自动判定: $fg (gpu=${gpu_load}%)"
        elif [ "$gpu_game_since" -eq 0 ]; then
          gpu_game_since=$_SMART_NOW
        fi
      fi
      if [ "$gpu_game_active" = "1" ]; then
        fg_rule=performance
        _gpu_hold=15
        [ "$GSTICK" -lt "$_gpu_hold" ] && _gpu_hold=$GSTICK
        [ "$game_hold" -lt "$_gpu_hold" ] && game_hold=$_gpu_hold
      fi
    else
      if [ "$fg" != "$gpu_game_pkg" ]; then
        gpu_game_hits=0; gpu_game_active=0; gpu_game_pkg=''; gpu_game_since=0
      fi
    fi

    # ② 前台切换感知 + 夜间活跃感知 + 长视频硬解识别
    _fg_switched=0
    if [ "$fg" != "$prev_fg_smart" ]; then
      _fg_switched=1
      night_idle_hits=0
      day_idle_hits=0
      video_idle_hits=0
      video_idle_active=0
      dyn_up_hits=0
      dyn_down_hits=0
      prev_fg_smart=$fg
      [ -n "$fg" ] && fg_burst_polls=3
      # 切到非极轻/非视频应用时给 1 个快检周期（约 3s）balanced 预热防冷启动掉帧；
      # 桌面/文件/设置/短视频/长视频不预热，避免切桌面瞬间飙功耗
      if is_on "$(cfg_get AUTO_IDLE_DOWN 1)" && ! is_light_pkg "$fg" && ! is_video_pkg "$fg" && ! is_short_video_pkg "$fg"; then
        dyn_warm_ticks=1
      else
        dyn_warm_ticks=0
      fi
    else
      if [ "$cpu_util" -ge 0 ] && [ "$cpu_util" -lt 15 ]; then
        night_idle_hits=$((night_idle_hits + 1))
      elif [ "$cpu_util" -ge 18 ]; then
        night_idle_hits=0
      fi
      if is_on "$(cfg_get GAME_BOOST 1)" && is_on "$(cfg_get AUTO_SCENE_SENSE 1)" && [ -z "$fg_rule" ] && is_video_pkg "$fg"; then
        if [ "$cpu_util" -ge 0 ] && [ "$cpu_util" -lt 35 ]; then
          video_idle_hits=$((video_idle_hits + 1))
          [ "$video_idle_hits" -ge 2 ] && video_idle_active=1
        elif [ "$cpu_util" -ge 42 ]; then
          video_idle_hits=0; video_idle_active=0
        fi
      else
        video_idle_hits=0; video_idle_active=0
      fi
    fi

    # ③ 三档动态负载状态机（powersave ⇄ balanced ⇄ performance，快升慢降 + 滞回 + 逐级退档）
    _bg_guard=$(num "$(cfg_get THERMAL_GUARD_C 78)")
    [ "$_bg_guard" -le 0 ] && _bg_guard=78
    _dyn_headroom=0
    if [ "${t_valid:-0}" = "1" ] && [ "$t_cpu" -ge 0 ] && [ "$t_cpu" -lt $((_bg_guard - 6)) ] && [ "${temp_trend:-stable}" != "rising" ]; then
      if [ "${t_batt_valid:-0}" != "1" ] || [ "$t_batt" -lt 43 ]; then
        _dyn_headroom=1
      fi
    fi
    _dyn_high=0
    if is_on "$(cfg_get AUTO_BURST_BOOST 1)" && [ -n "$fg" ] && ! is_non_game_pkg "$fg" && [ "$cpu_util" -ge 75 ]; then
      _dyn_high=1
    fi
    _dyn_med=0
    _dyn_med_need=1
    if is_video_pkg "$fg"; then
      _dyn_med_need=2
      if [ "$cpu_util" -ge 42 ] || { [ "${gpu_freq_high:-0}" = "1" ] && [ "$gpu_load" -ge 55 ]; }; then
        _dyn_med=1
      fi
    elif is_short_video_pkg "$fg"; then
      _dyn_med_need=2
      if [ "$cpu_util" -ge 34 ] || { [ "$big_freq_pct" -ge 78 ] && [ "$cpu_util" -ge 22 ]; } || [ "$procs_running" -ge 6 ] || { [ "${gpu_freq_high:-0}" = "1" ] && [ "$gpu_load" -ge 50 ]; }; then
        _dyn_med=1
      fi
    elif is_light_pkg "$fg"; then
      # 桌面/文件/设置等极轻应用：需连续 2 周期真正中负载才升档，防止亮屏瞬间 boost 误抬 balanced
      _dyn_med_need=2
      if [ "$cpu_util" -ge 35 ] || { [ "${gpu_freq_high:-0}" = "1" ] && [ "$gpu_load" -ge 55 ]; }; then
        _dyn_med=1
      fi
    else
      # 常规应用：大核频占比须配合一定 CPU 利用率，避免天玑全大核空闲驻频或瞬时 boost 误触
      if [ "$cpu_util" -ge 30 ] || { [ "$big_freq_pct" -ge 75 ] && [ "$cpu_util" -ge 20 ]; } || [ "$procs_running" -ge 6 ] || [ "$gpu_load" -ge 65 ] || \
         { [ "${gpu_freq_known:-0}" = "1" ] && [ "${gpu_freq_high:-0}" = "1" ] && [ "$gpu_load" -ge 45 ]; } || \
         { [ "${gpu_freq_known:-0}" != "1" ] && [ "$gpu_load" -ge 55 ]; }; then
        _dyn_med=1
      fi
    fi
    _dyn_low=0
    if ! is_camera_pkg "$fg" && ! is_nav_pkg "$fg"; then
      # 回落判定不以 big_freq_pct<40 或 procs_running<=2 卡死（天玑 9300+ 等全大核平台轻载常驻 45-55% 频率且 procs_running 常为 3-4）
      if is_video_pkg "$fg" || is_short_video_pkg "$fg"; then
        if [ "$cpu_util" -ge 0 ] && [ "$cpu_util" -lt 35 ] && \
           { [ "$gpu_load" -lt 0 ] || [ "$gpu_load" -lt 35 ] || [ "${gpu_freq_high:-0}" != "1" ]; }; then
          _dyn_low=1
        fi
      else
        if [ "$cpu_util" -ge 0 ] && [ "$cpu_util" -lt 22 ] && \
           { [ "$gpu_load" -lt 0 ] || [ "$gpu_load" -lt 30 ] || [ "${gpu_freq_high:-0}" != "1" ]; }; then
          _dyn_low=1
        fi
      fi
    fi

    _smart_now
    if [ "$(cfg_get PROFILE auto)" = "auto" ] && is_on "$(cfg_get GAME_BOOST 1)" && [ -z "$fg_rule" ]; then
      _dyn_ps_floor=0
      is_on "$(cfg_get AUTO_IDLE_DOWN 1)" && _dyn_ps_floor=1
      # 若禁用省电底档，底档抬回 balanced
      if [ "$_dyn_ps_floor" = "0" ] && [ "$dyn_tier" = "powersave" ]; then
        dyn_tier=balanced; dyn_reason=normal; dyn_up_hits=0; dyn_down_hits=0
      fi
      # 切前台瞬态预热（仅省电底档模式下生效）
      if [ "$_dyn_ps_floor" = "1" ] && [ "${dyn_warm_ticks:-0}" -gt 0 ]; then
        dyn_warm_ticks=$((dyn_warm_ticks - 1))
        if [ "$dyn_tier" = "powersave" ]; then
          dyn_tier=balanced; dyn_reason=dyn_warm; dyn_hold_ticks=1; dyn_up_hits=0; dyn_down_hits=0
        fi
      elif [ "$dyn_tier" = "powersave" ]; then
        if [ "$_dyn_med" = "1" ] || [ "$_dyn_high" = "1" ] || is_nav_pkg "$fg"; then
          dyn_up_hits=$((dyn_up_hits + 1))
          if is_nav_pkg "$fg" || [ "$dyn_up_hits" -ge "$_dyn_med_need" ]; then
            dyn_tier=balanced; dyn_reason=dyn_med; dyn_hold_ticks=2; dyn_up_hits=0; dyn_down_hits=0
            [ "${fg_burst_polls:-0}" -lt 2 ] && fg_burst_polls=2
          fi
        else
          dyn_up_hits=0; dyn_reason=dyn_idle
        fi
      elif [ "$dyn_tier" = "balanced" ]; then
        [ "${dyn_hold_ticks:-0}" -gt 0 ] && dyn_hold_ticks=$((dyn_hold_ticks - 1))
        if [ "$_dyn_high" = "1" ] && [ "$_dyn_headroom" = "1" ] && [ "$_SMART_NOW" -ge "${dyn_perf_cool_until:-0}" ]; then
          burst_hits=$((burst_hits + 1))
          dyn_down_hits=0
          if [ "$burst_hits" -ge 2 ]; then
            dyn_tier=performance; dyn_reason=dyn_high; burst_active=1; burst_since=$_SMART_NOW; dyn_down_hits=0
          fi
        else
          burst_hits=0; burst_active=0; burst_since=0
          if [ "$_dyn_ps_floor" = "1" ] && [ "${dyn_hold_ticks:-0}" -le 0 ] && [ "$_dyn_low" = "1" ]; then
            dyn_down_hits=$((dyn_down_hits + 1))
            if [ "$dyn_down_hits" -ge 2 ]; then
              dyn_tier=powersave; dyn_reason=dyn_idle; dyn_down_hits=0; dyn_up_hits=0
            fi
          elif [ "$_dyn_med" = "1" ]; then
            dyn_down_hits=0
            [ "$dyn_reason" != "dyn_warm" ] && dyn_reason=dyn_med
          fi
        fi
      elif [ "$dyn_tier" = "performance" ]; then
        if [ "$_dyn_headroom" != "1" ] || is_non_game_pkg "$fg" || ! is_on "$(cfg_get AUTO_BURST_BOOST 1)"; then
          dyn_tier=balanced; dyn_reason=dyn_cool; burst_active=0; burst_hits=0; burst_since=0
          dyn_hold_ticks=2; dyn_down_hits=0
          [ "$_SMART_NOW" -gt 0 ] && dyn_perf_cool_until=$((_SMART_NOW + 30))
        elif [ "$cpu_util" -ge 0 ] && [ "$cpu_util" -lt 45 ] && { [ "$gpu_load" -lt 0 ] || [ "$gpu_load" -lt 45 ]; }; then
          dyn_down_hits=$((dyn_down_hits + 1))
          if [ "$dyn_down_hits" -ge 2 ]; then
            dyn_tier=balanced; dyn_reason=dyn_med; burst_active=0; burst_hits=0; burst_since=0
            dyn_hold_ticks=2; dyn_down_hits=0
            [ "$_SMART_NOW" -gt 0 ] && dyn_perf_cool_until=$((_SMART_NOW + 30))
          fi
        elif [ "$_dyn_high" = "1" ]; then
          burst_since=$_SMART_NOW; dyn_down_hits=0; dyn_reason=dyn_high
        elif _latch_timed_out "$burst_since"; then
          dyn_tier=balanced; dyn_reason=dyn_med; burst_active=0; burst_hits=0; burst_since=0
          dyn_hold_ticks=2; dyn_down_hits=0
          [ "$_SMART_NOW" -gt 0 ] && dyn_perf_cool_until=$((_SMART_NOW + 30))
          slog "动态性能档闩锁超时(${SMART_LATCH_MAX_S}s 中间负载 cpu=${cpu_util}%)，回落均衡档"
        fi
      fi
    else
      burst_hits=0; burst_active=0; burst_since=0; dyn_up_hits=0; dyn_down_hits=0; dyn_warm_ticks=0
    fi
  else
    cpu_util=-1; gpu_load=-1; procs_running=-1; big_freq_pct=-1
    gpu_game_hits=0; gpu_game_active=0; gpu_game_pkg=''; gpu_game_since=0
    burst_hits=0; burst_active=0; burst_ticks=0; burst_since=0; night_idle_hits=0; video_idle_hits=0; video_idle_active=0; day_idle_hits=0
    dyn_tier=powersave; dyn_reason=dyn_idle; dyn_up_hits=0; dyn_down_hits=0; dyn_hold_ticks=0; dyn_warm_ticks=0; dyn_perf_cool_until=0
  fi

  # 系统省电防 60Hz 焊死（环节4，勿删）：记录省电前高刷快照并在退出沿救回强制 60Hz
  saver_guard_tick
  # 记录亮屏前台包名，供息屏导航豁免判断；亮屏瞬间立刻退出深睡
  if [ "$scr" = "on" ]; then
    [ -n "$fg" ] && [ "$fg" != "none" ] && pre_off_fg=$fg
    screen_off_since=0
    if [ "${deep_sleep_active:-0}" = "1" ] || [ -f "$DEEP_SLEEP_STAMP" ]; then
      if deep_sleep_unforce; then deep_sleep_active=0; else slog "亮屏退出深睡 unforce/扫描还原失败，保留状态下轮重试"; fi
      last=''
    elif [ -f "$DEEP_SCAN_STAMP" ] && ! powersave_ultra_active; then
      # force-idle 曾失败只剩扫描 stamp：亮屏且非极省时还原扫描，不残留停用
      deep_scan_restore || slog "亮屏还原后台扫描失败，保留 deep_scan stamp 下轮重试"
    fi
  else
    _now_s=$(date +%s 2>/dev/null)
    case "$_now_s" in ''|*[!0-9]*) _now_s=0 ;; esac
    [ "$screen_off_since" -eq 0 ] && [ "$_now_s" -gt 0 ] && screen_off_since=$_now_s
  fi

  decide
  target=$TARGET

  # v2.4.5-beta.7：通用息屏极致省电（未充电默认 10 分钟，边充边睡默认 20 分钟；音频/导航自动豁免）
  if [ "$scr" = "off" ] && is_on "$(cfg_get SCREEN_OFF_POWERSAVE 1)" && is_on "$(cfg_get SCREEN_OFF_DEEP 0)"; then
    _now_s=$(date +%s 2>/dev/null)
    case "$_now_s" in ''|*[!0-9]*) _now_s=0 ;; esac
    _elapsed=0
    [ "$_now_s" -gt 0 ] && [ "$screen_off_since" -gt 0 ] && _elapsed=$((_now_s - screen_off_since))
    _ds_allow=1
    _ds_need=$(num "$(cfg_get SCREEN_OFF_DEEP_DELAY_S 600)")
    [ "$_ds_need" -lt 60 ] && _ds_need=600
    _ds_reason=deep_sleep
    if is_plugged "$chg"; then
      if is_on "$(cfg_get SCREEN_OFF_DEEP_CHG 0)"; then
        _ds_need=$(num "$(cfg_get SCREEN_OFF_DEEP_CHG_DELAY_S 1200)")
        [ "$_ds_need" -lt 60 ] && _ds_need=1200
        _ds_reason=deep_sleep_chg
      else
        _ds_allow=0
      fi
    fi
    if [ "$_ds_allow" = "1" ] && { is_nav_pkg "$pre_off_fg" || audio_playing_any; }; then
      _ds_allow=0
    fi
    # 深睡尊重手动锁档：PROFILE 锁 balanced/powersave/performance 时不覆盖为 deep_sleep
    case "$(cfg_get PROFILE auto)" in
      balanced|powersave|performance) _ds_allow=0 ;;
    esac
    if [ "$_ds_allow" = "1" ] && [ "$_elapsed" -ge "$_ds_need" ]; then
      target=deep_sleep
      REASON=$_ds_reason
      # 停扫描失败不写 scan stamp，下轮在深睡内继续重试（deep_scan_off 幂等）
      deep_scan_off || slog "深睡停后台扫描失败，保留重试（未记扫描已停）"
      if [ "${deep_sleep_active:-0}" != "1" ]; then
        if dumpsys deviceidle force-idle >/dev/null 2>&1; then
          if printf '%s\n' "$_ds_reason" > "$DEEP_SLEEP_STAMP" 2>/dev/null; then
            deep_sleep_active=1
            slog "已进入息屏极致省电 ($_ds_reason, elapsed=${_elapsed}s)"
          else
            slog "deep_sleep stamp 写入失败，回滚 force-idle 且不记已进入深睡"
            dumpsys deviceidle unforce >/dev/null 2>&1 || slog "回滚 unforce 亦失败，请手动检查 Deep Doze 状态"
            target=powersave
            REASON=deep_sleep_stamp_fail
          fi
        else
          slog "force-idle 失败，不记已进入深睡，下轮重试"
          target=powersave
          REASON=deep_sleep_force_fail
        fi
      fi
    elif [ "${deep_sleep_active:-0}" = "1" ] || [ -f "$DEEP_SLEEP_STAMP" ]; then
      if deep_sleep_unforce; then deep_sleep_active=0; else slog "退出深睡 unforce/扫描还原失败，保留状态下轮重试"; fi
      last=''
    elif [ -f "$DEEP_SCAN_STAMP" ] && ! powersave_ultra_active; then
      deep_scan_restore || slog "还原后台扫描失败，保留 deep_scan stamp 下轮重试"
    fi
  elif [ "${deep_sleep_active:-0}" = "1" ] || [ -f "$DEEP_SLEEP_STAMP" ]; then
    if deep_sleep_unforce; then deep_sleep_active=0; else slog "退出深睡 unforce/扫描还原失败，保留状态下轮重试"; fi
    last=''
  elif [ -f "$DEEP_SCAN_STAMP" ] && ! powersave_ultra_active; then
    deep_scan_restore || slog "还原后台扫描失败，保留 deep_scan stamp 下轮重试"
  fi

  # 兼容旧配置：仅当未启用 SCREEN_OFF_DEEP 时保留原轻量 Doze 维护
  if [ "$scr" = "off" ] && ! is_on "$(cfg_get SCREEN_OFF_DEEP 0)" && is_on "$(cfg_get SCREEN_OFF_MAINT 0)" && ! is_plugged "$chg"; then
    now_s=$(date +%s 2>/dev/null)
    case "$now_s" in ''|*[!0-9]*) now_s=0 ;; esac
    if [ "$now_s" -gt 0 ] && [ $((now_s - last_maint)) -ge 7200 ]; then
      last_maint=$now_s
      sync 2>/dev/null
      dumpsys deviceidle step >/dev/null 2>&1
      slog "息屏轻量维护已执行"
    fi
  fi

  night=0
  in_night_window && night=1
  game=0
  [ "$game_hold" -gt 0 ] && game=1

  if [ "$scr" = "on" ] || [ $((tick % 2)) -eq 0 ] || [ "$target" != "$last" ]; then
    {
      printf 'profile=%s\n' "$target"
      printf 'screen=%s\n' "$scr"
      printf 'battery=%s\n' "$cap"
      printf 'charging=%s\n' "$chg"
      printf 'temp=%s\n' "$t_cpu"
      printf 'temp_valid=%s\n' "$t_valid"
      printf 'temp_zone=%s\n' "$t_zone"
      printf 'temp_hard=%s\n' "$t_hard"
      printf 'temp_batt=%s\n' "$t_batt"
      printf 'foreground=%s\n' "${fg:-none}"
      printf 'fgsrc=%s\n' "${fgsrc:-poll}"
      printf 'fg_rule=%s\n' "${fg_rule:-none}"
      printf 'night=%s\n' "$night"
      printf 'game=%s\n' "$game"
      printf 'game_hold=%s\n' "$game_hold"
      printf 'locked=%s\n' "$(cfg_get PROFILE auto)"
      printf 'reason=%s\n' "${REASON:-auto}"
      case "$REASON" in hot|hotall|heat|heat_locked|chgheat|chgheat_unknown|game_heat) _thstate=protection ;; game_thermal|chgheat_game|chgheat_nav|thermal_pre) _thstate=game_sustain ;; sensor_unknown) _thstate=sensor_unknown ;; *) _thstate=normal ;; esac
      printf 'hyperservo_thermal_state=%s\n' "$_thstate"
      printf 'temp_trend=%s\n' "$temp_trend"
      printf 'cpu_util=%s\n' "${cpu_util:--1}"
      printf 'gpu_load=%s\n' "${gpu_load:--1}"
      printf 'updated=%s\n' "$(date '+%m-%d %H:%M:%S')"
    } > "$SCENE.tmp" 2>/dev/null && mv -f "$SCENE.tmp" "$SCENE"
  fi

  # v2.2.2：消除开机阶段与手动切档后的重复 apply
  if [ -z "$last" ] && [ -r "$STATE" ]; then
    _cur_st=$(read1 "$STATE" 2>/dev/null) || _cur_st=''
    _app_bid=$(read1 "$RUNDIR/boot.applied_id" 2>/dev/null) || _app_bid=''
    _boot_id_cached
    if [ "$_cur_st" = "$target" ] && [ "$_app_bid" = "$_BOOT_ID_VAL" ]; then
      last=$target
      slog "开机初始档位($target)已由启动阶段应用，跳过重复调参"
    fi
  elif [ "$target" != "$last" ] && [ "$REASON" = "locked" ] && [ -r "$STATE" ]; then
    _cur_st=$(read1 "$STATE" 2>/dev/null) || _cur_st=''
    if [ "$_cur_st" = "$target" ]; then
      last=$target
      slog "同步手动锁定档位($target)，跳过重复调参"
    fi
  fi

  # FENCE_BATT_MAX_C 电池过热门（默认 42 触发/40 恢复，2°C 回差不变）：每 tick
  # 用本轮已采样电池温度更新闩锁（不依赖刷新率围栏是否开启）。performance 且
  # hot 时真停顶 CPU——切档首刷、亮屏 force 重刷、周期重刷三路 ctl apply 全停，
  # CPU 交原厂温控；下方刷新率围栏照常执行不拆。game_sustain 是稳帧档不受此门。
  fence_batt_hot_update "$t_batt" "$t_batt_valid"
  _hot_gate=0
  if [ "$target" = "performance" ] && [ "$_FENCE_HOT" = "1" ]; then
    _hot_gate=1
  else
    _hot_gate_logged=0
  fi
  # 闩锁刚解除且仍在 performance：本 tick 立即 force 首刷，不等周期重刷
  if [ "$_fence_hot_prev" = "1" ] && [ "$_FENCE_HOT" = "0" ] && [ "$target" = "performance" ] && [ "$last" = "$target" ] && [ "$scr" = "on" ]; then
    force_reapply=1
    slog "电池温度门解除，恢复 performance 顶 CPU 首刷"
  fi
  _fence_hot_prev=$_FENCE_HOT

  if [ "$target" != "$last" ]; then
    if [ "$_hot_gate" = "1" ]; then
      # 不推进 last、不计 apply 失败：降至恢复线后下 tick 自动完成切档首刷
      if [ "$_hot_gate_logged" = "0" ]; then
        slog "切档 ${last:-init} -> $target($REASON) 电池过热闩锁中(battT=${t_batt}C)：停顶 CPU 只保围栏，降温后自动首刷"
        _hot_gate_logged=1
      fi
    else
      if [ "$target" != "$apply_fail_target" ]; then
        apply_fail_cnt=0
        apply_fail_target=$target
      fi
      if [ "$apply_fail_cnt" -lt 2 ] || [ $((tick % REAP)) -eq 0 ]; then
        if [ "$apply_fail_cnt" -eq 0 ]; then
          slog "切档 ${last:-init} -> $target($REASON) | screen=$scr batt=${cap}% chg=$chg cpu=${t_cpu}C hardT=${t_hard}C battT=${t_batt}C fg=${fg:-none} hold=$game_hold"
        fi
        if sh "$CTL" apply "$target" nofence >/dev/null 2>&1; then
          last=$target
          apply_fail_cnt=0
          apply_fail_target=''
        else
          _ap_rc=$?
          apply_fail_cnt=$((apply_fail_cnt + 1))
          if [ "$apply_fail_cnt" -eq 1 ]; then
            slog "切档应用返回异常(target=$target rc=$_ap_rc)，将在下轮或重刷周期重试（抑制重复刷屏）"
          fi
        fi
      fi
    fi
    force_reapply=0
  elif [ "$last" != "" ] && [ "$force_reapply" = "1" ]; then
    if [ "$_hot_gate" = "1" ]; then
      # 亮屏 force 重刷同样受温度门：保留 force_reapply，降温后立即补刷
      if [ "$_hot_gate_logged" = "0" ]; then
        slog "亮屏重刷 $target 电池过热闩锁中(battT=${t_batt}C)：停顶 CPU 只保围栏，降温后自动补刷"
        _hot_gate_logged=1
      fi
    else
      # 亮屏瞬间强制重刷一次：清理息屏期被系统覆盖的写入，代替息屏时的定期重刷
      sh "$CTL" apply "$target" nofence >/dev/null 2>&1
      force_reapply=0
      slog "亮屏重刷参数 $target"
    fi
  elif [ "$last" != "" ] && [ "$scr" = "on" ] && [ $((tick % REAP)) -eq 0 ]; then
    if [ "$_hot_gate" = "1" ]; then
      # 周期顶 CPU 真停：不重申 performance，交原厂温控（围栏段照常保帧）
      if [ "$_hot_gate_logged" = "0" ]; then
        slog "周期重刷 $target 电池过热闩锁中(battT=${t_batt}C)：停顶 CPU 只保围栏"
        _hot_gate_logged=1
      fi
    else
      sh "$CTL" apply "$target" nofence >/dev/null 2>&1
    fi
  fi

  # 性能/游戏围栏：每周期顶回 PowerKeeper 压频/暗切 60Hz。
  # v2.0.15：game_sustain 档同样围栏（旧版只认 performance，高温进 sustain
  # 就停手，正是游戏锁 60 帧主因之一）
  _eff_hz=0
  if [ "$scr" = "on" ]; then
    _app_hz=$(app_hz_rule "$fg" 2>/dev/null)
    if [ -n "$_app_hz" ]; then
      _eff_hz=$_app_hz
    elif is_on "$(cfg_get GAME_SF_LOCK 1)"; then
      _rl_scope=$(cfg_get REFRESH_LOCK_SCOPE game)
      if [ "$_rl_scope" = "global" ] || { [ "$REASON" != "burst" ] && [ "$REASON" != "dyn_high" ] && [ "$REASON" != "camera" ] && { [ "$target" = "performance" ] || [ "$target" = "game_sustain" ]; }; }; then
        _eff_hz=$(num "$(cfg_get PERF_LOCK_HZ 120)")
      fi
    fi
  fi
  if [ "$_eff_hz" -ge 60 ] && [ "$_eff_hz" -le 165 ]; then
    if [ "$fg_rule" = "performance" ] || [ "$target" = "performance" ] || [ "$target" = "game_sustain" ]; then
      sh "$CTL" fence full "$_eff_hz" >/dev/null 2>&1
    else
      sh "$CTL" fence refresh "$_eff_hz" >/dev/null 2>&1
    fi
  elif [ -f "$RUNDIR/sf.locked" ] || [ -f "$RUNDIR/gamefps.stamp" ]; then
    sh "$CTL" unfence >/dev/null 2>&1
  fi

  slept=0
  if [ "$scr" = "on" ]; then
    iv=$(num "$(cfg_get POLL_SCREEN_ON 15)")
    [ "$iv" -lt 3 ] && iv=15
    if [ "${fg_burst_polls:-0}" -gt 0 ] && [ "$iv" -gt 3 ]; then
      iv=3
      fg_burst_polls=$((fg_burst_polls - 1))
    fi
    if { [ "$_eff_hz" -ge 60 ] && [ "$_eff_hz" -le 165 ]; } || [ -n "$fg_rule" ] || [ -n "$_app_hz" ] || { [ "$game_hold" -gt 0 ] && { [ "$target" = "performance" ] || [ "$target" = "game_sustain" ]; }; }; then
      # 分应用策略（省电/60Hz/游戏）生效时步长缩至 3s，切出应用立即跳出并恢复高刷/切档
      _slice_cap=5
      if [ -n "$_app_hz" ] || [ -n "$fg_rule" ]; then _slice_cap=3; fi
      left=$iv
      while [ "$left" -gt 0 ]; do
        step=$left
        [ "$step" -gt "$_slice_cap" ] && step=$_slice_cap
        isleep "$step"
        left=$((left - step))
        slept=$((slept + step))
        module_disabled && shutdown_restore
        [ "$(screen_state_fast)" != "on" ] && [ "$(screen_state)" != "on" ] && break
        if [ -n "$fg" ] && { [ -n "$_app_hz" ] || [ -n "$fg_rule" ]; }; then
          ! pkg_alive "$fg" && break
          _fg_now=$(fg_pkg 2>/dev/null)
          if [ -n "$_fg_now" ] && [ "$_fg_now" != "$fg" ]; then
            if [ "$fg_rule" = "performance" ] && is_overlay_pkg "$_fg_now"; then
              :
            else
              break
            fi
          fi
        fi
        if [ "$_eff_hz" -gt 60 ] && [ "$_eff_hz" -le 165 ]; then
          if [ "$fg_rule" = "performance" ] || [ "$target" = "performance" ] || [ "$target" = "game_sustain" ]; then
            sh "$CTL" fence full "$_eff_hz" >/dev/null 2>&1
          else
            sh "$CTL" fence refresh "$_eff_hz" >/dev/null 2>&1
          fi
        fi
      done
    else
      # v2.3.3：若 LSPosed 前台通道在线，改为 1s 零开销文件检查（纯 builtin read，零 fork/dumpsys），
      # 切应用瞬间立刻跳出睡眠完成切档；无 LSPosed 时保持 5s 分片查停用标记。
      left=$iv
      _lsp_watch=0
      [ "$fgsrc" = "lsp" ] && [ -r "$LSP_FG" ] && _lsp_watch=1
      _lsp_prev_fg=$fg
      while [ "$left" -gt 0 ]; do
        if [ "$_lsp_watch" -eq 1 ]; then
          step=1
        else
          step=$left
          [ "$step" -gt 5 ] && step=5
        fi
        isleep "$step"
        left=$((left - step))
        slept=$((slept + step))
        module_disabled && shutdown_restore
        if [ "$_lsp_watch" -eq 1 ] && [ -r "$LSP_FG" ]; then
          _wp=''; _wt=''
          IFS='|' read -r _wp _wt < "$LSP_FG" 2>/dev/null || true
          _wp=${_wp%%${_CR}*}
          if [ -n "$_wp" ] && [ "$_wp" != "$_lsp_prev_fg" ]; then
            break
          fi
        fi
      done
    fi
  else
    iv=$(num "$(cfg_get POLL_SCREEN_OFF 120)")
    [ "$iv" -lt 10 ] && iv=120
    # 息屏分片睡眠（v2.1.1）：每 20s 醒一次并用 screen_state_fast 纯读 sysfs 背光（零 dumpsys），
    # 亮屏瞬间背光 >0 立刻跳出重判定，避免整晚每 10s 调一次 dumpsys power 产生无谓唤醒。
    left=$iv
    while [ "$left" -gt 0 ]; do
      step=$left
      [ "$step" -gt 20 ] && step=20
      isleep "$step"
      left=$((left - step))
      slept=$((slept + step))
      module_disabled && shutdown_restore
      [ "$(screen_state_fast)" = "on" ] && break
    done
  fi

  # v2.0.18：游戏不在前台时粘滞 3 倍速衰减——60s 粘滞在日常应用里约 20s
  # 就退回均衡档降温，切小窗/回个消息再回游戏仍来得及，不再把性能档
  # 顶满整个粘滞期（实测 240s 粘滞是日常发热+高功耗尖峰的主因之一）。
  if [ "$game_hold" -gt 0 ]; then
    if [ "$scr" = "on" ] && [ "$fg_rule" != "performance" ]; then
      game_hold=$((game_hold - slept * 3))
    else
      game_hold=$((game_hold - slept))
    fi
  fi
  [ "$game_hold" -lt 0 ] && game_hold=0
  tick=$((tick + 1))
done
