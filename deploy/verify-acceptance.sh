#!/usr/bin/env bash
# 容器化实例的隔离验收：在脚本自己新建的临时目录、独立项目、独立卷和备用端口上跑一遍。
#
#   deploy/verify-acceptance.sh                       # 默认项目 btcquant-accept:18788
#   deploy/verify-acceptance.sh --project btcq-acc2 --port 18789
#   deploy/verify-acceptance.sh --keep                # 保留实例，便于人工查看
#
# 安全边界（重要）：
#   * 不接受任何指向真实数据的路径参数。临时账本与配置一律建在 mktemp 新建的目录里，
#     目录内写有所有权标记；收尾只删除这个带标记的目录，别的一概不碰。
#   * 开始前拒绝已存在的 compose 项目（容器/卷/网络任一项存在即退出）、已存在的配置目录
#     和已被占用的端口，绝不复用或覆盖别人的资源。
#   * 收尾会核对删除结果与容器/卷/网络是否真的消失；没清干净就报失败，不会假装成功。
#   * 中途失败或被打断也走同一套收尾逻辑。
#
# 退出码：0 全部通过；1 有失败项；2 拒绝运行（环境不满足安全前提）。
set -uo pipefail
cd -- "$(dirname -- "$0")" || exit 1
[ -f VERSION ] || cd .. || exit 1
DEPLOY=deploy
[ ! -f ./btcq ] || DEPLOY=.

PROJECT="btcquant-accept"
PORT="18788"
KEEP="0"
MARKER=".btcq-acceptance-owned"
BASE=""
CFG=""
PAPER=""

usage() { sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 0; }

while [ $# -gt 0 ]; do
    case "$1" in
    --project) PROJECT="${2:?--project 需要值}"; shift 2 ;;
    --port) PORT="${2:?--port 需要值}"; shift 2 ;;
    --keep) KEEP="1"; shift ;;
    -h | --help) usage ;;
    *) echo "未知参数：$1（这个脚本不接受指定账本或数据目录）" >&2; exit 2 ;;
    esac
done

case "$PROJECT" in
*[!a-z0-9_-]* | '' | -* | _*)
    echo "项目名只能用 a-z 0-9 _ -：$PROJECT" >&2
    exit 2
    ;;
esac
if ! [[ "$PORT" =~ ^[0-9]{1,5}$ ]] || (( 10#$PORT < 1 || 10#$PORT > 65535 )); then
    echo "无效的验收端口 $PORT" >&2
    exit 2
fi

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); printf '\033[32mPASS\033[0m %s\n' "$*"; }
bad() { FAIL=$((FAIL + 1)); printf '\033[31mFAIL\033[0m %s\n' "$*"; }
step() { printf '\n\033[36m=== %s\033[0m\n' "$*"; }
expect_ok() { if [ "$1" -eq 0 ]; then ok "$2"; else bad "$2 (exit=$1)"; fi }
expect_fail() { if [ "$1" -ne 0 ]; then ok "$2"; else bad "$2（应失败却成功）"; fi }
health() { curl -fsS --noproxy '*' --max-time 3 "http://127.0.0.1:$PORT/api/health" 2>/dev/null; }
compose() { docker compose -p "$PROJECT" --env-file "$CFG/stack.env" -f "$DEPLOY/compose.yaml" "$@"; }
project_resources() {
    # 查询失败不能当成空结果，手工创建的同名卷和网络也必须拒绝。
    local label="label=com.docker.compose.project=$PROJECT"
    docker ps -aq --filter "$label" || return 1
    docker volume ls -q --filter "$label" || return 1
    docker network ls -q --filter "$label" || return 1
    docker volume ls --format '{{.Name}}' | awk -v n="${PROJECT}_pgdata" '$0==n' || return 1
    docker network ls --format '{{.Name}}' | awk -v n="${PROJECT}_default" '$0==n'
}

cleanup() {
    local rc=$?
    trap - EXIT INT TERM
    # 把原始退出码带出去：拒绝运行时是 2，不能因为收尾逻辑把它改写成成功
    [ -n "$BASE" ] || exit "$rc"
    if [ "$KEEP" = "1" ] && [ "$rc" -eq 0 ]; then
        echo "按 --keep 保留实例：项目 $PROJECT 端口 $PORT 配置 $CFG"
        exit 0
    fi
    step "收尾：只删除本轮自己建立、带所有权标记的资源"
    bash "$DEPLOY/btcq" down >/dev/null 2>&1
    docker ps -aq --filter "label=com.docker.compose.project=$PROJECT" | xargs -r docker rm -f >/dev/null 2>&1
    docker volume rm -f "${PROJECT}_pgdata" >/dev/null 2>&1
    docker network rm "${PROJECT}_default" >/dev/null 2>&1

    local leftover
    leftover="$(project_resources)" || bad '无法确认项目资源已清空'
    [ -z "$leftover" ] && ok '项目资源已清空' || bad "仍有残留资源：$leftover"

    if [ -f "$BASE/$MARKER" ]; then
        if rm -rf -- "$BASE" && [ ! -e "$BASE" ]; then
            ok "临时目录已删除（$BASE）"
        else
            bad "临时目录没删掉：$BASE"
        fi
    else
        bad "临时目录缺少所有权标记，拒绝删除：$BASE"
    fi
    echo "PASS=$PASS FAIL=$FAIL"
    if [ "$rc" -ne 0 ] || [ "$FAIL" -ne 0 ]; then exit 1; fi
    exit 0
}
trap cleanup EXIT
trap 'exit 130' INT TERM

step "0. 前置检查：不与他人实例冲突"
existing="$(project_resources)" || { echo "无法核对 Docker 资源，拒绝验收" >&2; exit 2; }
if [ -n "$existing" ]; then
    echo "项目 $PROJECT 已有容器/卷/网络残留，换一个 --project 或先清理它们" >&2
    exit 2
fi
ok "项目名 $PROJECT 没有任何既有资源（含同名卷/网络）"
if (exec 3<>"/dev/tcp/127.0.0.1/$PORT") >/dev/null 2>&1; then
    echo "端口 $PORT 已被占用，换一个：--port 18789" >&2
    exit 2
fi
ok "端口 $PORT 空闲"

BASE="$(mktemp -d "${TMPDIR:-/tmp}/btcq-acceptance.XXXXXXXX")" || {
    echo "无法创建临时目录" >&2
    exit 2
}
printf 'owner=%s\ncreated=%s\nproject=%s\n' "$(id -un)" "$(date -Is)" "$PROJECT" >"$BASE/$MARKER"
CFG="$BASE/cfg"
PAPER="$BASE/paper"
mkdir -p "$CFG" "$PAPER"
export BTCQ_CONFIG_DIR="$CFG"
ok "临时工作目录 $BASE（带所有权标记，收尾只删这一个）"

# 镜像：优先用包内 VERSION 对应的版本标签，其次环境变量，最后本地构建标签。
IMAGE="${BTCQ_SERVER_IMAGE:-btcq-server:local}"
if [ -f VERSION ]; then
    IMAGE="btcq-server:$(tr -d '[:space:]' <VERSION)"
fi
if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
    echo "找不到后端镜像 $IMAGE，先构建或导入 images.tar" >&2
    exit 2
fi
export BTCQ_SERVER_IMAGE="$IMAGE"
ok "使用镜像 $IMAGE"

step "1. init：独立项目 + 临时账本 + 备用端口"
bash "$DEPLOY/btcq" init --project "$PROJECT" --paper-dir "$PAPER" --api-port "$PORT" --image "$IMAGE" >"$BASE/init.log" 2>&1
expect_ok $? 'init 成功'
# 只用于验收脚本直接执行的 compose 命令。正式入口始终独立从配置计算。
export DATABASE_URL="postgres://btcquant:$(sed -n 's/^POSTGRES_PASSWORD=//p' "$CFG/stack.env")@postgres:5432/btcquant?sslmode=disable"
grep -q "^BTCQ_SERVER_IMAGE=$IMAGE$" "$CFG/stack.env" && ok "配置里就是发行镜像 $IMAGE" ||
    bad "配置里的镜像不是 $IMAGE：$(grep '^BTCQ_SERVER_IMAGE=' "$CFG/stack.env")"
sed -i 's/^BACKFILL_DAYS=.*/BACKFILL_DAYS=0/' "$CFG/stack.env"
sed -i 's/^INSTRUMENTS=.*/INSTRUMENTS=BTC-USDT/' "$CFG/stack.env"

step "2. doctor"
bash "$DEPLOY/btcq" doctor >"$BASE/doctor.log" 2>&1
expect_ok $? 'doctor 全部通过'

step "3. start：空卷空库首启"
BTCQ_START_TIMEOUT=180 bash "$DEPLOY/btcq" start >"$BASE/start.log" 2>&1
expect_ok $? 'start 成功'
H=$(health)
printf '%s' "$H" | grep -q '"db":true' && ok 'health.db=true' || bad "health.db 不为 true：$H"
printf '%s' "$H" | grep -q '"api":2' && ok 'service.api=2' || bad '接口兼容号不是 2'
printf '%s' "$H" | grep -q "\"instance\":\"$(grep '^BTCQ_INSTANCE_ID=' "$CFG/stack.env" | cut -d= -f2)\"" &&
    ok '实例标识一致' || bad '实例标识不一致'
MIG=$(compose exec -T postgres psql -U btcquant -d btcquant -X -qAt -c \
    "select string_agg(version::text,',' order by version) from public.btcq_schema_migrations" 2>/dev/null)
[ "$MIG" = "1,2,3,4,5" ] && ok "迁移版本 $MIG" || bad "迁移版本异常：$MIG"
curl -fsS --noproxy '*' --max-time 3 "http://127.0.0.1:$PORT/api/status" | grep -q '"service"' &&
    ok '/api/status 可读' || bad '/api/status 不可读'

step "4. 容器加固"
SVC=$(docker ps --filter "label=com.docker.compose.project=$PROJECT" \
    --filter "label=com.docker.compose.service=server" --format '{{.Names}}')
[ -n "$SVC" ] && ok "server 容器 $SVC" || bad '找不到 server 容器'
docker exec "$SVC" sh -c 'touch /app/.probe' >/dev/null 2>&1
expect_fail $? '根文件系统只读'
docker exec "$SVC" sh -c 'touch /data/paper/.probe && rm -f /data/paper/.probe'
expect_ok $? '账本目录可写'
[ "$(docker exec "$SVC" id -u)" != "0" ] && ok '非 root 运行' || bad '以 root 运行'

step "5. 重建容器后数据仍在"
compose exec -T postgres psql -U btcquant -d btcquant -X -qAt -c \
    "insert into market.data_gap(inst_id,timeframe,gap_start,gap_end,missing_bars,kind,repaired_at,repaired_by,note)
     values ('BTC-USDT','1m', now() - interval '2 minutes', now() - interval '1 minute', 1, 'missing', now(), 'acceptance', 'acceptance-marker')" >/dev/null 2>&1
echo marker >"$PAPER/.acceptance-marker"
bash "$DEPLOY/btcq" stop all >/dev/null 2>&1
compose down --remove-orphans >/dev/null 2>&1 || { bad "重建前未成功移除容器"; exit 1; }
BTCQ_START_TIMEOUT=180 bash "$DEPLOY/btcq" start >/dev/null 2>&1
expect_ok $? '重新启动成功'
[ "$(compose exec -T postgres psql -U btcquant -d btcquant -X -qAt -c \
    "select count(*) from market.data_gap where note='acceptance-marker'" 2>/dev/null)" = "1" ] &&
    ok '卷中数据仍在' || bad '卷中数据丢失'
[ -f "$PAPER/.acceptance-marker" ] && ok '账本目录数据仍在' || bad '账本目录数据丢失'

step "6. 数据库不可用时如实报告"
compose stop postgres >/dev/null 2>&1 || { bad "停库命令失败"; exit 1; }
[ -z "$(compose ps --status running -q postgres)" ] && ok "数据库已停止" || { bad "数据库仍在运行"; exit 1; }
sleep 3
health | grep -q '"db":false' && ok 'health.db=false' || bad "停库后未报 db=false：$(health)"
bash "$DEPLOY/btcq" status >"$BASE/status-dbdown.log" 2>&1
expect_fail $? 'status 非零退出'
grep -q '数据库不可用' "$BASE/status-dbdown.log" && ok 'status 指出数据库不可用' || bad 'status 未指出原因'
bash "$DEPLOY/btcq" doctor >"$BASE/doctor-dbdown.log" 2>&1
expect_fail $? 'doctor 报失败'
compose start postgres >/dev/null 2>&1 || { bad "恢复数据库失败"; exit 1; }
for _ in $(seq 1 30); do health | grep -q '"db":true' && break; sleep 2; done
health | grep -q '"db":true' && ok '恢复后自动重连' || bad '恢复后未重连'

step "7. 端口冲突要说明占用者"
bash "$DEPLOY/btcq" stop >/dev/null 2>&1
sleep 2
python3 -m http.server "$PORT" --bind 127.0.0.1 >/dev/null 2>&1 &
OCCUPIER=$!
sleep 2
bash "$DEPLOY/btcq" start >"$BASE/port-conflict.log" 2>&1
expect_fail $? 'start 拒绝启动'
grep -q "端口 $PORT 已被占用" "$BASE/port-conflict.log" && ok '指出端口占用' || bad '未指出端口占用'
grep -q 'python' "$BASE/port-conflict.log" && ok '指出占用进程名' || bad '未指出占用进程'
kill "$OCCUPIER" 2>/dev/null
wait "$OCCUPIER" 2>/dev/null

step "8. 账本目录不可写时启动前失败"
bash "$DEPLOY/btcq" start >/dev/null 2>&1
chmod 555 "$PAPER"
bash "$DEPLOY/btcq" stop >/dev/null 2>&1
cp -r "$CFG" "$BASE/wrong-ledger"
mkdir "$BASE/other-paper"
echo "BTCQ_PAPER_DIR=$BASE/other-paper" >>"$BASE/wrong-ledger/stack.env"
BTCQ_CONFIG_DIR="$BASE/wrong-ledger" bash "$DEPLOY/btcq" backup-source >"$BASE/ledger-source.log" 2>&1
expect_fail $? '后端停止后仍拒绝错误账本目录'
bash "$DEPLOY/btcq" start >"$BASE/readonly.log" 2>&1
expect_fail $? 'start 失败'
grep -q '无法写入' "$BASE/readonly.log" && ok '指出容器用户不可写' || bad '未指出权限问题'
chmod 755 "$PAPER"

step "9. 备份与恢复（含校验和拦截）"
bash "$DEPLOY/btcq" start >/dev/null 2>&1
bash "$DEPLOY/btcq" backup --out "$BASE/backups" >"$BASE/backup.log" 2>&1
expect_ok $? 'backup 成功'
DUMP=$(ls "$BASE"/backups/*.dump 2>/dev/null | head -1)
[ -n "$DUMP" ] && ok "备份文件 $(basename "$DUMP")" || bad '没生成备份文件'
(cd "$BASE/backups" && sha256sum -c "$(basename "$DUMP").sha256" >/dev/null 2>&1) &&
    ok '校验和通过' || bad '校验和失败'
bash "$DEPLOY/btcq" restore --file "$DUMP" --database btcq_restore_probe >/dev/null 2>&1
expect_ok $? 'restore 到新库成功'
bash "$DEPLOY/btcq" restore --file "$DUMP" --database btcq_restore_probe >/dev/null 2>&1
expect_fail $? '目标库已存在时拒绝覆盖'
# 校验文件被篡改时必须拒绝恢复
cp "$DUMP" "$BASE/bad.dump"
echo "0000000000000000000000000000000000000000000000000000000000000000  bad.dump" >"$BASE/bad.dump.sha256"
bash "$DEPLOY/btcq" restore --file "$BASE/bad.dump" --database btcq_bad_probe >"$BASE/bad-restore.log" 2>&1
expect_fail $? '校验和不符时拒绝恢复'
compose exec -T postgres psql -U btcquant -d postgres -X -qAt -c \
    "select count(*) from pg_database where datname='btcq_bad_probe'" 2>/dev/null | grep -qx 0 &&
    ok '被拒绝时没有建库' || bad '恢复被拒但目标库仍被创建'

step "10. 完整备份与实例核验"
mkdir -p "$BASE/cfg2"
bash "$DEPLOY/btcq" backup --with-files --out "$BASE/full" >"$BASE/full.log" 2>&1
expect_ok $? '完整备份含账本'
FULL=$(find "$BASE/full" -name '*.dump' -print -quit)
bash "$DEPLOY/btcq" backup --verify --file "$FULL" >>"$BASE/full.log" 2>&1
expect_ok $? '指定备份校验通过'
if [ -f "$FULL.files.tar.gz" ]; then
    mv "$FULL.files.tar.gz" "$FULL.saved"
    bash "$DEPLOY/btcq" backup --verify --out "$BASE/full" >>"$BASE/full.log" 2>&1
    expect_fail $? '缺账本校验失败'
    mv "$FULL.saved" "$FULL.files.tar.gz"
    bash "$DEPLOY/btcq" restore --file "$FULL" --database qa_full --paper-dir "$BASE/recovered" >>"$BASE/full.log" 2>&1
    expect_ok $? '恢复数据库和账本到新位置'
    cmp -s "$PAPER/.acceptance-marker" "$BASE/recovered/.acceptance-marker" && ok '恢复的账本标记一致' || bad '账本标记不符'
    [ "$(compose exec -T postgres psql -U btcquant -d qa_full -X -qAt -c "select count(*) from market.data_gap where note='acceptance-marker'")" = 1 ] && ok '恢复的库标记一致' || bad '恢复错库'
else
    bad '缺少文件归档'
fi
cp -r "$CFG" "$BASE/mismatch"
echo 'DATABASE_URL=postgres://invalid/qa_full' >>"$BASE/mismatch/stack.env"
BTCQ_CONFIG_DIR="$BASE/mismatch" bash "$DEPLOY/btcq" backup --out "$BASE/wrong" >"$BASE/mismatch.log" 2>&1
expect_fail $? '拒绝数据库连接冲突'
step "11. 第二个实例指向已有端口时必须报错"
BTCQ_CONFIG_DIR="$BASE/cfg2" bash "$DEPLOY/btcq" init --project "${PROJECT}2" --paper-dir "$BASE/paper2" --api-port "$PORT" >/dev/null 2>&1
BTCQ_CONFIG_DIR="$BASE/cfg2" bash "$DEPLOY/btcq" doctor >"$BASE/doctor2.log" 2>&1
expect_fail $? 'doctor 报错（端口上是别的实例）'
grep -qE '实例|占用' "$BASE/doctor2.log" && ok 'doctor 指出实例/端口冲突' || bad 'doctor 未说明冲突原因'

step "结果"
echo "PASS=$PASS FAIL=$FAIL"
[ "$FAIL" -eq 0 ]
