"""WSL half of a Windows upgrade. Never export stack.env or database credentials."""

import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def run(*args, timeout=300, **kwargs):
    result = subprocess.run(args, check=True, capture_output=True, timeout=timeout, **kwargs)
    return result.stdout.decode("utf-8").strip()


def docker(*args):
    return run("docker", *args)


def import_images(archive, manifest):
    """Keep the original Postgres tag intact, even when its upstream tag moved."""
    server = manifest["server"]
    db = manifest["database"]
    require(db["bundle_included"], "需要包含数据库镜像的完整包")
    pg_tag = "btcq-postgres:" + db["id"].split(":")[1]
    tags = {server["image"]: server["image"], db["image"]: pg_tag}
    missing = False
    for image in (server, db):
        ref = tags[image["image"]]
        require(re.fullmatch(r"[a-z0-9.-]+:[a-zA-Z0-9._-]+", ref), "镜像名称无效")
        found = docker("image", "ls", "--quiet", "--no-trunc", ref)
        require(not found or found == image["id"], "同名镜像冲突，未修改现有镜像")
        missing |= not found
    if missing:
        # Rewrite only image references, keeping all OCI blobs and digests intact.
        with tempfile.TemporaryDirectory(prefix="btcq-image-") as tmp:
            output = Path(tmp) / "images.tar"
            with tarfile.open(archive, "r:") as src, tarfile.open(output, "x") as dst:
                seen = set()
                for item in src:
                    name = item.name.rstrip("/")
                    require(
                        name not in seen
                        and (item.isfile() or item.isdir())
                        and re.fullmatch(
                            r"blobs(?:/sha256(?:/[a-f0-9]{64})?)?|index.json|manifest.json|oci-layout",
                            name,
                        ),
                        "不支持的镜像格式",
                    )
                    seen.add(name)
                    content = src.extractfile(item) if item.isfile() else None
                    if name in ("index.json", "manifest.json"):
                        index = json.load(content)
                        if name == "manifest.json":
                            refs = [entry["RepoTags"][0] for entry in index]
                            require(len(refs) == 2 and set(refs) == set(tags), "镜像标签不匹配")
                            for entry, ref in zip(index, refs):
                                entry["RepoTags"] = [tags[ref]]
                        else:
                            by_id = {server["id"]: server["image"], db["id"]: pg_tag}
                            entries = index["manifests"]
                            require(
                                len(entries) == 2 and {e["digest"] for e in entries} == set(by_id),
                                "镜像摘要不匹配",
                            )
                            for entry in entries:
                                ref = by_id[entry["digest"]]
                                entry["annotations"] = {
                                    "io.containerd.image.name": "docker.io/library/" + ref,
                                    "org.opencontainers.image.ref.name": ref.split(":")[1],
                                }
                        raw = json.dumps(index).encode()
                        item.size = len(raw)
                        content = io.BytesIO(raw)
                    dst.addfile(item, content)
                require({"manifest.json", "index.json"} <= seen, "缺少镜像清单")
            docker("load", "-i", str(output))
    for image in (server, db):
        require(
            docker("image", "inspect", "--format", "{{.Id}}", tags[image["image"]]) == image["id"],
            "导入镜像校验失败",
        )
    return pg_tag


def parse_config(raw):
    values = {}
    for line in raw.splitlines():
        if line and not line.startswith("#"):
            key, sep, value = line.partition("=")
            require(sep and key not in values and key.strip() == key, "实例配置无效")
            values[key] = value
    return values


def updated_config(raw, plan):
    replacements = {
        "BTCQ_SERVER_IMAGE": plan["new"]["server"]["image"],
        "BTCQ_PG_IMAGE": "btcq-postgres:" + plan["new"]["database"]["id"].split(":")[1],
        "POSTGRES_DB": "btcq_" + plan["ticket"],
    }
    cfg = parse_config(raw)
    require(
        replacements.keys() <= cfg.keys() and not cfg.get("DATABASE_URL"), "请先检查实例数据库配置"
    )
    return "".join(
        line.split("=", 1)[0] + "=" + replacements[line.split("=", 1)[0]] + "\n"
        if line.partition("=")[0] in replacements
        else line
        for line in raw.splitlines(keepends=True)
    )


def replace_file(path, data):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        f.write(data.encode())
        f.flush()
        os.fsync(f.fileno())
    os.replace(f.name, path)


def validate_instance(cfg, record, manifest):
    for key in ("BTCQ_INSTANCE_ID", "BTCQ_PROJECT", "BTCQ_API_PORT"):
        require(cfg[key] == record[key], "安装记录与服务实例不一致")
    require(re.fullmatch(r"[a-z0-9][a-z0-9_-]*", cfg["BTCQ_PROJECT"]), "项目名无效")
    require(cfg["BTCQ_SERVER_IMAGE"] == manifest["server"]["image"], "后端版本与安装记录不一致")
    require(
        all(
            re.fullmatch(r"[a-z_][a-z_0-9]{0,62}", cfg[k]) for k in ("POSTGRES_USER", "POSTGRES_DB")
        ),
        "不支持此数据库名称",
    )
    for role, key in (("server", "BTCQ_SERVER_IMAGE"), ("database", "BTCQ_PG_IMAGE")):
        require(
            docker("image", "inspect", "--format", "{{.Id}}", cfg[key]) == manifest[role]["id"],
            "原镜像与安装记录不一致",
        )


def container(cfg, service):
    project = cfg["BTCQ_PROJECT"]
    name = project + "-" + service + "-1"
    info = json.loads(docker("inspect", "--type", "container", name))[0]
    labels = info["Config"]["Labels"]
    require(
        labels.get("com.docker.compose.project") == project
        and labels.get("com.docker.compose.service") == service
        and info["State"]["Running"],
        "容器身份或运行状态异常",
    )
    env = dict(e.split("=", 1) for e in info["Config"]["Env"] if "=" in e)
    if service == "server":
        require(
            env.get("BTCQ_INSTANCE_ID") == cfg["BTCQ_INSTANCE_ID"]
            and info["Config"]["Image"] == cfg["BTCQ_SERVER_IMAGE"]
            and any(
                m["Destination"] == "/data/paper" and m["Source"] == cfg["BTCQ_PAPER_DIR"]
                for m in info["Mounts"]
            ),
            "行情服务身份或账本目录不一致",
        )
    else:
        require(
            env.get("POSTGRES_DB") == cfg["POSTGRES_DB"]
            and env.get("POSTGRES_USER") == cfg["POSTGRES_USER"]
            and any(
                m.get("Name") == project + "_pgdata"
                and m["Destination"] == "/var/lib/postgresql/data"
                for m in info["Mounts"]
            ),
            "数据库身份或数据卷不一致",
        )
    return info["Id"]


def backend(action, plan):
    record = plan["record"]
    ticket = plan["ticket"]
    require(re.fullmatch(r"[a-f0-9]{32}", ticket), "升级标识无效")
    config = (
        Path(
            plan["config"]
            or Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "btcquant"
        )
        / "stack.env"
    )
    require(config.is_absolute() and config.is_file() and not config.is_symlink(), "实例配置不可用")
    backup = config.with_name("stack.env.before-" + ticket)
    current = config.read_text(encoding="utf-8")
    old = backup.read_text(encoding="utf-8") if backup.exists() else current
    cfg = parse_config(old)
    validate_instance(cfg, record, plan["old"])
    new = updated_config(old, plan)
    require(current in (old, new), "配置已被其他程序更改，请先核对")
    require(
        Path(cfg["BTCQ_PAPER_DIR"]).resolve() == Path(plan["paper"]).resolve(),
        "账本目录与安装记录不一致",
    )
    if action == "check":
        require(current == old and not backup.exists(), "已存在升级备份")
        container(cfg, "server")
        container(cfg, "postgres")
        import_images(Path(plan["stage"]) / "images.tar", plan["new"])
    elif action == "switch":
        require(current == old and not backup.exists(), "重复升级")
        server = container(cfg, "server")
        pg = container(cfg, "postgres")
        # Publish the rollback file only once its contents are safely written.
        replace_file(backup, old)
        docker("stop", "--time", "90", server)
        require(
            docker("inspect", "--format", "{{.State.ExitCode}}", server) == "0", "原服务未正常停止"
        )
        # No other connection may hold the source database. PostgreSQL enforces
        # this and fails the clone instead of yielding a partial snapshot.
        db = cfg["POSTGRES_DB"]
        clone = parse_config(new)["POSTGRES_DB"]
        run(
            "docker",
            "exec",
            pg,
            "psql",
            "-X",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            cfg["POSTGRES_USER"],
            "-d",
            "postgres",
            "-c",
            f'CREATE DATABASE "{clone}" TEMPLATE "{db}"',
            timeout=3600,
        )
        require(config.read_text(encoding="utf-8") == old, "实例配置已被修改")
        replace_file(config, new)
    elif action == "revert":
        if not backup.exists():
            return
        if current == new:
            # The new server may not exist if Compose failed during creation.
            ids = docker(
                "ps",
                "-q",
                "--filter",
                "label=com.docker.compose.project=" + cfg["BTCQ_PROJECT"],
                "--filter",
                "label=com.docker.compose.service=server",
            )
            if ids:
                info = json.loads(docker("inspect", "--type", "container", ids))[0]
                if info["Config"]["Image"] == plan["new"]["server"]["image"]:
                    docker("stop", "--time", "90", container(parse_config(new), "server"))
                else:
                    container(cfg, "server")
            replace_file(config, old)
    elif action == "start":
        root = Path(plan["app"])
        manifest = json.loads((root / "manifest.json").read_bytes())
        require(manifest == plan["new" if current == new else "old"], "程序和服务版本不一致")
        env = dict(os.environ, BTCQ_CONFIG_DIR=str(config.parent))
        run("bash", str(root / "deploy/btcq"), "start", env=env, cwd=root)
    else:
        raise ValueError("未知升级操作")


if __name__ == "__main__":
    try:
        backend(sys.argv[1], json.load(sys.stdin))
    except Exception as error:  # noqa: BLE001 - sanitize all subprocess failures
        # Never forward Docker output, environment, command lines or credentials.
        print(
            str(error)
            if type(error) is ValueError
            else "后端操作失败，请检查 WSL、Docker 和数据库空间"
        )
        sys.exit(1)
