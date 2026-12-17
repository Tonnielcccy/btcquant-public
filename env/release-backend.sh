#!/usr/bin/env bash
# Shared by the local WSL launcher and the GitHub Linux runner.
set -euo pipefail

cd "$REPO"
SERVER_REF="btcq-server:$VERSION"
PG_REF="postgres:17-alpine"

proxy_args=()
if [ -n "${BUILD_HTTP_PROXY:-}" ]; then
  proxy_args+=(--build-arg "HTTP_PROXY=$BUILD_HTTP_PROXY" --build-arg "HTTPS_PROXY=$BUILD_HTTP_PROXY")
  proxy_args+=(--build-arg "NO_PROXY=localhost,127.0.0.1,::1,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16")
fi

if [ "$SKIP_BUILD" != "true" ]; then
  echo ">> 构建 $SERVER_REF"
  docker build -f infra/Dockerfile.server \
    --network=host \
    "${proxy_args[@]}" \
    --build-arg "BTCQ_VERSION=$VERSION" \
    -t "$SERVER_REF" -t btcq-server:local .
else
  echo ">> 复用已构建的 $SERVER_REF，保留镜像原始身份"
  test "$(docker image inspect "$SERVER_REF" --format '{{index .Config.Labels "org.opencontainers.image.version"}}')" = "$VERSION" || {
    echo '已有镜像版本标签不符，拒绝以新版本发布' >&2; exit 1; }
fi
docker image inspect "$SERVER_REF" >/dev/null

# 版本与接口兼容号都从镜像里的程序本身读：源码文本里也有同样的字面量（含测试），扫文本会读错。
version_output="$(docker run --rm --entrypoint /usr/local/bin/btcq-server "$SERVER_REF" --version 2>/dev/null || true)"
api_version="$(printf '%s' "$version_output" | sed -n 's/.*(api \([0-9][0-9]*\).*/\1/p')"
if [ -z "$api_version" ]; then
  echo "!! 无法从 --version 输出里解析 api 兼容号：$version_output" >&2
  exit 1
fi
MIGRATION_MAX="$(printf '%s' "$version_output" | sed -n 's/.*migrations \([0-9][0-9]*\).*/\1/p')"
MIGRATION_MAX="${MIGRATION_MAX:-0}"

echo ">> 组装后端包 $BACKEND"
mkdir "$BACKEND"
if [ "$SERVER_ONLY" = "true" ]; then
  docker save "$SERVER_REF" -o "$BACKEND/images.tar"
else
  docker save "$SERVER_REF" "$PG_REF" -o "$BACKEND/images.tar"
fi

cp deploy/compose.yaml "$BACKEND/compose.yaml"
cp deploy/{btcq,bundle.py,README.md,verify-acceptance.sh} "$BACKEND/"
cp deploy/config.env.example "$BACKEND/config.env.example"
cp LICENSE THIRD_PARTY.md THIRD_PARTY_RUST.txt assets/fonts/OFL.txt "$BACKEND/"
chmod 0755 "$BACKEND/btcq" "$BACKEND/verify-acceptance.sh"
printf '%s\n' "$VERSION" > "$BACKEND/VERSION"

server_id="$(docker image inspect "$SERVER_REF" --format '{{.Id}}')"
server_digest="$(docker image inspect "$SERVER_REF" --format '{{if .RepoDigests}}{{index .RepoDigests 0}}{{end}}')"
pg_id="$(docker image inspect "$PG_REF" --format '{{.Id}}')"
pg_digest="$(docker image inspect "$PG_REF" --format '{{if .RepoDigests}}{{index .RepoDigests 0}}{{end}}')"
# 构建器镜像通常按 tag 拉取、没有 RepoDigest，退回镜像 ID 也比留空有用
builder_digest="$(docker image inspect rust:1-slim-bookworm --format '{{if .RepoDigests}}{{index .RepoDigests 0}}{{end}}' 2>/dev/null || true)"
if [ -z "$builder_digest" ]; then
  builder_digest="$(docker image inspect rust:1-slim-bookworm --format '{{.Id}}' 2>/dev/null || true)"
fi
docker_version="$(docker version --format '{{.Server.Version}}')"
compose_version="$(docker compose version --short 2>/dev/null || docker compose version | head -1)"
built_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
images_sha="$(sha256sum "$BACKEND/images.tar" | cut -d' ' -f1)"

cat > "$BACKEND/manifest.json" <<JSON
{
  "version": "$VERSION",
  "commit": "$COMMIT",
  "commit_short": "$COMMIT_SHORT",
  "commit_dirty": $COMMIT_DIRTY,
  "server_image_reused": $SKIP_BUILD,
  "built_at": "$built_at",
  "platform": "$PLATFORM",
  "server": {
    "image": "$SERVER_REF",
    "id": "$server_id",
    "digest": "$server_digest",
    "version_output": "$version_output",
    "api_compatibility": $api_version
  },
  "database": {
    "image": "$PG_REF",
    "id": "$pg_id",
    "digest": "$pg_digest",
    "major": 17,
    "bundle_included": $([ "$SERVER_ONLY" = "true" ] && echo false || echo true),
    "migration_max_version": $MIGRATION_MAX
  },
  "builder": {
    "image": "rust:1-slim-bookworm",
    "digest": $(if [ -n "$builder_digest" ]; then printf '"%s"' "$builder_digest"; else printf 'null'; fi),
    "digest_note": "BuildKit 可能只把基础镜像留在构建缓存里，导不出摘要时记为 null；用于核对制品的是 server 与 database 的 id/digest"
  },
  "verified_with": {
    "docker": "$docker_version",
    "compose": "$compose_version"
  },
  "images_tar_sha256": "$images_sha"
}
JSON

( cd "$BACKEND" && sha256sum images.tar compose.yaml btcq bundle.py verify-acceptance.sh README.md config.env.example VERSION manifest.json LICENSE THIRD_PARTY.md THIRD_PARTY_RUST.txt OFL.txt > SHA256SUMS )
rm -f "$BACKEND/images.tar.sha256"

echo ">> 打包归档 $TAR"
( cd "$BACKEND" && tar --blocking-factor=1024 -cf "$TAR" . )
(cd "$OUT" && sha256sum "$(basename "$TAR")") > "$TAR.sha256.tmp"
mv "$TAR.sha256.tmp" "$TAR.sha256"

echo ">> 结果"
echo "   server image id : $server_id"
echo "   postgres id     : $pg_id"
echo "   images.tar      : $images_sha"
echo "   api compat      : $api_version"
echo "   migrations max  : $MIGRATION_MAX"
