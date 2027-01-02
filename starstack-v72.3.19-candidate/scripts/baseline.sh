#!/usr/bin/env bash
# 输出基线冻结 / 比对。重构每一步之后都跑一次 check, 必须逐字节一致。
#
#   scripts/baseline.sh record <spec文件> <基线名>   记录当前输出的 md5
#   scripts/baseline.sh check  <spec文件> <基线名>   与已记录的基线比对 (不一致退出码 1)
#
# <spec文件> 是与 App/JNI 同一格式的任务规格 (job=stack, 帧路径, 选项...),
# 通过 `sfcli run <spec> <result>` 无界面执行, 取结果里 argb_file 的 md5。
# 提示: 建议在 spec 里固定线程相关选项, 使基线可复现。
set -Eeuo pipefail

MODE="${1:?用法: baseline.sh record|check <spec> <name>}"
SPEC="${2:?缺 spec 文件}"
NAME="${3:?缺基线名}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BASE_DIR="$ROOT/baselines"
SFCLI="${SFCLI:-$ROOT/rust/target/release/sfcli}"
mkdir -p "$BASE_DIR"

if [[ ! -x "$SFCLI" ]]; then
  (cd "$ROOT/rust" && cargo build --release --bin sfcli)
fi

md5_of() {
  if command -v md5sum >/dev/null 2>&1; then md5sum "$1" | cut -d' ' -f1; else md5 -q "$1"; fi
}

RES="$(mktemp)"
trap 'rm -f "$RES"' EXIT
"$SFCLI" run "$SPEC" "$RES"
if ! grep -q '^ok=1' "$RES"; then
  echo "任务失败, 结果文件:" >&2
  cat "$RES" >&2
  exit 1
fi
ARGB="$(grep '^argb_file=' "$RES" | head -1 | cut -d= -f2-)"
[[ -n "$ARGB" && -f "$ARGB" ]] || { echo "结果里没有可用的 argb_file" >&2; exit 1; }
SUM="$(md5_of "$ARGB")"
FILE="$BASE_DIR/$NAME.md5"

case "$MODE" in
  record)
    echo "$SUM" > "$FILE"
    echo "已记录基线 $NAME = $SUM"
    ;;
  check)
    [[ -f "$FILE" ]] || { echo "没有基线 $NAME, 先 record" >&2; exit 2; }
    OLD="$(cat "$FILE")"
    if [[ "$OLD" == "$SUM" ]]; then
      echo "OK  基线 $NAME 一致 ($SUM)"
    else
      echo "FAIL 基线 $NAME 不一致: 基线 $OLD, 当前 $SUM" >&2
      exit 1
    fi
    ;;
  *) echo "未知模式 $MODE" >&2; exit 2 ;;
esac
