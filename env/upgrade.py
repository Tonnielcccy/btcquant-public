"""Transactional updater for an installed BTCQuant Windows package (Python 3.12)."""

import ctypes
import hashlib
import http.client
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import threading
import time
import urllib.parse
import urllib.request
import uuid
from pathlib import Path, PureWindowsPath

PROJECT = "Tonnielcccy/btcquant-public"
REQUIRED = {
    "BTCQuant.exe",
    "VERSION",
    "manifest.json",
    "install.ps1",
    "deploy/btcq",
    "deploy/compose.yaml",
    "env/upgrade.py",
    "env/upgrade_backend.py",
    "images.tar",
    "runtime/python312/python.exe",
    "env/quant.ps1",
    "python/btcquant/__init__.py",
}
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)


class UpgradeError(Exception):
    pass


def require(value, message):
    if not value:
        raise UpgradeError(message)


def version(s):
    n = r"(0|[1-9][0-9]*)"
    m = re.fullmatch(rf"{n}\.{n}\.{n}(?:-rc{n})?", s)
    require(m, "无法识别版本号")
    major, minor, patch, rc = m.groups()
    return int(major), int(minor), int(patch), rc is None, int(rc or 0)


def asset_info(release, current, target):
    old, new = version(current), version(target)
    require(
        new > old and release["tag_name"] == "v" + target and release["draft"] is False,
        "版本已变化，请重新检查更新",
    )
    require(
        not old[3] or (new[3] and release["prerelease"] is False), "正式版不能自动升级到预发行版"
    )
    name = f"BTCQuant-windows-{target}.tar"
    assets = [a for a in release["assets"] if a["name"] == name and a["state"] == "uploaded"]
    require(len(assets) == 1, "该版本暂无 Windows 完整包")
    asset = assets[0]
    digest = asset.get("digest") or ""
    require(re.fullmatch(r"sha256:[a-f0-9]{64}", digest), "缺少 GitHub 校验信息")
    require(0 < asset["size"] <= 8 * 1024**3, "升级包大小异常")
    return name, asset["size"], digest[7:]


class ReleaseRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        u = urllib.parse.urlsplit(newurl)
        require(
            u.scheme == "https"
            and u.netloc
            in {
                "github.com",
                "release-assets.githubusercontent.com",
                "objects.githubusercontent.com",
            },
            "下载地址不可信",
        )
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def stream(source, output=None, size=None):
    sha = hashlib.sha256()
    total, previous = 0, -1
    for chunk in iter(lambda: source.read(1024 * 1024), b""):
        total += len(chunk)
        if size is not None:
            require(total <= size, "下载大小异常")
            percent = 100 * total // size
            if percent != previous:
                print(percent, flush=True)
                previous = percent
        if output:
            output.write(chunk)
        sha.update(chunk)
    require(size is None or total == size, "下载中断，请重试")
    return sha.hexdigest()


def download(archive, current, target, local=None):
    version(target)
    client = urllib.request.build_opener(ReleaseRedirect())
    client.addheaders = [("User-Agent", "BTCQuant-Desktop")]
    with client.open(
        f"https://api.github.com/repos/{PROJECT}/releases/tags/v{target}", timeout=25
    ) as response:
        name, size, digest = asset_info(json.loads(response.read(4 * 1024**2)), current, target)
    require(shutil.disk_usage(archive.parent).free > 2 * size + 256 * 1024**2, "程序盘空间不足")
    url = f"https://github.com/{PROJECT}/releases/download/v{target}/{name}"
    with (
        local.open("rb") if local else client.open(url, timeout=60) as response,
        archive.open("xb") as dest,
    ):
        require(stream(response, dest, size) == digest, "升级包校验失败，已取消")


def unpack(archive, stage, target):
    """Release archives contain regular files only. Never use extractall."""
    stage.mkdir()
    hashes, seen = {}, set()
    with tarfile.open(archive, "r:") as src:
        for entry in src:
            name = entry.name
            parts = name.split("/")
            require(
                entry.isfile()
                and not entry.sparse
                and not PureWindowsPath(name).is_reserved()
                and all(
                    s not in ("", ".", "..")
                    and not s.endswith((" ", "."))
                    and not re.search(r'[\\:*?"<>|\x00-\x1f]', s)
                    for s in parts
                )
                and name.casefold() not in seen
                and name.casefold() != "env/installation.json",
                "升级包包含不安全路径或重复文件",
            )
            seen.add(name.casefold())
            path = stage.joinpath(*parts)
            path.parent.mkdir(parents=True, exist_ok=True)
            with src.extractfile(entry) as content, path.open("xb") as out:
                hashes[name] = stream(content, out)
    require(REQUIRED <= hashes.keys() and "SHA256SUMS" in hashes, "升级包不完整")
    sums = hashes.pop("SHA256SUMS")
    lines = (stage / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
    require(sorted(lines) == sorted(f"{h}  {n}" for n, h in hashes.items()), "升级包文件清单不一致")
    manifest = read_json(stage / "manifest.json")
    require(
        (stage / "VERSION").read_text().strip() == manifest["version"] == target
        and manifest["server"]["image"] == "btcq-server:" + target
        and hashes["images.tar"] == manifest["images_tar_sha256"],
        "升级包版本或镜像不一致",
    )
    return manifest, sums


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def check_path(path):
    info = path.lstat()
    require(
        not stat.S_ISLNK(info.st_mode) and not getattr(info, "st_file_attributes", 0) & 0x400,
        "请先检查目录中的链接或联接点",
    )


def inventory(folder):
    check_path(folder)
    for path in folder.rglob("*"):
        check_path(path)
        if path.is_file():
            yield path


def digest(path):
    with path.open("rb") as src:
        return stream(src)


def verify_stage(stage, expected):
    path = stage / "SHA256SUMS"
    require(digest(path) == expected, "升级清单已变化")
    files = {p.relative_to(stage).as_posix() for p in inventory(stage)}
    files.remove("SHA256SUMS")
    for line in path.read_text(encoding="utf-8").splitlines():
        h, name = line.split("  ", 1)
        require(name in files and digest(stage / name) == h, "升级文件已变化")
        files.remove(name)
    require(not files, "升级目录出现额外文件")


def helper_runtime(runtime, work):
    # Nothing running during the swap may hold a DLL or cwd inside the application.
    dest = work / "helper"
    dest.mkdir()
    for name in (
        "python.exe",
        "python312.dll",
        "python3.dll",
        "vcruntime140.dll",
        "vcruntime140_1.dll",
    ):
        shutil.copy2(runtime / name, dest / name)
    for folder in ("DLLs", "Lib"):
        shutil.copytree(
            runtime / folder,
            dest / folder,
            ignore=shutil.ignore_patterns("site-packages", "__pycache__", "test", "tests"),
        )
    for script in ("upgrade.py", "upgrade_backend.py"):
        shutil.copy2(Path(__file__).with_name(script), work / script)
    (work / "recover.cmd").write_text(
        '@echo off\ncd /d "%~dp0"\n"helper\\python.exe" -I -B -X utf8 upgrade.py recover\npause\n',
        encoding="ascii",
    )


def prepare(app, work, target, local=None):
    check_path(app)
    current = (app / "VERSION").read_text().strip()
    old = read_json(app / "manifest.json")
    record = read_json(app / "env/installation.json")
    data = Path(record["BTCQ_DATA_DIR"])
    check_path(data)
    require(
        data.is_absolute()
        and data.resolve() == data
        and app.resolve() == app
        and app.parent == work.parent
        and data.parent != data
        and app.parent != app
        and not app.is_relative_to(data)
        and not data.is_relative_to(app)
        and not data.is_relative_to(work)
        and not work.is_relative_to(data),
        "程序、数据和升级目录必须独立",
    )
    require(current == old["version"] and (app / "BTCQuant.exe").is_file(), "安装记录无效")
    archive = work / "windows.tar"
    download(archive, current, target, local)
    manifest, sums = unpack(archive, work / "stage", target)
    archive.unlink()
    require(
        manifest["database"]["major"] == old["database"]["major"], "数据库跨主版本升级需要手动迁移"
    )
    helper_runtime(app / "runtime/python312", work)
    plan = {
        "app": str(app),
        "ticket": uuid.uuid4().hex,
        "record": record,
        "old": old,
        "new": manifest,
        "sums": sums,
    }
    (work / "plan.json").write_text(json.dumps(plan), encoding="utf-8")


def linux(path):
    path = str(path)
    if not path or path.startswith("/"):
        return path
    require(re.match(r"^[A-Za-z]:[\\/]", path), "仅支持本地盘符安装")
    return "/mnt/" + path[0].lower() + "/" + path[3:].replace("\\", "/")


def backend(work, plan, action):
    record = plan["record"]
    request = dict(
        plan,
        app=linux(plan["app"]),
        stage=linux(work / "stage"),
        config=linux(record.get("BTCQ_DEPLOY_CONFIG_DIR") or ""),
        paper=linux(Path(record["BTCQ_DATA_DIR"]) / "paper"),
    )
    result = subprocess.run(
        [
            "wsl.exe",
            "-d",
            record["BTCQ_WSL_DISTRO"],
            "-u",
            record["BTCQ_WSL_USER"],
            "--exec",
            "python3",
            "-I",
            "-B",
            linux(work / "upgrade_backend.py"),
            action,
        ],
        input=json.dumps(request).encode(),
        capture_output=True,
        check=False,
        creationflags=NO_WINDOW,
    )
    if result.returncode:
        if b"\0" in result.stdout:
            raise UpgradeError("无法访问已安装的 WSL 实例，请检查运行权限")
        message = result.stdout.decode("utf-8", "replace").strip()
        raise UpgradeError(message[:140] or "无法访问已安装的 WSL 实例")


def health(record, manifest, idle=False):
    def query(endpoint):
        conn = http.client.HTTPConnection("127.0.0.1", int(record["BTCQ_API_PORT"]), timeout=12)
        try:
            conn.request("GET", "/api/" + endpoint)
            response = conn.getresponse()
            require(response.status == 200, "无法核实当前实例")
            return json.load(response)
        finally:
            conn.close()

    info = query("health")
    service = info["service"]
    require(
        info["ok"]
        and info["db"]
        and service["name"] == "btcq-server"
        and service["instance"] == record["BTCQ_INSTANCE_ID"]
        and service["version"] == manifest["version"]
        and service["api"] == manifest["server"]["api_compatibility"],
        "服务、版本或数据库状态异常",
    )
    if idle:
        require(info["live_clients"] == 0, "请关闭此实例的其他行情客户端")
        status = query("status")
        job = status["download"]
        require(not job or job["state"] not in ("running", "cancelling"), "请先停止正在下载的任务")
        require(
            not any(s["running"] for s in query("paper/sessions")), "请先停止运行中的交易或模拟任务"
        )


def snapshot(data, backup):
    files = list(inventory(data))
    require(
        shutil.disk_usage(data).free > sum(f.stat().st_size for f in files) + 64 * 1024**2,
        "数据盘备份空间不足",
    )
    shutil.copytree(data, backup, symlinks=True)
    return {p.relative_to(backup): digest(p) for p in inventory(backup)}


def verify_snapshot(data, expected):
    require(
        expected == {p.relative_to(data): digest(p) for p in inventory(data)},
        "备份不完整或数据已变化，请关闭写入任务后重试",
    )


def mark(path, text):
    with path.open("x", encoding="utf-8") as out:
        out.write(text)
        out.flush()
        os.fsync(out.fileno())


def launch(app, ticket=None):
    env = os.environ.copy()
    if ticket:
        env["BTCQ_UPGRADE_TICKET"] = ticket
    return subprocess.Popen([str(app / "BTCQuant.exe")], cwd=app, env=env, creationflags=NO_WINDOW)


def await_start(process, ready, target):
    for _ in range(300):
        require(process.poll() is None, "新版启动失败")
        if ready.is_file() and ready.read_text(encoding="utf-8") == target:
            time.sleep(2)
            require(process.poll() is None, "新版意外退出")
            return
        time.sleep(0.2)
    raise UpgradeError("新版启动超时")


class Transaction:
    def __init__(self, work, notify):
        self.work, self.notify = work, notify
        self.plan = read_json(work / "plan.json")
        self.app = Path(self.plan["app"])
        self.ticket = self.plan["ticket"]
        self.record = self.plan["record"]
        self.data = Path(self.record["BTCQ_DATA_DIR"])
        self.backup = self.data.with_name(".btcq-data-" + self.ticket)
        self.marker = self.app.with_name("." + self.app.name + ".upgrading")
        self.ready = self.marker.with_suffix(".ready")
        self.previous = work / "previous"
        self.stage = work / "stage"
        self.process = None
        require(
            work.parent == self.app.parent and re.fullmatch(r"[0-9a-f]{32}", self.ticket),
            "升级目录与实例不符",
        )

    def server(self, action):
        backend(self.work, self.plan, action)

    def check(self):
        check_path(self.app)
        require(
            read_json(self.app / "env/installation.json") == self.record
            and read_json(self.app / "manifest.json") == self.plan["old"],
            "当前安装已变化，请重新下载",
        )
        health(self.record, self.plan["old"], idle=True)
        verify_stage(self.stage, self.plan["sums"])
        self.server("check")

    def rollback(self):
        require(
            not (self.work / "committed").exists()
            and self.marker.read_text(encoding="utf-8") == self.ticket,
            "升级已结束或实例不匹配",
        )
        self.notify("正在恢复原版本")
        if self.process and self.process.poll() is None:
            self.process.terminate()
            self.process.wait(timeout=20)
        if (self.work / "switching").exists():
            self.server("revert")
        if self.previous.exists():
            if self.app.exists():
                self.app.rename(self.work / "failed")
            self.previous.rename(self.app)
        if (self.work / "starting").exists() and self.backup.exists():
            if self.data.exists():
                self.data.rename(self.data.with_name(".btcq-failed-" + self.ticket))
            self.backup.rename(self.data)
        if (self.work / "switching").exists():
            self.server("start")
            health(self.record, self.plan["old"])
        self.ready.unlink(missing_ok=True)
        self.marker.unlink()
        mark(self.work / "rolled-back", self.ticket)

    def apply(self):
        require(not self.ready.exists() and not self.previous.exists(), "请先完成上次升级")
        mark(self.marker, self.ticket)
        try:
            self.notify("正在核对安装和升级文件")
            self.check()
            shutil.copy2(self.app / "env/installation.json", self.stage / "env/installation.json")
            self.notify("正在备份用户数据和设置")
            files = snapshot(self.data, self.backup)
            verify_snapshot(self.data, files)
            health(self.record, self.plan["old"], idle=True)
            self.notify("正在复制数据库并切换服务")
            mark(self.work / "switching", self.ticket)
            self.server("switch")
            # A ledger may have received a final write during service shutdown.
            # Abort before activating the new version, leaving that write intact.
            verify_snapshot(self.data, files)
            self.app.rename(self.previous)
            self.stage.rename(self.app)
            self.notify("正在验证新版服务")
            mark(self.work / "starting", self.ticket)
            self.server("start")
            health(self.record, self.plan["new"])
            self.notify("正在启动新版 BTCQuant")
            self.process = launch(self.app, self.ticket)
            await_start(self.process, self.ready, self.plan["new"]["version"])
            health(self.record, self.plan["new"])
            mark(self.work / "committed", self.ticket)
        except BaseException:
            self.rollback()
            raise
        self.marker.unlink()
        self.ready.unlink(missing_ok=True)


def wait_for_exit(work, pid):
    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.restype = wintypes.HANDLE
    handle = kernel.OpenProcess(0x00100000, False, int(pid))
    require(handle, "无法等待桌面退出")
    try:
        mark(work / "waiting", str(pid))
        require(kernel.WaitForSingleObject(wintypes.HANDLE(handle), 60000) == 0, "旧版尚未退出")
    finally:
        kernel.CloseHandle(wintypes.HANDLE(handle))


def progress():
    """A small native status window remains visible after the desktop exits."""
    from ctypes import wintypes

    user = ctypes.WinDLL("user32", use_last_error=True)
    label = [None]

    def show():
        user.CreateWindowExW.restype = wintypes.HWND
        hwnd = user.CreateWindowExW(
            0x8,
            "STATIC",
            "正在准备升级",
            0x90C00201,
            (user.GetSystemMetrics(0) - 360) // 2,
            (user.GetSystemMetrics(1) - 90) // 2,
            360,
            90,
            None,
            None,
            None,
            None,
        )
        if hwnd:
            label[0] = wintypes.HWND(hwnd)
            msg = wintypes.MSG()
            while user.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
                user.DispatchMessageW(ctypes.byref(msg))

    threading.Thread(target=show, daemon=True).start()

    def update(text):
        if label[0]:
            user.SetWindowTextW(label[0], text)

    return update


def report(error):
    if isinstance(error, UpgradeError):
        return str(error)
    if isinstance(error, (urllib.error.URLError, TimeoutError, http.client.HTTPException)):
        return "网络或服务连接失败，请稍后重试"
    if isinstance(error, OSError):
        return "请检查文件占用、写入权限和磁盘空间"
    return "安装配置或升级包异常"


def execute(work, action):
    import msvcrt

    with (work / "worker.lock").open("a+b") as lock:
        lock.seek(0)
        msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        task = Transaction(work, progress())
        try:
            if action == "apply":
                wait_for_exit(work, sys.argv[2])
                task.apply()
            else:
                task.rollback()
                launch(task.app)
        except Exception as error:
            text = report(error)
            if (work / "rolled-back").exists():
                text += "\n已恢复原版本。"
                launch(task.app)
            elif (work / "committed").exists():
                text += "\n升级已提交，请检查升级标记。"
            elif task.marker.exists() and task.marker.read_text() == task.ticket:
                text += f"\n自动回退未完成，修复故障后请运行\n{work / 'recover.cmd'}"
            ctypes.windll.user32.MessageBoxW(None, text, "BTCQuant 升级", 0x40010)
            raise


def main():
    base = Path(__file__).resolve().parent
    action = sys.argv[1]
    if action == "prepare":
        prepare(base.parent, Path(sys.argv[2]), sys.argv[3])
    elif action == "bootstrap":
        # First upgrade for RC8: run this script from the newly extracted package.
        app, archive = Path(sys.argv[2]).absolute(), Path(sys.argv[3]).absolute()
        target = (base.parent / "VERSION").read_text().strip()
        work = app.parent / (".btcq-update-" + uuid.uuid4().hex)
        work.mkdir()
        prepare(app, work, target, archive)
        subprocess.Popen(
            [
                str(work / "helper/python.exe"),
                "-I",
                "-B",
                "-X",
                "utf8",
                str(work / "upgrade.py"),
                "apply",
                str(os.getpid()),
            ],
            cwd=work,
            creationflags=NO_WINDOW,
        )
        for _ in range(100):
            if (work / "waiting").exists():
                return
            time.sleep(0.1)
        raise UpgradeError("未能启动升级程序")
    elif action in ("apply", "recover"):
        execute(base, action)
    else:
        raise UpgradeError("未知升级操作")


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:  # noqa: BLE001 - keep private paths and config out of the UI
        print("error " + report(exc), flush=True)
        sys.exit(1)
