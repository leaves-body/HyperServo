#!/system/bin/sh
# ==========================================================
#  gpu.sh - GPU 限频（Xiaomi 通用：Adreno KGSL / devfreq / MTK Mali）
#  优化：快速解锁路径（未锁定时零写入）、移除阻塞式 sleep 1
# ==========================================================
MODDIR=${0%/*}
export HYPERSERVO_ROOT=$(dirname "$MODDIR")
. "$MODDIR/common.sh"

KGSL_DIR=/sys/class/kgsl/kgsl-3d0
GPUV2_DIR=/proc/gpufreqv2
GPUV1_DIR=/proc/gpufreq
GED_UPBOUND=/sys/module/ged/parameters/gpu_cust_upbound_freq
GUI=$RUNDIR/gpu.state

gpu_devfreq_dir() {
  [ -d /sys/class/devfreq/gpufreq ] && { printf '%s' /sys/class/devfreq/gpufreq; return 0; }
  for d in /sys/class/devfreq/*; do
    [ -d "$d" ] || continue
    IFS= read -r n < "$d/name" 2>/dev/null || n=''
    case "${d##*/} $n" in
      *[Gg][Pp][Uu]*|*[Mm][Aa][Ll][Ii]*|*[Kk][Gg][Ss][Ll]*|*[Aa][Dd][Rr][Ee][Nn][Oo]*|*[Ii][Mm][Mm][Oo][Rr][Tt][Aa][Ll][Ii][Ss]*|*[Xx][Rr][Ii][Nn][Gg]*|*[Pp][Aa][Nn][Tt][Hh][Oo][Rr]*) printf '%s' "$d"; return 0 ;;
    esac
  done
  return 1
}

_GPU_OPP_CACHE=''
gpu_opp_mhz() {
  if [ -n "$_GPU_OPP_CACHE" ]; then
    printf '%s\n' "$_GPU_OPP_CACHE"
    return 0
  fi
  if [ -r "$KGSL_DIR/gpu_available_frequencies" ]; then
    out=$(tr ' ' '\n' < "$KGSL_DIR/gpu_available_frequencies" 2>/dev/null | grep -E '^[0-9]+$' | \
      while read -r h; do
        case "$h" in *[!0-9]*) continue ;; esac
        if [ "$h" -gt 10000000 ]; then printf '%s\n' $((h / 1000000)); elif [ "$h" -gt 10000 ]; then printf '%s\n' $((h / 1000)); else printf '%s\n' "$h"; fi
      done | sort -n | uniq)
    [ -n "$out" ] && { _GPU_OPP_CACHE=$out; printf '%s\n' "$out"; return 0; }
  fi
  d=$(gpu_devfreq_dir)
  if [ -n "$d" ] && [ -f "$d/available_frequencies" ]; then
    out=$(tr ' ' '\n' < "$d/available_frequencies" 2>/dev/null | grep -E '^[0-9]+$' | \
      while read -r h; do
        case "$h" in *[!0-9]*) continue ;; esac
        if [ "$h" -gt 10000000 ]; then printf '%s\n' $((h / 1000000)); elif [ "$h" -gt 10000 ]; then printf '%s\n' $((h / 1000)); else printf '%s\n' "$h"; fi
      done | sort -n | uniq)
    [ -n "$out" ] && { _GPU_OPP_CACHE=$out; printf '%s\n' "$out"; return 0; }
  fi
  for f in "$GPUV2_DIR/gpu_avail_opp_table" "$GPUV2_DIR/gpu_working_opp_table" \
           "$GPUV2_DIR/gpufreq_status" "$GPUV1_DIR/gpufreq_opp_dump"; do
    [ -f "$f" ] || continue
    out=$(grep -oE '[0-9]+[[:space:]]*MHz' "$f" 2>/dev/null | sed 's/[^0-9]//g' | sort -n | uniq)
    [ -n "$out" ] && { _GPU_OPP_CACHE=$out; printf '%s\n' "$out"; return 0; }
    out=$(grep -oE '[0-9]{6,7}[[:space:]]*(kHz|KHz|khz)' "$f" 2>/dev/null | sed 's/[^0-9]//g' | \
      while read -r k; do printf '%s\n' $((k / 1000)); done | sort -n | uniq)
    [ -n "$out" ] && { _GPU_OPP_CACHE=$out; printf '%s\n' "$out"; return 0; }
  done
  return 1
}

gpu_cur_mhz() {
  f="$GPUV2_DIR/gpufreq_status"
  if [ -f "$f" ]; then
    v=$(grep -m1 'GPU.*OPP' "$f" 2>/dev/null | grep -oE 'Freq:[[:space:]]*[0-9]+' | grep -oE '[0-9]+')
    [ -n "$v" ] && { printf '%s' $((v / 1000)); return 0; }
  fi
  if [ -r "$KGSL_DIR/gpuclk" ]; then
    IFS= read -r h < "$KGSL_DIR/gpuclk" 2>/dev/null || h=''
    h=${h%%${_CR}*}
    case "$h" in
      ''|*[!0-9]*) ;;
      *) if [ "$h" -gt 10000000 ]; then printf '%s' $((h / 1000000)); elif [ "$h" -gt 10000 ]; then printf '%s' $((h / 1000)); else printf '%s' "$h"; fi; return 0 ;;
    esac
  fi
  d=$(gpu_devfreq_dir)
  if [ -n "$d" ] && [ -r "$d/cur_freq" ]; then
    IFS= read -r h < "$d/cur_freq" 2>/dev/null || h=''
    h=${h%%${_CR}*}
    case "$h" in
      ''|*[!0-9]*) ;;
      *) if [ "$h" -gt 10000000 ]; then printf '%s' $((h / 1000000)); elif [ "$h" -gt 10000 ]; then printf '%s' $((h / 1000)); else printf '%s' "$h"; fi; return 0 ;;
    esac
  fi
  return 1
}

snap_mhz() {
  want=$1
  tbl=$2
  printf '%s\n' "$tbl" | awk -v w="$want" '
    BEGIN { best = ""; low = "" }
    {
      v = $1 + 0
      if (low == "" || v < low) low = v
      if (v <= w + 0 && (best == "" || v > best)) best = v
    }
    END {
      if (best != "") print best
      else if (low != "") print low
    }'
}

opp_index_of() {
  val=$1
  tbl=$2
  printf '%s\n' "$tbl" | awk -v v="$val" '
    { if ($1 + 0 == v + 0) { print NR - 1; exit } }'
}

# gpu_lock_* 返回值口径：0=已锁并回读；1=节点存在但写入/回读失败；
# 2=该后端节点不存在（让位，试下一后端）；3=已写入但回读为空，停叠加。
# A0: Qualcomm Adreno KGSL max_gpuclk (Hz)
gpu_lock_kgsl() {
  target_mhz=$1
  [ -f "$KGSL_DIR/max_gpuclk" ] || return 2
  [ -w "$KGSL_DIR/max_gpuclk" ] || return 2
  hz=$((target_mhz * 1000000))
  IFS= read -r cur < "$KGSL_DIR/max_gpuclk" 2>/dev/null || cur=''
  cur=${cur%%${_CR}*}
  if [ "$cur" = "$hz" ]; then
    printf '%s|%s' "kgsl:kgsl-3d0" "$target_mhz"
    return 0
  fi
  _wrc=0
  w "$KGSL_DIR/max_gpuclk" "$hz" || _wrc=$?
  [ "$_wrc" -eq 0 ] || [ "$_wrc" -eq 2 ] || return 1
  IFS= read -r cur < "$KGSL_DIR/max_gpuclk" 2>/dev/null || cur=''
  cur=${cur%%${_CR}*}
  _cur_m=$(gpu_norm_mhz "$cur" 2>/dev/null) || _cur_m=''
  if [ -n "$_cur_m" ]; then
    printf '%s|%s' "kgsl:kgsl-3d0" "$_cur_m"
    return 0
  fi
  # 已写入但回读为空：返回 3 通知调用方停止，绝不叠加下一后端
  return 3
}

# A: devfreq max_freq（直接回读，无需 sleep 1 阻塞）
gpu_lock_devfreq() {
  target_mhz=$1
  d=$(gpu_devfreq_dir)
  [ -n "$d" ] || return 2
  [ -f "$d/max_freq" ] || return 2
  [ -w "$d/max_freq" ] || return 1
  # Auto-detect devfreq unit (Hz vs kHz vs MHz) from current max_freq / available_frequencies
  _sample=''
  IFS= read -r _sample < "$d/max_freq" 2>/dev/null || _sample=''
  _sample=${_sample%%${_CR}*}
  case "$_sample" in ''|*[!0-9]*) _sample='' ;; esac
  if [ -z "$_sample" ] && [ -r "$d/available_frequencies" ]; then
    _sample=$(tr ' ' '
' < "$d/available_frequencies" 2>/dev/null | grep -E '^[0-9]+$' | head -n 1)
  fi
  if [ -n "$_sample" ] && [ "$_sample" -gt 10000 ] && [ "$_sample" -le 10000000 ] 2>/dev/null; then
    hz=$((target_mhz * 1000))
  elif [ -n "$_sample" ] && [ "$_sample" -le 10000 ] 2>/dev/null; then
    hz=$target_mhz
  else
    hz=$((target_mhz * 1000000))
  fi
  IFS= read -r cur < "$d/max_freq" 2>/dev/null || cur=''
  cur=${cur%%${_CR}*}
  if [ "$cur" = "$hz" ]; then
    printf '%s|%s' "devfreq:${d##*/}" "$target_mhz"
    return 0
  fi
  _wrc=0
  w "$d/max_freq" "$hz" || _wrc=$?
  [ "$_wrc" -eq 0 ] || [ "$_wrc" -eq 2 ] || return 1
  IFS= read -r cur < "$d/max_freq" 2>/dev/null || cur=''
  cur=${cur%%${_CR}*}
  _cur_m=$(gpu_norm_mhz "$cur" 2>/dev/null) || _cur_m=''
  if [ -n "$_cur_m" ]; then
    printf '%s|%s' "devfreq:${d##*/}" "$_cur_m"
    return 0
  fi
  return 3
}

# B: MTK GED gpu_cust_upbound_freq (kHz)
gpu_lock_ged() {
  target_mhz=$1
  [ -f "$GED_UPBOUND" ] || return 2
  khz=$((target_mhz * 1000))
  _wrc=0
  w "$GED_UPBOUND" "$khz" || _wrc=$?
  [ "$_wrc" -eq 0 ] || [ "$_wrc" -eq 2 ] || return 1
  IFS= read -r got < "$GED_UPBOUND" 2>/dev/null || got=''
  got=${got%%${_CR}*}
  _cur_m=$(gpu_norm_mhz "$got" 2>/dev/null) || _cur_m=''
  if [ -n "$_cur_m" ]; then
    printf '%s|%s' "ged" "$_cur_m"
    return 0
  fi
  return 3
}

# C: gpufreqv2/fix_target_opp_index
gpu_lock_v2() {
  target_mhz=$1
  tbl=$2
  f="$GPUV2_DIR/fix_target_opp_index"
  [ -f "$f" ] || return 2
  asc=$(opp_index_of "$target_mhz" "$tbl")
  [ -z "$asc" ] && return 1
  n=$(printf '%s\n' "$tbl" | wc -l)
  desc=$((n - 1 - asc))
  for idx in "$desc" "$asc"; do
    cur=$(head -n 1 "$f" 2>/dev/null | grep -oE '[0-9]+/[0-9]+')
    if [ "$cur" = "$idx/$idx" ]; then
      printf '%s|%s' "v2:$idx" "$target_mhz"; return 0
    fi
    _wrc=0
    w "$f" "$idx/$idx" || _wrc=$?
    [ "$_wrc" -eq 0 ] || [ "$_wrc" -eq 2 ] || continue
    got=$(head -n 1 "$f" 2>/dev/null | grep -oE '[0-9]+/[0-9]+')
    # 已写入但回读为空：停止试下一索引/下一后端（返回 3），不盲认成功、不记目标值冒充实读
    [ -n "$got" ] || return 3
    if [ "$got" = "$idx/$idx" ] || [ "$_wrc" -eq 2 ]; then
      # mine 记实读：按回读 idx 换算 MHz（升/降序双约定取较小值，与 gpu_v2_cur_mhz 保守口径一致）
      _got_idx=${got%%/*}
      _act_m=''
      _c1=$(printf '%s\n' "$tbl" | sed -n "$((_got_idx + 1))p" 2>/dev/null)
      case "$_c1" in ''|*[!0-9]*) ;; *) _act_m=$_c1 ;; esac
      if [ "$_got_idx" -lt "$n" ] 2>/dev/null; then
        _c2=$(printf '%s\n' "$tbl" | sed -n "$((n - _got_idx))p" 2>/dev/null)
        case "$_c2" in
          ''|*[!0-9]*) ;;
          *) if [ -z "$_act_m" ] || [ "$_c2" -lt "$_act_m" ] 2>/dev/null; then _act_m=$_c2; fi ;;
        esac
      fi
      case "$_act_m" in ''|*[!0-9]*) return 3 ;; esac
      printf '%s|%s' "v2:$_got_idx" "$_act_m"; return 0
    fi
  done
  return 1
}

# D: gpufreqv2/fix_target_freq
gpu_lock_v2_freq() {
  target_mhz=$1
  f="$GPUV2_DIR/fix_target_freq"
  [ -f "$f" ] || return 2
  _wrc=0
  w "$f" "$target_mhz" || _wrc=$?
  [ "$_wrc" -eq 0 ] || [ "$_wrc" -eq 2 ] || return 1
  IFS= read -r got < "$f" 2>/dev/null || got=''
  got=${got%%${_CR}*}
  _cur_m=$(gpu_norm_mhz "$got" 2>/dev/null) || _cur_m=''
  [ -n "$_cur_m" ] || return 3
  printf '%s|%s' "v2freq" "$_cur_m"
  return 0
}

# E: 老 MTK /proc/gpufreq/gpufreq_opp_freq（kHz）
gpu_lock_v1() {
  target_mhz=$1
  f="$GPUV1_DIR/gpufreq_opp_freq"
  [ -f "$f" ] || return 2
  _wrc=0
  w "$f" "$((target_mhz * 1000))" || _wrc=$?
  [ "$_wrc" -eq 0 ] || [ "$_wrc" -eq 2 ] || return 1
  # mine 记实读：w() 对该节点按只写处理不回读，这里直读节点取实际值；读不到返回 3 停叠加，绝不用目标值冒充
  _got=$(head -n 1 "$f" 2>/dev/null | tr -d '\r')
  _cur_m=$(gpu_norm_mhz "$_got" 2>/dev/null) || _cur_m=''
  if [ -z "$_cur_m" ]; then
    _cur_m=$(gpu_norm_mhz "$_W_GOT" 2>/dev/null) || _cur_m=''
  fi
  [ -n "$_cur_m" ] || return 3
  printf '%s|%s' "v1khz" "$_cur_m"
  return 0
}

# v2.1.6 完善：归一化频率为 MHz（自动识别 Hz / kHz / MHz 量纲）
gpu_norm_mhz() {
  case "$1" in ''|*[!0-9]*) return 1 ;; esac
  [ "$1" -gt 0 ] 2>/dev/null || return 1
  if [ "$1" -gt 10000000 ]; then printf '%s' $(( $1 / 1000000 ))
  elif [ "$1" -gt 10000 ]; then printf '%s' $(( $1 / 1000 ))
  else printf '%s' "$1"
  fi
  return 0
}

# v2.1.6 完善：解析 v2 fix_target_opp_index 当前 "idx/idx" 的索引（未解锁返回非零）
gpu_v2_cur_idx() {
  _v2f="$GPUV2_DIR/fix_target_opp_index"
  [ -r "$_v2f" ] || return 1
  _v2raw=$(head -n 1 "$_v2f" 2>/dev/null | tr -d '\r')
  _v2ab=$(printf '%s' "$_v2raw" | grep -oE -- '-?[0-9]+/-?[0-9]+' | head -n 1)
  [ -n "$_v2ab" ] || return 1
  _v2a=${_v2ab%%/*}
  _v2b=${_v2ab#*/}
  [ "$_v2a" = "$_v2b" ] || return 1
  case "$_v2a" in ''|*[!0-9]*) return 1 ;; esac
  [ "$_v2a" -ge 0 ] 2>/dev/null || return 1
  printf '%s' "$_v2a"
  return 0
}

# v2.1.6 完善：v2 索引是否对应我方记录的 MHz（升/降序两种约定 gpu_lock_v2 先试降序再升序）
gpu_v2_is_mine() {
  _vim_m=$1
  [ -n "$_vim_m" ] || return 1
  _vim_a=$(gpu_v2_cur_idx 2>/dev/null) || return 1
  _vim_t=$(gpu_opp_mhz)
  [ -n "$_vim_t" ] || return 1
  _vim_n=$(printf '%s\n' "$_vim_t" | wc -l)
  case "$_vim_n" in ''|*[!0-9]*) return 1 ;; esac
  _vim_c1=$(printf '%s\n' "$_vim_t" | sed -n "$((_vim_a + 1))p" 2>/dev/null)
  [ "$_vim_c1" = "$_vim_m" ] && return 0
  if [ "$_vim_a" -lt "$_vim_n" ] 2>/dev/null; then
    _vim_c2=$(printf '%s\n' "$_vim_t" | sed -n "$((_vim_n - _vim_a))p" 2>/dev/null)
    [ "$_vim_c2" = "$_vim_m" ] && return 0
  fi
  return 1
}

# v2.1.6 完善：v2 索引换算 MHz（双约定取较小值，让位判断走保守方向）
gpu_v2_cur_mhz() {
  _vm_a=$(gpu_v2_cur_idx 2>/dev/null) || return 1
  _vm_t=$(gpu_opp_mhz)
  [ -n "$_vm_t" ] || return 1
  _vm_n=$(printf '%s\n' "$_vm_t" | wc -l)
  case "$_vm_n" in ''|*[!0-9]*) return 1 ;; esac
  _vm_m=''
  _vm_c1=$(printf '%s\n' "$_vm_t" | sed -n "$((_vm_a + 1))p" 2>/dev/null)
  case "$_vm_c1" in ''|*[!0-9]*) ;; *) _vm_m=$_vm_c1 ;; esac
  if [ "$_vm_a" -lt "$_vm_n" ] 2>/dev/null; then
    _vm_c2=$(printf '%s\n' "$_vm_t" | sed -n "$((_vm_n - _vm_a))p" 2>/dev/null)
    case "$_vm_c2" in
      ''|*[!0-9]*) ;;
      *) if [ -z "$_vm_m" ] || [ "$_vm_c2" -lt "$_vm_m" ] 2>/dev/null; then _vm_m=$_vm_c2; fi ;;
    esac
  fi
  [ -n "$_vm_m" ] || return 1
  printf '%s' "$_vm_m"
  return 0
}

# 候选值并入最小值累计（gpu_read_cap_mhz 内部用）
_gpu_min_acc() {
  _gma=$(gpu_norm_mhz "$1" 2>/dev/null) || return 0
  [ -n "$_gma" ] || return 0
  if [ -z "$_grc_min" ] || [ "$_gma" -lt "$_grc_min" ] 2>/dev/null; then
    _grc_min=$_gma
  fi
  return 0
}

# v2.1.6 完善（bug：让位检查读写节点不一致）：
# 旧实现只读 devfreq max_freq / GED_UPBOUND，而锁可能写在 v2/v2freq/v1 节点上，
# 让位判断会拿「他方节点的值」与我方记录比对 → 误让位留下孤儿锁 / 误顶穿。
# 现改为取「所有可读限制节点」的最小值 = 当前有效 GPU 上限（MHz）。
gpu_read_cap_mhz() {
  _grc_min=''
  if [ -r "$KGSL_DIR/max_gpuclk" ]; then
    IFS= read -r _gv < "$KGSL_DIR/max_gpuclk" 2>/dev/null || _gv=''
    _gpu_min_acc "${_gv%%${_CR}*}"
  fi
  _gd=$(gpu_devfreq_dir)
  if [ -n "$_gd" ] && [ -r "$_gd/max_freq" ]; then
    IFS= read -r _gv < "$_gd/max_freq" 2>/dev/null || _gv=''
    _gpu_min_acc "${_gv%%${_CR}*}"
  fi
  if [ -r "$GED_UPBOUND" ]; then
    IFS= read -r _gv < "$GED_UPBOUND" 2>/dev/null || _gv=''
    _gpu_min_acc "${_gv%%${_CR}*}"
  fi
  if [ -r "$GPUV2_DIR/fix_target_freq" ]; then
    IFS= read -r _gv < "$GPUV2_DIR/fix_target_freq" 2>/dev/null || _gv=''
    _gpu_min_acc "${_gv%%${_CR}*}"
  fi
  if [ -r "$GPUV1_DIR/gpufreq_opp_freq" ]; then
    IFS= read -r _gv < "$GPUV1_DIR/gpufreq_opp_freq" 2>/dev/null || _gv=''
    _gpu_min_acc "${_gv%%${_CR}*}"
  fi
  _gv=$(gpu_v2_cur_mhz 2>/dev/null) || _gv=''
  _gpu_min_acc "$_gv"
  [ -n "$_grc_min" ] || return 1
  printf '%s' "$_grc_min"
  return 0
}

# v2.2.6：从 backup.tsv 中已记录的原厂节点值推导 GPU 原厂上限（MHz）。
# 只使用模块首次写入前的备份；取所有可读限制节点的最小值，避免升档/释放越过原厂。
_gpu_ceiling_add() {
  _gca=$(gpu_norm_mhz "$1" 2>/dev/null) || return 0
  [ -n "$_gca" ] || return 0
  if [ -z "${_gcu_min:-}" ] || [ "$_gca" -lt "$_gcu_min" ] 2>/dev/null; then
    _gcu_min=$_gca
  fi
  return 0
}
gpu_ceiling_from_backups() {
  _gcu_min=''
  _gcu_o=$(node_orig "$KGSL_DIR/max_gpuclk" 2>/dev/null) || _gcu_o=''
  _gpu_ceiling_add "$_gcu_o"
  _gcu_o=$(node_orig "$GED_UPBOUND" 2>/dev/null) || _gcu_o=''
  _gpu_ceiling_add "$_gcu_o"
  _gcu_d=$(gpu_devfreq_dir)
  if [ -n "$_gcu_d" ]; then
    _gcu_o=$(node_orig "$_gcu_d/max_freq" 2>/dev/null) || _gcu_o=''
    _gpu_ceiling_add "$_gcu_o"
  fi
  _gcu_o=$(node_orig "$GPUV2_DIR/fix_target_freq" 2>/dev/null) || _gcu_o=''
  _gpu_ceiling_add "$_gcu_o"
  _gcu_o=$(node_orig "$GPUV1_DIR/gpufreq_opp_freq" 2>/dev/null) || _gcu_o=''
  _gpu_ceiling_add "$_gcu_o"
  [ -n "$_gcu_min" ] && printf '%s' "$_gcu_min"
  return 0
}

gpu_release() {
  _force_manual=${1:-0}
  _gmine=$(mine_get "gpu.max" 2>/dev/null) || _gmine=''
  if [ -z "$_gmine" ] && [ -r "$GUI" ]; then
    _gmine=$(sed -n 's/^gpu_max=//p' "$GUI" 2>/dev/null | head -n 1)
  fi
  case "$_gmine" in ''|*[!0-9]*) _gmine='' ;; esac
  if [ "$_force_manual" != "2" ] && [ ! -f "$GUI" ] && [ -z "$_gmine" ]; then
    mine_del "gpu.ceiling"
    return 0
  fi
  ok=0
  _g_pending=0
  _g_yield=0
  tbl=$(gpu_opp_mhz)
  top=''
  [ -n "$tbl" ] && top=$(printf '%s\n' "$tbl" | tail -n 1)
  case "$top" in ''|*[!0-9]*) top='' ;; esac

  # v2.1.6 完善（bug：让位检查读写节点不一致，且一刀切写回会顶穿他方限制）：
  # 逐节点归属释放——只重置「当前值仍等于我方记录」的节点；
  # 原厂温控/其他模块改写过的节点一律保留，绝不顶穿。
  # 手动强制（CLI release）时清理全部节点。

  # --- v2 fix_target_opp_index ---
  if [ -f "$GPUV2_DIR/fix_target_opp_index" ]; then
    _do=0
    _v2_force_unlock=0
    if [ "$_force_manual" = "2" ]; then
      _do=1
    elif [ -n "$_gmine" ] && gpu_v2_is_mine "$_gmine"; then
      _do=1
    elif [ -n "$_gmine" ] && ! gpu_v2_cur_idx >/dev/null 2>&1; then
      # 只写/读不到当前 idx（含已 -1/-1 解锁态）：is_mine 恒失败，旧版
      # _do 不置位、末尾清 mine 报成功，锁成孤儿。有我方记录就 force
      # 写 -1/-1 解锁（下方无备份分支）；写失败 _g_pending=1 保留 mine。
      _do=1
      _v2_force_unlock=1
    else
      _cur=$(gpu_v2_cur_mhz 2>/dev/null) || _cur=''
      if [ -n "$_cur" ] && [ -n "$top" ] && [ "$_cur" -lt "$top" ] 2>/dev/null; then
        warn_always "GPU 恢复让位: fix_target_opp_index 当前 ${_cur}MHz 非我方记录(${_gmine:-无})，保留原厂限制"
        _g_yield=1
      fi
    fi
    if [ "$_do" = "1" ]; then
      _orig=$(node_orig "$GPUV2_DIR/fix_target_opp_index" 2>/dev/null) || _orig=''
      if ! printf '%s' "$_orig" | grep -qE '^-?[0-9]+/-?[0-9]+$'; then
        if [ "$_force_manual" = "2" ] || [ "$_v2_force_unlock" = "1" ] || _w_is_writeonly "$GPUV2_DIR/fix_target_opp_index"; then
          # 只写节点无原值快照：确认归属后按内核语义写 -1/-1 解锁，并如实记账
          _orig='-1/-1'
        else
          warn_always "GPU 恢复暂缓: fix_target_opp_index 缺少原值备份，未盲写 -1/-1"
          _orig=''
          _g_pending=1
        fi
      fi
      if [ -n "$_orig" ]; then
        if printf '%s\n' "$_orig" > "$GPUV2_DIR/fix_target_opp_index" 2>/dev/null; then
          ok=1
          log gpu "release $GPUV2_DIR/fix_target_opp_index -> $_orig"
        else
          _g_pending=1
        fi
      fi
    fi
  fi

  # --- v2 fix_target_freq（MHz）/ v1 gpufreq_opp_freq（kHz）---
  for _f in "$GPUV2_DIR/fix_target_freq" "$GPUV1_DIR/gpufreq_opp_freq"; do
    [ -f "$_f" ] || continue
    _do=0
    IFS= read -r _cur < "$_f" 2>/dev/null || _cur=''
    _cur=${_cur%%${_CR}*}
    _curm=$(gpu_norm_mhz "$_cur" 2>/dev/null) || _curm=''
    if [ "$_force_manual" = "2" ] || { [ -n "$_gmine" ] && [ "$_curm" = "$_gmine" ]; } || { [ -n "$_gmine" ] && [ -z "$_curm" ] && _w_is_writeonly "$_f"; }; then
      _do=1
    elif [ -n "$_curm" ] && [ -n "$top" ] && [ "$_curm" -lt "$top" ] 2>/dev/null; then
      warn_always "GPU 恢复让位: $_f 当前 ${_curm}MHz 非我方记录(${_gmine:-无})，保留原厂限制"
      _g_yield=1
    fi
    if [ "$_do" = "1" ]; then
      _orig=$(node_orig "$_f" 2>/dev/null) || _orig=''
      case "$_orig" in
        -1) ;;
        ''|*[!0-9-]*)
          if [ "$_force_manual" = "2" ] || _w_is_writeonly "$_f"; then
            # 只写节点无原值快照：确认归属后按内核语义写 -1 解锁，失败保留 pending
            _orig='-1'
          else
            warn_always "GPU 恢复暂缓: $_f 缺少原值备份，未盲写 -1"
            _orig=''
            _g_pending=1
          fi
          ;;
      esac
      if [ -n "$_orig" ]; then
        if w "$_f" "$_orig" 2>/dev/null; then
          ok=1
          log gpu "release $_f -> $_orig"
        else
          _g_pending=1
        fi
      fi
    fi
  done

  # --- GED 上限（kHz）---
  if [ -f "$GED_UPBOUND" ]; then
    _do=0
    IFS= read -r _cur < "$GED_UPBOUND" 2>/dev/null || _cur=''
    _cur=${_cur%%${_CR}*}
    _curm=$(gpu_norm_mhz "$_cur" 2>/dev/null) || _curm=''
    if [ "$_force_manual" = "2" ] || { [ -n "$_gmine" ] && [ "$_curm" = "$_gmine" ]; }; then
      _do=1
    elif [ -n "$_curm" ] && [ -n "$top" ] && [ "$_curm" -lt "$top" ] 2>/dev/null; then
      warn_always "GPU 恢复让位: GED 上限 ${_curm}MHz 非我方记录(${_gmine:-无})，保留原厂限制"
      _g_yield=1
    fi
    if [ "$_do" = "1" ]; then
      _orig=$(node_orig "$GED_UPBOUND" 2>/dev/null) || _orig=''
      _origm=$(gpu_norm_mhz "$_orig" 2>/dev/null) || _origm=''
      if [ -n "$_origm" ]; then
        if w "$GED_UPBOUND" "$_orig" 2>/dev/null; then ok=1; else _g_pending=1; fi
      elif [ "$_force_manual" = "2" ] && [ -n "$top" ]; then
        if w "$GED_UPBOUND" $((top * 1000)) 2>/dev/null; then ok=1; else _g_pending=1; fi
      else
        warn_always "GPU 恢复暂缓: GED 上限缺少原值备份，未盲写硬件满血"
        _g_pending=1
      fi
    fi
  fi

  # --- Qualcomm Adreno KGSL max_gpuclk（Hz）---
  if [ -f "$KGSL_DIR/max_gpuclk" ]; then
    _do=0
    IFS= read -r _cur < "$KGSL_DIR/max_gpuclk" 2>/dev/null || _cur=''
    _cur=${_cur%%${_CR}*}
    _curm=$(gpu_norm_mhz "$_cur" 2>/dev/null) || _curm=''
    if [ "$_force_manual" = "2" ] || { [ -n "$_gmine" ] && [ "$_curm" = "$_gmine" ]; }; then
      _do=1
    elif [ -n "$_curm" ] && [ -n "$top" ] && [ "$_curm" -lt "$top" ] 2>/dev/null; then
      warn_always "GPU 恢复让位: KGSL 上限 ${_curm}MHz 非我方记录(${_gmine:-无})，保留原厂限制"
      _g_yield=1
    fi
    if [ "$_do" = "1" ]; then
      _orig=$(node_orig "$KGSL_DIR/max_gpuclk" 2>/dev/null) || _orig=''
      _origm=$(gpu_norm_mhz "$_orig" 2>/dev/null) || _origm=''
      if [ -n "$_origm" ]; then
        if w "$KGSL_DIR/max_gpuclk" "$_orig" 2>/dev/null; then ok=1; else _g_pending=1; fi
      elif [ "$_force_manual" = "2" ] && [ -n "$top" ]; then
        if w "$KGSL_DIR/max_gpuclk" $((top * 1000000)) 2>/dev/null; then ok=1; else _g_pending=1; fi
      else
        warn_always "GPU 恢复暂缓: KGSL 上限缺少原值备份，未盲写硬件满血"
        _g_pending=1
      fi
    fi
  fi

  # --- devfreq max_freq（Hz）---
  d=$(gpu_devfreq_dir)
  if [ -n "$d" ] && [ -f "$d/max_freq" ]; then
    _do=0
    IFS= read -r _cur < "$d/max_freq" 2>/dev/null || _cur=''
    _cur=${_cur%%${_CR}*}
    _curm=$(gpu_norm_mhz "$_cur" 2>/dev/null) || _curm=''
    if [ "$_force_manual" = "2" ] || { [ -n "$_gmine" ] && [ "$_curm" = "$_gmine" ]; }; then
      _do=1
    elif [ -n "$_curm" ] && [ -n "$top" ] && [ "$_curm" -lt "$top" ] 2>/dev/null; then
      warn_always "GPU 恢复让位: devfreq 上限 ${_curm}MHz 非我方记录(${_gmine:-无})，保留原厂限制"
      _g_yield=1
    fi
    if [ "$_do" = "1" ]; then
      _orig=$(node_orig "$d/max_freq" 2>/dev/null) || _orig=''
      _origm=$(gpu_norm_mhz "$_orig" 2>/dev/null) || _origm=''
      if [ -n "$_origm" ]; then
        if w "$d/max_freq" "$_orig" 2>/dev/null; then ok=1; else _g_pending=1; fi
      elif [ "$_force_manual" = "2" ] && [ -n "$top" ]; then
        if w "$d/max_freq" $((top * 1000000)) 2>/dev/null; then ok=1; else _g_pending=1; fi
      else
        warn_always "GPU 恢复暂缓: devfreq 上限缺少原值备份，未盲写硬件满血"
        _g_pending=1
      fi
    fi
  fi

  if [ "$_g_pending" = "0" ]; then
    if [ "$_g_yield" = "1" ]; then
      # 让位是正确行为：保留恢复记录待原厂限制解除后再清，但不报失败
      printf 'GPU 已释放我方锁定；原厂限制保留中，恢复记录已保留\n'
      return 0
    fi
    mine_del "gpu.max"
    mine_del "gpu.ceiling"
    rm -f "$GUI" 2>/dev/null
    [ "$ok" = "1" ] && printf 'GPU 锁定已解除，已恢复原厂上限（顶档 %sMHz），交回内核调度\n' "${top:-原值}"
    return 0
  fi
  warn_always "GPU 释放未完全完成（写入失败），已保留恢复记录"
  return 1
}

# 任一 GPU 限频后端节点存在？全缺失（gpufreqv2/ged/kgsl/devfreq 都没有）
# 是机型能力缺失，让位 return 2 且每 boot 只记一次，不恒失败刷屏。
_gpu_any_backend_node() {
  [ -f "$KGSL_DIR/max_gpuclk" ] && return 0
  [ -f "$GED_UPBOUND" ] && return 0
  [ -f "$GPUV2_DIR/fix_target_opp_index" ] && return 0
  [ -f "$GPUV2_DIR/fix_target_freq" ] && return 0
  [ -f "$GPUV1_DIR/gpufreq_opp_freq" ] && return 0
  _gab_d=$(gpu_devfreq_dir)
  [ -n "$_gab_d" ] && [ -f "$_gab_d/max_freq" ] && return 0
  return 1
}
_gpu_unavailable_once() {
  _boot_id_cached
  _gu_mark="$RUNDIR/gpu.unavailable.logged"
  _gu_seen=''
  if [ -r "$_gu_mark" ]; then
    IFS= read -r _gu_seen < "$_gu_mark" 2>/dev/null || _gu_seen=''
    _gu_seen=${_gu_seen%%${_CR}*}
  fi
  [ "$_gu_seen" = "$_BOOT_ID_VAL" ] && return 0
  warn_always "GPU 让位: 未检测到可用 GPU 限频后端节点（KGSL/devfreq/GED/gpufreqv2/gpufreq），跳过且不记切档失败"
  printf '%s\n' "$_BOOT_ID_VAL" > "$_gu_mark" 2>/dev/null
  return 0
}

gpu_apply_max() {
  want=$(num "$1")
  _src=${2:-manual}
  _man_orig=$(num "${3-}")
  case "$_src" in auto|manual) ;; *) _src=manual ;; esac
  [ "$want" -le 0 ] && { gpu_release; return 0; }
  if ! device_ok; then
    log warn "机型不匹配，跳过 GPU 写入"
    printf '机型不匹配，未写入 GPU 参数\n' >&2
    return 1
  fi
  tbl=$(gpu_opp_mhz)
  if [ -z "$tbl" ]; then
    if ! _gpu_any_backend_node; then
      _gpu_unavailable_once
      printf 'GPU: 未检测到可用限频后端节点，跳过（机型不支持）\n'
      return 2
    fi
    log warn "GPU: 探测不到 OPP 表，未写入"
    printf 'GPU: 探测不到可用频率表，未写入任何参数\n'
    return 1
  fi
  pick=$(snap_mhz "$want" "$tbl")
  case "$pick" in ''|*[!0-9]*) return 1 ;; esac

  # v2.2.6：严格归属 + 原厂天花板。
  # 1) 当前有效上限若已被原厂/其他模块改写（不等于 mine），一律让位，绝不覆盖。
  # 2) 首次接管时记录当前有效上限作为原厂 ceiling；后续升档/手动封顶都不得超过。
  _gmine=$(mine_get "gpu.max" 2>/dev/null) || _gmine=''
  _gcur=$(gpu_read_cap_mhz 2>/dev/null) || _gcur=''
  if [ -n "$_gmine" ] && [ -n "$_gcur" ] && [ "$_gcur" != "$_gmine" ]; then
    warn_always "GPU 让位: 当前上限 ${_gcur}MHz 与我方记录 ${_gmine}MHz 不一致，保留当前状态"
    return 0
  fi
  if [ -z "$_gmine" ] && [ -n "$_gcur" ]; then
    if [ "$_gcur" -lt "$pick" ]; then
      warn_always "GPU 让位: 当前上限 ${_gcur}MHz 低于目标 ${pick}MHz 且非我方记录，保持原厂限制"
      return 0
    fi
    if [ "$_gcur" -eq "$pick" ]; then
      log info "GPU 当前上限已等于目标 ${pick}MHz，无需写入/认领"
      return 0
    fi
  fi

  _gceil=$(mine_get "gpu.ceiling" 2>/dev/null) || _gceil=''
  case "$_gceil" in ''|*[!0-9]*) _gceil='' ;; esac
  if [ -z "$_gceil" ]; then
    _gceil=$(gpu_ceiling_from_backups 2>/dev/null) || _gceil=''
  fi
  if [ -z "$_gceil" ] && [ -n "$_gmine" ]; then
    # 旧版升级：没有 ceiling 记录时，用当前我方帽做保守天花板，避免升档顶穿原厂
    _gceil=$_gmine
  fi
  if [ -z "$_gceil" ] && [ -n "$_gcur" ]; then
    _gceil=$_gcur
  fi
  if [ -n "$_gceil" ] && [ "$_gceil" -gt 0 ] && [ "$pick" -gt "$_gceil" ]; then
    _gpick=$(snap_mhz "$_gceil" "$tbl")
    case "$_gpick" in ''|*[!0-9]*) ;; *) pick=$_gpick ;; esac
    log info "GPU 目标受原厂上限 ${_gceil}MHz 限制，实际取 ${pick}MHz"
  fi
  [ -n "$_gceil" ] && [ "$_gceil" -gt 0 ] && mine_set "gpu.ceiling" "$_gceil"

  _g_any_backend=0
  for fn in gpu_lock_kgsl gpu_lock_devfreq gpu_lock_ged gpu_lock_v2 gpu_lock_v2_freq gpu_lock_v1; do
    res=$($fn "$pick" "$tbl")
    _fn_rc=$?
    # rc=2 该后端节点不存在，继续试下一后端；其余结果说明后端存在
    [ "$_fn_rc" -ne 2 ] && _g_any_backend=1
    if [ "$_fn_rc" -eq 3 ]; then
      # 后端已写入但回读为空/无效：停止叠加下一后端，未确认前不记 mine、不报成功
      warn_always "GPU 后端 $fn 已写入但回读为空，已停止叠加其他后端，待下轮按归属核对"
      printf 'GPU: 后端 %s 已写入但回读为空，已停止叠加，未确认生效\n' "$fn" >&2
      return 1
    fi
    if [ -n "$res" ]; then
      _g_be=${res%%'|'*}
      _g_act=''
      case "$res" in *'|'*) _g_act=${res#*'|'} ;; esac
      case "$_g_act" in
        ''|*[!0-9]*)
          warn_always "GPU 后端 $fn 返回实读无效($_g_act)，停止叠加且不记 mine"
          return 1
          ;;
      esac
      pick=$_g_act
      mine_set "gpu.max" "$pick"
      if [ "$_src" = "manual" ]; then
        _mmax=${_man_orig:-$pick}
        [ -z "$_mmax" ] || [ "$_mmax" -le 0 ] 2>/dev/null && _mmax=$pick
        printf 'gpu_max=%s\nsource=%s\nmanual_max=%s\nbackend=%s\nrequested=%s\nceiling=%s\nupdated=%s\n' \
          "$pick" "$_src" "$_mmax" "$_g_be" "$want" "${_gceil:-unknown}" "$(date '+%m-%d %H:%M:%S')" > "$GUI" 2>/dev/null
      else
        printf 'gpu_max=%s\nsource=%s\nbackend=%s\nrequested=%s\nceiling=%s\nupdated=%s\n' \
          "$pick" "$_src" "$_g_be" "$want" "${_gceil:-unknown}" "$(date '+%m-%d %H:%M:%S')" > "$GUI" 2>/dev/null
      fi
      log profile "GPU 上限 ${pick}MHz（来源 ${_src}，请求 ${want}，后端 ${_g_be}，原厂上限 ${_gceil:-未知}）"
      printf 'GPU 上限: %s MHz（请求 %s，后端 %s）\n' "$pick" "$want" "$_g_be"
      rm -f "$RUNDIR/gpu.unavailable.logged" 2>/dev/null
      return 0
    fi
  done
  if [ "$_g_any_backend" = "0" ]; then
    _gpu_unavailable_once
    printf 'GPU: 未检测到可用限频后端节点，跳过（机型不支持）\n'
    return 2
  fi
  printf 'GPU: 所有后端均写入失败，未生效\n'
  return 1
}

pct_to_mhz() {
  pct=$(num "$1")
  [ "$pct" -lt 0 ] && pct=0
  [ "$pct" -gt 100 ] && pct=100
  tbl=$(gpu_opp_mhz)
  [ -z "$tbl" ] && return 1
  n=$(printf '%s\n' "$tbl" | wc -l)
  [ "$n" -lt 1 ] && return 1
  idx=$(( (pct * (n - 1) + 50) / 100 ))
  [ "$idx" -lt 0 ] && idx=0
  [ "$idx" -gt $((n - 1)) ] && idx=$((n - 1))
  printf '%s\n' "$tbl" | sed -n "$((idx + 1))p"
}

gpu_apply_profile() {
  p=$1
  module_disabled && return 0
  if ! device_ok; then
    log warn "机型不匹配，跳过 GPU 档位应用"
    return 0
  fi
  if ! is_on "$(cfg_get GPU_CTRL 1)"; then
    # v2.2.6：关闭 GPU 控制时释放本模块已施加的帽（仅按归属释放，不强制清他方）
    if [ -f "$GUI" ] || mine_get "gpu.max" >/dev/null 2>&1; then
      gpu_release
    fi
    return 0
  fi
  # v2.2.4：区分自动场景限频(auto)与用户临时手动封顶(manual)；
  # 若用户已手动封顶，自动切档仅在需要更严格限频(如过热省电)时收紧，绝不擅自放宽或覆盖 manual 标记
  _man_mhz=0
  _cur_gui_max=0
  if [ -r "$GUI" ] && grep -qx 'source=manual' "$GUI" 2>/dev/null; then
    _cur_gui_max=$(sed -n 's/^gpu_max=//p' "$GUI" 2>/dev/null | head -n 1 | tr -cd '0-9')
    _man_mhz=$(sed -n 's/^manual_max=//p' "$GUI" 2>/dev/null | head -n 1 | tr -cd '0-9')
    [ -z "$_man_mhz" ] && _man_mhz=$_cur_gui_max
    case "$_man_mhz" in ''|*[!0-9]*) _man_mhz=0 ;; esac
    case "$_cur_gui_max" in ''|*[!0-9]*) _cur_gui_max=0 ;; esac
  fi
  _apply_auto_target() {
    _tgt=$1
    if [ "$_man_mhz" -gt 0 ]; then
      if [ -z "$_tgt" ] || [ "$_tgt" -le 0 ] || [ "$_tgt" -ge "$_man_mhz" ]; then
        # 若此前被省电档临时收紧过，切回高档位时恢复到用户原始手动上限 manual_max（不超手动上限、不顶穿原厂温控）
        if [ "$_cur_gui_max" -gt 0 ] && [ "$_cur_gui_max" -lt "$_man_mhz" ]; then
          gpu_apply_max "$_man_mhz" manual "$_man_mhz"
          return $?
        fi
        return 0
      fi
      # 过热/省电档目标更低：临时安全收紧，同时保留原始 manual_max 与 manual 标记
      gpu_apply_max "$_tgt" manual "$_man_mhz"
      return $?
    fi
    if [ -z "$_tgt" ] || [ "$_tgt" -le 0 ]; then
      gpu_release
      return $?
    fi
    gpu_apply_max "$_tgt" auto
    return $?
  }
  case "$p" in
    game_sustain)
      pct=$(num "$(cfg_get GAME_SUSTAIN_GPU_PCT 95)")
      if [ "$pct" -le 0 ] || [ "$pct" -ge 100 ]; then _apply_auto_target 0; return $?; fi
      m=$(pct_to_mhz "$pct")
      case "$m" in ''|*[!0-9]*) _apply_auto_target 0; return $? ;; esac
      _apply_auto_target "$m"; return $?
      ;;
    performance)
      g=$(num "$(cfg_get GPU_GAME_MAX_MHZ 0)")
      _apply_auto_target "$g"; return $?
      ;;
    balanced)
      pct=$(num "$(cfg_get GPU_BALANCED_PCT 70)")
      if [ "$pct" -le 0 ] || [ "$pct" -ge 100 ]; then _apply_auto_target 0; return $?; fi
      m=$(pct_to_mhz "$pct")
      case "$m" in ''|*[!0-9]*) _apply_auto_target 0; return $? ;; esac
      _apply_auto_target "$m"; return $?
      ;;
    powersave|deep_sleep)
      # 深睡走省电限频，绝不落默认分支放宽 GPU
      pct=$(num "$(cfg_get GPU_POWERSAVE_PCT 45)")
      if [ "$pct" -le 0 ] || [ "$pct" -ge 100 ]; then _apply_auto_target 0; return $?; fi
      m=$(pct_to_mhz "$pct")
      case "$m" in ''|*[!0-9]*) _apply_auto_target 0; return $? ;; esac
      _apply_auto_target "$m"; return $?
      ;;
    *)
      _apply_auto_target 0; return $?
      ;;
  esac
}

do_status() {
  printf '===== GPU 限频 =====\n'
  [ -d "$KGSL_DIR" ] && printf 'KGSL 目录     : %s (max_gpuclk=%s)\n' "$KGSL_DIR" "$(head -n 1 "$KGSL_DIR/max_gpuclk" 2>/dev/null | tr -d '\r')"
  d=$(gpu_devfreq_dir)
  printf 'devfreq 目录 : %s\n' "${d:-未探测到}"
  [ -n "$d" ] && printf 'governor      : %s\n' "$(head -n 1 "$d/governor" 2>/dev/null | tr -d '\r')"
  [ -f "$GED_UPBOUND" ] && printf 'GED 上限节点  : %s kHz\n' "$(head -n 1 "$GED_UPBOUND" 2>/dev/null | tr -d '\r')"
  printf '当前频率      : %s MHz\n' "$(gpu_cur_mhz 2>/dev/null || printf '读取失败')"
  printf '可用频率(MHz) : '
  tbl=$(gpu_opp_mhz)
  if [ -n "$tbl" ]; then
    printf '%s\n' "$tbl" | tr '\n' ' '
    printf '\n档数          : %s\n' "$(printf '%s\n' "$tbl" | wc -l)"
  else
    printf '未探测到\n'
  fi
  printf '控制开关      : GPU_CTRL=%s | 省电档: %s%% | 游戏上限: %s MHz\n' \
    "$(cfg_get GPU_CTRL 1)" "$(cfg_get GPU_POWERSAVE_PCT 45)" "$(cfg_get GPU_GAME_MAX_MHZ 0)"
  if [ -f "$GUI" ]; then
    printf -- '--- 最近一次落锁 ---\n'
    cat "$GUI" 2>/dev/null
  else
    printf '当前状态      : 未锁定\n'
  fi
  printf '===================\n'
}

CMD=${1:-status}
case "$CMD" in

  ref)
    # v2.0.12：动态参考频率（最大可用档），供遥测算百分比，替代硬编码 1300
    _rmx=0
    for _rf in $(gpu_opp_mhz 2>/dev/null); do
      case "$_rf" in ''|*[!0-9]*) continue ;; esac
      [ "$_rf" -gt "$_rmx" ] && _rmx=$_rf
    done
    printf '%s\n' "$_rmx"
    ;;
  status)  do_status ;;
  set)
    module_disabled && { printf '模块已停用，未修改 GPU 上限\n'; exit 1; }
    gpu_apply_max "$2" manual
    ;;
  pct)
    module_disabled && { printf '模块已停用，未修改 GPU 上限\n'; exit 1; }
    p_val=$(num "$2")
    if [ "$p_val" -le 0 ] || [ "$p_val" -ge 100 ]; then
      gpu_release
    else
      m=$(pct_to_mhz "$p_val")
      case "$m" in ''|*[!0-9]*) printf 'GPU: 百分比换算失败\n' ;; *) gpu_apply_max "$m" manual ;; esac
    fi
    ;;
  apply)   gpu_apply_profile "$2" ;;
  release)
    if [ "$2" = "force" ]; then
      gpu_release 2
    else
      _rel_gm=$(mine_get "gpu.max" 2>/dev/null) || _rel_gm=''
      if [ -z "$_rel_gm" ] && [ ! -f "$GUI" ]; then
        printf 'GPU: 当前无本模块锁定记录，跳过写入（如需强制重置请执行 gpu.sh release force）\n'
        exit 0
      fi
      gpu_release 1
    fi
    ;;
  restore)
    # v2.1.6 完善：restore/卸载走「归属让位释放」——只重置仍等于我方记录的节点，
    # 他方（原厂温控/其他模块）改写的节点一律保留，绝不顶穿；
    # 与手动 release 的全量强制清理区分。
    gpu_release
    ;;
  *)
    printf 'GPU 限频\n'
    printf '  gpu.sh status          查看后端与 OPP 表\n'
    printf '  gpu.sh set <MHz>       锁定上限（自动吸附最近档）\n'
    printf '  gpu.sh pct <0-100>     按百分比取档\n'
    printf '  gpu.sh apply <profile> 按场景档位应用\n'
    printf '  gpu.sh release         手动强制清理全部节点\n'
    printf '  gpu.sh restore         按归属解除（保留他方限制）\n'
    ;;
esac
_gpu_rc=$?
exit $_gpu_rc
