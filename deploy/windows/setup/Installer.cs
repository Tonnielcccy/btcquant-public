using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.NetworkInformation;
using System.Reflection;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Threading;
using System.Web.Script.Serialization;

namespace BTCQuant.Setup
{
    // Validation can fail while the network fields are collapsed.
    internal sealed class NetworkOptionException : ArgumentException
    {
        internal readonly bool IsProxy;
        internal NetworkOptionException(string message, bool isProxy = false) : base(message) { IsProxy = isProxy; }
    }

    internal sealed class Plan
    {
        public readonly Checks Target;
        public readonly string App, Data, Project, Config, Proxy;
        public readonly int Port;
        public string Exe { get { return Path.Combine(App, "BTCQuant.exe"); } }
        public string Address { get { return "http://127.0.0.1:" + Port; } }

        static string Folder(string raw, bool data)
        {
            var path = raw.Trim();
            if (!Regex.IsMatch(path, @"\A[A-Za-z]:\\") || path.IndexOfAny("\r\n\0\"<>|*?".ToCharArray()) >= 0 ||
                path.Substring(2).Contains(":") || (data && path.IndexOfAny("$#'".ToCharArray()) >= 0))
                throw new ArgumentException("请选择本地盘符下的文件夹，数据路径不能含 $、# 或单引号。");
            path = Path.GetFullPath(path).TrimEnd('\\');
            if (path.Length <= 2 || path.Length > (data ? 140 : 80))
                throw new ArgumentException("请选择盘符下较短的独立目录。程序路径限 80 个字符，数据路径限 140 个字符。");
            var drive = new DriveInfo(path.Substring(0, 3));
            if (drive.DriveType != DriveType.Fixed || drive.AvailableFreeSpace < 10L * 1024 * 1024 * 1024)
                throw new IOException("请使用至少有 10 GB 可用空间的本地固定磁盘。");
            for (var dir = new DirectoryInfo(path); dir != null; dir = dir.Parent)
            {
                if (dir.Name.EndsWith(".") || dir.Name.EndsWith(" ") || File.Exists(dir.FullName) ||
                    (dir.Exists && (dir.Attributes & FileAttributes.ReparsePoint) != 0))
                    throw new IOException("目录包含文件、链接或无效名称，请更换目录。\n" + dir.FullName);
            }
            return path;
        }

        internal static string ParseProxy(string text)
        {
            text = text.Trim();
            if (text.Length == 0) return "";
            Uri uri;
            if (!Regex.IsMatch(text, @"\Ahttp://[A-Za-z0-9.-]+:[0-9]{1,5}/?\z") ||
                !Uri.TryCreate(text, UriKind.Absolute, out uri) || uri.IsLoopback || uri.Port < 1)
                throw new NetworkOptionException("代理格式应为 http://主机:端口。请使用容器可访问的地址，不要填写回环地址或账号密码。", true);
            return "http://" + uri.Host + ":" + uri.Port;
        }

        internal Plan(Checks target, string app, string data, string port, string proxy)
        {
            if (target == null || !target.Ready) throw new InvalidOperationException("请先通过环境检测。");
            Target = target;
            App = Folder(app, false);
            Data = Folder(data, true);
            if ((App + "\\").StartsWith(Data + "\\", StringComparison.OrdinalIgnoreCase) ||
                (Data + "\\").StartsWith(App + "\\", StringComparison.OrdinalIgnoreCase))
                throw new ArgumentException("安装目录和数据目录需要分开，不能互相包含。");
            foreach (string name in new[] { App, Data })
                if (Directory.Exists(name) && Directory.EnumerateFileSystemEntries(name).Any())
                    throw new IOException("该文件夹已有内容，请选择一个空目录。已有安装可直接打开 BTCQuant.exe。\n" + name);
            if (!int.TryParse(port, NumberStyles.None, CultureInfo.InvariantCulture, out Port) || Port < 1024 || Port > 65535)
                throw new NetworkOptionException("端口范围为 1024 至 65535。");
            if (IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpListeners().Any(p => p.Port == Port))
                throw new NetworkOptionException("端口 " + Port + " 已被使用。请更换端口，例如 18788。");
            Proxy = ParseProxy(proxy);
            Project = "btcq-" + Port + "-" + Guid.NewGuid().ToString("N").Substring(0, 8);
            Config = target.Home + "/.config/" + Project;
        }
    }

    internal sealed class Installer
    {
        internal readonly Plan Plan;
        readonly Action<int, string> progress;
        readonly Action<string> log;
        bool extracted;
        internal bool CanChangePaths { get { return !extracted; } }
        string entryHash;
        public string Instance { get; private set; }
        public bool MarketReady { get; private set; }
        public string Market { get; private set; }

        internal Installer(Plan plan, Action<int,string> onProgress, Action<string> onLog)
        {
            Plan = plan;
            progress = onProgress;
            log = onLog;
        }

        internal static string Digest(Stream stream)
        {
            using (var sha = SHA256.Create())
                return BitConverter.ToString(sha.ComputeHash(stream)).Replace("-", "");
        }

        static string DigestFile(string path)
        {
            using (var input = File.OpenRead(path)) return Digest(input);
        }

        void Extract(string entry)
        {
            progress(8, "校验内置发行包");
            using (var payload = Assembly.GetExecutingAssembly().GetManifestResourceStream("desktop"))
            {
                if (payload == null || Digest(payload) != Payload.Hash)
                    throw new InvalidDataException("内置发行包摘要不一致，请重新获取安装向导。");
                payload.Position = 0;
                progress(18, "解压桌面程序、Python 与后端镜像");
                Directory.CreateDirectory(Plan.App);
                if (Directory.EnumerateFileSystemEntries(Plan.App).Any())
                    throw new IOException("安装目录已经有内容，已停止解压。");
                Runner.Run(Runner.Tar, new[] { "-xzf", "-", "-C", Plan.App }, 1200, pipe => {
                    var block = new byte[1024 * 256];
                    int n, last = 18;
                    while ((n = payload.Read(block, 0, block.Length)) > 0)
                    {
                        pipe.Write(block, 0, n);
                        var percent = 18 + (int)(30 * payload.Position / payload.Length);
                        if (percent > last) { progress(percent, "解压桌面程序、Python 与后端镜像"); last = percent; }
                    }
                });
            }
            if (!File.Exists(Plan.Exe) || File.ReadAllText(Path.Combine(Plan.App, "VERSION")).Trim() != Payload.Version)
                throw new InvalidDataException("缺少桌面程序或版本不一致。");
            entryHash = DigestFile(entry) + DigestFile(Path.Combine(Plan.App, "SHA256SUMS"));
            extracted = true;
        }

        internal void Deploy()
        {
            string entry = Path.Combine(Plan.App, "install.ps1");
            if (!extracted)
            {
                progress(3, "检查 WSL 端口与实例目录");
                Runner.Linux(Plan.Target.Distro, Plan.Target.User, "bash", "-c",
                    "if [ -e \"$1\" ] || (echo >/dev/tcp/127.0.0.1/\"$2\") 2>/dev/null; then echo 'WSL 端口或配置目录已占用，请更换端口。' >&2; exit 1; fi",
                    "check", Plan.Config, Plan.Port.ToString());
                Directory.CreateDirectory(Plan.Data);
                if (Directory.EnumerateFileSystemEntries(Plan.Data).Any())
                    throw new IOException("目标数据目录已被使用，已停止安装。");
                Extract(entry);
            }
            // A retry is confined to this wizard's newly extracted package and project.
            if (entryHash != DigestFile(entry) + DigestFile(Path.Combine(Plan.App, "SHA256SUMS")))
                throw new InvalidDataException("安装文件已被修改，请使用新的空目录重新安装。");
            progress(51, "逐项检查安装文件");
            Runner.Run(Runner.PowerShell, new[] {
                "-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned",
                "-File", entry, "-Distro", Plan.Target.Distro, "-User", Plan.Target.User,
                "-ConfigDir", Plan.Config, "-DataDir", Plan.Data, "-Project", Plan.Project,
                "-ApiPort", Plan.Port.ToString(), "-Start"
            }, 1800, null, line => {
                log(line);
                if (line.StartsWith(">> 核对后端镜像")) progress(65, "导入并核对 Docker 镜像");
                if (line.StartsWith(">> 生成实例配置")) progress(75, "创建本地实例与独立数据目录");
                if (line.StartsWith(">> 启动后端")) progress(83, "启动 PostgreSQL 和行情服务");
            }, Plan.Proxy, Plan.App);
            var info = Json(File.ReadAllText(Path.Combine(Plan.App, "env", "installation.json")));
            Instance = Convert.ToString(info["BTCQ_INSTANCE_ID"]);
            if (String.IsNullOrEmpty(Instance) || Convert.ToString(info["BTCQ_PROJECT"]) != Plan.Project ||
                Convert.ToString(info["BTCQ_API_PORT"]) != Plan.Port.ToString() ||
                Convert.ToString(info["BTCQ_WSL_DISTRO"]) != Plan.Target.Distro ||
                Convert.ToString(info["BTCQ_WSL_USER"]) != Plan.Target.User ||
                Convert.ToString(info["BTCQ_DEPLOY_CONFIG_DIR"]) != Plan.Config ||
                !String.Equals(Convert.ToString(info["BTCQ_DATA_DIR"]), Plan.Data, StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException("安装记录和选定实例不一致，已停止。");
            CheckService();
        }

        static Dictionary<string,object> Json(string text)
        {
            return new JavaScriptSerializer().Deserialize<Dictionary<string,object>>(text);
        }

        Dictionary<string,object> Get(string endpoint)
        {
            var request = (HttpWebRequest)WebRequest.Create(Plan.Address + "/api/" + endpoint);
            request.AllowAutoRedirect = false;
            request.Proxy = null;
            request.Timeout = 3000;
            request.ReadWriteTimeout = 3000;
            using (var r = request.GetResponse())
            using (var reader = new StreamReader(r.GetResponseStream()))
                return Json(reader.ReadToEnd());
        }

        internal static void CheckIdentity(Dictionary<string,object> health, string expected)
        {
            var service = (Dictionary<string,object>)health["service"];
            if (String.IsNullOrEmpty(expected) || (string)service["instance"] != expected ||
                (string)service["name"] != "btcq-server" || Convert.ToInt32(service["api"]) != 2)
                throw new InvalidDataException("端口上的服务身份或接口版本与安装记录不一致。");
            if (!Object.Equals(health["db"], true) || !Object.Equals(health["ok"], true))
                throw new InvalidOperationException("数据库未就绪，请稍后重试。");
        }

        internal void ChangeProxy(string address)
        {
            // Only edit the new instance, with a strictly validated, credential-free address.
            string proxy = Plan.ParseProxy(address);
            CheckIdentity(Get("health"), Instance);
            progress(84, "更新本次安装的代理配置");
            Runner.Linux(Plan.Target.Distro, Plan.Target.User, "bash", "-ec",
                "f=$1/stack.env; test -f \"$f\" && test ! -L \"$f\" || exit 1; " +
                "grep -Fxq \"BTCQ_PROJECT=$2\" \"$f\"; grep -Fxq \"BTCQ_INSTANCE_ID=$3\" \"$f\"; " +
                "test \"$(grep -c '^BTCQ_CONTAINER_PROXY=' \"$f\")\" = 1; " +
                "sed -i \"s|^BTCQ_CONTAINER_PROXY=.*|BTCQ_CONTAINER_PROXY=$4|\" \"$f\"",
                "proxy", Plan.Config, Plan.Project, Instance, proxy);
            progress(88, "重启行情服务");
            Runner.Run(Runner.PowerShell, new[] { "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned",
                "-File", Path.Combine(Plan.App, "env", "btcq.ps1"), "restart" }, 420, null, log, proxy, Plan.App);
        }

        internal void CheckService()
        {
            progress(92, "检查本地 API、数据库和实例身份");
            for (int i = 0; ; i++)
            {
                try { CheckIdentity(Get("health"), Instance); break; }
                catch (WebException) { if (i >= 9) throw; Thread.Sleep(1000); }
            }
            progress(96, "检测容器到 OKX 的行情连接");
            MarketReady = false;
            try
            {
                var status = Get("status");
                var history = (Dictionary<string,object>)status["history"];
                var okx = (Dictionary<string,object>)status["okx"];
                Runner.Linux(Plan.Target.Distro, Plan.Target.User, "docker", "exec", Plan.Project + "-server-1",
                    "sh", "-c", "curl -fsS --max-time 8 -o /dev/null \"${OKX_REST_BASE%/}/api/v5/public/time\"");
                MarketReady = history.Count > 0 && history.Values.All(v => (string)v == "ready")
                    && Object.Equals(okx["ws_connected"], true) && okx["last_tick_age_secs"] != null
                    && Convert.ToInt64(okx["last_tick_age_secs"]) <= 30;
                Market = MarketReady ? "行情已连接，历史数据已就绪。" :
                    "行情接口可达，正在等待实时数据或历史回补。稍后可重新检测。";
            }
            catch (Exception e)
            {
                log(e.Message);
                Market = "尚未确认行情可用。请检查网络或容器代理，再重新检测。";
            }
            progress(100, "本地服务已就绪");
        }
    }
}
