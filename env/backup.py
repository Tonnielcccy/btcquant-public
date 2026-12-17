"""BTCq 文件与 PostgreSQL 备份。恢复只接受新目录和新数据库。"""

from __future__ import annotations

import argparse
import datetime
import uuid
import hashlib
import json
import os
import re
import stat
import subprocess
import tempfile
import zipfile
from contextlib import nullcontext
from pathlib import Path, PureWindowsPath

ROOTS = (
    "strategies",
    "backtests",
    "notebooks",
    "paper",
    "research",
    "settings",
    "logs/simulations",
)
DUMP = "market.dump"
INDEX = "manifest.json"


def transfer(source, target=None):
    digest = hashlib.sha256()
    while block := source.read(1024 * 1024):
        digest.update(block)
        if target is not None:
            target.write(block)
    return digest.hexdigest()


def safe_name(name):
    parts = name.split("/")
    if name == DUMP:
        return
    if not any(name.startswith("data/" + root + "/") for root in ROOTS):
        raise ValueError(f"不属于备份范围的文件 {name}")
    if any(
        p in ("", ".", "..")
        or p.endswith((" ", "."))
        or ":" in p
        or "\\" in p
        or PureWindowsPath(p).is_reserved()
        for p in parts
    ):
        raise ValueError(f"非法备份路径 {name}")


def check(archive, stage=None):
    with zipfile.ZipFile(archive) as z:
        index = json.loads(z.read(INDEX))
        names = z.namelist()
        if index.get("version") != 1 or not isinstance(index.get("files"), dict):
            raise ValueError("备份清单不完整或版本不受支持")
        if len({name.casefold() for name in names}) != len(names) or set(names) != set(
            index["files"]
        ) | {INDEX}:
            raise ValueError("备份文件列表不一致或有重名文件")
        if INDEX in index["files"] or (DUMP in index["files"]) != index.get("database"):
            raise ValueError("数据库备份标记与文件清单不一致")
        for name, expected in index["files"].items():
            safe_name(name)
            if stage is not None:
                path = stage / name
                path.parent.mkdir(exist_ok=True, parents=True)
            with (
                z.open(name) as source,
                path.open("xb") if stage is not None else nullcontext() as target,
            ):
                if transfer(source, target) != expected:
                    raise ValueError(f"文件校验失败 {name}")
    return index


def data_path(root, name, paper):
    if paper and name.startswith("data/paper/"):
        return paper / name.removeprefix("data/paper/")
    return root / name.removeprefix("data/")


def sources(root, paper=None):
    paths = {}
    for label in ROOTS:
        folder = paper if label == 'paper' and paper else root / label
        for parent in (folder, *folder.parents):
            if parent == root:
                break
            if parent.is_symlink() or (
                parent.exists()
                and getattr(parent.lstat(), "st_file_attributes", 0) & 0x400
            ):
                raise ValueError(f"不跟随数据目录链接 {parent}")
        if not folder.exists():
            continue
        if not folder.is_dir():
            raise ValueError(f"数据目录无效 {folder}")

        def fail(error):
            raise error

        for current, dirs, files in os.walk(folder, onerror=fail):
            for component in dirs + files:
                path = Path(current) / component
                meta = path.lstat()
                if (
                    stat.S_ISLNK(meta.st_mode)
                    or getattr(meta, "st_file_attributes", 0) & 0x400
                ):
                    raise ValueError(f"不跟随数据目录链接 {path}")
                if stat.S_ISDIR(meta.st_mode):
                    continue
                if not stat.S_ISREG(meta.st_mode):
                    raise ValueError(f"不能备份特殊文件 {path}")
                name = "data/" + label + "/" + path.relative_to(folder).as_posix()
                safe_name(name)
                paths[name] = (meta.st_size, meta.st_mtime_ns)
    return paths


def container_id(args):
    """按 Container/Compose 项目定位数据库容器。

    容器化实例不带全局固定容器名（同名会互相覆盖），所以按 Compose 项目的标签发现；
    项目里必须恰好有一个 postgres 服务容器，多于一个宁可报错也不猜。
    """
    if args.container:
        return args.container
    project = getattr(args, "project", None)
    if not project:
        return None
    prefix = ["wsl.exe", "-d", args.distro, "-u", getattr(args, "wsl_user", "root"), "--exec"] if args.distro else []
    result = subprocess.run(
        [
            *prefix,
            "docker",
            "ps",
            "-q",
            "--filter",
            f"label=com.docker.compose.project={project}",
            "--filter",
            "label=com.docker.compose.service=postgres",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    ids = result.stdout.split()
    if len(ids) != 1:
        raise RuntimeError(
            f"Compose 项目 {project} 中应当恰好有一个 postgres 容器，实际 {len(ids)} 个"
        )
    return ids[0]


def pg(args, *command, stdin=None, stdout=None):
    prefix = (
        ["wsl.exe", "-d", args.distro, "-u", getattr(args, "wsl_user", "root"), "--exec"] if args.distro else []
    )
    container = container_id(args)
    if not container:
        raise RuntimeError("请用 --container 或 --project 指定数据库容器")
    prefix += ["docker", "exec", "-i", container]
    return subprocess.run(
        [*prefix, command[0], "-U", args.db_user, *command[1:]],
        check=True,
        stdin=stdin or subprocess.DEVNULL,
        stdout=stdout,
    )


def create(args):
    if getattr(args, "deploy_entry", None):
        cmd = ["wsl.exe", "-d", args.distro, "-u", args.wsl_user, "--exec"]
        if args.config_env:
            cmd.extend(["env", args.config_env])
        subprocess.run([*cmd, "bash", args.deploy_entry, "backup-source"], check=True)
    root = args.data.resolve(strict=True)
    archive = args.archive.resolve()
    paper = getattr(args, "paper", None)
    if paper and not paper.is_dir():
        raise ValueError("找不到实例实际账本目录")
    if (archive.is_relative_to(root) and not archive.is_relative_to(root / "backups")
            or (paper and archive.is_relative_to(paper.resolve())) or archive.exists()):
        raise ValueError("请选择新的备份文件，并避开数据源目录")
    archive.parent.mkdir(parents=True, exist_ok=True)
    before = sources(root, paper)
    with tempfile.TemporaryDirectory(dir=archive.parent) as temporary:
        stage = Path(temporary)
        files = {}
        bundle = stage / "backup.zip"
        with zipfile.ZipFile(
            bundle, "x", compression=zipfile.ZIP_DEFLATED, compresslevel=3
        ) as z:
            if not args.files_only:
                with (stage / DUMP).open("w+b") as dump:
                    pg(
                        args,
                        "pg_dump",
                        "-Fc",
                        "--no-owner",
                        "--no-acl",
                        "-d",
                        args.database,
                        stdout=dump,
                    )
                    dump.seek(0)
                    pg(
                        args,
                        "pg_restore",
                        "--list",
                        stdin=dump,
                        stdout=subprocess.DEVNULL,
                    )
                    dump.seek(0)
                    with z.open(DUMP, "w", force_zip64=True) as dst:
                        files[DUMP] = transfer(dump, dst)
            for name in sorted(before):
                path = data_path(root, name, paper)
                with path.open("rb") as src, z.open(name, "w", force_zip64=True) as dst:
                    files[name] = transfer(src, dst)
            z.writestr(
                INDEX,
                json.dumps(
                    {"version": 1, "database": not args.files_only, "files": files,
                     "source": {"project": getattr(args, "project", None), "instance": getattr(args, "instance", None),
                                "database": getattr(args, "database", None), "user": getattr(args, "db_user", None),
                                "paper": str(paper or root / "paper")}},
                    ensure_ascii=False,
                ),
            )
        if sources(root, paper) != before:
            raise RuntimeError("备份期间文件有变化，请停止写入后重试")
        index = check(bundle)
        # 在同一文件系统发布已校验的文件，已有同名备份不会被覆盖。
        if os.name == "nt":
            bundle.rename(archive)
        else:
            os.link(bundle, archive)
    return index


def restore(args):
    target = args.data.resolve()
    if target.exists() or args.data.is_symlink():
        raise ValueError("恢复目录已存在，请指定新目录")
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target.parent) as temporary:
        stage = Path(temporary)
        index = check(args.archive, stage)
        if not index["database"] and not args.files_only:
            raise ValueError("此包不含数据库，请显式使用 --files-only")
        if not args.files_only:
            if not re.fullmatch(r"[a-zA-Z_][a-zA-Z_0-9]{0,62}", args.database):
                raise ValueError("请指定新数据库名，使用字母、数字和下划线")
            with (stage / DUMP).open("rb") as dump:
                pg(args, "pg_restore", "--list", stdin=dump, stdout=subprocess.DEVNULL)
                dump.seek(0)
                if getattr(args, "replace_empty", False):
                    if not args.project:
                        raise ValueError("仅部署模式允许显式恢复到空库")
                    result = pg(args, "psql", "-X", "-qAt", "-d", args.database,
                                "-c", "SELECT count(*) FROM pg_tables WHERE schemaname "
                                "NOT IN ('pg_catalog','information_schema')", stdout=subprocess.PIPE)
                    if result.stdout.strip() != b"0":
                        raise ValueError("目标数据库非空，拒绝覆盖")
                else:
                    pg(args, "createdb", "--maintenance-db=postgres", "-T", "template0", args.database)
                pg(
                    args,
                    "pg_restore",
                    "--exit-on-error",
                    "--single-transaction",
                    "--no-owner",
                    "--no-acl",
                    "-d",
                    args.database,
                    stdin=dump,
                )
        data = stage / "data"
        data.mkdir(exist_ok=True)
        for label in (*ROOTS, "cache", "logs/system"):
            (data / label).mkdir(parents=True, exist_ok=True)
        (data / ".legacy-migration-complete").write_bytes(b"v1")
        if target.exists():
            raise FileExistsError(target)
        data.rename(target)
    return index


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("backup", "verify", "restore"))
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--data", type=Path)
    parser.add_argument("--files-only", action="store_true")
    parser.add_argument("--distro")
    parser.add_argument("--container")
    parser.add_argument("--directory", action="store_true")
    parser.add_argument("--deploy-entry")
    parser.add_argument("--config-env")
    parser.add_argument("--wsl-user", default="root")
    parser.add_argument("--replace-empty", action="store_true")
    parser.add_argument("--paper", type=Path)
    parser.add_argument("--instance")
    parser.add_argument("--project", help="按 Compose 项目发现 postgres 容器")
    parser.add_argument("--db-user", default="btcquant")
    parser.add_argument("--database")
    args = parser.parse_args()
    marker = None
    if args.directory:
        if (args.action == "restore" or not args.instance or not args.project or
                not re.fullmatch(r"[A-Za-z0-9_-]+", args.project + args.instance)):
            parser.error("目录备份必须指定有效的项目和实例")
        prefix = f"{args.project}-{args.instance}"
        marker = args.archive / (prefix + ".latest")
        if args.action == "backup":
            args.archive.mkdir(exist_ok=True, parents=True)
            stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
            name = f"{prefix}-{stamp}-{uuid.uuid4().hex[:10]}.zip"
            marker.write_text("incomplete\n", encoding="ascii")
        else:
            name = marker.read_text(encoding="ascii").strip()
            if Path(name).name != name or not name.startswith(prefix + "-") or not name.endswith(".zip"):
                raise ValueError("最近一次备份未完成，请检查备份记录")
        args.archive = args.archive / name
    if args.action == "verify":
        index = check(args.archive)
        source = index.get("source", {})
        if args.instance and (source.get("project"), source.get("instance"),
                              source.get("database"), source.get("user")) != (
                args.project, args.instance, args.database, args.db_user):
            raise ValueError("备份不属于当前项目、实例或数据库")
    else:
        if not args.data or (not args.files_only and not args.database):
            parser.error("请指定数据目录和数据库，或选择 --files-only")
        index = create(args) if args.action == "backup" else restore(args)
        if marker:
            ready = marker.with_suffix(".ready-" + uuid.uuid4().hex)
            ready.write_text(args.archive.name + "\n", encoding="ascii")
            ready.replace(marker)
    print(
        json.dumps(
            {
                "action": args.action,
                "archive": str(args.archive),
                "files": len(index["files"]) - int(index["database"]),
                "database": index["database"] and not args.files_only,
                "verified": True,
            }
        )
    )


if __name__ == "__main__":
    main()
