using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;

namespace BTCQuant.Setup
{
    // All child commands have fixed executables. No user values are interpolated into shell programs.
    internal static class Runner
    {
        internal static readonly string SystemDir = Environment.SystemDirectory;
        internal static readonly string Wsl = Path.Combine(SystemDir, "wsl.exe");
        internal static readonly string PowerShell = Path.Combine(SystemDir, @"WindowsPowerShell\v1.0\powershell.exe");
        internal static readonly string Tar = Path.Combine(SystemDir, "tar.exe");

        internal static string Quote(string argument)
        {
            // wsl.exe parses its own options before processing quoted Linux arguments.
            if (argument.Length > 0 && !argument.Any(c => Char.IsWhiteSpace(c) || c == '"')) return argument;
            var s = new StringBuilder("\"");
            int slashes = 0;
            foreach (char c in argument)
            {
                if (c == '\\') { slashes++; continue; }
                s.Append('\\', c == '"' ? slashes * 2 + 1 : slashes);
                s.Append(c);
                slashes = 0;
            }
            return s.Append('\\', slashes * 2).Append('"').ToString();
        }

        internal static string Run(string file, string[] args, int seconds,
            Action<Stream> input = null, Action<string> log = null, string proxy = null,
            string cwd = null)
        {
            var info = new ProcessStartInfo(file, String.Join(" ", args.Select(Quote))) {
                WorkingDirectory = cwd ?? SystemDir, UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true,
                StandardOutputEncoding = Encoding.UTF8, StandardErrorEncoding = Encoding.UTF8
            };
            info.EnvironmentVariables["WSL_UTF8"] = "1";
            info.EnvironmentVariables["WSLENV"] = "BTCQ_CONTAINER_PROXY/u";
            info.EnvironmentVariables["BTCQ_CONTAINER_PROXY"] = proxy ?? "";
            using (var proc = new Process { StartInfo = info })
            {
                var stdout = new StringBuilder();
                var stderr = new StringBuilder();
                proc.OutputDataReceived += (sender, e) => {
                    if (e.Data != null) { stdout.AppendLine(e.Data); if (log != null) log(e.Data); }
                };
                proc.ErrorDataReceived += (sender, e) => {
                    if (e.Data != null) { stderr.AppendLine(e.Data); if (log != null) log(e.Data); }
                };
                proc.Start();
                proc.BeginOutputReadLine();
                proc.BeginErrorReadLine();
                var writer = Task.Run(() => {
                    using (var pipe = proc.StandardInput.BaseStream)
                        if (input != null) input(pipe);
                });
                if (!proc.WaitForExit(seconds * 1000))
                {
                    try { proc.Kill(); } catch (InvalidOperationException) {}
                    throw new TimeoutException(Path.GetFileName(file) + " 等待超时，请检查运行状态后重试。");
                }
                proc.WaitForExit();
                if (proc.ExitCode != 0)
                {
                    var message = (stderr.Length > 0 ? stderr : stdout).ToString().Replace("\0","").Trim();
                    if (message.Length > 700) message = message.Substring(message.Length - 700);
                    throw new InvalidOperationException(Path.GetFileName(file) + " 退出码 " + proc.ExitCode + "\n" + message);
                }
                writer.GetAwaiter().GetResult();
                return stdout.ToString().Replace("\0", "").Trim();
            }
        }

        internal static string Linux(string distro, string user, params string[] args)
        {
            return Run(Wsl, new[] { "-d", distro, "-u", user, "--exec" }.Concat(args).ToArray(), 45);
        }
    }
}
