using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace BTCQuant.Setup
{
    internal sealed class Wizard
    {
        readonly Window window;
        readonly Brush green = Color("#087965"), amber = Color("#9C531B");
        enum Page { Setup, Progress, Done }
        Page page;
        bool checkingMarket;
        string retryProxy;
        readonly string logPath = Path.Combine(Path.GetTempPath(), "BTCQuant-Setup-" + Guid.NewGuid().ToString("N") + ".log");
        readonly object logLock = new object();
        Checks checks;
        Installer installer;
        bool busy;
        bool repairing;
        bool shortcutCreated;

        [STAThread]
        static void Main()
        {
            try
            {
                bool created;
                using (var gate = new Mutex(true, @"Local\BTCQuantSetup", out created))
                {
                    if (!created) { MessageBox.Show("安装向导已经打开。", "BTCQuant"); return; }
                    var app = new Application();
                    var wizard = new Wizard();
                    wizard.window.ContentRendered += wizard.FirstCheck;
                    app.Run(wizard.window);
                }
            }
            catch (Exception e) { MessageBox.Show(e.Message, "BTCQuant 安装失败", MessageBoxButton.OK, MessageBoxImage.Error); }
        }

        static Brush Color(string s) { return (Brush)new BrushConverter().ConvertFromString(s); }
        T Find<T>(string name) where T : class { return (T)window.FindName(name); }
        TextBox Input(string name) { return Find<TextBox>(name); }
        TextBlock Label(string name) { return Find<TextBlock>(name); }
        Button Button(string name) { return Find<Button>(name); }
        ComboBox Distro { get { return Find<ComboBox>("Distro"); } }

        internal Wizard()
        {
            using (var source = Assembly.GetExecutingAssembly().GetManifestResourceStream("wizard"))
                window = (Window)XamlReader.Load(source);
            using (var logo = Assembly.GetExecutingAssembly().GetManifestResourceStream("logo"))
                window.Icon = BitmapFrame.Create(logo, BitmapCreateOptions.None, BitmapCacheOption.OnLoad);
            Find<Image>("BrandLogo").Source = window.Icon;
            window.MaxHeight = SystemParameters.WorkArea.Height;
            window.MaxWidth = SystemParameters.WorkArea.Width;
            window.SizeChanged += KeepOnScreen;
            Label("Product").Text = "Windows x64  ·  " + Payload.Version;
            Input("AppPath").Text = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "BTCQuant", "app");
            Input("DataPath").Text = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "BTCQuantData");
            window.Closing += (s, e) => {
                if (busy && (page == Page.Progress || repairing)) { e.Cancel = true; Note("正在配置程序，请等待当前步骤完成。"); }
            };
            Button("Refresh").Click += async (s, e) => await Inspect();
            Find<Expander>("ChecksDetail").Expanded += (s, e) => Visible("Refresh", true);
            Find<Expander>("ChecksDetail").Collapsed += (s, e) => Visible("Refresh", checks == null || !checks.Ready);
            Distro.SelectionChanged += async (s, e) => { if (!busy) await Inspect(); };
            Button("Next").Click += async (s, e) => await Next();
            Button("Back").Click += (s, e) => {
                Show(Page.Setup);
                Find<Expander>("Advanced").IsExpanded = true;
            };
            Button("Cancel").Click += (s, e) => window.Close();
            Button("PickApp").Click += (s, e) => Pick("AppPath");
            Button("PickData").Click += (s, e) => Pick("DataPath");
            Button("Recheck").Click += async (s, e) => await Install(true);
            Button("ApplyProxy").Click += async (s, e) => {
                try { await Install(true, Plan.ParseProxy(Input("NewProxy").Text)); }
                catch (Exception ex) { Note(ex.Message); }
            };
            Button("OpenStatus").Click += (s, e) => {
                try { Process.Start(installer.Plan.Address + "/api/status"); }
                catch (Exception ex) { Note(ex.Message); }
            };
            Show(Page.Setup);
            Busy(false);
        }

        async void FirstCheck(object sender, EventArgs args)
        {
            window.ContentRendered -= FirstCheck;
            await Inspect();
        }

        void Pick(string field)
        {
            using (var dialog = new System.Windows.Forms.FolderBrowserDialog()) {
                dialog.Description = "选择一个空文件夹，或新建一个文件夹";
                dialog.SelectedPath = Input(field).Text;
                if (dialog.ShowDialog() == System.Windows.Forms.DialogResult.OK)
                    Input(field).Text = dialog.SelectedPath;
            }
        }

        void KeepOnScreen(object sender, SizeChangedEventArgs e)
        {
            if (!window.IsLoaded || !e.HeightChanged || window.WindowState != WindowState.Normal) return;
            var source = PresentationSource.FromVisual(window);
            if (source == null || source.CompositionTarget == null) return;
            var screen = System.Windows.Forms.Screen.FromHandle(new System.Windows.Interop.WindowInteropHelper(window).Handle);
            var area = screen.WorkingArea;
            var scale = source.CompositionTarget.TransformFromDevice.M22;
            if (window.Top + e.NewSize.Height > area.Bottom * scale)
                window.Top = Math.Max(area.Top * scale, area.Bottom * scale - e.NewSize.Height);
        }

        void Visible(string name, bool visible)
        {
            Find<FrameworkElement>(name).Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
        }

        void Show(Page target)
        {
            page = target;
            Visible("SetupPage", page == Page.Setup);
            Visible("ProgressPage", page == Page.Progress);
            Visible("DonePage", page == Page.Done);
            Visible("Back", false);
            Label("Heading").Text = page == Page.Done ? "BTCQuant 安装完成" :
                page == Page.Progress ? "正在安装 BTCQuant" : "安装 BTCQuant";
            Button("Next").Content = page == Page.Done ? "启动 BTCQuant" : page == Page.Progress ? "重试" : "开始安装";
            Button("Cancel").Content = page == Page.Done ? "关闭" : "退出";
            Note("");
            Find<ScrollViewer>("Body").ScrollToHome();
        }

        void Busy(bool value)
        {
            busy = value;
            bool installing = value && page == Page.Progress;
            Visible("Footer", !installing);
            Find<ScrollViewer>("Body").Margin = new Thickness(0, 0, 0, installing ? 22 : 0);
            Button("Cancel").IsEnabled = !repairing && !installing;
            Button("Next").IsEnabled = !value && (page != Page.Setup || (checks != null && checks.Ready));
            Find<StackPanel>("CheckPage").IsEnabled = !value;
        }

        void Note(string message)
        {
            Label("Notice").Text = message;
            Label("Notice").ToolTip = message;
            Visible("Notice", !String.IsNullOrWhiteSpace(message));
        }

        void Log(string line)
        {
            if (String.IsNullOrWhiteSpace(line)) return;
            line = System.Text.RegularExpressions.Regex.Replace(line, @"(?i)(POSTGRES_PASSWORD=|DATABASE_URL=)\S+", "$1***");
            line = System.Text.RegularExpressions.Regex.Replace(line, @"(?i)(https?://)[^/\s@]+@", "$1***@");
            lock (logLock)
            {
                try { File.AppendAllText(logPath, DateTime.Now.ToString("HH:mm:ss ") + line + Environment.NewLine); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
            }
            window.Dispatcher.BeginInvoke(new Action(() => {
                Input("Output").AppendText(line + Environment.NewLine);
                Input("Output").ScrollToEnd();
            }));
        }

        void SetProgress(int percent, string text)
        {
            window.Dispatcher.BeginInvoke(new Action(() => {
                if (Label("Phase").Text != text) Log(text);
                Find<ProgressBar>("Progress").Value = percent;
                Label("Phase").Text = text;
                Label("Percent").Text = percent + "%";
            }));
        }

        void Row(string name, string detail, bool ok, string action = null, Action click = null)
        {
            if (ok)
            {
                Find<StackPanel>("Rows").Children.Add(new TextBlock {
                    Text = "✓  " + name + "   " + detail, Style = (Style)window.FindResource("muted")
                });
                return;
            }
            var panel = new DockPanel { Margin = new Thickness(0,12,0,0) };
            if (action != null)
            {
                var fix = new Button { Content = action, VerticalAlignment = VerticalAlignment.Center };
                fix.Click += (s, e) => click();
                DockPanel.SetDock(fix, Dock.Right);
                panel.Children.Add(fix);
            }
            var body = new StackPanel();
            body.Children.Add(new TextBlock { Text = name, FontWeight = FontWeights.SemiBold, Foreground = amber });
            body.Children.Add(new TextBlock { Text = detail.Split('\n')[0].Trim(), ToolTip = detail,
                Style = (Style)window.FindResource("muted"), Margin = new Thickness(0,2,0,0) });
            panel.Children.Add(body);
            Find<StackPanel>("Issues").Children.Add(panel);
        }

        void Summary(string text, bool? ready)
        {
            Label("CheckStatus").Text = text;
            Label("CheckStatus").Foreground = ready == null ? Color("#526972") : ready.Value ? green : amber;
            Find<Border>("Summary").Background = Color(ready == null ? "#F2F6F7" : ready.Value ? "#EAF7F2" : "#FFF6E7");
            Visible("Refresh", ready == false);
            if (ready.HasValue) Visible("OptionsPage", ready.Value);
            Find<Expander>("ChecksDetail").IsEnabled = Find<StackPanel>("Rows").Children.Count != 0;
        }

        internal async Task Inspect()
        {
            if (busy) return;
            Busy(true);
            checks = null;
            Find<StackPanel>("Rows").Children.Clear();
            Find<StackPanel>("Issues").Children.Clear();
            Find<Expander>("ChecksDetail").IsExpanded = false;
            Note("");
            Summary("正在检查运行环境…", null);
            try
            {
                string selected = (string)Distro.SelectedItem;
                var choices = Prerequisites.Distros();
                Distro.ItemsSource = choices;
                Distro.SelectedItem = choices.Contains(selected) ? selected :
                    choices.FirstOrDefault(d => d == "Ubuntu-24.04") ?? (choices.Length == 1 ? choices[0] : null);
                Visible("DistroRow", choices.Length > 1);
                string distro = (string)Distro.SelectedItem;
                checks = await Task.Run(() => Prerequisites.Inspect(distro));
                ShowChecks(checks, choices.Length);
            }
            catch (Exception e) { checks = null; Summary("环境检查失败", false); Note(e.Message); }
            finally { Busy(false); }
        }

        void ShowChecks(Checks result, int count)
        {
            bool choose = count > 1 && result.Distro == null;
            Row("Windows x64", !result.Windows ? "需要 Windows 10 19041 或更高版本及 tar.exe。" :
                (result.Virtualization || result.Linux ? "虚拟化与解压工具可用" : "请在 BIOS 中启用硬件虚拟化并重启。"),
                result.Windows && (result.Virtualization || result.Linux));
            Row("WebView2", result.Browser ? "桌面显示组件可用" : "需要联网安装桌面显示组件。",
                result.Browser, "安装组件", () => Repair("将从微软下载 WebView2，核对发布者签名后安装。", Prerequisites.InstallBrowser));
            if (count == 0)
                Row("WSL2 和 Ubuntu", "安装后打开 Ubuntu，按提示设置用户名和密码。", false, "安装 Ubuntu",
                    () => Repair("将请求管理员权限，安装 WSL2 和 Ubuntu 24.04。按 Windows 提示重启电脑后，请重新打开本向导。",
                        Prerequisites.InstallUbuntu, true));
            else if (!choose)
                Row("WSL2", result.Detail, result.Linux, "打开 Ubuntu", () => {
                    try { Process.Start(new ProcessStartInfo(Runner.Wsl, "-d " + Runner.Quote(result.Distro)) { UseShellExecute = true }); }
                    catch (Exception ex) { Note(ex.Message); }
                });
            if (result.Linux)
                Row("Docker", result.Docker ? "Engine、Compose、Python 和 curl 可用" :
                    (result.CanConfigure ? result.Dependencies : "请手动配置 Docker、Compose、Python 和 curl。自动配置仅支持 Ubuntu 24.04。\n" + result.Dependencies),
                    result.Docker, result.CanConfigure ? "配置依赖" : null, () => Repair(
                    "在 " + result.Distro + " 内使用 root 安装缺少的 Docker、Compose、Python 和 curl，并按需启用 Docker 服务。\n\n" +
                    "如有必要，将把 " + result.User + " 加入 docker 组。此权限相当于该 Linux 系统的 root 权限。仅为受信任账户继续。",
                    () => Prerequisites.InstallDocker(result, Log)));
            Summary(result.Ready ? "✓  运行环境已就绪" : choose ? "请选择 WSL2 环境" : "安装前请完成以下设置", result.Ready);
        }

        async void Repair(string question, Action repair, bool reboot = false)
        {
            if (busy || MessageBox.Show(window, question, "确认系统更改", MessageBoxButton.OKCancel,
                MessageBoxImage.Information, MessageBoxResult.Cancel) != MessageBoxResult.OK) return;
            repairing = true;
            Busy(true);
            Note("正在配置依赖，请留意系统提示。下载可能需要几分钟。");
            try
            {
                await Task.Run(repair);
                Busy(false);
                await Inspect();
                if (reboot) Note("若 Windows 提示重启，请先重启。打开 Ubuntu 完成账户设置后，重新检测。");
            }
            catch (Exception e) { Log(e.Message); Note("配置未完成。详情见 " + logPath); MessageBox.Show(window, e.Message); }
            finally { repairing = false; Busy(false); }
        }

        internal async Task Next()
        {
            if (busy) return;
            try
            {
                if (page == Page.Done) { StartApp(); return; }
                if (page == Page.Progress) { await Install(checkingMarket, retryProxy); return; }
                if (checks == null || !checks.Ready) return;
                Plan plan;
                try
                {
                    plan = new Plan(checks, Input("AppPath").Text, Input("DataPath").Text, Input("Port").Text, Input("Proxy").Text);
                }
                catch (NetworkOptionException e)
                {
                    Find<Expander>("Advanced").IsExpanded = true;
                    var field = Input(e.IsProxy ? "Proxy" : "Port");
                    field.Focus();
                    field.SelectAll();
                    field.BringIntoView();
                    Note(e.Message);
                    return;
                }
                installer = new Installer(plan, SetProgress, Log);
                Input("NewProxy").Text = plan.Proxy;
                await Install(false);
            }
            catch (Exception e) { Note(e.Message); }
        }

        async Task Install(bool recheck, string proxy = null)
        {
            checkingMarket = recheck;
            retryProxy = proxy;
            Show(Page.Progress);
            Busy(true);
            Find<Expander>("LogDetails").IsExpanded = false;
            Find<ProgressBar>("Progress").Value = 0;
            Label("Percent").Text = "0%";
            Label("Phase").Text = recheck ? "正在连接本地服务" : "正在准备安装";
            Label("Intro").Text = "安装可能需要几分钟，请保持窗口打开。";
            if (recheck)
            {
                Label("Heading").Text = "检查行情连接";
                Label("Intro").Text = proxy == null ? "正在检查本地服务和行情。" : "正在更新代理并重新连接行情。";
            }
            Label("LogPath").Text = logPath;
            try
            {
                if (recheck) await Task.Run(() => {
                    if (proxy != null) installer.ChangeProxy(proxy);
                    installer.CheckService();
                });
                else await Task.Run(() => installer.Deploy());
                var plan = installer.Plan;
                Label("Address").Text = plan.Address + "   ·   " + plan.Project;
                Label("Market").Text = installer.Market;
                Label("Market").Foreground = installer.MarketReady ? green : amber;
                Visible("Advice", !installer.MarketReady);
                Label("Advice").Text = "可以先启动程序，稍后再检测行情。";
                Find<Expander>("ProxyDetails").IsExpanded = false;
                Label("Locations").Text = "程序    " + plan.App + "\n数据    " + plan.Data + "\n配置    " + plan.Target.Distro + "   " + plan.Config + "/stack.env" +
                    "\n日志    " + logPath + "\n行情    BTC 现货和永续，默认回补最近一天";
                Show(Page.Done);
                if (Find<CheckBox>("Shortcut").IsChecked == true && !shortcutCreated)
                {
                    try { Shortcut(plan, Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory)); shortcutCreated = true; }
                    catch (Exception e) { Note("快捷方式未创建，可直接打开安装目录中的 BTCQuant.exe。"); Log(e.Message); }
                }
            }
            catch (Exception e)
            {
                Log(e.Message);
                Find<Expander>("LogDetails").IsExpanded = true;
                Label("Heading").Text = recheck ? "服务检查遇到问题" : "安装遇到问题";
                Label("Intro").Text = "请根据提示修复后重试。退出时已写入的文件和数据会保留。";
                Visible("Back", !recheck && installer.CanChangePaths);
                Note(e.Message.Split('\n')[0]);
            }
            finally { Busy(false); }
        }

        static void Shortcut(Plan plan, string desktop)
        {
            if (String.IsNullOrEmpty(desktop)) throw new IOException("未找到桌面目录。");
            string dest = Path.Combine(desktop, "BTCQuant.lnk");
            if (File.Exists(dest)) throw new IOException("桌面已有同名快捷方式。");
            dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell"));
            dynamic link = shell.CreateShortcut(dest);
            link.TargetPath = plan.Exe;
            link.WorkingDirectory = plan.App;
            link.Save();
        }

        void StartApp()
        {
            Process.Start(new ProcessStartInfo(installer.Plan.Exe) { WorkingDirectory = installer.Plan.App, UseShellExecute = true });
            window.Close();
        }
    }
}
