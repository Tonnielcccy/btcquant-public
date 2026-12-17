using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Management;
using System.Reflection;
using System.Text.RegularExpressions;
using Microsoft.Win32;

namespace BTCQuant.Setup
{
    internal sealed class Checks
    {
        public bool Windows, Browser, Linux, Docker, CanConfigure, Virtualization;
        public string Distro, User, Home, Detail, Dependencies;
        public bool Ready { get { return Windows && Browser && Linux && Docker; } }
    }

    internal static class Prerequisites
    {
        const string Lxss = @"Software\Microsoft\Windows\CurrentVersion\Lxss";
        const string WebView = @"\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

        internal static string[] Distros()
        {
            using (var root = Registry.CurrentUser.OpenSubKey(Lxss))
            {
                if (root == null) return new string[0];
                return root.GetSubKeyNames().Select(k => {
                    using (var key = root.OpenSubKey(k))
                    {
                        if (key == null || Convert.ToInt32(key.GetValue("Version", 0)) != 2) return "";
                        return Convert.ToString(key.GetValue("DistributionName", ""));
                    }
                }).Where(d => Regex.IsMatch(d, @"\A[A-Za-z0-9_][A-Za-z0-9_.-]*\z")
                    && !d.StartsWith("docker-desktop", StringComparison.OrdinalIgnoreCase))
                  .OrderBy(d => d).ToArray();
            }
        }

        static bool BrowserInstalled()
        {
            return new[]{ @"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node", @"HKEY_LOCAL_MACHINE\SOFTWARE",
                @"HKEY_CURRENT_USER\Software" }.Any(root => {
                    Version version;
                    return Version.TryParse(Convert.ToString(Registry.GetValue(root + WebView, "pv", "")), out version)
                        && version.Major > 0;
                });
        }

        static bool VirtualizationAvailable()
        {
            using (var query = new ManagementObjectSearcher("SELECT HypervisorPresent FROM Win32_ComputerSystem"))
            using (var result = query.Get())
                if (result.Cast<ManagementObject>().Any(o => Convert.ToBoolean(o["HypervisorPresent"]))) return true;
            using (var query = new ManagementObjectSearcher("SELECT VirtualizationFirmwareEnabled FROM Win32_Processor"))
            using (var result = query.Get())
                return result.Cast<ManagementObject>().Any(o => Convert.ToBoolean(o["VirtualizationFirmwareEnabled"]));
        }

        internal static Checks Inspect(string distro)
        {
            var c = new Checks {
                Distro = distro, Windows = Environment.Is64BitOperatingSystem &&
                    Environment.OSVersion.Version.Build >= 19041 && File.Exists(Runner.Tar),
                Virtualization = VirtualizationAvailable(),
                Browser = BrowserInstalled(), Detail = "请选择已安装的 WSL2 发行版，或安装 Ubuntu 24.04。",
                Dependencies = "等待 Linux 环境就绪"
            };
            if (String.IsNullOrEmpty(distro) || !Distros().Contains(distro)) return c;
            try
            {
                c.Detail = "正在读取 Ubuntu 用户";
                var os = Runner.Linux(distro, "root", "cat", "/etc/os-release");
                var ubuntu = os.Contains("ID=ubuntu") && os.Contains("VERSION_ID=\"24.04\"");
                c.User = Runner.Linux(distro, "root", "sh", "-c",
                    "u=$(getent group docker | cut -d: -f4 | tr ',' '\\n' | grep -v '^root$' | head -1); " +
                    "if [ -n \"$u\" ]; then echo \"$u\"; else id -un 1000 2>/dev/null || true; fi");
                if (c.User == "root" || !Regex.IsMatch(c.User, @"\A[a-z_][a-z0-9_-]*\z"))
                {
                    c.Detail = "请打开 Ubuntu 并完成首次用户名和密码设置，然后重新检测。";
                    return c;
                }
                c.Home = Runner.Linux(distro, c.User, "printenv", "HOME");
                if (!Regex.IsMatch(c.Home, @"\A/home/[A-Za-z0-9_.-]+\z") || c.Home.EndsWith("/..") || c.Home.EndsWith("/."))
                    throw new InvalidOperationException("请使用主目录位于 /home 下的 Linux 普通账户。");
                c.Linux = true;
                c.CanConfigure = ubuntu;
                c.Detail = distro + "    /    " + c.User;
                Runner.Linux(distro, c.User, "bash", "-ec",
                    "command -v curl sha256sum >/dev/null; python3 -c 'import sys; sys.exit(sys.version_info < (3, 9))'; " +
                    "docker info >/dev/null; docker compose version");
                c.Docker = true;
                c.Dependencies = "Docker Engine、Compose、Python 和 curl 可用";
            }
            catch (Exception e)
            {
                if (c.Linux) c.Dependencies = "请检查 Docker 服务、账户权限及依赖。\n" + e.Message;
                else c.Detail = "请先完成 Linux 初始化。\n" + e.Message;
            }
            return c;
        }

        internal static void InstallDocker(Checks target, Action<string> log)
        {
            if (!target.CanConfigure || target.Docker || !target.Linux) throw new InvalidOperationException("不支持自动配置");
            Runner.Run(Runner.Wsl, new[] { "-d", target.Distro, "-u", "root", "--exec",
                "bash", "-s", "--", target.User }, 1200, pipe => {
                    using (var script = Assembly.GetExecutingAssembly().GetManifestResourceStream("docker"))
                        script.CopyTo(pipe);
                }, log);
        }

        internal static void InstallUbuntu()
        {
            using (var proc = Process.Start(new ProcessStartInfo(Runner.Wsl, "--install -d Ubuntu-24.04 --no-launch") {
                UseShellExecute = true, Verb = "runas", WindowStyle = ProcessWindowStyle.Normal }))
            {
                proc.WaitForExit();
                if (proc.ExitCode != 0 && proc.ExitCode != 3010)
                    throw new InvalidOperationException("WSL 安装未完成。请检查硬件虚拟化和 Windows 更新，重启后重新检测。");
            }
        }

        internal static void InstallBrowser()
        {
            // Authenticode verification must succeed before running the downloaded bootstrapper.
            const string script = @"
$ErrorActionPreference = 'Stop'
$file = Join-Path ([IO.Path]::GetTempPath()) ('WebView-' + [guid]::NewGuid().ToString('N') + '.exe')
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -UseBasicParsing -Uri 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $file
    $sig = Get-AuthenticodeSignature -LiteralPath $file
    if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
        throw 'WebView2 publisher verification failed'
    }
    $p = Start-Process -FilePath $file -ArgumentList '/silent','/install' -WindowStyle Hidden -PassThru -Wait
    if ($p.ExitCode -ne 0) { throw 'WebView2 installation failed' }
} finally {
    if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
}";
            Runner.Run(Runner.PowerShell, new[] { "-NoProfile", "-NonInteractive", "-Command", script }, 600);
        }
    }
}
