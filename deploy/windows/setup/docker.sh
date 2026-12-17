#!/bin/bash
# Called by the wizard only after explicit consent. Never replace a Docker installation.
set -euo pipefail
user=$1
[[ $user =~ ^[a-z_][a-z0-9_-]*$ && $(id -u "$user") != 0 ]]
. /etc/os-release
if [[ $ID != ubuntu || $VERSION_ID != 24.04 ]]; then
    echo '自动配置仅支持 Ubuntu 24.04，请先手动配置 Docker Engine 和 Compose。' >&2
    exit 1
fi
if [[ $(cat /proc/1/comm) != systemd ]]; then
    echo '请先在此发行版中启用 systemd，然后重新检测。' >&2
    exit 1
fi
export DEBIAN_FRONTEND=noninteractive
packages=()
if ! command -v docker >/dev/null; then
    packages+=(docker.io docker-compose-v2)
elif ! docker compose version >/dev/null 2>&1; then
    if dpkg-query -W -f='${Status}' docker.io 2>/dev/null | grep -q 'install ok installed'; then
        packages+=(docker-compose-v2)
    else
        echo '已有其他来源的 Docker，请通过原安装渠道补齐 Compose 插件。' >&2
        exit 1
    fi
fi
command -v python3 >/dev/null || packages+=(python3)
command -v curl >/dev/null || packages+=(curl)
if ((${#packages[@]})); then
    apt-get update
    apt-get install --no-remove -y "${packages[@]}"
fi
if ! docker info >/dev/null 2>&1; then
    systemctl enable --now docker
fi
docker info >/dev/null
docker compose version
if ! runuser -u "$user" -- docker info >/dev/null 2>&1; then
    getent group docker >/dev/null || { echo '没有 docker 组，请检查 Docker 安装。' >&2; exit 1; }
    usermod -aG docker "$user"
fi
runuser -u "$user" -- docker info >/dev/null
