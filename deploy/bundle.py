"""Linux 实例备份。只由 btcq 调用，配置由入口解析，禁止打印连接串。"""
import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
from datetime import datetime, timezone
from pathlib import Path

env = os.environ
project = env["BTCQ_PROJECT"]
instance = env["BTCQ_INSTANCE_ID"]
database = env["POSTGRES_DB"]
user = env["POSTGRES_USER"]
paper = Path(env["BTCQ_PAPER_DIR"])


def require(condition, message):
    if not condition:
        raise ValueError(message)


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True).strip()


def check_images(root):
    manifest = json.loads((root / "manifest.json").read_text(encoding="utf-8"))
    require(manifest["version"] == (root / "VERSION").read_text().strip(),
            "VERSION 与 manifest.json 不一致")
    for role, ref in (("server", env["BTCQ_SERVER_IMAGE"]), ("database", env["BTCQ_PG_IMAGE"])):
        expected = manifest[role]["id"]
        actual = docker("image", "inspect", "--format", "{{.Id}}", ref)
        require(actual == expected, f"镜像 ID 不一致 {ref}，请核对发行包和本地镜像")
    print("已核对发行包版本和两个镜像 ID")


def container(service, *, optional=False, include_stopped=False):
    ids = docker("ps", "-aq" if include_stopped else "-q", "--filter", "label=com.docker.compose.project=" + project,
                 "--filter", "label=com.docker.compose.service=" + service).split()
    if not ids and optional:
        return None
    require(len(ids) == 1, f"{project} 无法确定唯一的 {service} 容器")
    return ids[0]


def pg(cid, cmd, *args, stdin=None, stdout=None):
    return subprocess.run(["docker", "exec", "-i", cid, cmd, "-U", user, *args],
                          check=True, stdin=stdin or subprocess.DEVNULL, stdout=stdout)


def query(cid, db, sql):
    return pg(cid, "psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1", "-d", db,
              "-c", sql, stdout=subprocess.PIPE).stdout.decode().strip()


def source():
    cid = container("postgres")
    # 停止写入后再备份时，已停的服务仍是核对实例、连接库和实际挂载的依据。
    server = container("server", optional=True, include_stopped=True)
    if server:
        state = json.loads(docker("inspect", server))[0]
        conf = dict(item.split("=", 1) for item in state["Config"]["Env"] if "=" in item)
        mounts = [m["Source"] for m in state["Mounts"] if m["Destination"] == "/data/paper"]
        require(conf.get("DATABASE_URL") == env["DATABASE_URL"]
                and conf.get("BTCQ_INSTANCE_ID") == instance,
                "实际后端的连接库或实例与配置不一致，拒绝备份")
        require(len(mounts) == 1 and Path(mounts[0]).samefile(paper),
                "实际账本挂载与配置不一致，拒绝备份")
    require(query(cid, database, "SELECT current_database() || '|' || current_user")
            == f"{database}|{user}", "数据库身份不匹配")
    print(f"备份源 {project} / {user}@{database} / {paper}")
    return cid


def sha(path):
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for b in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(b)
    return digest.hexdigest()


def suffix(path, extra):
    return path.with_name(path.name + extra)


def sidecar(path):
    value = sha(path)
    suffix(path, ".sha256").write_text(value + "  " + path.name + "\n")
    return value


def check_hash(path, expected=None):
    digest = sha(path)
    # 核对用户指定文件的实际摘要，不能只校验 sidecar 里可能指向另一文件的路径。
    info = suffix(path, ".sha256").read_text().split(maxsplit=1)
    require(info and info[0] == digest and (expected is None or digest == expected),
            f"校验和不符 {path}")
    return digest


def verify(path, *, for_restore=False, allow_legacy=False):
    mp = suffix(path, ".manifest.json")
    ledger = suffix(path, ".files.tar.gz")
    if not mp.is_file():
        require(for_restore and not ledger.exists(), "备份缺失清单，无法证明完整性")
        if not allow_legacy or suffix(path, ".sha256").exists():
            check_hash(path)
        return None
    m = json.loads(mp.read_text())
    require(isinstance(m.get("files_included"), bool) and m.get("dump_sha256"),
            "备份清单字段不完整")
    if not for_restore:
        require((m["project"], m["instance"], m["database"], m["db_user"]) ==
                (project, instance, database, user), "备份不属于当前项目、实例或数据库")
    check_hash(path, m["dump_sha256"])
    require(m["files_included"] == ledger.is_file(), "账本归档缺失或不在清单中")
    if m["files_included"]:
        require(m.get("files_sha256") or m.get("version") == 1, "缺少账本摘要")
        check_hash(ledger, m.get("files_sha256"))
        with tarfile.open(ledger, "r:gz") as t:
            require(all(x.isfile() or x.isdir() for x in t), "账本包含链接或特殊文件")
    print(f"校验通过 {path.name}，数据库 {m['database']}，含账本 {m['files_included']}")
    return ledger if m["files_included"] else None


def snapshot():
    require(paper.is_dir() and not paper.is_symlink(), "账本目录不存在或为链接")
    result = {}
    def fail(error):
        raise error
    for base, dirs, files in os.walk(paper, onerror=fail):
        for name in dirs + files:
            p = Path(base, name)
            require(not p.is_symlink() and (p.is_dir() or p.is_file()), "不跟随账本链接或特殊文件")
            st = p.stat()
            result[p] = (st.st_size, st.st_mtime_ns)
    return result


def backup(args):
    out = args.out.resolve()
    if args.verify:
        if args.file:
            path = args.file.resolve()
        else:
            # 不退回旧备份掩盖最近一次失败。
            last = (out / (project + ".latest")).read_text().strip()
            require(last.endswith(".dump") and Path(last).name == last, "最近一次备份未完成")
            path = out / last
        verify(path)
        return
    require(not args.file, "--file 仅用于校验")
    require(not out.is_relative_to(paper.resolve()), "备份不能写入账本目录")
    out.mkdir(parents=True, exist_ok=True)
    import fcntl
    with (out / (project + ".lock")).open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        marker = out / (project + ".latest")
        marker.write_text("incomplete\n")
        cid = source()
        stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
        with tempfile.TemporaryDirectory(dir=out) as tmp:
            dump = Path(tmp, f"{project}-{stamp}.dump")
            before = snapshot() if args.with_files else None
            with dump.open("xb") as f:
                pg(cid, "pg_dump", "-Fc", "--no-owner", "--no-acl", "-d", database, stdout=f)
            with dump.open("rb") as f:
                pg(cid, "pg_restore", "--list", stdin=f, stdout=subprocess.DEVNULL)
            m = dict(version=2, project=project, instance=instance, database=database, db_user=user,
                     server_image=env["BTCQ_SERVER_IMAGE"], paper_dir=str(paper),
                     files_included=args.with_files, dump_sha256=sidecar(dump))
            if args.with_files:
                ledger = suffix(dump, ".files.tar.gz")
                with tarfile.open(ledger, "x:gz", dereference=True) as t:
                    t.add(paper, arcname="paper", recursive=False)
                    for p in sorted(before):
                        t.add(p, arcname=Path("paper") / p.relative_to(paper), recursive=False)
                require(before == snapshot(), "备份期间账本发生变化，请先停写")
                m["files_sha256"] = sidecar(ledger)
            suffix(dump, ".manifest.json").write_text(json.dumps(m, ensure_ascii=False, indent=2))
            verify(dump)
            for member in sorted(Path(tmp).iterdir(), key=lambda p: p == dump):
                require(not (out / member.name).exists(), "文件已存在")
                member.rename(out / member.name)
            ready = Path(tmp, "latest")
            ready.write_text(dump.name + "\n")
            ready.replace(marker)
            print(f"备份已完成 {out / dump.name}（未加密）")


def restore(args):
    db = args.database
    require(re.fullmatch(r"[a-zA-Z_][a-zA-Z0-9_]{0,62}", db), "目标库名无效")
    ledger = verify(args.file, for_restore=True, allow_legacy=args.allow_unverified)
    target = args.paper_dir
    require(not (target and args.db_only), "不能同时指定 --paper-dir 和 --db-only")
    require(not target or ledger, "此备份不含账本")
    require(not ledger or target or args.db_only, "含账本，请指定新的 --paper-dir 或明确 --db-only")
    if target:
        require(not target.is_symlink() and not target.exists(), "账本恢复只接受新目录")
        target.parent.mkdir(exist_ok=True, parents=True)
    cid = container("postgres")
    with tempfile.TemporaryDirectory(dir=target.parent if target else None) as tmp:
        if target:
            with tarfile.open(ledger, "r:gz") as t:
                for member in t:
                    parts = Path(member.name).parts
                    require(parts and not Path(member.name).is_absolute() and ".." not in parts,
                            "账本路径无效")
                    dest = Path(tmp, *parts[1:])
                    if member.isdir():
                        dest.mkdir(parents=True, exist_ok=True)
                    else:
                        require(member.isfile() and len(parts) > 1, "拒绝特殊文件")
                        dest.parent.mkdir(parents=True, exist_ok=True)
                        with t.extractfile(member) as src, dest.open("xb") as dst:
                            import shutil
                            shutil.copyfileobj(src, dst)
        with args.file.open("rb") as dump:
            pg(cid, "pg_restore", "--list", stdin=dump, stdout=subprocess.DEVNULL)
            dump.seek(0)
            if query(cid, "postgres", f"SELECT 1 FROM pg_database WHERE datname='{db}'"):
                require(args.replace_empty, "目标库已存在，拒绝覆盖")
                require(not container("server", optional=True), "写入空库前请停止 server")
                count = query(cid, db, "SELECT count(*) FROM pg_class c JOIN pg_namespace n "
                              "ON n.oid=c.relnamespace WHERE c.relkind IN ('r','p') AND "
                              "n.nspname NOT IN ('pg_catalog','information_schema')")
                require(count == "0", "目标库非空，拒绝覆盖")
            else:
                pg(cid, "createdb", "--maintenance-db=postgres", "-T", "template0", db)
            pg(cid, "pg_restore", "--exit-on-error", "--single-transaction",
               "--no-owner", "--no-acl", "-d", db, stdin=dump)
        if target:
            Path(tmp).rename(target)
    print(f"已恢复到 {db}，未自动切换运行实例")


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("images").add_argument("root", type=Path)
    sub.add_parser("source")
    b = sub.add_parser("backup")
    b.add_argument("--out", type=Path, required=True)
    b.add_argument("--file", type=Path)
    b.add_argument("--with-files", action="store_true")
    b.add_argument("--verify", action="store_true")
    r = sub.add_parser("restore")
    r.add_argument("--file", type=Path, required=True)
    r.add_argument("--database", required=True)
    r.add_argument("--paper-dir", type=Path)
    r.add_argument("--db-only", action="store_true")
    r.add_argument("--replace-empty", action="store_true")
    r.add_argument("--allow-unverified", action="store_true")
    args = parser.parse_args()
    if args.action == "images":
        check_images(args.root)
    elif args.action == "source":
        source()
    elif args.action == "restore":
        restore(args)
    else:
        backup(args)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, tarfile.TarError, subprocess.CalledProcessError) as exc:
        sys.exit(f"操作失败：{exc}")
