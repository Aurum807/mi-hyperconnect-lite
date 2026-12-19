using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Globalization;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Net;
using System.Net.NetworkInformation;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.ServiceProcess;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;
using Microsoft.Win32;

[assembly: AssemblyTitle("小米互联轻量版")]
[assembly: AssemblyDescription("小米互联服务轻量化后台工具：双向文件互传与跨设备剪贴板同步（文字/图片/文件）")]
[assembly: AssemblyCompany("Aurum807")]
[assembly: AssemblyProduct("小米互联轻量版 (Mi HyperConnect Lite)")]
[assembly: AssemblyCopyright("Copyright © 2026 Aurum807 (MIT License)")]
[assembly: AssemblyVersion("1.4.2.0")]
[assembly: AssemblyFileVersion("1.4.2.0")]

namespace MiHyperConnectLite
{
    static class NativeMethods
    {
        [DllImport("user32.dll")]
        public static extern bool SetProcessDpiAwarenessContext(IntPtr dpiContext);

        [DllImport("user32.dll")]
        public static extern bool SetProcessDPIAware();

        [DllImport("user32.dll")]
        public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

        [DllImport("user32.dll", SetLastError = true)]
        public static extern bool DestroyIcon(IntPtr hIcon);

        [DllImport("dwmapi.dll")]
        public static extern int DwmSetWindowAttribute(IntPtr hwnd, int dwAttribute, ref int pvAttribute, int cbAttribute);

        public const int DWMWA_WINDOW_CORNER_PREFERENCE = 33;
        public const int DWMWCP_ROUND = 2;
        public const int DWMWA_BORDER_COLOR = 34;

        public static readonly IntPtr DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = new IntPtr(-4);
        public static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
        public const uint SWP_NOSIZE = 0x0001;
        public const uint SWP_NOMOVE = 0x0002;
        public const uint SWP_NOACTIVATE = 0x0010;
    }

    static class Program
    {
        public const string AppTitle = "小米互联轻量版";
        public const string AppVersion = "1.4.2";
        public const string SendQueuePipeName = "MiHyperConnectLite_SendQueue_v1";
        public const string YieldEventName = "Local\\MiHyperConnectLite_YieldEvent_v1";
        public const string ShowLoginEventName = "Local\\MiHyperConnectLite_ShowLogin_v1";
        private static Mutex _mutex;

        [STAThread]
        static void Main(string[] args)
        {
            try
            {
                ServicePointManager.SecurityProtocol |= SecurityProtocolType.Tls12;
            }
            catch
            {
                try { ServicePointManager.SecurityProtocol |= (SecurityProtocolType)3072; } catch { }
            }

            try
            {
                if (!NativeMethods.SetProcessDpiAwarenessContext(NativeMethods.DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2))
                    NativeMethods.SetProcessDPIAware();
            }
            catch
            {
                try { NativeMethods.SetProcessDPIAware(); } catch { }
            }

            // 模式 0：隐私安全的界面预览截图导出 --preview-step <1|2|3> [--preview-out <pngPath>]
            int prevIdx = args != null ? Array.FindIndex(args, a => string.Equals(a, "--preview-step", StringComparison.OrdinalIgnoreCase)) : -1;
            if (prevIdx >= 0)
            {
                int step = 1;
                if (prevIdx + 1 < args.Length) int.TryParse(args[prevIdx + 1], out step);
                if (step < 1 || step > 3) step = 1;
                string outPath = Path.Combine(Environment.CurrentDirectory, string.Format("preview-step-{0}.png", step));
                int outIdx = Array.FindIndex(args, a => string.Equals(a, "--preview-out", StringComparison.OrdinalIgnoreCase));
                if (outIdx >= 0 && outIdx + 1 < args.Length && !string.IsNullOrWhiteSpace(args[outIdx + 1]))
                    outPath = args[outIdx + 1];
                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);
                PreviewRenderer.SaveStepPreview(step, outPath);
                return;
            }

            // 模式 1：让权指令（由 open-hyperconnect.ps1 调用）
            if (args != null && args.Any(a => string.Equals(a, "--yield", StringComparison.OrdinalIgnoreCase)))
            {
                SignalEvent(YieldEventName);
                return;
            }

            // 模式 2：打开登录与状态界面 --login（或静默启动 --silent）
            bool openLoginOnStart = args != null && args.Any(a => string.Equals(a, "--login", StringComparison.OrdinalIgnoreCase));
            bool silentStart = args != null && args.Any(a => string.Equals(a, "--silent", StringComparison.OrdinalIgnoreCase));

            // 模式 3：右键发送指令 --send [path1 path2 ...]
            if (args != null && args.Length >= 1 && string.Equals(args[0], "--send", StringComparison.OrdinalIgnoreCase))
            {
                var paths = args.Skip(1)
                    .Select(NormalizeInputPath)
                    .Where(p => !string.IsNullOrWhiteSpace(p))
                    .Distinct(StringComparer.OrdinalIgnoreCase)
                    .ToArray();
                if (paths.Length > 0)
                    ForwardPathsToDaemon(paths);
                return;
            }

            // 模式 4：常驻守护进程
            bool createdNew;
            _mutex = new Mutex(true, "Local\\MiHyperConnectLite_SingleInstance_v1", out createdNew);
            if (!createdNew)
            {
                // 已在运行：若非静默启动，唤起登录与状态界面
                if (!silentStart)
                    SignalEvent(ShowLoginEventName);
                return;
            }

            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            Application.SetUnhandledExceptionMode(UnhandledExceptionMode.CatchException);
            Application.ThreadException += (s, e) => SafeLogCrash("UI", e.Exception);
            AppDomain.CurrentDomain.UnhandledException += (s, e) => SafeLogCrash("Domain", e.ExceptionObject as Exception);

            Application.Run(new DaemonContext(openLoginOnStart, silentStart));

            try { _mutex.ReleaseMutex(); } catch { }
            _mutex.Dispose();
        }

        private static void SafeLogCrash(string scope, Exception ex)
        {
            if (ex == null) return;
            try
            {
                string dir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "mi-hyperconnect-lite");
                Directory.CreateDirectory(dir);
                string file = Path.Combine(dir, "daemon.log");
                File.AppendAllText(file, string.Format("[{0:yyyy-MM-dd HH:mm:ss}] UNHANDLED({1}): {2}\r\n", DateTime.Now, scope, ex), Encoding.UTF8);
            }
            catch { }
        }

        public static string NormalizeInputPath(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return "";
            string p = raw.Trim();
            // 兼容 CommandLineToArgvW 解析 "D:\" 为 D:" 的情况
            if (p.EndsWith("\"", StringComparison.Ordinal) && !p.StartsWith("\"", StringComparison.Ordinal))
                p = p.Substring(0, p.Length - 1) + "\\";
            p = p.Trim('"');
            try
            {
                if (p.Length == 2 && p[1] == ':') p += "\\";
                if (Path.IsPathRooted(p))
                    return Path.GetFullPath(p);
            }
            catch { }
            return p;
        }

        private static void SignalEvent(string name)
        {
            try
            {
                using (var ev = EventWaitHandle.OpenExisting(name))
                    ev.Set();
            }
            catch { }
        }

        private static void ForwardPathsToDaemon(string[] paths)
        {
            const int MaxBatchBytes = 200 * 1024;
            var chunks = new List<List<string>>();
            var cur = new List<string>();
            int curBytes = 0;
            foreach (var p in paths)
            {
                int b = Encoding.UTF8.GetByteCount(p) + 1;
                if (cur.Count > 0 && curBytes + b > MaxBatchBytes)
                {
                    chunks.Add(cur);
                    cur = new List<string>();
                    curBytes = 0;
                }
                if (b <= MaxBatchBytes)
                {
                    cur.Add(p);
                    curBytes += b;
                }
            }
            if (cur.Count > 0) chunks.Add(cur);
            if (chunks.Count == 0) return;

            bool spawned = false;
            foreach (var chunk in chunks)
            {
                bool sent = TrySendToPipe(chunk.ToArray(), 800);
                if (!sent && !spawned)
                {
                    spawned = true;
                    try
                    {
                        var exe = Process.GetCurrentProcess().MainModule.FileName;
                        Process.Start(new ProcessStartInfo
                        {
                            FileName = exe,
                            Arguments = "--silent",
                            WorkingDirectory = Path.GetDirectoryName(exe),
                            UseShellExecute = false,
                            CreateNoWindow = true
                        });
                    }
                    catch { }
                    for (int i = 0; i < 15 && !sent; i++)
                    {
                        Thread.Sleep(300);
                        sent = TrySendToPipe(chunk.ToArray(), 800);
                    }
                }
                else if (!sent)
                {
                    for (int i = 0; i < 5 && !sent; i++)
                    {
                        Thread.Sleep(150);
                        sent = TrySendToPipe(chunk.ToArray(), 800);
                    }
                }
            }
        }

        private static bool TrySendToPipe(string[] paths, int timeoutMs)
        {
            try
            {
                using (var client = new NamedPipeClientStream(".", SendQueuePipeName, PipeDirection.Out))
                {
                    client.Connect(timeoutMs);
                    var payload = Encoding.UTF8.GetBytes(string.Join("\n", paths));
                    client.Write(payload, 0, payload.Length);
                    client.Flush();
                    return true;
                }
            }
            catch
            {
                return false;
            }
        }
    }

    static class HyperConnectLocator
    {
        public static string FindContinuityExe()
        {
            string[] regPaths = new[]
            {
                @"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\MiPcContinuity.exe",
                @"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths\MiPcContinuity.exe"
            };

            RegistryKey[] hives = new[] { Registry.LocalMachine, Registry.CurrentUser };
            foreach (var hive in hives)
            {
                foreach (var sub in regPaths)
                {
                    try
                    {
                        using (var k = hive.OpenSubKey(sub))
                        {
                            if (k == null) continue;
                            string exe = Convert.ToString(k.GetValue(null) ?? "").Trim().Trim('"');
                            if (!string.IsNullOrEmpty(exe) && File.Exists(exe))
                                return exe;
                        }
                    }
                    catch { }
                }
            }

            string dir = FindInstallDirFromScan();
            if (!string.IsNullOrEmpty(dir))
            {
                string exe = Path.Combine(dir, @"resources\native-interconnect\win32\MiPcContinuity.exe");
                if (File.Exists(exe)) return exe;
            }
            return null;
        }

        public static string FindHyperConnectExe()
        {
            string continuityExe = FindContinuityExe();
            if (!string.IsNullOrEmpty(continuityExe))
            {
                try
                {
                    var dir = new DirectoryInfo(Path.GetDirectoryName(continuityExe));
                    for (int i = 0; i < 4 && dir != null; i++)
                    {
                        string candidate = Path.Combine(dir.FullName, "hyperConnect.exe");
                        if (File.Exists(candidate)) return candidate;
                        dir = dir.Parent;
                    }
                }
                catch { }
            }

            string scanDir = FindInstallDirFromScan();
            if (!string.IsNullOrEmpty(scanDir))
            {
                string exe = Path.Combine(scanDir, "hyperConnect.exe");
                if (File.Exists(exe)) return exe;
            }
            return null;
        }

        private static string FindInstallDirFromScan()
        {
            string[] roots = new[]
            {
                Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), @"MI\HyperConnect"),
                Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86), @"MI\HyperConnect")
            };

            foreach (var root in roots.Distinct(StringComparer.OrdinalIgnoreCase))
            {
                try
                {
                    if (!Directory.Exists(root)) continue;
                    var best = Directory.GetDirectories(root)
                        .Where(d => File.Exists(Path.Combine(d, @"resources\native-interconnect\win32\MiPcContinuity.exe")))
                        .OrderByDescending(d =>
                        {
                            Version v;
                            return Version.TryParse(Path.GetFileName(d), out v) ? v : new Version(0, 0, 0, 0);
                        })
                        .FirstOrDefault();
                    if (!string.IsNullOrEmpty(best)) return best;
                }
                catch { }
            }
            return null;
        }

        public static string GetReceiveDirectoryFromRegistry()
        {
            try
            {
                using (var k = Registry.CurrentUser.OpenSubKey(@"SOFTWARE\MI\AIoT\MiDrop"))
                {
                    if (k != null)
                    {
                        string p = Convert.ToString(k.GetValue("download_path") ?? "").Trim();
                        if (!string.IsNullOrEmpty(p) && Directory.Exists(p)) return p;
                    }
                }
            }
            catch { }
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Downloads");
        }

        public static string GetEffectiveReceiveDirectory(string customDir)
        {
            if (!string.IsNullOrWhiteSpace(customDir))
            {
                try
                {
                    string norm = Path.GetFullPath(customDir.Trim().Trim('"'));
                    if (Directory.Exists(norm)) return norm;
                }
                catch { }
            }
            return GetReceiveDirectoryFromRegistry();
        }

        public static bool SetReceiveDirectoryInRegistry(string path)
        {
            try
            {
                using (var k = Registry.CurrentUser.CreateSubKey(@"SOFTWARE\MI\AIoT\MiDrop"))
                {
                    if (k == null) return false;
                    k.SetValue("download_path", path, RegistryValueKind.String);
                    return true;
                }
            }
            catch
            {
                return false;
            }
        }

        public static bool ValidateAndPrepareReceiveDir(string rawPath, out string normalized, out string error)
        {
            normalized = "";
            error = "";
            if (string.IsNullOrWhiteSpace(rawPath))
            {
                error = "请输入或选择有效的文件夹路径。";
                return false;
            }
            string cleaned = rawPath.Trim().Trim('"');
            if (cleaned.IndexOfAny(Path.GetInvalidPathChars()) >= 0)
            {
                error = "路径包含非法字符，请重新输入。";
                return false;
            }
            if (!Path.IsPathRooted(cleaned))
            {
                error = "请使用完整绝对路径（例如 D:\\小米互联服务）。";
                return false;
            }
            try
            {
                normalized = Path.GetFullPath(cleaned);
                if (normalized.Length > 3)
                    normalized = normalized.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            }
            catch (Exception ex)
            {
                error = "路径格式无效：" + ex.Message;
                return false;
            }

            try
            {
                string root = Path.GetPathRoot(normalized);
                if (string.IsNullOrEmpty(root) || !Directory.Exists(root))
                {
                    error = "目标盘符不存在或不可访问：" + (root ?? normalized);
                    return false;
                }
            }
            catch (Exception ex)
            {
                error = "无法访问目标磁盘：" + ex.Message;
                return false;
            }

            try
            {
                if (!Directory.Exists(normalized))
                    Directory.CreateDirectory(normalized);
            }
            catch (Exception ex)
            {
                error = "创建目录失败（可能缺少权限）：" + ex.Message;
                return false;
            }

            // 写入探针验证当前用户可写
            string probe = Path.Combine(normalized, ".mi_lite_write_test_" + Guid.NewGuid().ToString("N").Substring(0, 8) + ".tmp");
            try
            {
                File.WriteAllText(probe, "ok", Encoding.UTF8);
                File.Delete(probe);
            }
            catch (Exception ex)
            {
                try { if (File.Exists(probe)) File.Delete(probe); } catch { }
                error = "目录不可写，请选择其他位置或检查权限：" + ex.Message;
                return false;
            }

            return true;
        }

        public static string GetDriveFreeSpaceText(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return "";
            try
            {
                string root = Path.GetPathRoot(Path.GetFullPath(path.Trim().Trim('"')));
                if (string.IsNullOrEmpty(root)) return "";
                var di = new DriveInfo(root);
                if (!di.IsReady) return "磁盘未就绪";
                return "磁盘可用 " + UiHelper.FormatBytes(di.AvailableFreeSpace);
            }
            catch
            {
                return "";
            }
        }

        public static string DetectSecuritySoftwareHint()
        {
            var found = new List<string>();
            var map = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
            {
                { "avp", "卡巴斯基" },
                { "avpui", "卡巴斯基" },
                { "HipsTray", "火绒" },
                { "360tray", "360安全卫士" },
                { "QQPCTray", "腾讯电脑管家" }
            };
            foreach (var kv in map)
            {
                try
                {
                    var procs = Process.GetProcessesByName(kv.Key);
                    bool running = procs.Length > 0;
                    foreach (var p in procs) { try { p.Dispose(); } catch { } }
                    if (running && !found.Contains(kv.Value))
                        found.Add(kv.Value);
                }
                catch { }
            }
            return found.Count > 0 ? string.Join("/", found) : "";
        }

        public static bool IsAllowedXiaomiAvatarUrl(string url)
        {
            if (string.IsNullOrWhiteSpace(url)) return false;
            Uri uri;
            if (!Uri.TryCreate(url.Trim(), UriKind.Absolute, out uri)) return false;
            if (!string.Equals(uri.Scheme, "https", StringComparison.OrdinalIgnoreCase)) return false;
            string host = (uri.Host ?? "").ToLowerInvariant();
            return host.EndsWith(".mi-img.com", StringComparison.Ordinal) ||
                   host.EndsWith(".xiaomi.com", StringComparison.Ordinal) ||
                   host.EndsWith(".xiaomi.net", StringComparison.Ordinal) ||
                   host.EndsWith(".mi.com", StringComparison.Ordinal);
        }

        private static readonly Regex RxNativeUserInfo = new Regex(
            @"\[Account\]\s+GetUserInfo\s+success\b.*?\bname:\s*([^,\r\n]*),\s*icon:\s*([^,\r\n]*)",
            RegexOptions.Compiled);

        public static bool ReadNativeAccountProfile(out string displayName, out string avatarUrl)
        {
            displayName = "";
            avatarUrl = "";
            string[] files = new[]
            {
                @"C:\ProgramData\MI\AIoT\Log\smart_share_log.txt",
                @"C:\ProgramData\MI\AIoT\Log\smart_share_log_1.txt"
            };
            foreach (var file in files)
            {
                if (!File.Exists(file)) continue;
                try
                {
                    var lines = new List<string>();
                    using (var fs = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                    {
                        const long maxTail = 512L * 1024L;
                        if (fs.Length > maxTail) fs.Seek(fs.Length - maxTail, SeekOrigin.Begin);
                        using (var sr = new StreamReader(fs, Encoding.UTF8, true, 4096, true))
                        {
                            string line;
                            while ((line = sr.ReadLine()) != null)
                            {
                                if (line.IndexOf("[Account] GetUserInfo success", StringComparison.Ordinal) >= 0)
                                    lines.Add(line);
                            }
                        }
                    }
                    for (int i = lines.Count - 1; i >= 0; i--)
                    {
                        var m = RxNativeUserInfo.Match(lines[i]);
                        if (!m.Success) continue;
                        string n = (m.Groups[1].Value ?? "").Trim();
                        string u = (m.Groups[2].Value ?? "").Trim();
                        if (string.Equals(n, "null", StringComparison.OrdinalIgnoreCase)) n = "";
                        if (!IsAllowedXiaomiAvatarUrl(u)) u = "";
                        if (!string.IsNullOrEmpty(n) || !string.IsNullOrEmpty(u))
                        {
                            displayName = n;
                            avatarUrl = u;
                            return true;
                        }
                    }
                }
                catch { }
            }
            return false;
        }

        public static string GetLocalNetworkSummary()
        {
            try
            {
                bool hasEth = false;
                bool hasWifi = false;
                foreach (var ni in NetworkInterface.GetAllNetworkInterfaces())
                {
                    if (ni.OperationalStatus != OperationalStatus.Up) continue;
                    if (ni.NetworkInterfaceType == NetworkInterfaceType.Loopback ||
                        ni.NetworkInterfaceType == NetworkInterfaceType.Tunnel) continue;
                    bool hasIpv4 = false;
                    try
                    {
                        foreach (var ua in ni.GetIPProperties().UnicastAddresses)
                        {
                            if (ua.Address.AddressFamily == System.Net.Sockets.AddressFamily.InterNetwork &&
                                !ua.Address.ToString().StartsWith("169.254.", StringComparison.Ordinal))
                            {
                                hasIpv4 = true;
                                break;
                            }
                        }
                    }
                    catch { }
                    if (!hasIpv4) continue;
                    if (ni.NetworkInterfaceType == NetworkInterfaceType.Wireless80211) hasWifi = true;
                    else if (ni.NetworkInterfaceType == NetworkInterfaceType.Ethernet ||
                             ni.NetworkInterfaceType == NetworkInterfaceType.GigabitEthernet) hasEth = true;
                }
                if (hasEth && hasWifi) return "以太网+Wi-Fi";
                if (hasEth) return "以太网";
                if (hasWifi) return "Wi-Fi";
                return "未检测到局域网";
            }
            catch
            {
                return "";
            }
        }

        public static bool IsXiaomiPcManagerConflictActive()
        {
            try
            {
                var procs = Process.GetProcessesByName("XiaomiPCManager");
                bool running = procs.Length > 0;
                foreach (var p in procs) { try { p.Dispose(); } catch { } }
                if (running) return true;
            }
            catch { }

            // 与官方 app.asar InterconnectConflict 逻辑对齐：
            // 仅当冲突标记 XiaomiPCManager==1 且本机确实存在 XiaomiPcManager.exe 时才判定冲突，
            // 避免旧版本卸载残留注册表键（或 MiclawSupport 字段）造成误锁定。
            bool markerSet = false;
            try
            {
                using (var hklm64 = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64))
                using (var k = hklm64.OpenSubKey(@"SOFTWARE\MI\HyperConnect\InterconnectConflict"))
                {
                    if (k != null && ValueHelper.ToInt32(k.GetValue("XiaomiPCManager"), 0) == 1)
                        markerSet = true;
                }
            }
            catch { }
            if (!markerSet)
            {
                try
                {
                    using (var k = Registry.CurrentUser.OpenSubKey(@"SOFTWARE\MI\HyperConnect\InterconnectConflict"))
                    {
                        if (k != null && ValueHelper.ToInt32(k.GetValue("XiaomiPCManager"), 0) == 1)
                            markerSet = true;
                    }
                }
                catch { }
            }
            if (!markerSet) return false;

            try
            {
                using (var hklm64 = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64))
                using (var k = hklm64.OpenSubKey(@"SOFTWARE\Timi Personal Computing\Update\Clients\XiaomiPCManager"))
                {
                    if (k != null)
                    {
                        string installPath = Convert.ToString(k.GetValue("InstallPath") ?? "", CultureInfo.InvariantCulture).Trim().Trim('"');
                        if (!string.IsNullOrEmpty(installPath))
                        {
                            string exe = Path.Combine(installPath, "XiaomiPcManager.exe");
                            if (File.Exists(exe)) return true;
                        }
                    }
                }
            }
            catch { }
            return false;
        }

        public static string CheckCoreServices(out bool allRunning)
        {
            string[] names = new[] { "micont_service", "MiPcContinuityService" };
            var issues = new List<string>();
            foreach (var name in names)
            {
                try
                {
                    using (var sc = new ServiceController(name))
                    {
                        var st = sc.Status;
                        if (st != ServiceControllerStatus.Running)
                            issues.Add(string.Format("{0}({1})", name, st));
                    }
                }
                catch
                {
                    issues.Add(name + "(未安装)");
                }
            }
            allRunning = issues.Count == 0;
            return allRunning ? "底层系统服务运行正常" : ("异常：" + string.Join("、", issues));
        }
    }

    static class AutoStartHelper
    {
        private const string RunKeyPath = @"Software\Microsoft\Windows\CurrentVersion\Run";
        private const string RunValueName = "MiHyperConnectLite";
        private const string TaskName = "MiHyperConnectLite";

        public static bool IsTaskRegistered()
        {
            try
            {
                var psi = new ProcessStartInfo
                {
                    FileName = "schtasks.exe",
                    Arguments = "/Query /TN \"" + TaskName + "\"",
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true
                };
                using (var p = Process.Start(psi))
                {
                    if (p == null) return false;
                    if (!p.WaitForExit(2500)) { try { p.Kill(); } catch { } return false; }
                    return p.ExitCode == 0;
                }
            }
            catch { return false; }
        }

        private static void DeleteScheduledTaskQuietly()
        {
            try
            {
                var psi = new ProcessStartInfo
                {
                    FileName = "schtasks.exe",
                    Arguments = "/Delete /TN \"" + TaskName + "\" /F",
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true
                };
                using (var p = Process.Start(psi))
                {
                    if (p != null && !p.WaitForExit(2500)) { try { p.Kill(); } catch { } }
                }
            }
            catch { }
        }

        public static bool SetEnabled(bool enable, string exePath)
        {
            try
            {
                if (enable)
                {
                    if (string.IsNullOrEmpty(exePath) || !File.Exists(exePath)) return false;
                    // 若计划任务已存在，避免重复创建 Run 项
                    if (IsTaskRegistered()) return true;
                    using (var key = Registry.CurrentUser.CreateSubKey(RunKeyPath))
                    {
                        if (key == null) return false;
                        key.SetValue(RunValueName, "\"" + exePath + "\"", RegistryValueKind.String);
                    }
                    return true;
                }
                else
                {
                    using (var key = Registry.CurrentUser.OpenSubKey(RunKeyPath, true))
                    {
                        if (key != null && key.GetValue(RunValueName) != null)
                            key.DeleteValue(RunValueName, false);
                    }
                    DeleteScheduledTaskQuietly();
                    return true;
                }
            }
            catch
            {
                return false;
            }
        }
    }

    class AppState
    {
        public bool FirstRunPrompted = false;
        public bool PrivacyAcceptedInLite = false;
        public string DeviceId = "";
        public string CustomReceiveDir = "";
        public bool AutoStartEnabled = true;
        public bool ShowTrayIcon = true;
        public bool ClipboardSyncEnabled = true;
        public bool AutoAcceptIncoming = false;
        public bool ShowTransferPopup = true;
        public bool AutoOpenFolderOnReceive = false;
    }

    static class StateStore
    {
        private static readonly JavaScriptSerializer Json = new JavaScriptSerializer();

        public static string StateDir
        {
            get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "mi-hyperconnect-lite"); }
        }

        public static string LocalIconsDir
        {
            get { return Path.Combine(StateDir, "icons"); }
        }

        private static string StatePath
        {
            get { return Path.Combine(StateDir, "state.json"); }
        }

        public static AppState Load()
        {
            AppState st = null;
            try
            {
                if (File.Exists(StatePath))
                {
                    string txt = File.ReadAllText(StatePath, Encoding.UTF8);
                    st = Json.Deserialize<AppState>(txt);
                }
            }
            catch { }
            if (st == null) st = new AppState();
            if (string.IsNullOrWhiteSpace(st.DeviceId))
            {
                st.DeviceId = "pc-" + Guid.NewGuid().ToString("N").Substring(0, 16);
                Save(st);
            }
            return st;
        }

        public static void Save(AppState state)
        {
            try
            {
                Directory.CreateDirectory(StateDir);
                string tmp = StatePath + ".tmp";
                File.WriteAllText(tmp, Json.Serialize(state), Encoding.UTF8);
                if (File.Exists(StatePath))
                {
                    try { File.Replace(tmp, StatePath, null); return; }
                    catch { File.Delete(StatePath); }
                }
                File.Move(tmp, StatePath);
            }
            catch { }
        }
    }

    class StoredAccount
    {
        public string UserId = "";
        public string CUserId = "";
        public string PassToken = "";
        public string NickName = "";
        public string AvatarUrl = "";
        public long SavedAtUtcMs = 0;

        public bool IsValid
        {
            get { return !string.IsNullOrWhiteSpace(UserId) && !string.IsNullOrWhiteSpace(PassToken); }
        }
    }

    /// <summary>
    /// 使用 Windows DPAPI (CurrentUser) 加密保存扫码登录凭据，磁盘无明文 Token
    /// </summary>
    static class AccountStore
    {
        private static readonly JavaScriptSerializer Json = new JavaScriptSerializer();
        private static readonly byte[] Entropy = Encoding.UTF8.GetBytes("MiHyperConnectLite.Account.v1");

        private static string AccountPath
        {
            get { return Path.Combine(StateStore.StateDir, "account.dat"); }
        }

        public static StoredAccount Load()
        {
            try
            {
                if (!File.Exists(AccountPath)) return null;
                byte[] cipher = File.ReadAllBytes(AccountPath);
                if (cipher == null || cipher.Length == 0) return null;
                byte[] plain = ProtectedData.Unprotect(cipher, Entropy, DataProtectionScope.CurrentUser);
                string txt = Encoding.UTF8.GetString(plain);
                var acc = Json.Deserialize<StoredAccount>(txt);
                return (acc != null && acc.IsValid) ? acc : null;
            }
            catch
            {
                return null;
            }
        }

        public static bool Save(StoredAccount account)
        {
            if (account == null || !account.IsValid) return false;
            try
            {
                Directory.CreateDirectory(StateStore.StateDir);
                account.SavedAtUtcMs = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
                byte[] plain = Encoding.UTF8.GetBytes(Json.Serialize(account));
                byte[] cipher = ProtectedData.Protect(plain, Entropy, DataProtectionScope.CurrentUser);
                File.WriteAllBytes(AccountPath, cipher);
                return true;
            }
            catch
            {
                return false;
            }
        }

        public static void Clear()
        {
            try
            {
                if (File.Exists(AccountPath)) File.Delete(AccountPath);
            }
            catch { }
        }
    }

    class QrSession
    {
        public string PollUrl = "";
        public string QrTips = "";
        public Bitmap QrImage = null;
        public int TimeoutSeconds = 300;
        public int IntervalSeconds = 1;
        public DateTime ExpiresAtUtc = DateTime.UtcNow.AddMinutes(5);
    }

    class QrPollResult
    {
        public string Status = "pending"; // pending | success | cancelled | expired | failed
        public string Message = "";
        public StoredAccount Account = null;
    }

    /// <summary>
    /// 移植自官方小米互联 native-login.ts 的纯 HTTPS 扫码登录客户端（不接触或保存密码）
    /// </summary>
    class XiaomiUserProfile
    {
        public string NickName = "";
        public string AvatarUrl = "";
    }

    static class XiaomiQrLoginClient
    {
        private static readonly JavaScriptSerializer Json = new JavaScriptSerializer { MaxJsonLength = 4 * 1024 * 1024 };

        private static string BuildUserAgent()
        {
            try
            {
                var v = Environment.OSVersion.Version;
                return string.Format(CultureInfo.InvariantCulture, "miNative PC/Normal Windows/{0}.{1} SDKV/1.0.0 L/zh_CN", v.Major, v.Minor);
            }
            catch
            {
                return "miNative PC/Normal Windows/10.0 SDKV/1.0.0 L/zh_CN";
            }
        }

        private static Dictionary<string, object> ParseXiaomiJson(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return null;
            string s = raw.Trim();
            const string prefix = "&&&START&&&";
            if (s.StartsWith(prefix, StringComparison.Ordinal))
                s = s.Substring(prefix.Length);
            return Json.DeserializeObject(s) as Dictionary<string, object>;
        }

        private static string NonEmptyStr(Dictionary<string, object> d, string key)
        {
            object v;
            if (d != null && d.TryGetValue(key, out v) && v != null)
            {
                string s = Convert.ToString(v, CultureInfo.InvariantCulture).Trim();
                if (!string.IsNullOrEmpty(s)) return s;
            }
            return null;
        }

        public static async Task<QrSession> CreateSessionAsync(string deviceId, CancellationToken ct)
        {
            string url = "https://account.xiaomi.com/longPolling/loginUrl?sid=miclaw&_json=true&_hasLogo=true&_locale=zh_CN&deviceId="
                + Uri.EscapeDataString(string.IsNullOrWhiteSpace(deviceId) ? "pc-lite" : deviceId);

            string body = await HttpGetStringAsync(url, 15000, ct);
            var obj = ParseXiaomiJson(body);
            if (obj == null) throw new Exception("二维码接口返回异常");

            int code = obj.ContainsKey("code") ? ValueHelper.ToInt32(obj["code"], -1) : -1;
            string qrUrl = NonEmptyStr(obj, "qr");
            string pollUrl = NonEmptyStr(obj, "sl") ?? NonEmptyStr(obj, "lp") ?? NonEmptyStr(obj, "loginUrl");
            if (code != 0 || string.IsNullOrEmpty(qrUrl) || string.IsNullOrEmpty(pollUrl))
            {
                string desc = NonEmptyStr(obj, "description") ?? NonEmptyStr(obj, "desc") ?? "创建登录二维码失败";
                throw new Exception(desc);
            }

            int timeout = obj.ContainsKey("timeout") ? ValueHelper.ToInt32(obj["timeout"], 300) : 300;
            if (timeout < 30 || timeout > 900) timeout = 300;
            int interval = obj.ContainsKey("timeInterval") ? ValueHelper.ToInt32(obj["timeInterval"], 1) : 1;
            if (interval < 1) interval = 1;
            if (interval > 10) interval = 10;

            Bitmap qrBmp = await DownloadBitmapAsync(qrUrl, 10000, ct);
            return new QrSession
            {
                PollUrl = pollUrl,
                QrTips = NonEmptyStr(obj, "qrTips") ?? "请使用小米手机或平板「设置 → 小米账号」扫码登录",
                QrImage = qrBmp,
                TimeoutSeconds = timeout,
                IntervalSeconds = interval,
                ExpiresAtUtc = DateTime.UtcNow.AddSeconds(timeout)
            };
        }

        public static async Task<QrPollResult> PollOnceAsync(QrSession session, CancellationToken ct)
        {
            if (session == null || string.IsNullOrEmpty(session.PollUrl))
                return new QrPollResult { Status = "expired", Message = "二维码已失效，请刷新后重试。" };
            if (DateTime.UtcNow >= session.ExpiresAtUtc)
                return new QrPollResult { Status = "expired", Message = "二维码已过期，请点击刷新二维码。" };

            try
            {
                var req = (HttpWebRequest)WebRequest.Create(session.PollUrl);
                req.Method = "GET";
                req.Accept = "application/json, text/plain, */*";
                req.UserAgent = BuildUserAgent();
                req.Headers["Accept-Language"] = "zh-CN";
                req.Timeout = 75000;
                req.ReadWriteTimeout = 75000;

                using (ct.Register(() => { try { req.Abort(); } catch { } }))
                using (var resp = (HttpWebResponse)await Task.Factory.FromAsync<WebResponse>(req.BeginGetResponse, req.EndGetResponse, null))
                using (var sr = new StreamReader(resp.GetResponseStream(), Encoding.UTF8))
                {
                    string raw = await sr.ReadToEndAsync();
                    var obj = ParseXiaomiJson(raw);
                    if (obj == null)
                        return new QrPollResult { Status = "pending", Message = "等待扫码确认中..." };

                    int code = obj.ContainsKey("code") ? ValueHelper.ToInt32(obj["code"], -1) : -1;
                    string passToken = NonEmptyStr(obj, "passToken") ?? ExtractCookie(resp.Headers, "passToken");
                    string userId = NonEmptyStr(obj, "userId") ?? ExtractCookie(resp.Headers, "userId");
                    if (code == 0 && !string.IsNullOrEmpty(passToken) && !string.IsNullOrEmpty(userId))
                    {
                        return new QrPollResult
                        {
                            Status = "success",
                            Message = "扫码登录成功",
                            Account = new StoredAccount
                            {
                                UserId = userId,
                                CUserId = NonEmptyStr(obj, "cUserId") ?? ExtractCookie(resp.Headers, "cUserId") ?? "",
                                PassToken = passToken,
                                NickName = NonEmptyStr(obj, "nickName") ?? "",
                                AvatarUrl = NonEmptyStr(obj, "icon") ?? ""
                            }
                        };
                    }

                    string msg = NonEmptyStr(obj, "description") ?? NonEmptyStr(obj, "desc") ?? "等待手机确认登录...";
                    return new QrPollResult { Status = "pending", Message = msg };
                }
            }
            catch (WebException wex)
            {
                if (ct.IsCancellationRequested)
                    return new QrPollResult { Status = "cancelled", Message = "已取消扫码登录。" };
                var httpResp = wex.Response as HttpWebResponse;
                if (httpResp != null)
                {
                    int st = (int)httpResp.StatusCode;
                    httpResp.Dispose();
                    if (st == 403)
                        return new QrPollResult { Status = "cancelled", Message = "已在手机端取消扫码登录。" };
                    return new QrPollResult { Status = "pending", Message = "等待扫码确认中（HTTP " + st + "）" };
                }
                if (wex.Status == WebExceptionStatus.Timeout)
                    return new QrPollResult { Status = "pending", Message = "等待扫码确认中..." };
                return new QrPollResult { Status = "failed", Message = "网络暂不可用：" + wex.Message };
            }
            catch (Exception ex)
            {
                if (ct.IsCancellationRequested)
                    return new QrPollResult { Status = "cancelled", Message = "已取消扫码登录。" };
                return new QrPollResult { Status = "failed", Message = "轮询失败：" + ex.Message };
            }
        }

        private static string ExtractCookie(WebHeaderCollection headers, string name)
        {
            if (headers == null) return null;
            string[] setCookies = headers.GetValues("Set-Cookie");
            if (setCookies == null) return null;
            string prefix = name + "=";
            foreach (var sc in setCookies)
            {
                if (string.IsNullOrEmpty(sc)) continue;
                int idx = sc.IndexOf(prefix, StringComparison.OrdinalIgnoreCase);
                if (idx >= 0)
                {
                    int start = idx + prefix.Length;
                    int end = sc.IndexOf(';', start);
                    string val = (end >= 0 ? sc.Substring(start, end - start) : sc.Substring(start)).Trim();
                    if (!string.IsNullOrEmpty(val)) return val;
                }
            }
            return null;
        }

        private static async Task<string> HttpGetStringAsync(string url, int timeoutMs, CancellationToken ct)
        {
            var req = (HttpWebRequest)WebRequest.Create(url);
            req.Method = "GET";
            req.Accept = "application/json, text/plain, */*";
            req.UserAgent = BuildUserAgent();
            req.Headers["Accept-Language"] = "zh-CN";
            req.Timeout = timeoutMs;
            req.ReadWriteTimeout = timeoutMs;
            using (ct.Register(() => { try { req.Abort(); } catch { } }))
            using (var resp = (HttpWebResponse)await Task.Factory.FromAsync<WebResponse>(req.BeginGetResponse, req.EndGetResponse, null))
            using (var sr = new StreamReader(resp.GetResponseStream(), Encoding.UTF8))
                return await sr.ReadToEndAsync();
        }

        public static async Task<XiaomiUserProfile> FetchUserProfileAsync(string userId, CancellationToken ct)
        {
            if (string.IsNullOrWhiteSpace(userId)) return null;
            string url = "https://api.account.xiaomi.com/pass/usersCard?ids=" + Uri.EscapeDataString(userId.Trim());
            string body = await HttpGetStringAsync(url, 8000, ct);
            var obj = ParseXiaomiJson(body);
            if (obj == null) return null;
            object dataObj;
            if (!obj.TryGetValue("data", out dataObj)) return null;
            var data = dataObj as Dictionary<string, object>;
            if (data == null) return null;
            object listObj;
            if (!data.TryGetValue("list", out listObj)) return null;
            var list = listObj as System.Collections.IList;
            if (list == null || list.Count == 0) return null;
            var item = list[0] as Dictionary<string, object>;
            if (item == null) return null;

            string nick = NonEmptyStr(item, "aliasNick") ?? NonEmptyStr(item, "miliaoNick") ?? "";
            string iconUrl = "";
            string[] candidates = new[]
            {
                NonEmptyStr(item, "miliaoIcon_320"),
                NonEmptyStr(item, "miliaoIcon_orig"),
                NonEmptyStr(item, "miliaoIcon")
            };
            foreach (var c in candidates)
            {
                if (!string.IsNullOrEmpty(c) && HyperConnectLocator.IsAllowedXiaomiAvatarUrl(c))
                {
                    iconUrl = c;
                    break;
                }
            }
            if (string.IsNullOrEmpty(nick) && string.IsNullOrEmpty(iconUrl)) return null;
            return new XiaomiUserProfile { NickName = nick, AvatarUrl = iconUrl };
        }

        public static async Task<Bitmap> DownloadBitmapAsync(string url, int timeoutMs, CancellationToken ct)
        {
            if (string.IsNullOrWhiteSpace(url)) return null;
            if (url.StartsWith("data:image/", StringComparison.OrdinalIgnoreCase))
            {
                int comma = url.IndexOf(',');
                if (comma > 0)
                {
                    byte[] raw = Convert.FromBase64String(url.Substring(comma + 1));
                    using (var ms = new MemoryStream(raw))
                    using (var tmp = Image.FromStream(ms))
                        return new Bitmap(tmp);
                }
            }
            var req = (HttpWebRequest)WebRequest.Create(url);
            req.Method = "GET";
            req.UserAgent = BuildUserAgent();
            req.Timeout = timeoutMs;
            req.ReadWriteTimeout = timeoutMs;
            using (ct.Register(() => { try { req.Abort(); } catch { } }))
            using (var resp = (HttpWebResponse)await Task.Factory.FromAsync<WebResponse>(req.BeginGetResponse, req.EndGetResponse, null))
            using (var ms = new MemoryStream())
            {
                await resp.GetResponseStream().CopyToAsync(ms);
                ms.Position = 0;
                using (var tmp = Image.FromStream(ms))
                    return new Bitmap(tmp);
            }
        }
    }

    class AccountInfo
    {
        public bool LoggedIn = false;
        public bool TokenAvailable = false;
        public bool OfficialAppRunning = false;
        public bool ConflictActive = false;
        public string UserId = "";
        public string DisplayName = "";
        public string AvatarUrl = "";
        public string StatusMessage = "正在检测账号状态...";
    }

    class DeviceInfo
    {
        public string Id = "";
        public string Name = "";
        public string MarketName = "";
        public string Type = "phone";
        public bool Online = false;
        public bool SameAccount = true;
        public bool CanFileTransfer = true;
    }

    class TransferItem
    {
        public string OperationId = "";
        public string Direction = "receive";
        public string DeviceId = "";
        public string DeviceName = "";
        public string FileName = "";
        public string DstPath = "";
        public int FileCount = 1;
        public long CurrentSize = 0;
        public long TotalSize = 0;
        public double Progress = 0.0;
        public string Status = "running";
        public string ErrorCode = "";
        public string ErrorMessage = "";
        public double SpeedBps = 0;
        public long LastSpeedBytes = 0;
        public DateTime LastSpeedTime = DateTime.UtcNow;
        public DateTime LastUpdate = DateTime.UtcNow;
        public DateTime? FinishedAt = null;
    }

    class IncomingTransferRequest
    {
        public string OperationId = "";
        public string DeviceName = "";
        public string FileName = "";
        public int FileCount = 1;
        public long TotalSize = 0;
    }

    static class PipeSecurityHelper
    {
        public static NamedPipeServerStream CreateCurrentUserServer(string pipeName, PipeDirection dir, int maxInstances)
        {
            var ps = new PipeSecurity();
            var userSid = WindowsIdentity.GetCurrent().User;
            if (userSid != null)
            {
                ps.AddAccessRule(new PipeAccessRule(userSid, PipeAccessRights.FullControl, AccessControlType.Allow));
            }
            return new NamedPipeServerStream(
                pipeName,
                dir,
                maxInstances,
                PipeTransmissionMode.Byte,
                PipeOptions.Asynchronous,
                64 * 1024,
                64 * 1024,
                ps);
        }
    }

    /// <summary>
    /// 4 字节大端长度前缀 + JSON-RPC 2.0 命名管道服务端
    /// </summary>
    class InterconnectPipeHost
    {
        private readonly string _pipeShortName;
        private readonly Action<string> _log;
        private readonly JavaScriptSerializer _json = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 };

        private readonly object _lifecycleLock = new object();
        private CancellationTokenSource _cts;
        private NamedPipeServerStream _activePipe;
        private readonly object _writeLock = new object();
        private readonly ConcurrentDictionary<string, TaskCompletionSource<object>> _pendingRpcs = new ConcurrentDictionary<string, TaskCompletionSource<object>>();

        public volatile bool IsConnected = false;
        public volatile bool ProtocolMismatch = false;
        public string PipeFullPath { get { return @"\\.\pipe\" + _pipeShortName; } }

        public event Action<string, Dictionary<string, object>> OnEventReceived;
        public event Action<bool> OnConnectionChanged;
        public event Action OnLoginRequested;

        public InterconnectPipeHost(Action<string> log)
        {
            _log = log;
            _pipeShortName = ComputePipeShortName();
        }

        public static string ComputePipeShortName()
        {
            string user = Environment.UserName;
            if (string.IsNullOrEmpty(user)) user = "default";
            using (var md5 = MD5.Create())
            {
                byte[] hash = md5.ComputeHash(Encoding.UTF8.GetBytes(user));
                var sb = new StringBuilder(hash.Length * 2);
                foreach (byte b in hash) sb.Append(b.ToString("x2"));
                return "miclaw-interconnect-generic-" + sb.ToString();
            }
        }

        public void Start()
        {
            lock (_lifecycleLock)
            {
                if (_cts != null) return;
                _cts = new CancellationTokenSource();
                var token = _cts.Token;
                Task.Run(() => AcceptLoop(token));
                _log("PipeHost listening on " + PipeFullPath);
            }
        }

        public void Stop()
        {
            CancellationTokenSource cts;
            lock (_lifecycleLock)
            {
                cts = _cts;
                _cts = null;
            }
            if (cts == null) return;
            try { cts.Cancel(); } catch { }
            CloseActivePipe();
            try { cts.Dispose(); } catch { }
            _log("PipeHost stopped.");
        }

        private void CloseActivePipe()
        {
            var p = Interlocked.Exchange(ref _activePipe, null);
            if (p != null) { try { p.Dispose(); } catch { } }
            if (IsConnected)
            {
                IsConnected = false;
                var handler = OnConnectionChanged;
                if (handler != null) { try { handler(false); } catch { } }
            }
            foreach (var kv in _pendingRpcs.ToArray())
            {
                TaskCompletionSource<object> tcs;
                if (_pendingRpcs.TryRemove(kv.Key, out tcs))
                    tcs.TrySetException(new Exception("管道连接已断开"));
            }
        }

        private async Task AcceptLoop(CancellationToken token)
        {
            while (!token.IsCancellationRequested)
            {
                NamedPipeServerStream server = null;
                bool needDelay = false;
                try
                {
                    server = PipeSecurityHelper.CreateCurrentUserServer(_pipeShortName, PipeDirection.InOut, 4);

                    using (token.Register(() => { try { server.Dispose(); } catch { } }))
                    {
                        await Task.Factory.FromAsync(server.BeginWaitForConnection, server.EndWaitForConnection, null);
                    }

                    if (token.IsCancellationRequested)
                    {
                        server.Dispose();
                        break;
                    }

                    var old = Interlocked.Exchange(ref _activePipe, server);
                    if (old != null) { try { old.Dispose(); } catch { } }

                    _log("PipeHost client connected.");
                    await ReadSessionLoop(server, token);
                }
                catch (ObjectDisposedException)
                {
                    if (token.IsCancellationRequested) break;
                }
                catch (Exception ex)
                {
                    if (!token.IsCancellationRequested)
                    {
                        _log("PipeHost accept/session error: " + ex.Message);
                        needDelay = true;
                    }
                }
                finally
                {
                    if (server != null && ReferenceEquals(_activePipe, server))
                        CloseActivePipe();
                    else if (server != null)
                        try { server.Dispose(); } catch { }
                }
                if (needDelay)
                {
                    try { await Task.Delay(500, token); } catch { }
                }
            }
        }

        private async Task ReadSessionLoop(NamedPipeServerStream pipe, CancellationToken token)
        {
            byte[] lenBuf = new byte[4];
            while (!token.IsCancellationRequested && pipe.IsConnected)
            {
                if (!await ReadExactAsync(pipe, lenBuf, 4, token)) break;
                int len = (lenBuf[0] << 24) | (lenBuf[1] << 16) | (lenBuf[2] << 8) | lenBuf[3];
                if (len <= 0 || len > 16 * 1024 * 1024)
                {
                    _log("PipeHost invalid frame length: " + len);
                    break;
                }

                byte[] body = new byte[len];
                if (!await ReadExactAsync(pipe, body, len, token)) break;

                HandleRawMessage(pipe, Encoding.UTF8.GetString(body));
            }
        }

        private static async Task<bool> ReadExactAsync(Stream s, byte[] buf, int count, CancellationToken token)
        {
            int offset = 0;
            while (offset < count)
            {
                int read = await s.ReadAsync(buf, offset, count - offset, token);
                if (read <= 0) return false;
                offset += read;
            }
            return true;
        }

        private void SendFrame(NamedPipeServerStream pipe, object obj)
        {
            if (pipe == null) return;
            string json = _json.Serialize(obj);
            byte[] payload = Encoding.UTF8.GetBytes(json);
            byte[] frame = new byte[4 + payload.Length];
            frame[0] = (byte)((payload.Length >> 24) & 0xFF);
            frame[1] = (byte)((payload.Length >> 16) & 0xFF);
            frame[2] = (byte)((payload.Length >> 8) & 0xFF);
            frame[3] = (byte)(payload.Length & 0xFF);
            Buffer.BlockCopy(payload, 0, frame, 4, payload.Length);

            lock (_writeLock)
            {
                try
                {
                    if (pipe.IsConnected)
                    {
                        pipe.Write(frame, 0, frame.Length);
                        pipe.Flush();
                    }
                }
                catch (ObjectDisposedException) { }
            }
        }

        private void HandleRawMessage(NamedPipeServerStream pipe, string text)
        {
            Dictionary<string, object> msg;
            try
            {
                msg = _json.DeserializeObject(text) as Dictionary<string, object>;
                if (msg == null) return;
            }
            catch { return; }

            string id = msg.ContainsKey("id") && msg["id"] != null ? Convert.ToString(msg["id"]) : null;
            string method = msg.ContainsKey("method") && msg["method"] != null ? Convert.ToString(msg["method"]) : null;
            var parms = msg.ContainsKey("params") ? msg["params"] as Dictionary<string, object> : null;

            // 原生发起的请求
            if (!string.IsNullOrEmpty(id) && !string.IsNullOrEmpty(method))
            {
                if (method == "system.handshake")
                {
                    string pv = parms != null && parms.ContainsKey("protocolVersion") ? Convert.ToString(parms["protocolVersion"]) : "";
                    string cn = parms != null && parms.ContainsKey("clientName") ? Convert.ToString(parms["clientName"]) : "unknown";
                    _log(string.Format("PipeHost handshake from client={0}, protocolVersion={1}", cn, pv));

                    if (!string.IsNullOrEmpty(pv) && !pv.StartsWith("1.0"))
                    {
                        ProtocolMismatch = true;
                        _log("WARNING: protocolVersion mismatch (" + pv + "), marking fallback.");
                    }
                    else
                    {
                        ProtocolMismatch = false;
                    }

                    try
                    {
                        SendFrame(pipe, new Dictionary<string, object>
                        {
                            { "jsonrpc", "2.0" },
                            { "id", id },
                            { "result", new Dictionary<string, object>
                                {
                                    { "protocolVersion", "1.0.0" },
                                    { "serverName", "miclaw-node-server" },
                                    { "serverVersion", Program.AppVersion },
                                    { "capabilities", new[] { "binary-channel", "interconnect-hosted-tools" } }
                                }
                            }
                        });
                    }
                    catch (Exception ex)
                    {
                        _log("PipeHost handshake reply failed: " + ex.Message);
                        return;
                    }

                    IsConnected = true;
                    var handler = OnConnectionChanged;
                    if (handler != null) { try { handler(true); } catch { } }
                    return;
                }

                if (method == "interconnect.login" || method == "interconnect.logout")
                {
                    try
                    {
                        SendFrame(pipe, new Dictionary<string, object>
                        {
                            { "jsonrpc", "2.0" },
                            { "id", id },
                            { "result", new Dictionary<string, object>
                                {
                                    { "accepted", true },
                                    { "message", "Account window opened" }
                                }
                            }
                        });
                    }
                    catch { return; }
                    var loginHandler = OnLoginRequested;
                    if (loginHandler != null) { try { loginHandler(); } catch { } }
                    return;
                }

                try
                {
                    SendFrame(pipe, new Dictionary<string, object>
                    {
                        { "jsonrpc", "2.0" },
                        { "id", id },
                        { "result", new Dictionary<string, object>() }
                    });
                }
                catch { }
                return;
            }

            // RPC 响应
            if (!string.IsNullOrEmpty(id) && (msg.ContainsKey("result") || msg.ContainsKey("error")))
            {
                TaskCompletionSource<object> tcs;
                if (_pendingRpcs.TryRemove(id, out tcs))
                {
                    if (msg.ContainsKey("error") && msg["error"] != null)
                    {
                        var err = msg["error"] as Dictionary<string, object>;
                        string errMsg = err != null && err.ContainsKey("message") ? Convert.ToString(err["message"]) : "RPC error";
                        tcs.TrySetException(new Exception(errMsg));
                    }
                    else
                    {
                        tcs.TrySetResult(msg.ContainsKey("result") ? msg["result"] : null);
                    }
                }
                return;
            }

            // 事件推送
            if (string.IsNullOrEmpty(id) && !string.IsNullOrEmpty(method))
            {
                var evHandler = OnEventReceived;
                if (evHandler != null)
                    evHandler(method, parms ?? new Dictionary<string, object>());
            }
        }

        public async Task<object> CallRpcAsync(string method, object parameters, int timeoutMs = 12000)
        {
            var pipe = _activePipe;
            if (pipe == null || !pipe.IsConnected || !IsConnected)
                throw new Exception("底层互联引擎尚未连接");

            string id = Guid.NewGuid().ToString();
            var tcs = new TaskCompletionSource<object>();
            _pendingRpcs[id] = tcs;

            try
            {
                SendFrame(pipe, new Dictionary<string, object>
                {
                    { "jsonrpc", "2.0" },
                    { "id", id },
                    { "method", method },
                    { "params", parameters ?? new Dictionary<string, object>() }
                });
            }
            catch (Exception)
            {
                TaskCompletionSource<object> removed;
                _pendingRpcs.TryRemove(id, out removed);
                throw;
            }

            var completed = await Task.WhenAny(tcs.Task, Task.Delay(timeoutMs));
            if (completed != tcs.Task)
            {
                TaskCompletionSource<object> removed;
                _pendingRpcs.TryRemove(id, out removed);
                throw new System.TimeoutException("RPC 超时: " + method);
            }
            return await tcs.Task;
        }
    }

    static class ValueHelper
    {
        public static bool ToBool(object v, bool def)
        {
            if (v == null) return def;
            if (v is bool) return (bool)v;
            if (v is byte || v is sbyte || v is short || v is ushort || v is int || v is uint || v is long || v is ulong)
            {
                try { return Convert.ToInt64(v, CultureInfo.InvariantCulture) != 0; } catch { return def; }
            }
            if (v is float || v is double || v is decimal)
            {
                try { return Convert.ToDouble(v, CultureInfo.InvariantCulture) != 0.0; } catch { return def; }
            }
            string s = Convert.ToString(v, CultureInfo.InvariantCulture);
            if (string.IsNullOrWhiteSpace(s)) return def;
            s = s.Trim();
            bool b;
            if (bool.TryParse(s, out b)) return b;
            if (s == "1" || string.Equals(s, "yes", StringComparison.OrdinalIgnoreCase)) return true;
            if (s == "0" || string.Equals(s, "no", StringComparison.OrdinalIgnoreCase)) return false;
            return def;
        }

        public static int ToInt32(object v, int def)
        {
            if (v == null) return def;
            if (v is int) return (int)v;
            int iv;
            if (int.TryParse(Convert.ToString(v, CultureInfo.InvariantCulture), NumberStyles.Integer, CultureInfo.InvariantCulture, out iv))
                return iv;
            double dv;
            if (double.TryParse(Convert.ToString(v, CultureInfo.InvariantCulture), NumberStyles.Float, CultureInfo.InvariantCulture, out dv) && !double.IsNaN(dv) && !double.IsInfinity(dv))
                return (int)Math.Round(dv);
            return def;
        }

        public static long ToInt64(object v, long def)
        {
            if (v == null) return def;
            if (v is long) return (long)v;
            long lv;
            if (long.TryParse(Convert.ToString(v, CultureInfo.InvariantCulture), NumberStyles.Integer, CultureInfo.InvariantCulture, out lv))
                return lv;
            double dv;
            if (double.TryParse(Convert.ToString(v, CultureInfo.InvariantCulture), NumberStyles.Float, CultureInfo.InvariantCulture, out dv) && !double.IsNaN(dv) && !double.IsInfinity(dv))
                return (long)Math.Round(dv);
            return def;
        }

        public static double ToDouble(object v, double def)
        {
            if (v == null) return def;
            if (v is double) return (double)v;
            double dv;
            if (double.TryParse(Convert.ToString(v, CultureInfo.InvariantCulture), NumberStyles.Float, CultureInfo.InvariantCulture, out dv) && !double.IsNaN(dv) && !double.IsInfinity(dv))
                return dv;
            return def;
        }

        public static bool GetBool(Dictionary<string, object> d, string key, bool def)
        {
            object v;
            if (d != null && d.TryGetValue(key, out v)) return ToBool(v, def);
            return def;
        }
    }

    static class UiHelper
    {
        public static string FormatBytes(double b)
        {
            if (b >= 1073741824.0) return string.Format("{0:0.00} GB", b / 1073741824.0);
            if (b >= 1048576.0) return string.Format("{0:0.0} MB", b / 1048576.0);
            if (b >= 1024.0) return string.Format("{0:0} KB", b / 1024.0);
            return string.Format("{0:0} B", b);
        }

        public static string GetDisplayName(string path)
        {
            if (string.IsNullOrEmpty(path)) return "未命名";
            try
            {
                string trimmed = path.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
                if (trimmed.Length == 2 && trimmed[1] == ':')
                    return trimmed + "\\";
                string name = Path.GetFileName(trimmed);
                return string.IsNullOrEmpty(name) ? path : name;
            }
            catch
            {
                return path;
            }
        }

        public static GraphicsPath CreateRoundedRect(Rectangle bounds, int radius)
        {
            var path = new GraphicsPath();
            int maxR = Math.Min(bounds.Width, bounds.Height) / 2;
            int r = Math.Max(1, Math.Min(radius, maxR));
            int d = r * 2;
            path.AddArc(bounds.X, bounds.Y, d, d, 180, 90);
            path.AddArc(bounds.Right - d, bounds.Y, d, d, 270, 90);
            path.AddArc(bounds.Right - d, bounds.Bottom - d, d, d, 0, 90);
            path.AddArc(bounds.X, bounds.Bottom - d, d, d, 90, 90);
            path.CloseFigure();
            return path;
        }

        public static void SetRoundedRegion(Control control, int radius)
        {
            if (control == null || control.IsDisposed || control.Width <= 2 || control.Height <= 2) return;
            using (var path = CreateRoundedRect(new Rectangle(0, 0, control.Width, control.Height), radius))
            {
                var oldRegion = control.Region;
                control.Region = new Region(path);
                if (oldRegion != null) oldRegion.Dispose();
            }
        }

        public static void RoundControl(Control control, int radius, Color? borderColor = null)
        {
            if (control == null || control.IsDisposed) return;
            SetRoundedRegion(control, radius);
            if (borderColor.HasValue)
            {
                Color bc = borderColor.Value;
                control.Paint += (s, e) =>
                {
                    if (control.Width <= 2 || control.Height <= 2) return;
                    e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
                    using (var path = CreateRoundedRect(new Rectangle(0, 0, control.Width - 1, control.Height - 1), radius))
                    using (var pen = new Pen(bc, 1f))
                        e.Graphics.DrawPath(pen, path);
                };
            }
        }

        public static bool ApplyWindowRounding(Form form, int fallbackRadius)
        {
            if (form == null || form.IsDisposed) return false;
            try
            {
                if (form.IsHandleCreated)
                {
                    int pref = NativeMethods.DWMWCP_ROUND;
                    int hr = NativeMethods.DwmSetWindowAttribute(form.Handle, NativeMethods.DWMWA_WINDOW_CORNER_PREFERENCE, ref pref, sizeof(int));
                    if (hr == 0)
                    {
                        // 细微浅灰原生边框（BGR 格式：#D8DEE8 -> 0x00E8DED8）
                        int borderBgr = 0x00E8DED8;
                        try { NativeMethods.DwmSetWindowAttribute(form.Handle, NativeMethods.DWMWA_BORDER_COLOR, ref borderBgr, sizeof(int)); } catch { }
                        var oldRegion = form.Region;
                        form.Region = null;
                        if (oldRegion != null) oldRegion.Dispose();
                        return true;
                    }
                }
            }
            catch { }
            SetRoundedRegion(form, fallbackRadius);
            return false;
        }

        public static void SetEllipseRegion(Control control)
        {
            if (control == null || control.IsDisposed) return;
            using (var path = new GraphicsPath())
            {
                path.AddEllipse(0, 0, control.Width, control.Height);
                var oldRegion = control.Region;
                control.Region = new Region(path);
                if (oldRegion != null) oldRegion.Dispose();
            }
        }

        public static void AttachWindowDrag(Form form, params Control[] handles)
        {
            if (form == null) return;
            bool dragging = false;
            Point dragStart = Point.Empty;
            MouseEventHandler down = (s, e) =>
            {
                if (e.Button == MouseButtons.Left)
                {
                    dragging = true;
                    Point mp = Control.MousePosition;
                    dragStart = new Point(mp.X - form.Left, mp.Y - form.Top);
                }
            };
            MouseEventHandler move = (s, e) =>
            {
                if (dragging)
                {
                    Point cur = Control.MousePosition;
                    form.Location = new Point(cur.X - dragStart.X, cur.Y - dragStart.Y);
                }
            };
            MouseEventHandler up = (s, e) => { dragging = false; };
            form.MouseDown += down;
            form.MouseMove += move;
            form.MouseUp += up;
            if (handles != null)
            {
                foreach (var c in handles)
                {
                    if (c == null) continue;
                    c.MouseDown += down;
                    c.MouseMove += move;
                    c.MouseUp += up;
                }
            }
        }

        public static void ClearAndDisposeControls(Control container)
        {
            if (container == null) return;
            while (container.Controls.Count > 0)
            {
                var child = container.Controls[0];
                container.Controls.RemoveAt(0);
                DisposeControlTree(child);
            }
        }

        private static void DisposeControlTree(Control c)
        {
            if (c == null) return;
            while (c.Controls.Count > 0)
            {
                var child = c.Controls[0];
                c.Controls.RemoveAt(0);
                DisposeControlTree(child);
            }
            try { c.Dispose(); } catch { }
        }

        public static void EnsureLocalIconCache(string localIconsDir)
        {
            try
            {
                Directory.CreateDirectory(localIconsDir);
                string dst = Path.Combine(localIconsDir, "midrop_logo.ico");
                if (File.Exists(dst)) return;
                string contExe = HyperConnectLocator.FindContinuityExe();
                if (string.IsNullOrEmpty(contExe)) return;
                string contDir = Path.GetDirectoryName(contExe);
                string[] candidates = new[]
                {
                    Path.Combine(contDir, @"Assets\midrop_logo.ico"),
                    Path.Combine(contDir, @"Assets\midrop\midrop_logo.ico")
                };
                foreach (var src in candidates)
                {
                    if (File.Exists(src))
                    {
                        File.Copy(src, dst, true);
                        break;
                    }
                }
            }
            catch { }
        }

        public static Bitmap CreateFallbackDeviceIcon(string kind, bool sameAccount)
        {
            var bmp = new Bitmap(128, 128);
            using (var g = Graphics.FromImage(bmp))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.PixelOffsetMode = PixelOffsetMode.HighQuality;
                g.Clear(Color.Transparent);

                Color accent = sameAccount ? Color.FromArgb(37, 118, 246) : Color.FromArgb(107, 119, 138);
                Color accentLight = sameAccount ? Color.FromArgb(92, 160, 255) : Color.FromArgb(164, 174, 190);
                Color screenTop = sameAccount ? Color.FromArgb(228, 241, 255) : Color.FromArgb(236, 240, 246);
                Color screenBot = sameAccount ? Color.FromArgb(174, 211, 255) : Color.FromArgb(212, 219, 230);
                Color frameTop = sameAccount ? Color.FromArgb(52, 64, 86) : Color.FromArgb(88, 97, 112);
                Color frameBot = sameAccount ? Color.FromArgb(30, 38, 52) : Color.FromArgb(62, 69, 82);

                using (var shadowBrush = new SolidBrush(Color.FromArgb(26, 20, 35, 60)))
                using (var brBezel = new LinearGradientBrush(new Rectangle(0, 0, 128, 128), frameTop, frameBot, 60f))
                using (var brScreen = new LinearGradientBrush(new Rectangle(0, 16, 128, 100), screenTop, screenBot, 90f))
                using (var brAccent = new SolidBrush(accent))
                using (var brGloss = new SolidBrush(Color.FromArgb(72, 255, 255, 255)))
                using (var penAccent = new Pen(accentLight, 2.2f))
                {
                    if (kind == "pad")
                    {
                        using (var sh = CreateRoundedRect(new Rectangle(18, 98, 92, 12), 6)) g.FillPath(shadowBrush, sh);
                        var body = new Rectangle(14, 22, 100, 78);
                        using (var p = CreateRoundedRect(body, 12)) g.FillPath(brBezel, p);
                        var scr = new Rectangle(21, 29, 86, 64);
                        using (var p = CreateRoundedRect(scr, 7))
                        {
                            g.FillPath(brScreen, p);
                            g.SetClip(p);
                            g.FillEllipse(brGloss, 10, 14, 78, 58);
                            g.FillEllipse(brAccent, 68, 54, 46, 46);
                            g.ResetClip();
                        }
                        using (var bBar = new SolidBrush(Color.FromArgb(140, 255, 255, 255)))
                        using (var p = CreateRoundedRect(new Rectangle(50, 86, 28, 4), 2)) g.FillPath(bBar, p);
                        g.FillEllipse(brAccent, 61, 24, 6, 4);
                    }
                    else if (kind == "pc")
                    {
                        using (var sh = CreateRoundedRect(new Rectangle(10, 98, 108, 11), 5)) g.FillPath(shadowBrush, sh);
                        var lid = new Rectangle(18, 22, 92, 62);
                        using (var p = CreateRoundedRect(lid, 8)) g.FillPath(brBezel, p);
                        var scr = new Rectangle(24, 28, 80, 50);
                        using (var p = CreateRoundedRect(scr, 4))
                        {
                            g.FillPath(brScreen, p);
                            g.SetClip(p);
                            g.FillEllipse(brGloss, 10, 16, 66, 46);
                            g.FillEllipse(brAccent, 70, 46, 44, 44);
                            g.ResetClip();
                        }
                        using (var pBase = CreateRoundedRect(new Rectangle(8, 84, 112, 10), 4))
                        using (var brBase = new LinearGradientBrush(new Rectangle(8, 84, 112, 10), Color.FromArgb(228, 233, 242), Color.FromArgb(176, 186, 202), 90f))
                            g.FillPath(brBase, pBase);
                        using (var pNotch = CreateRoundedRect(new Rectangle(52, 84, 24, 4), 2))
                        using (var brN = new SolidBrush(Color.FromArgb(145, 156, 174)))
                            g.FillPath(brN, pNotch);
                        g.DrawLine(penAccent, 32, 94, 96, 94);
                    }
                    else
                    {
                        using (var sh = CreateRoundedRect(new Rectangle(36, 106, 56, 12), 6)) g.FillPath(shadowBrush, sh);
                        var body = new Rectangle(34, 12, 60, 98);
                        using (var p = CreateRoundedRect(body, 13)) g.FillPath(brBezel, p);
                        var scr = new Rectangle(39, 17, 50, 88);
                        using (var p = CreateRoundedRect(scr, 9))
                        {
                            g.FillPath(brScreen, p);
                            g.SetClip(p);
                            g.FillEllipse(brGloss, 24, 6, 58, 72);
                            g.FillEllipse(brAccent, 52, 58, 52, 52);
                            g.ResetClip();
                        }
                        using (var brPill = new SolidBrush(Color.FromArgb(30, 36, 46)))
                        using (var p = CreateRoundedRect(new Rectangle(55, 22, 18, 5), 2))
                            g.FillPath(brPill, p);
                        using (var bBar = new SolidBrush(Color.FromArgb(180, 255, 255, 255)))
                        using (var p = CreateRoundedRect(new Rectangle(53, 98, 22, 3), 1))
                            g.FillPath(bBar, p);
                    }
                }
            }
            return bmp;
        }

        public static Color ResolveOpaqueBackColor(Control c)
        {
            var cur = c != null ? c.Parent : null;
            while (cur != null)
            {
                var rcp = cur as RoundedCardPanel;
                if (rcp != null)
                {
                    Color cc = rcp.CardBackColor;
                    if (cc.A == 255) return cc;
                }
                Color bc = cur.BackColor;
                if (bc.A == 255 && bc != Color.Transparent)
                    return bc;
                cur = cur.Parent;
            }
            return Color.FromArgb(252, 253, 255);
        }

        public static string ComputeShortUrlHash(string url)
        {
            if (string.IsNullOrEmpty(url)) return "";
            using (var sha = SHA256.Create())
            {
                byte[] h = sha.ComputeHash(Encoding.UTF8.GetBytes(url));
                var sb = new StringBuilder();
                for (int i = 0; i < 8 && i < h.Length; i++) sb.Append(h[i].ToString("x2"));
                return sb.ToString();
            }
        }

        public static bool SaveResizedAvatarPng(Bitmap src, string targetPath, int maxDim)
        {
            if (src == null || string.IsNullOrEmpty(targetPath)) return false;
            try
            {
                int dim = Math.Max(64, maxDim);
                int srcW = src.Width;
                int srcH = src.Height;
                if (srcW <= 0 || srcH <= 0) return false;
                int side = Math.Min(srcW, srcH);
                int cropX = (srcW - side) / 2;
                int cropY = (srcH - side) / 2;
                int outDim = Math.Min(dim, side);

                string dir = Path.GetDirectoryName(targetPath);
                if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                string tmp = targetPath + ".tmp";
                using (var dest = new Bitmap(outDim, outDim))
                using (var g = Graphics.FromImage(dest))
                {
                    g.SmoothingMode = SmoothingMode.AntiAlias;
                    g.InterpolationMode = InterpolationMode.HighQualityBicubic;
                    g.PixelOffsetMode = PixelOffsetMode.HighQuality;
                    g.DrawImage(src, new Rectangle(0, 0, outDim, outDim), new Rectangle(cropX, cropY, side, side), GraphicsUnit.Pixel);
                    dest.Save(tmp, System.Drawing.Imaging.ImageFormat.Png);
                }
                if (File.Exists(targetPath))
                    File.Replace(tmp, targetPath, null);
                else
                    File.Move(tmp, targetPath);
                return true;
            }
            catch
            {
                return false;
            }
        }

        public static Label CreateQuietLink(string text, Font font, Color normalColor, Color hoverColor, EventHandler onClick)
        {
            var lbl = new Label
            {
                Text = text,
                ForeColor = normalColor,
                BackColor = Color.Transparent,
                Font = font,
                Cursor = Cursors.Hand,
                AutoSize = true,
                UseCompatibleTextRendering = false
            };
            lbl.MouseEnter += (s, e) => { lbl.ForeColor = hoverColor; };
            lbl.MouseLeave += (s, e) => { lbl.ForeColor = normalColor; };
            if (onClick != null) lbl.Click += onClick;
            return lbl;
        }

        public static Bitmap CreateCircularAvatar(Image source, string initialText, int size)
        {
            var bmp = new Bitmap(size, size);
            using (var g = Graphics.FromImage(bmp))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.Clear(Color.Transparent);
                using (var path = new GraphicsPath())
                {
                    path.AddEllipse(1, 1, size - 2, size - 2);
                    g.SetClip(path);
                    if (source != null)
                    {
                        g.InterpolationMode = InterpolationMode.HighQualityBicubic;
                        g.DrawImage(source, 0, 0, size, size);
                    }
                    else
                    {
                        using (var br = new LinearGradientBrush(new Rectangle(0, 0, size, size), Color.FromArgb(218, 232, 255), Color.FromArgb(186, 212, 255), 45f))
                            g.FillEllipse(br, 0, 0, size, size);
                        if (!string.IsNullOrEmpty(initialText))
                        {
                            using (var f = new Font("Microsoft YaHei UI", Math.Max(10f, size * 0.42f), FontStyle.Bold, GraphicsUnit.Pixel))
                            using (var brTxt = new SolidBrush(Color.FromArgb(37, 118, 246)))
                            using (var sf = new StringFormat { Alignment = StringAlignment.Center, LineAlignment = StringAlignment.Center })
                                g.DrawString(initialText.Substring(0, 1).ToUpperInvariant(), f, brTxt, new RectangleF(0, 0, size, size), sf);
                        }
                        else
                        {
                            using (var brIcon = new SolidBrush(Color.FromArgb(37, 118, 246)))
                            {
                                int hw = (int)(size * 0.34f);
                                g.FillEllipse(brIcon, (size - hw) / 2, (int)(size * 0.24f), hw, hw);
                                int bw = (int)(size * 0.62f);
                                g.FillEllipse(brIcon, (size - bw) / 2, (int)(size * 0.62f), bw, (int)(size * 0.52f));
                            }
                        }
                    }
                    g.ResetClip();
                    using (var pen = new Pen(Color.FromArgb(210, 222, 240), 1f))
                        g.DrawEllipse(pen, 1, 1, size - 2, size - 2);
                }
            }
            return bmp;
        }

        public static Bitmap CreateQrPlaceholderBitmap(int size, string label)
        {
            var bmp = new Bitmap(size, size);
            using (var g = Graphics.FromImage(bmp))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.Clear(Color.FromArgb(247, 249, 253));
                using (var pen = new Pen(Color.FromArgb(216, 224, 236), 1.5f))
                using (var path = CreateRoundedRect(new Rectangle(2, 2, size - 4, size - 4), 10))
                {
                    pen.DashStyle = DashStyle.Dash;
                    g.DrawPath(pen, path);
                }
                using (var f = new Font("Microsoft YaHei UI", Math.Max(11f, size * 0.068f), FontStyle.Regular, GraphicsUnit.Pixel))
                using (var br = new SolidBrush(Color.FromArgb(110, 120, 136)))
                using (var sf = new StringFormat { Alignment = StringAlignment.Center, LineAlignment = StringAlignment.Center })
                    g.DrawString(label ?? "", f, br, new RectangleF(12, 12, size - 24, size - 24), sf);
            }
            return bmp;
        }

        public static Icon LoadAppIcon(string iconsDir)
        {
            // 1. 优先尝试运行目录或本地缓存 icons\midrop_logo.ico（由本机原版运行时提取，不随开源包分发）
            string[] dirs = new[] { iconsDir, StateStore.LocalIconsDir };
            foreach (var d in dirs)
            {
                try
                {
                    if (string.IsNullOrEmpty(d)) continue;
                    string icoPath = Path.Combine(d, "midrop_logo.ico");
                    if (File.Exists(icoPath)) return new Icon(icoPath);
                }
                catch { }
            }

            // 2. 尝试 EXE 内嵌图标（原创矢量多分辨率图标）
            try
            {
                string exePath = Process.GetCurrentProcess().MainModule.FileName;
                var extracted = Icon.ExtractAssociatedIcon(exePath);
                if (extracted != null) return extracted;
            }
            catch { }

            // 3. 内存绘制兜底（安全销毁 HICON）
            using (var bmp = new Bitmap(32, 32))
            using (var g = Graphics.FromImage(bmp))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.Clear(Color.Transparent);
                using (var path = CreateRoundedRect(new Rectangle(2, 2, 28, 28), 8))
                using (var br = new SolidBrush(Color.FromArgb(37, 118, 246)))
                    g.FillPath(br, path);
                using (var pen = new Pen(Color.White, 2.6f))
                {
                    pen.StartCap = LineCap.Round;
                    pen.EndCap = LineCap.Round;
                    g.DrawLine(pen, 9, 13, 21, 13);
                    g.DrawLine(pen, 17, 9, 21, 13);
                    g.DrawLine(pen, 23, 19, 11, 19);
                    g.DrawLine(pen, 15, 23, 11, 19);
                }
                IntPtr hIcon = bmp.GetHicon();
                try
                {
                    using (var temp = Icon.FromHandle(hIcon))
                        return (Icon)temp.Clone();
                }
                finally
                {
                    NativeMethods.DestroyIcon(hIcon);
                }
            }
        }
    }

    /// <summary>
    /// 浅色现代圆角开关控件（用于第二界面偏好设置与未来扩展功能）
    /// </summary>
    class ModernToggle : Control
    {
        private bool _checked = false;
        private bool _hovered = false;
        public event EventHandler CheckedChanged;

        public bool Checked
        {
            get { return _checked; }
            set
            {
                if (_checked == value) return;
                _checked = value;
                Invalidate();
                var h = CheckedChanged;
                if (h != null) h(this, EventArgs.Empty);
            }
        }

        public ModernToggle()
        {
            SetStyle(ControlStyles.UserPaint | ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.SupportsTransparentBackColor, true);
            BackColor = Color.Transparent;
            Cursor = Cursors.Hand;
            Size = new Size(40, 22);
            TabStop = true;
        }

        protected override void OnClick(EventArgs e)
        {
            base.OnClick(e);
            if (Enabled) Checked = !Checked;
        }

        protected override void OnKeyDown(KeyEventArgs e)
        {
            base.OnKeyDown(e);
            if (Enabled && (e.KeyCode == Keys.Space || e.KeyCode == Keys.Enter))
            {
                Checked = !Checked;
                e.Handled = true;
            }
        }

        protected override void OnMouseEnter(EventArgs e) { base.OnMouseEnter(e); _hovered = true; Invalidate(); }
        protected override void OnMouseLeave(EventArgs e) { base.OnMouseLeave(e); _hovered = false; Invalidate(); }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            var g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.Clear(UiHelper.ResolveOpaqueBackColor(this));

            int w = Width;
            int h = Height;
            if (w < 16 || h < 12) return;

            var trackRect = new Rectangle(1, 1, w - 3, h - 3);
            Color trackColor = !Enabled
                ? Color.FromArgb(220, 226, 236)
                : (_checked
                    ? (_hovered ? Color.FromArgb(25, 103, 228) : Color.FromArgb(37, 118, 246))
                    : (_hovered ? Color.FromArgb(182, 192, 208) : Color.FromArgb(203, 213, 225)));

            using (var path = UiHelper.CreateRoundedRect(trackRect, trackRect.Height / 2))
            using (var br = new SolidBrush(trackColor))
                g.FillPath(br, path);

            int knobSize = trackRect.Height - 4;
            int knobX = _checked ? (trackRect.Right - knobSize - 2) : (trackRect.Left + 2);
            int knobY = trackRect.Top + 2;
            using (var brKnob = new SolidBrush(Color.White))
            using (var penKnob = new Pen(Color.FromArgb(40, 15, 23, 42), 1f))
            {
                g.FillEllipse(brKnob, knobX, knobY, knobSize, knobSize);
                g.DrawEllipse(penKnob, knobX, knobY, knobSize, knobSize);
            }
        }
    }

    /// <summary>
    /// 抗锯齿圆角按钮（真实运行与截图导出均呈现平滑圆角，消除 Control.Region 锯齿）
    /// </summary>
    class RoundedButton : Button
    {
        public int CornerRadius = 10;
        public Color NormalBackColor = Color.FromArgb(37, 118, 246);
        public Color HoverBackColor = Color.FromArgb(25, 103, 228);
        public Color DisabledBackColor = Color.FromArgb(204, 214, 228);
        public Color BorderColor = Color.Empty;
        private bool _hovered = false;

        public RoundedButton()
        {
            SetStyle(ControlStyles.UserPaint | ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.SupportsTransparentBackColor, true);
            FlatStyle = FlatStyle.Flat;
            FlatAppearance.BorderSize = 0;
            BackColor = Color.Transparent;
            Cursor = Cursors.Hand;
            TabStop = false;
        }

        protected override void OnMouseEnter(EventArgs e) { base.OnMouseEnter(e); _hovered = true; Invalidate(); }
        protected override void OnMouseLeave(EventArgs e) { base.OnMouseLeave(e); _hovered = false; Invalidate(); }
        protected override void OnEnabledChanged(EventArgs e) { base.OnEnabledChanged(e); Invalidate(); }
        protected override void OnTextChanged(EventArgs e) { base.OnTextChanged(e); Invalidate(); }

        protected override void OnPaint(PaintEventArgs e)
        {
            var g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.Clear(UiHelper.ResolveOpaqueBackColor(this));

            var rect = new Rectangle(0, 0, Width - 1, Height - 1);
            Color fill = !Enabled ? DisabledBackColor : (_hovered ? HoverBackColor : NormalBackColor);
            using (var path = UiHelper.CreateRoundedRect(rect, CornerRadius))
            using (var br = new SolidBrush(fill))
            {
                g.FillPath(br, path);
                if (!BorderColor.IsEmpty && BorderColor.A > 0)
                {
                    using (var pen = new Pen(BorderColor, 1f))
                        g.DrawPath(pen, path);
                }
            }
            Color textColor = !Enabled ? Color.FromArgb(148, 158, 172) : ForeColor;
            TextRenderer.DrawText(g, Text ?? "", Font, rect, textColor, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.SingleLine | TextFormatFlags.NoPrefix | TextFormatFlags.EndEllipsis);
        }
    }

    /// <summary>
    /// 抗锯齿圆角徽章/胶囊标签
    /// </summary>
    class RoundedPillLabel : Label
    {
        public int CornerRadius = 6;
        public Color PillBackColor = Color.Transparent;
        public Color PillBorderColor = Color.Empty;

        public RoundedPillLabel()
        {
            SetStyle(ControlStyles.UserPaint | ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.SupportsTransparentBackColor, true);
            BackColor = Color.Transparent;
            TextAlign = ContentAlignment.MiddleCenter;
            UseCompatibleTextRendering = false;
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            var g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.Clear(UiHelper.ResolveOpaqueBackColor(this));

            var rect = new Rectangle(0, 0, Width - 1, Height - 1);
            if (!PillBackColor.IsEmpty && PillBackColor.A > 0)
            {
                using (var path = UiHelper.CreateRoundedRect(rect, CornerRadius))
                using (var br = new SolidBrush(PillBackColor))
                {
                    g.FillPath(br, path);
                    if (!PillBorderColor.IsEmpty && PillBorderColor.A > 0)
                    {
                        using (var pen = new Pen(PillBorderColor, 1f))
                            g.DrawPath(pen, path);
                    }
                }
            }
            TextRenderer.DrawText(g, Text ?? "", Font, rect, ForeColor, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.SingleLine | TextFormatFlags.NoPrefix | TextFormatFlags.EndEllipsis);
        }
    }

    /// <summary>
    /// 抗锯齿圆角卡片容器（真实运行与截图导出均平滑无锯齿）
    /// </summary>
    class RoundedCardPanel : Panel
    {
        public int CornerRadius = 12;
        public Color CardBackColor = Color.FromArgb(242, 246, 252);
        public Color CardBorderColor = Color.FromArgb(228, 234, 244);

        public RoundedCardPanel()
        {
            SetStyle(ControlStyles.UserPaint | ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.SupportsTransparentBackColor, true);
            BackColor = Color.Transparent;
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            var g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.Clear(UiHelper.ResolveOpaqueBackColor(this));
            var rect = new Rectangle(0, 0, Width - 1, Height - 1);
            using (var path = UiHelper.CreateRoundedRect(rect, CornerRadius))
            using (var br = new SolidBrush(CardBackColor))
            {
                g.FillPath(br, path);
                if (!CardBorderColor.IsEmpty && CardBorderColor.A > 0)
                {
                    using (var pen = new Pen(CardBorderColor, 1f))
                        g.DrawPath(pen, path);
                }
            }
        }
    }

    /// <summary>
    /// 统一的三步向导顶栏（1 账号登录 → 2 偏好设置 → 3 启动运行）
    /// </summary>
    static class StepHeaderHelper
    {
        public static Control[] Attach(
            Form form,
            float dpi,
            int activeStep,
            string subtitle,
            Font fontTitle,
            Font fontSmall,
            Font fontClose,
            Action onClose,
            out Label subtitleLabel)
        {
            Func<int, int> S = px => (int)Math.Round(px * dpi);
            var dragTargets = new List<Control>();

            var lblTitle = new Label
            {
                Text = Program.AppTitle,
                ForeColor = Color.FromArgb(24, 28, 34),
                Font = fontTitle,
                Location = new Point(S(22), S(16)),
                Size = new Size(S(190), S(26)),
                UseCompatibleTextRendering = false
            };

            subtitleLabel = new Label
            {
                Text = subtitle ?? ("v" + Program.AppVersion),
                ForeColor = Color.FromArgb(128, 138, 152),
                Font = fontSmall,
                Location = new Point(S(212), S(20)),
                Size = new Size(S(178), S(20)),
                TextAlign = ContentAlignment.MiddleRight,
                UseCompatibleTextRendering = false
            };

            var btnClose = new RoundedButton
            {
                Text = "×",
                ForeColor = Color.FromArgb(110, 118, 129),
                NormalBackColor = form.BackColor,
                HoverBackColor = Color.FromArgb(236, 240, 246),
                CornerRadius = S(6),
                Font = fontClose,
                Location = new Point(S(402), S(13)),
                Size = new Size(S(30), S(28))
            };
            btnClose.Click += (s, e) => { if (onClose != null) onClose(); };

            // 三步进度条
            var strip = new RoundedCardPanel
            {
                Location = new Point(S(22), S(50)),
                Size = new Size(S(404), S(32)),
                CornerRadius = S(8),
                CardBackColor = Color.FromArgb(242, 246, 252),
                CardBorderColor = Color.FromArgb(228, 234, 244)
            };

            string[] labels = new[] { "1 账号登录", "2 偏好设置", "3 启动运行" };
            int segW = S(130);
            int startX = S(4);
            for (int i = 0; i < 3; i++)
            {
                int stepNum = i + 1;
                bool isActive = stepNum == activeStep;
                bool isDone = stepNum < activeStep;
                var pill = new RoundedPillLabel
                {
                    Text = isDone ? ("✓ " + labels[i].Substring(2)) : labels[i],
                    Font = fontSmall,
                    CornerRadius = S(6),
                    Location = new Point(startX + i * S(133), S(4)),
                    Size = new Size(segW, S(24)),
                    ForeColor = isActive
                        ? Color.White
                        : (isDone ? Color.FromArgb(22, 130, 74) : Color.FromArgb(124, 134, 148)),
                    PillBackColor = isActive
                        ? Color.FromArgb(37, 118, 246)
                        : (isDone ? Color.FromArgb(228, 247, 236) : Color.Transparent)
                };
                strip.Controls.Add(pill);
                dragTargets.Add(pill);
            }

            form.Controls.Add(lblTitle);
            form.Controls.Add(subtitleLabel);
            form.Controls.Add(btnClose);
            form.Controls.Add(strip);

            dragTargets.Add(lblTitle);
            dragTargets.Add(subtitleLabel);
            dragTargets.Add(strip);
            return dragTargets.ToArray();
        }
    }

    /// <summary>
    /// 第一界面（账号登录）：极简聚焦于账号状态与内置官方扫码，零冗余按钮
    /// </summary>
    class AccountLoginForm : Form
    {
        private readonly float _dpi;
        private readonly string _localIconsDir;
        private readonly string _deviceId;
        private readonly Func<Task<AccountInfo>> _fetchAccount;
        private readonly Func<StoredAccount, Task> _onQrLoginSuccess;
        private readonly Action<string, string, string> _onProfileRefreshed;
        private readonly Func<Task> _onLogout;
        private readonly Action _stopOfficialAndTakeOver;
        private readonly Func<Task<int>> _refreshOnlineCount;
        private readonly Action _goToSettingsStage;
        private readonly Action _requestReconnect;
        private readonly bool _previewMode;
        private bool _allowClose = false;
        private bool _nativeRound = false;
        private bool _officialRunning = false;
        private bool _loggedIn = false;
        private bool _disconnected = false;
        private int _refreshGen = 0;
        private string _activeAvatarKey = "";
        private string _downloadingAvatarKey = "";
        private string _displayAccountName = "正在检测小米账号...";
        private Color _statusDotColor = Color.FromArgb(180, 188, 200);
        private readonly ConcurrentDictionary<string, DateTime> _avatarRetryAfterUtc = new ConcurrentDictionary<string, DateTime>(StringComparer.OrdinalIgnoreCase);
        private CancellationTokenSource _qrCts;
        private DateTime _qrExpiresAtUtc = DateTime.MinValue;
        private readonly System.Windows.Forms.Timer _qrCountdownTimer;

        private Label _lblVer;
        private readonly Panel _statusPanel;
        private readonly PictureBox _picAvatar;
        private readonly Panel _statusRow;
        private readonly Label _lblAccountSub;
        private readonly RoundedPillLabel _lblServicePill;
        private readonly FlowLayoutPanel _linksFlow;
        private readonly RoundedButton _btnPrimary;
        private readonly Label _lblBottomHint;
        private readonly Label _lnkSkip;

        private readonly Panel _qrPanel;
        private readonly PictureBox _picQr;
        private readonly Label _lblQrTitle;
        private readonly Label _lblQrStatus;
        private readonly Label _lblQrCountdown;
        private readonly RoundedButton _btnQrRefresh;
        private readonly Label _lnkQrBack;

        private readonly Icon _ownedIcon;
        private readonly Font _fontTitle;
        private readonly Font _fontSub;
        private readonly Font _fontCardTitle;
        private readonly Font _fontBody;
        private readonly Font _fontBtnBold;
        private readonly Font _fontSmall;
        private readonly Font _fontClose;

        private int S(int px) { return (int)Math.Round(px * _dpi); }

        public void AllowClose()
        {
            _allowClose = true;
            CancelQrFlow();
        }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            CancelQrFlow();
            if (!_allowClose && e.CloseReason == CloseReason.UserClosing)
            {
                e.Cancel = true;
                Hide();
                return;
            }
            base.OnFormClosing(e);
        }

        protected override void OnVisibleChanged(EventArgs e)
        {
            base.OnVisibleChanged(e);
            if (!Visible) CancelQrFlow();
        }

        public AccountLoginForm(
            string iconsDir,
            string deviceId,
            Func<Task<AccountInfo>> fetchAccount,
            Func<StoredAccount, Task> onQrLoginSuccess,
            Action<string, string, string> onProfileRefreshed,
            Func<Task> onLogout,
            Action stopOfficialAndTakeOver,
            Func<Task<int>> refreshOnlineCount,
            Action goToSettingsStage,
            Action requestReconnect,
            bool previewMode = false)
        {
            _localIconsDir = iconsDir;
            _deviceId = deviceId;
            _fetchAccount = fetchAccount;
            _onQrLoginSuccess = onQrLoginSuccess;
            _onProfileRefreshed = onProfileRefreshed;
            _onLogout = onLogout;
            _stopOfficialAndTakeOver = stopOfficialAndTakeOver;
            _refreshOnlineCount = refreshOnlineCount;
            _goToSettingsStage = goToSettingsStage;
            _requestReconnect = requestReconnect;
            _previewMode = previewMode;
            using (var g = Graphics.FromHwnd(IntPtr.Zero)) _dpi = g.DpiX / 96.0f;

            _fontTitle = new Font("Microsoft YaHei UI", 12f, FontStyle.Bold, GraphicsUnit.Point);
            _fontSub = new Font("Microsoft YaHei UI", 8.2f, FontStyle.Regular, GraphicsUnit.Point);
            _fontCardTitle = new Font("Microsoft YaHei UI", 11.5f, FontStyle.Bold, GraphicsUnit.Point);
            _fontBody = new Font("Microsoft YaHei UI", 8.8f, FontStyle.Regular, GraphicsUnit.Point);
            _fontBtnBold = new Font("Microsoft YaHei UI", 9.8f, FontStyle.Bold, GraphicsUnit.Point);
            _fontSmall = new Font("Microsoft YaHei UI", 8.1f, FontStyle.Regular, GraphicsUnit.Point);
            _fontClose = new Font("Segoe UI", 12f, FontStyle.Regular, GraphicsUnit.Point);

            _qrCountdownTimer = new System.Windows.Forms.Timer { Interval = 1000 };
            _qrCountdownTimer.Tick += (s, e) => UpdateQrCountdown();

            AutoScaleMode = AutoScaleMode.None;
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.CenterScreen;
            ShowInTaskbar = !previewMode;
            Text = Program.AppTitle + " · 账号登录";
            BackColor = Color.FromArgb(252, 253, 255);
            Size = new Size(S(448), S(516));
            DoubleBuffered = true;
            KeyPreview = true;
            _ownedIcon = UiHelper.LoadAppIcon(iconsDir);
            Icon = _ownedIcon;

            var headerDrags = StepHeaderHelper.Attach(
                this, _dpi, 1, "v" + Program.AppVersion + " · 轻量后台版",
                _fontTitle, _fontSmall, _fontClose,
                () => { CancelQrFlow(); Hide(); },
                out _lblVer);

            // === 视图 1：账号登录主卡片 ===
            _statusPanel = new Panel
            {
                Location = new Point(0, S(92)),
                Size = new Size(S(448), S(416)),
                BackColor = Color.Transparent
            };

            var card = new RoundedCardPanel
            {
                Location = new Point(S(22), S(14)),
                Size = new Size(S(404), S(238)),
                CornerRadius = S(12),
                CardBackColor = Color.FromArgb(242, 246, 252),
                CardBorderColor = Color.FromArgb(228, 234, 244)
            };

            _picAvatar = new PictureBox
            {
                Location = new Point(S(162), S(26)),
                Size = new Size(S(80), S(80)),
                SizeMode = PictureBoxSizeMode.Zoom,
                BackColor = Color.FromArgb(242, 246, 252),
                Image = UiHelper.CreateCircularAvatar(null, "", S(80))
            };

            _statusRow = new Panel
            {
                Location = new Point(S(20), S(118)),
                Size = new Size(S(364), S(28)),
                BackColor = Color.FromArgb(242, 246, 252)
            };
            _statusRow.Paint += (s, e) =>
            {
                var g = e.Graphics;
                g.SmoothingMode = SmoothingMode.AntiAlias;
                string txt = _displayAccountName ?? "";
                var measured = TextRenderer.MeasureText(g, txt, _fontCardTitle, new Size(S(320), S(28)), TextFormatFlags.SingleLine | TextFormatFlags.NoPrefix | TextFormatFlags.EndEllipsis);
                int dotD = S(9);
                int gap = S(7);
                int totalW = dotD + gap + Math.Min(measured.Width, S(320));
                int startX = Math.Max(S(8), (_statusRow.Width - totalW) / 2);
                int dotY = (_statusRow.Height - dotD) / 2;
                using (var br = new SolidBrush(_statusDotColor))
                    g.FillEllipse(br, startX, dotY, dotD, dotD);
                var textRect = new Rectangle(startX + dotD + gap, 0, Math.Min(measured.Width + S(4), _statusRow.Width - startX - dotD - gap - S(4)), _statusRow.Height);
                TextRenderer.DrawText(g, txt, _fontCardTitle, textRect, Color.FromArgb(24, 28, 34), TextFormatFlags.VerticalCenter | TextFormatFlags.SingleLine | TextFormatFlags.NoPrefix | TextFormatFlags.EndEllipsis);
            };

            _lblAccountSub = new Label
            {
                Text = "正在连接小米互联原生服务...",
                ForeColor = Color.FromArgb(90, 99, 114),
                BackColor = Color.FromArgb(242, 246, 252),
                Font = _fontBody,
                Location = new Point(S(24), S(150)),
                Size = new Size(S(356), S(22)),
                TextAlign = ContentAlignment.MiddleCenter,
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            _lblServicePill = new RoundedPillLabel
            {
                Text = "双向文件互传 · 跨设备剪贴板同步",
                ForeColor = Color.FromArgb(37, 118, 246),
                PillBackColor = Color.FromArgb(232, 241, 255),
                CornerRadius = S(13),
                Font = _fontSmall,
                Location = new Point(S(52), S(186)),
                Size = new Size(S(300), S(26))
            };

            card.Controls.Add(_picAvatar);
            card.Controls.Add(_statusRow);
            card.Controls.Add(_lblAccountSub);
            card.Controls.Add(_lblServicePill);

            // 轻量文字操作行（不堆砌大按钮）
            _linksFlow = new FlowLayoutPanel
            {
                Location = new Point(S(22), S(266)),
                Size = new Size(S(404), S(26)),
                BackColor = Color.Transparent,
                FlowDirection = FlowDirection.LeftToRight,
                WrapContents = false,
                Padding = new Padding(0),
                Margin = new Padding(0)
            };
            RebuildActionLinks();

            // 单一主按钮
            _btnPrimary = new RoundedButton
            {
                Text = "扫码登录小米账号",
                ForeColor = Color.White,
                NormalBackColor = Color.FromArgb(37, 118, 246),
                HoverBackColor = Color.FromArgb(25, 103, 228),
                CornerRadius = S(10),
                Font = _fontBtnBold,
                Location = new Point(S(22), S(324)),
                Size = new Size(S(404), S(44))
            };
            _btnPrimary.Click += async (s, e) => await OnPrimaryClickAsync();

            _lnkSkip = UiHelper.CreateQuietLink(
                "暂不登录，先去偏好设置 →",
                _fontSmall,
                Color.FromArgb(100, 112, 128),
                Color.FromArgb(37, 118, 246),
                (s, e) => TransitionToSettingsWindow());
            _lnkSkip.AutoSize = false;
            _lnkSkip.TextAlign = ContentAlignment.MiddleCenter;
            _lnkSkip.Location = new Point(S(22), S(378));
            _lnkSkip.Size = new Size(S(404), S(24));

            _lblBottomHint = new Label
            {
                Text = "凭据以 Windows DPAPI 本机加密保存，不接触或上传任何密码",
                ForeColor = Color.FromArgb(132, 142, 156),
                Font = _fontSmall,
                Location = new Point(S(22), S(378)),
                Size = new Size(S(404), S(24)),
                TextAlign = ContentAlignment.MiddleCenter,
                Visible = false,
                UseCompatibleTextRendering = false
            };

            _statusPanel.Controls.Add(card);
            _statusPanel.Controls.Add(_linksFlow);
            _statusPanel.Controls.Add(_btnPrimary);
            _statusPanel.Controls.Add(_lnkSkip);
            _statusPanel.Controls.Add(_lblBottomHint);

            // === 视图 2：内置官方扫码登录 ===
            _qrPanel = new Panel
            {
                Location = new Point(0, S(92)),
                Size = new Size(S(448), S(416)),
                BackColor = Color.Transparent,
                Visible = false
            };

            _lblQrTitle = new Label
            {
                Text = "使用小米手机扫码登录",
                ForeColor = Color.FromArgb(24, 28, 34),
                Font = _fontCardTitle,
                Location = new Point(S(22), S(14)),
                Size = new Size(S(404), S(26)),
                TextAlign = ContentAlignment.MiddleCenter,
                UseCompatibleTextRendering = false
            };

            var qrCard = new RoundedCardPanel
            {
                Location = new Point(S(119), S(48)),
                Size = new Size(S(210), S(210)),
                CornerRadius = S(12),
                CardBackColor = Color.White,
                CardBorderColor = Color.FromArgb(218, 226, 238)
            };

            _picQr = new PictureBox
            {
                Location = new Point(S(13), S(13)),
                Size = new Size(S(184), S(184)),
                SizeMode = PictureBoxSizeMode.Zoom,
                BackColor = Color.White,
                Image = UiHelper.CreateQrPlaceholderBitmap(S(184), "正在加载二维码...")
            };
            qrCard.Controls.Add(_picQr);

            _lblQrStatus = new Label
            {
                Text = "正在向小米账号获取登录二维码...",
                ForeColor = Color.FromArgb(72, 80, 92),
                Font = _fontBody,
                Location = new Point(S(22), S(268)),
                Size = new Size(S(404), S(36)),
                TextAlign = ContentAlignment.TopCenter,
                UseCompatibleTextRendering = false
            };

            _lblQrCountdown = new Label
            {
                Text = "",
                ForeColor = Color.FromArgb(132, 140, 152),
                Font = _fontSmall,
                Location = new Point(S(22), S(304)),
                Size = new Size(S(404), S(18)),
                TextAlign = ContentAlignment.MiddleCenter,
                UseCompatibleTextRendering = false
            };

            _btnQrRefresh = new RoundedButton
            {
                Text = "刷新二维码",
                ForeColor = Color.White,
                NormalBackColor = Color.FromArgb(37, 118, 246),
                HoverBackColor = Color.FromArgb(25, 103, 228),
                CornerRadius = S(10),
                Font = _fontBtnBold,
                Location = new Point(S(22), S(330)),
                Size = new Size(S(404), S(42))
            };
            _btnQrRefresh.Click += async (s, e) => await StartQrLoginFlowAsync();

            _lnkQrBack = UiHelper.CreateQuietLink(
                "← 返回账号登录",
                _fontSmall,
                Color.FromArgb(100, 112, 128),
                Color.FromArgb(37, 118, 246),
                (s, e) => ShowStatusView(true));
            _lnkQrBack.AutoSize = false;
            _lnkQrBack.TextAlign = ContentAlignment.MiddleCenter;
            _lnkQrBack.Location = new Point(S(22), S(380));
            _lnkQrBack.Size = new Size(S(404), S(24));

            _qrPanel.Controls.Add(_lblQrTitle);
            _qrPanel.Controls.Add(qrCard);
            _qrPanel.Controls.Add(_lblQrStatus);
            _qrPanel.Controls.Add(_lblQrCountdown);
            _qrPanel.Controls.Add(_btnQrRefresh);
            _qrPanel.Controls.Add(_lnkQrBack);

            Controls.Add(_statusPanel);
            Controls.Add(_qrPanel);

            KeyDown += (s, e) =>
            {
                if (e.KeyCode == Keys.Escape)
                {
                    if (_qrPanel.Visible) ShowStatusView(false);
                    else Hide();
                }
            };

            var drags = new List<Control>(headerDrags) { _statusPanel, card, _statusRow, _lblAccountSub, _lblServicePill, _lblBottomHint, _qrPanel, _lblQrTitle };
            UiHelper.AttachWindowDrag(this, drags.ToArray());
        }

        private void SetAccountDisplayName(string name, Color dotColor)
        {
            _displayAccountName = name ?? "";
            _statusDotColor = dotColor;
            if (_statusRow != null && !_statusRow.IsDisposed) _statusRow.Invalidate();
        }

        private void RebuildActionLinks()
        {
            if (_linksFlow == null || _linksFlow.IsDisposed) return;
            _linksFlow.SuspendLayout();
            while (_linksFlow.Controls.Count > 0)
            {
                var c = _linksFlow.Controls[0];
                _linksFlow.Controls.RemoveAt(0);
                c.Dispose();
            }

            var items = new List<KeyValuePair<string, EventHandler>>();
            if (_disconnected && !_officialRunning)
            {
                items.Add(new KeyValuePair<string, EventHandler>("重试连接", async (s, e) => await OnReconnectClickAsync()));
                items.Add(new KeyValuePair<string, EventHandler>("扫码登录", async (s, e) => await StartQrLoginFlowAsync()));
                items.Add(new KeyValuePair<string, EventHandler>("刷新", async (s, e) => await RefreshStatusAsync()));
            }
            else if (_officialRunning)
            {
                items.Add(new KeyValuePair<string, EventHandler>("内置扫码登录", async (s, e) => await StartQrLoginFlowAsync()));
                items.Add(new KeyValuePair<string, EventHandler>("刷新状态", async (s, e) => await RefreshStatusAsync()));
            }
            else if (_loggedIn)
            {
                items.Add(new KeyValuePair<string, EventHandler>("切换账号", async (s, e) => await StartQrLoginFlowAsync()));
                items.Add(new KeyValuePair<string, EventHandler>("退出登录", async (s, e) => await OnLogoutClickAsync()));
                items.Add(new KeyValuePair<string, EventHandler>("刷新", async (s, e) => await RefreshStatusAsync()));
            }
            else
            {
                items.Add(new KeyValuePair<string, EventHandler>("刷新状态", async (s, e) => await RefreshStatusAsync()));
            }

            int totalW = 0;
            for (int i = 0; i < items.Count; i++)
            {
                if (i > 0)
                {
                    var dot = new Label
                    {
                        Text = "·",
                        ForeColor = Color.FromArgb(176, 186, 200),
                        BackColor = Color.Transparent,
                        Font = _fontSmall,
                        AutoSize = true,
                        Margin = new Padding(S(8), S(3), S(8), 0),
                        UseCompatibleTextRendering = false
                    };
                    _linksFlow.Controls.Add(dot);
                    totalW += dot.PreferredWidth + dot.Margin.Horizontal;
                }
                var lnk = UiHelper.CreateQuietLink(
                    items[i].Key,
                    _fontSmall,
                    Color.FromArgb(88, 100, 118),
                    Color.FromArgb(37, 118, 246),
                    items[i].Value);
                lnk.Margin = new Padding(0, S(3), 0, 0);
                _linksFlow.Controls.Add(lnk);
                totalW += lnk.PreferredWidth + lnk.Margin.Horizontal;
            }
            int leftPad = Math.Max(0, (_linksFlow.Width - totalW) / 2);
            _linksFlow.Padding = new Padding(leftPad, 0, 0, 0);
            _linksFlow.ResumeLayout();
        }

        public void ApplyPreviewState(Bitmap avatarBmp, string displayName, string subText, string pillText)
        {
            _loggedIn = true;
            _officialRunning = false;
            _disconnected = false;
            SetAvatarBitmap(UiHelper.CreateCircularAvatar(avatarBmp, displayName, S(80)));
            SetAccountDisplayName(displayName, Color.FromArgb(34, 178, 98));
            _lblAccountSub.Text = subText;
            _lblServicePill.Text = pillText;
            _lblServicePill.ForeColor = Color.FromArgb(22, 130, 74);
            _lblServicePill.PillBackColor = Color.FromArgb(228, 247, 236);
            _lblServicePill.Invalidate();
            _btnPrimary.Text = "下一步：偏好设置 →";
            _lnkSkip.Visible = false;
            _lblBottomHint.Visible = true;
            RebuildActionLinks();
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            _nativeRound = UiHelper.ApplyWindowRounding(this, S(14));
        }

        protected override void Dispose(bool disposing)
        {
            CancelQrFlow();
            if (disposing)
            {
                if (_qrCountdownTimer != null) { _qrCountdownTimer.Stop(); _qrCountdownTimer.Dispose(); }
                SetAvatarBitmap(null);
                SetQrBitmap(null);
                if (_ownedIcon != null) _ownedIcon.Dispose();
                if (_fontTitle != null) _fontTitle.Dispose();
                if (_fontSub != null) _fontSub.Dispose();
                if (_fontCardTitle != null) _fontCardTitle.Dispose();
                if (_fontBody != null) _fontBody.Dispose();
                if (_fontBtnBold != null) _fontBtnBold.Dispose();
                if (_fontSmall != null) _fontSmall.Dispose();
                if (_fontClose != null) _fontClose.Dispose();
            }
            base.Dispose(disposing);
        }

        private void SetAvatarBitmap(Image next)
        {
            if (_picAvatar == null || _picAvatar.IsDisposed) { if (next != null) next.Dispose(); return; }
            var old = _picAvatar.Image;
            _picAvatar.Image = next;
            if (old != null) old.Dispose();
        }

        private void SetQrBitmap(Image next)
        {
            if (_picQr == null || _picQr.IsDisposed) { if (next != null) next.Dispose(); return; }
            var old = _picQr.Image;
            _picQr.Image = next;
            if (old != null) old.Dispose();
        }

        private void CancelQrFlow()
        {
            try { _qrCountdownTimer.Stop(); } catch { }
            var cts = Interlocked.Exchange(ref _qrCts, null);
            if (cts != null)
            {
                try { cts.Cancel(); } catch { }
                try { cts.Dispose(); } catch { }
            }
        }

        private void ShowStatusView(bool refresh)
        {
            CancelQrFlow();
            if (IsDisposed) return;
            _qrPanel.Visible = false;
            _statusPanel.Visible = true;
            _lblVer.Text = "v" + Program.AppVersion + " · 轻量后台版";
            Text = Program.AppTitle + " · 账号登录";
            if (refresh)
            {
                var _ = RefreshStatusAsync();
            }
        }

        private void TransitionToSettingsWindow()
        {
            CancelQrFlow();
            if (IsDisposed) return;
            Hide();
            if (_goToSettingsStage != null)
                _goToSettingsStage();
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            if (_nativeRound) return;
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), S(14)))
            using (var pen = new Pen(Color.FromArgb(216, 222, 232), Math.Max(1f, _dpi)))
                e.Graphics.DrawPath(pen, path);
        }

        public async void ShowAndRefresh()
        {
            try
            {
                if (IsDisposed) return;
                ShowStatusView(false);
                CenterToScreen();
                Show();
                Activate();
                await RefreshStatusAsync();
            }
            catch { }
        }

        private async Task OnPrimaryClickAsync()
        {
            if (_previewMode) return;
            if (_officialRunning)
            {
                _btnPrimary.Enabled = false;
                _lblServicePill.Text = "正在结束原版并恢复轻量版...";
                try
                {
                    if (_stopOfficialAndTakeOver != null)
                        await Task.Run(() => _stopOfficialAndTakeOver());
                    await Task.Delay(1000);
                    await RefreshStatusAsync();
                }
                finally
                {
                    if (!IsDisposed) _btnPrimary.Enabled = true;
                }
                return;
            }
            if (_loggedIn)
            {
                TransitionToSettingsWindow();
                return;
            }
            await StartQrLoginFlowAsync();
        }

        private async Task OnReconnectClickAsync()
        {
            if (_previewMode) return;
            _lblServicePill.Text = "正在尝试重新连接底层引擎...";
            if (_requestReconnect != null) _requestReconnect();
            await Task.Delay(1200);
            await RefreshStatusAsync();
        }

        private async Task OnLogoutClickAsync()
        {
            if (_previewMode) return;
            try
            {
                if (_onLogout != null) await _onLogout();
                await RefreshStatusAsync();
            }
            catch (Exception ex)
            {
                if (!IsDisposed) _lblAccountSub.Text = "退出失败：" + ex.Message;
            }
        }

        private async Task StartQrLoginFlowAsync()
        {
            if (IsDisposed || _previewMode) return;
            CancelQrFlow();
            var cts = new CancellationTokenSource();
            _qrCts = cts;
            var ct = cts.Token;

            _statusPanel.Visible = false;
            _qrPanel.Visible = true;
            _lblVer.Text = "v" + Program.AppVersion + " · 扫码登录";
            Text = Program.AppTitle + " · 扫码登录";
            _btnQrRefresh.Enabled = false;
            _lblQrStatus.Text = "正在向小米账号获取登录二维码...";
            _lblQrCountdown.Text = "";
            SetQrBitmap(UiHelper.CreateQrPlaceholderBitmap(S(184), "加载中..."));

            QrSession session;
            try
            {
                session = await XiaomiQrLoginClient.CreateSessionAsync(_deviceId, ct);
            }
            catch (Exception ex)
            {
                if (!IsDisposed && !ct.IsCancellationRequested)
                {
                    SetQrBitmap(UiHelper.CreateQrPlaceholderBitmap(S(184), "加载失败"));
                    _lblQrStatus.Text = "获取二维码失败：" + ex.Message;
                    _btnQrRefresh.Enabled = true;
                }
                return;
            }

            if (IsDisposed || ct.IsCancellationRequested)
            {
                if (session.QrImage != null) session.QrImage.Dispose();
                return;
            }

            SetQrBitmap(session.QrImage ?? UiHelper.CreateQrPlaceholderBitmap(S(184), "二维码为空"));
            _lblQrStatus.Text = session.QrTips;
            _qrExpiresAtUtc = session.ExpiresAtUtc;
            _qrCountdownTimer.Start();
            UpdateQrCountdown();
            _btnQrRefresh.Enabled = true;

            while (!IsDisposed && !ct.IsCancellationRequested)
            {
                var res = await XiaomiQrLoginClient.PollOnceAsync(session, ct);
                if (IsDisposed || ct.IsCancellationRequested) break;

                if (res.Status == "success" && res.Account != null)
                {
                    CancelQrFlow();
                    _lblQrStatus.Text = "登录成功，正在加载头像并同步账号...";
                    try
                    {
                        if (_onQrLoginSuccess != null) await _onQrLoginSuccess(res.Account);
                    }
                    catch { }
                    ShowStatusView(true);
                    return;
                }
                if (res.Status == "expired" || res.Status == "cancelled")
                {
                    _qrCountdownTimer.Stop();
                    SetQrBitmap(UiHelper.CreateQrPlaceholderBitmap(S(184), res.Status == "expired" ? "已过期" : "已取消"));
                    _lblQrStatus.Text = res.Message;
                    _lblQrCountdown.Text = "";
                    return;
                }
                if (res.Status == "failed")
                {
                    _lblQrStatus.Text = res.Message;
                    try { await Task.Delay(2500, ct); } catch { break; }
                    continue;
                }

                if (!string.IsNullOrEmpty(res.Message))
                    _lblQrStatus.Text = res.Message;
                try { await Task.Delay(Math.Max(1, session.IntervalSeconds) * 1000, ct); } catch { break; }
            }
        }

        private void UpdateQrCountdown()
        {
            if (IsDisposed || !_qrPanel.Visible) return;
            int left = (int)Math.Ceiling((_qrExpiresAtUtc - DateTime.UtcNow).TotalSeconds);
            if (left <= 0)
            {
                _lblQrCountdown.Text = "二维码已过期，请点击刷新";
                _qrCountdownTimer.Stop();
            }
            else
            {
                _lblQrCountdown.Text = string.Format("二维码有效期剩余 {0} 秒", left);
            }
        }

        public async Task RefreshStatusAsync()
        {
            if (IsDisposed || _previewMode) return;
            int myGen = Interlocked.Increment(ref _refreshGen);
            try
            {
                AccountInfo info;
                try
                {
                    info = await _fetchAccount();
                }
                catch (Exception ex)
                {
                    if (IsDisposed || myGen != _refreshGen) return;
                    _officialRunning = false;
                    _loggedIn = false;
                    _disconnected = true;
                    SetAccountDisplayName("未连接到底层互联服务", Color.FromArgb(229, 72, 77));
                    _lblAccountSub.Text = ex.Message;
                    _lblServicePill.Text = "请确认官方小米互联已安装且系统服务已启动";
                    _lblServicePill.ForeColor = Color.FromArgb(180, 35, 24);
                    _lblServicePill.PillBackColor = Color.FromArgb(254, 242, 242);
                    _lblServicePill.Invalidate();
                    _btnPrimary.Text = "扫码登录小米账号";
                    _lnkSkip.Visible = true;
                    _lblBottomHint.Visible = false;
                    SetAvatarBitmap(UiHelper.CreateCircularAvatar(null, "", S(80)));
                    RebuildActionLinks();
                    return;
                }

                if (IsDisposed || myGen != _refreshGen) return;
                _disconnected = false;
                ApplyAccountInfo(info);

                if (info.LoggedIn && !info.OfficialAppRunning && !info.ConflictActive && _refreshOnlineCount != null)
                {
                    try
                    {
                        int cnt = await _refreshOnlineCount();
                        if (!IsDisposed && myGen == _refreshGen)
                        {
                            _lblServicePill.Text = string.Format("在线可互传设备：{0} 台 · 剪贴板已开启", cnt);
                            _lblServicePill.ForeColor = Color.FromArgb(22, 130, 74);
                            _lblServicePill.PillBackColor = Color.FromArgb(228, 247, 236);
                            _lblServicePill.Invalidate();
                        }
                    }
                    catch
                    {
                        if (!IsDisposed && myGen == _refreshGen)
                        {
                            _lblServicePill.Text = "账号已就绪（点击下一步继续设置）";
                            _lblServicePill.ForeColor = Color.FromArgb(37, 118, 246);
                            _lblServicePill.PillBackColor = Color.FromArgb(232, 241, 255);
                            _lblServicePill.Invalidate();
                        }
                    }
                }
            }
            catch { }
        }

        public void ApplyAccountInfo(AccountInfo info)
        {
            if (info == null || IsDisposed) return;
            _officialRunning = info.OfficialAppRunning;
            _loggedIn = info.LoggedIn;

            UpdateAvatar(info);
            RebuildActionLinks();

            if (info.ConflictActive)
            {
                SetAccountDisplayName("已避让小米电脑管家", Color.FromArgb(245, 158, 11));
                _lblAccountSub.Text = "检测到管家正在运行或接管互联通道";
                _lblServicePill.Text = "退出小米电脑管家后将自动恢复";
                _lblServicePill.ForeColor = Color.FromArgb(161, 98, 7);
                _lblServicePill.PillBackColor = Color.FromArgb(254, 249, 195);
                _lblServicePill.Invalidate();
                _btnPrimary.Text = _loggedIn ? "下一步：偏好设置 →" : "扫码登录小米账号";
                _lnkSkip.Visible = !_loggedIn;
                _lblBottomHint.Visible = _loggedIn;
                return;
            }

            if (info.OfficialAppRunning)
            {
                SetAccountDisplayName("原版小米互联运行中", Color.FromArgb(37, 118, 246));
                _lblAccountSub.Text = "轻量版已主动让出通道，避免双端冲突";
                _lblServicePill.Text = "点击下方可结束原版并切回轻量版";
                _lblServicePill.ForeColor = Color.FromArgb(37, 118, 246);
                _lblServicePill.PillBackColor = Color.FromArgb(232, 241, 255);
                _lblServicePill.Invalidate();
                _btnPrimary.Text = "结束原版并切回轻量版";
                _lnkSkip.Visible = true;
                _lblBottomHint.Visible = false;
                return;
            }

            if (info.LoggedIn)
            {
                string displayName = !string.IsNullOrEmpty(info.DisplayName) ? info.DisplayName : "已登录小米账号";
                SetAccountDisplayName(displayName, Color.FromArgb(34, 178, 98));
                _lblAccountSub.Text = !string.IsNullOrEmpty(info.UserId)
                    ? string.Format("小米账号 ID：{0}{1}", info.UserId, info.TokenAvailable ? " · 凭证就绪" : "")
                    : "小米账号已就绪";
                _lblServicePill.Text = "正在检测在线可互传设备...";
                _lblServicePill.ForeColor = Color.FromArgb(37, 118, 246);
                _lblServicePill.PillBackColor = Color.FromArgb(232, 241, 255);
                _lblServicePill.Invalidate();
                _btnPrimary.Text = "下一步：偏好设置 →";
                _lnkSkip.Visible = false;
                _lblBottomHint.Visible = true;
            }
            else
            {
                SetAccountDisplayName("未登录小米账号", Color.FromArgb(245, 158, 11));
                _lblAccountSub.Text = !string.IsNullOrEmpty(info.StatusMessage) ? info.StatusMessage : "使用小米手机或平板扫码即可登录";
                _lblServicePill.Text = "登录后无需打开原版主程序即可互传";
                _lblServicePill.ForeColor = Color.FromArgb(90, 102, 118);
                _lblServicePill.PillBackColor = Color.FromArgb(232, 238, 246);
                _lblServicePill.Invalidate();
                _btnPrimary.Text = "扫码登录小米账号";
                _lnkSkip.Visible = true;
                _lblBottomHint.Visible = false;
            }
        }

        private void UpdateAvatar(AccountInfo info)
        {
            string keySource = !string.IsNullOrEmpty(info.UserId) ? info.UserId : (info.AvatarUrl ?? "");
            string avatarFile = !string.IsNullOrEmpty(keySource) ? GetAvatarFileName(keySource) : "";
            string localPath = (!string.IsNullOrEmpty(avatarFile) && !string.IsNullOrEmpty(_localIconsDir))
                ? Path.Combine(_localIconsDir, avatarFile)
                : "";
            string hashPath = !string.IsNullOrEmpty(localPath) ? (localPath + ".urlhash") : "";
            string currentUrlHash = UiHelper.ComputeShortUrlHash(info.AvatarUrl);
            string cachedUrlHash = "";
            try { if (!string.IsNullOrEmpty(hashPath) && File.Exists(hashPath)) cachedUrlHash = (File.ReadAllText(hashPath) ?? "").Trim(); } catch { }

            string currentKey = avatarFile + "|" + (info.AvatarUrl ?? "");
            _activeAvatarKey = currentKey;

            Image raw = null;
            bool hasLocalFile = false;
            try
            {
                if (!string.IsNullOrEmpty(localPath) && File.Exists(localPath))
                {
                    using (var fs = new FileStream(localPath, FileMode.Open, FileAccess.Read))
                    using (var tmp = Image.FromStream(fs))
                        raw = new Bitmap(tmp);
                    hasLocalFile = true;
                }
            }
            catch { }

            string initial = !string.IsNullOrEmpty(info.DisplayName) ? info.DisplayName : "";
            try
            {
                SetAvatarBitmap(UiHelper.CreateCircularAvatar(raw, initial, S(80)));
            }
            finally
            {
                if (raw != null) raw.Dispose();
            }

            bool urlChanged = !string.IsNullOrEmpty(currentUrlHash) && !string.Equals(currentUrlHash, cachedUrlHash, StringComparison.OrdinalIgnoreCase);
            bool needRemote = info.LoggedIn && !string.IsNullOrEmpty(localPath) && (!hasLocalFile || urlChanged);
            if (!needRemote || _downloadingAvatarKey == currentKey) return;

            DateTime retryAfter;
            if (!string.IsNullOrEmpty(info.UserId) && _avatarRetryAfterUtc.TryGetValue(info.UserId, out retryAfter) && DateTime.UtcNow < retryAfter)
                return;

            _downloadingAvatarKey = currentKey;
            string userId = info.UserId ?? "";
            string targetUrl = info.AvatarUrl ?? "";
            string targetPath = localPath;
            string targetHashPath = hashPath;
            string expectedKey = currentKey;
            string fallbackInitial = initial;

            var _ = Task.Run(async () =>
            {
                bool succeeded = false;
                try
                {
                    using (var cts = new CancellationTokenSource(12000))
                    {
                        Bitmap bmp = null;
                        string usedUrl = "";
                        string refreshedNick = "";

                        // 1. 先尝试传入 URL（若为合法小米 HTTPS CDN）
                        if (HyperConnectLocator.IsAllowedXiaomiAvatarUrl(targetUrl))
                        {
                            try
                            {
                                bmp = await XiaomiQrLoginClient.DownloadBitmapAsync(targetUrl, 8000, cts.Token);
                                if (bmp != null) usedUrl = targetUrl;
                            }
                            catch { }
                        }

                        // 2. 扫码登录不返回 icon，或旧日志 URL 已 404 失效时，自动从小米官方 usersCard 拉取最新昵称与头像
                        if (bmp == null && !string.IsNullOrEmpty(userId))
                        {
                            var prof = await XiaomiQrLoginClient.FetchUserProfileAsync(userId, cts.Token);
                            if (prof != null)
                            {
                                refreshedNick = prof.NickName ?? "";
                                if (!string.IsNullOrEmpty(prof.AvatarUrl))
                                {
                                    bmp = await XiaomiQrLoginClient.DownloadBitmapAsync(prof.AvatarUrl, 8000, cts.Token);
                                    if (bmp != null) usedUrl = prof.AvatarUrl;
                                }
                            }
                        }

                        if (bmp != null)
                        {
                            using (bmp)
                            {
                                succeeded = true;
                                _avatarRetryAfterUtc.TryRemove(userId, out retryAfter);
                                if (UiHelper.SaveResizedAvatarPng(bmp, targetPath, 192))
                                {
                                    try { File.WriteAllText(targetHashPath, UiHelper.ComputeShortUrlHash(usedUrl), Encoding.UTF8); } catch { }
                                }
                                if (_onProfileRefreshed != null && (!string.IsNullOrEmpty(refreshedNick) || !string.IsNullOrEmpty(usedUrl)))
                                    _onProfileRefreshed(userId, refreshedNick, usedUrl);

                                if (IsDisposed) return;
                                string finalInitial = !string.IsNullOrEmpty(refreshedNick) ? refreshedNick : fallbackInitial;
                                var circle = UiHelper.CreateCircularAvatar(bmp, finalInitial, S(80));
                                try
                                {
                                    BeginInvoke(new Action(() =>
                                    {
                                        if (!IsDisposed && _activeAvatarKey == expectedKey)
                                        {
                                            SetAvatarBitmap(circle);
                                            if (!string.IsNullOrEmpty(refreshedNick) && _loggedIn && !_officialRunning)
                                                SetAccountDisplayName(refreshedNick, Color.FromArgb(34, 178, 98));
                                        }
                                        else
                                        {
                                            circle.Dispose();
                                        }
                                    }));
                                }
                                catch
                                {
                                    circle.Dispose();
                                }
                            }
                        }
                    }
                }
                catch { }
                finally
                {
                    if (!succeeded && !string.IsNullOrEmpty(userId))
                        _avatarRetryAfterUtc[userId] = DateTime.UtcNow.AddSeconds(30);
                    if (_downloadingAvatarKey == expectedKey) _downloadingAvatarKey = "";
                }
            });
        }

        public static string GetAvatarFileName(string userId)
        {
            using (var md5 = MD5.Create())
            {
                byte[] h = md5.ComputeHash(Encoding.UTF8.GetBytes(userId ?? ""));
                var sb = new StringBuilder();
                for (int i = 0; i < 5 && i < h.Length; i++) sb.Append(h[i].ToString("x2"));
                return "avatar_" + sb.ToString() + ".png";
            }
        }
    }

    /// <summary>
    /// 可自定义功能集合的快照与回调（便于后续持续扩展新功能开关）
    /// </summary>
    class FeatureSettingsSnapshot
    {
        public bool ClipboardSync = true;
        public bool AutoAcceptIncoming = false;
        public bool ShowTransferPopup = true;
        public bool AutoOpenFolderOnReceive = false;
        public bool AutoStart = true;
        public bool ShowTrayIcon = true;
    }

    /// <summary>
    /// 第二界面 / 托盘默认主界面（功能与设置中心）：自定义存储路径、功能开关、后台与托盘设置及未来扩展入口
    /// </summary>
    class SettingsForm : Form
    {
        private readonly float _dpi;
        private readonly Func<string> _getCurrentReceiveDir;
        private readonly Func<string, bool> _stageReceiveDir;
        private readonly Func<string, bool, Task<string>> _applyReceiveDirAsync;
        private readonly Action _backToLogin;
        private readonly Action<bool> _goToLaunchStage;
        private readonly Action _openOfficialApp;
        private readonly Action _openLogs;
        private readonly Func<string> _getAccountChipText;
        private readonly Func<bool> _getAccountLoggedIn;
        private readonly Func<FeatureSettingsSnapshot> _getFeatures;
        private readonly Action<string, bool> _onFeatureChanged;
        private readonly bool _previewMode;
        private bool _allowClose = false;
        private bool _nativeRound = false;
        private bool _syncingPrefs = false;
        private bool _hubMode = false;
        private string _initialPathOnShow = "";

        private readonly Label _lblSub;
        private readonly Panel _wizardHeaderStrip;
        private readonly RoundedCardPanel _hubAccountBar;
        private readonly Label _lblHubAccount;
        private readonly TextBox _txtSavePath;
        private readonly Label _lblFreeSpace;
        private readonly Label _lblPathValidation;
        private readonly ModernToggle _tglClipboard;
        private readonly ModernToggle _tglAutoAccept;
        private readonly ModernToggle _tglShowPopup;
        private readonly ModernToggle _tglAutoOpenFolder;
        private readonly ModernToggle _tglAutoStart;
        private readonly ModernToggle _tglShowTray;
        private readonly Label _lblNotice;
        private readonly RoundedButton _btnPrimary;
        private readonly Label _lnkWizardBack;
        private readonly FlowLayoutPanel _hubLinksFlow;

        private readonly Icon _ownedIcon;
        private readonly Font _fontTitle;
        private readonly Font _fontSection;
        private readonly Font _fontRowTitle;
        private readonly Font _fontBody;
        private readonly Font _fontBtnBold;
        private readonly Font _fontSmall;
        private readonly Font _fontSmallSub;
        private readonly Font _fontClose;

        private int S(int px) { return (int)Math.Round(px * _dpi); }
        public void AllowClose() { _allowClose = true; }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            if (!_allowClose && e.CloseReason == CloseReason.UserClosing)
            {
                e.Cancel = true;
                Hide();
                return;
            }
            base.OnFormClosing(e);
        }

        public SettingsForm(
            string iconsDir,
            Func<string> getCurrentReceiveDir,
            Func<string, bool> stageReceiveDir,
            Func<string, bool, Task<string>> applyReceiveDirAsync,
            Action backToLogin,
            Action<bool> goToLaunchStage,
            Action openOfficialApp,
            Action openLogs,
            Func<string> getAccountChipText,
            Func<bool> getAccountLoggedIn,
            Func<FeatureSettingsSnapshot> getFeatures,
            Action<string, bool> onFeatureChanged,
            bool previewMode = false)
        {
            _getCurrentReceiveDir = getCurrentReceiveDir;
            _stageReceiveDir = stageReceiveDir;
            _applyReceiveDirAsync = applyReceiveDirAsync;
            _backToLogin = backToLogin;
            _goToLaunchStage = goToLaunchStage;
            _openOfficialApp = openOfficialApp;
            _openLogs = openLogs;
            _getAccountChipText = getAccountChipText;
            _getAccountLoggedIn = getAccountLoggedIn;
            _getFeatures = getFeatures;
            _onFeatureChanged = onFeatureChanged;
            _previewMode = previewMode;
            using (var g = Graphics.FromHwnd(IntPtr.Zero)) _dpi = g.DpiX / 96.0f;

            _fontTitle = new Font("Microsoft YaHei UI", 12f, FontStyle.Bold, GraphicsUnit.Point);
            _fontSection = new Font("Microsoft YaHei UI", 9.1f, FontStyle.Bold, GraphicsUnit.Point);
            _fontRowTitle = new Font("Microsoft YaHei UI", 8.8f, FontStyle.Bold, GraphicsUnit.Point);
            _fontBody = new Font("Microsoft YaHei UI", 8.6f, FontStyle.Regular, GraphicsUnit.Point);
            _fontBtnBold = new Font("Microsoft YaHei UI", 9.6f, FontStyle.Bold, GraphicsUnit.Point);
            _fontSmall = new Font("Microsoft YaHei UI", 8f, FontStyle.Regular, GraphicsUnit.Point);
            _fontSmallSub = new Font("Microsoft YaHei UI", 7.6f, FontStyle.Regular, GraphicsUnit.Point);
            _fontClose = new Font("Segoe UI", 12f, FontStyle.Regular, GraphicsUnit.Point);

            AutoScaleMode = AutoScaleMode.None;
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.CenterScreen;
            ShowInTaskbar = !previewMode;
            Text = Program.AppTitle + " · 功能与设置";
            BackColor = Color.FromArgb(252, 253, 255);
            Size = new Size(S(448), S(620));
            DoubleBuffered = true;
            KeyPreview = true;
            _ownedIcon = UiHelper.LoadAppIcon(iconsDir);
            Icon = _ownedIcon;

            var headerDrags = StepHeaderHelper.Attach(
                this, _dpi, 2, "v" + Program.AppVersion + " · 功能与设置",
                _fontTitle, _fontSmall, _fontClose,
                () => Hide(),
                out _lblSub);

            // 记录 StepHeaderHelper 中的三步条，以便在「托盘功能中心模式」下切换为简洁账号栏
            foreach (Control c in Controls)
            {
                if (c is RoundedCardPanel) { _wizardHeaderStrip = (Panel)c; break; }
            }

            // 托盘功能中心模式顶部简洁账号条（取代三步进度条）
            _hubAccountBar = new RoundedCardPanel
            {
                Location = new Point(S(22), S(50)),
                Size = new Size(S(404), S(32)),
                CornerRadius = S(8),
                CardBackColor = Color.FromArgb(242, 246, 252),
                CardBorderColor = Color.FromArgb(228, 234, 244),
                Visible = false
            };
            _lblHubAccount = new Label
            {
                Text = "● 正在检测账号...",
                ForeColor = Color.FromArgb(34, 52, 74),
                BackColor = Color.FromArgb(242, 246, 252),
                Font = _fontSmall,
                Location = new Point(S(12), S(6)),
                Size = new Size(S(276), S(20)),
                AutoEllipsis = true,
                TextAlign = ContentAlignment.MiddleLeft,
                UseCompatibleTextRendering = false
            };
            var lnkSwitchAcc = UiHelper.CreateQuietLink(
                "账号与登录 →",
                _fontSmall,
                Color.FromArgb(37, 118, 246),
                Color.FromArgb(25, 103, 228),
                (s, e) => { if (_previewMode) return; Hide(); if (_backToLogin != null) _backToLogin(); });
            lnkSwitchAcc.BackColor = Color.FromArgb(242, 246, 252);
            lnkSwitchAcc.AutoSize = false;
            lnkSwitchAcc.TextAlign = ContentAlignment.MiddleRight;
            lnkSwitchAcc.Location = new Point(S(294), S(6));
            lnkSwitchAcc.Size = new Size(S(98), S(20));
            _hubAccountBar.Controls.Add(_lblHubAccount);
            _hubAccountBar.Controls.Add(lnkSwitchAcc);
            Controls.Add(_hubAccountBar);

            // === 卡片 1：接收文件存储位置 ===
            var pathCard = new RoundedCardPanel
            {
                Location = new Point(S(22), S(92)),
                Size = new Size(S(404), S(128)),
                CornerRadius = S(12),
                CardBackColor = Color.FromArgb(242, 246, 252),
                CardBorderColor = Color.FromArgb(228, 234, 244)
            };

            var lblPathTitle = new Label
            {
                Text = "接收文件存储位置",
                ForeColor = Color.FromArgb(24, 28, 34),
                BackColor = Color.FromArgb(242, 246, 252),
                Font = _fontSection,
                Location = new Point(S(14), S(9)),
                Size = new Size(S(148), S(20)),
                UseCompatibleTextRendering = false
            };

            _lblFreeSpace = new Label
            {
                Text = "",
                ForeColor = Color.FromArgb(110, 120, 134),
                BackColor = Color.FromArgb(242, 246, 252),
                Font = _fontSmallSub,
                Location = new Point(S(162), S(10)),
                Size = new Size(S(160), S(18)),
                TextAlign = ContentAlignment.MiddleRight,
                UseCompatibleTextRendering = false
            };

            var lnkOpenDir = UiHelper.CreateQuietLink(
                "打开目录",
                _fontSmallSub,
                Color.FromArgb(37, 118, 246),
                Color.FromArgb(25, 103, 228),
                (s, e) => OpenCurrentReceiveDirectory());
            lnkOpenDir.BackColor = Color.FromArgb(242, 246, 252);
            lnkOpenDir.AutoSize = false;
            lnkOpenDir.TextAlign = ContentAlignment.MiddleRight;
            lnkOpenDir.Location = new Point(S(332), S(10));
            lnkOpenDir.Size = new Size(S(58), S(18));

            var txtBorder = new RoundedCardPanel
            {
                Location = new Point(S(14), S(35)),
                Size = new Size(S(298), S(32)),
                CornerRadius = S(8),
                CardBackColor = Color.White,
                CardBorderColor = Color.FromArgb(204, 214, 230)
            };

            _txtSavePath = new TextBox
            {
                BorderStyle = BorderStyle.None,
                BackColor = Color.White,
                ForeColor = Color.FromArgb(24, 28, 34),
                Font = _fontBody,
                Location = new Point(S(10), S(7)),
                Size = new Size(S(278), S(18))
            };
            _txtSavePath.TextChanged += (s, e) => UpdatePathValidationPreview();
            txtBorder.Controls.Add(_txtSavePath);

            var btnBrowse = new RoundedButton
            {
                Text = "浏览...",
                ForeColor = Color.FromArgb(40, 48, 60),
                NormalBackColor = Color.FromArgb(230, 236, 246),
                HoverBackColor = Color.FromArgb(214, 224, 238),
                CornerRadius = S(8),
                Font = _fontBody,
                Location = new Point(S(320), S(35)),
                Size = new Size(S(70), S(32))
            };
            btnBrowse.Click += (s, e) => BrowseReceiveFolder();

            _lblPathValidation = new Label
            {
                Text = "",
                ForeColor = Color.FromArgb(90, 99, 114),
                BackColor = Color.FromArgb(242, 246, 252),
                Font = _fontSmallSub,
                Location = new Point(S(14), S(71)),
                Size = new Size(S(376), S(17)),
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            string userProfile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            var presets = new List<KeyValuePair<string, string>>();
            if (Directory.Exists(@"D:\"))
                presets.Add(new KeyValuePair<string, string>("D:\\小米互联", @"D:\小米互联服务"));
            else
                presets.Add(new KeyValuePair<string, string>("C:\\小米互联", @"C:\小米互联服务"));
            presets.Add(new KeyValuePair<string, string>("下载\\接收", Path.Combine(userProfile, @"Downloads\MiHyperConnect")));
            presets.Add(new KeyValuePair<string, string>("桌面", Path.Combine(userProfile, "Desktop")));
            presets.Add(new KeyValuePair<string, string>("下载目录", Path.Combine(userProfile, "Downloads")));

            int pW = S(89);
            int pGap = S(6);
            for (int i = 0; i < presets.Count; i++)
            {
                string pTarget = presets[i].Value;
                var btnPreset = new RoundedButton
                {
                    Text = presets[i].Key,
                    ForeColor = Color.FromArgb(52, 60, 72),
                    NormalBackColor = Color.White,
                    HoverBackColor = Color.FromArgb(228, 236, 250),
                    BorderColor = Color.FromArgb(218, 226, 238),
                    CornerRadius = S(6),
                    Font = _fontSmallSub,
                    Location = new Point(S(14) + i * (pW + pGap), S(92)),
                    Size = new Size(pW, S(25))
                };
                btnPreset.Click += (s, e) => { _txtSavePath.Text = pTarget; };
                pathCard.Controls.Add(btnPreset);
            }

            pathCard.Controls.Add(lblPathTitle);
            pathCard.Controls.Add(_lblFreeSpace);
            pathCard.Controls.Add(lnkOpenDir);
            pathCard.Controls.Add(txtBorder);
            pathCard.Controls.Add(btnBrowse);
            pathCard.Controls.Add(_lblPathValidation);

            // === 卡片 2：功能自定义（真实开关，即时生效） ===
            var featuresCard = new RoundedCardPanel
            {
                Location = new Point(S(22), S(230)),
                Size = new Size(S(404), S(182)),
                CornerRadius = S(12),
                CardBackColor = Color.FromArgb(242, 246, 252),
                CardBorderColor = Color.FromArgb(228, 234, 244)
            };

            _tglClipboard = AddToggleRow(featuresCard, 0, "跨设备剪贴板同步", "文字、图片、文件双向同步（实时生效）", "clipboard", false);
            _tglAutoAccept = AddToggleRow(featuresCard, 1, "自动接收来文件", "免确认弹窗，收到发送请求后直接接收", "autoAccept", false);
            _tglShowPopup = AddToggleRow(featuresCard, 2, "显示传输进度悬浮窗", "收发文件时在右下角显示进度卡片", "showPopup", false);
            _tglAutoOpenFolder = AddToggleRow(featuresCard, 3, "接收完成后打开目录", "单批接收完成自动弹出保存文件夹", "autoOpenFolder", true);

            // === 卡片 3：后台与系统托盘 ===
            var systemCard = new RoundedCardPanel
            {
                Location = new Point(S(22), S(422)),
                Size = new Size(S(404), S(92)),
                CornerRadius = S(12),
                CardBackColor = Color.FromArgb(242, 246, 252),
                CardBorderColor = Color.FromArgb(228, 234, 244)
            };

            _tglAutoStart = AddToggleRow(systemCard, 0, "开机自动启动", "登录 Windows 后后台静默运行（默认开启）", "autoStart", false);
            _tglShowTray = AddToggleRow(systemCard, 1, "在系统托盘显示图标", "隐藏后双击 EXE 或启动脚本即可唤起", "showTray", true);

            _lblNotice = new Label
            {
                Text = "所有功能开关即时生效并自动保存",
                ForeColor = Color.FromArgb(124, 134, 148),
                Font = _fontSmallSub,
                Location = new Point(S(22), S(518)),
                Size = new Size(S(404), S(16)),
                TextAlign = ContentAlignment.MiddleCenter,
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            _btnPrimary = new RoundedButton
            {
                Text = "保存并收起至后台",
                ForeColor = Color.White,
                NormalBackColor = Color.FromArgb(37, 118, 246),
                HoverBackColor = Color.FromArgb(25, 103, 228),
                CornerRadius = S(10),
                Font = _fontBtnBold,
                Location = new Point(S(22), S(538)),
                Size = new Size(S(404), S(42))
            };
            _btnPrimary.Click += async (s, e) => await OnPrimaryClickAsync();

            _lnkWizardBack = UiHelper.CreateQuietLink(
                "← 返回账号登录",
                _fontSmall,
                Color.FromArgb(100, 112, 128),
                Color.FromArgb(37, 118, 246),
                (s, e) =>
                {
                    if (_previewMode) return;
                    Hide();
                    if (_backToLogin != null) _backToLogin();
                });
            _lnkWizardBack.AutoSize = false;
            _lnkWizardBack.TextAlign = ContentAlignment.MiddleCenter;
            _lnkWizardBack.Location = new Point(S(22), S(586));
            _lnkWizardBack.Size = new Size(S(404), S(24));

            _hubLinksFlow = new FlowLayoutPanel
            {
                Location = new Point(S(22), S(586)),
                Size = new Size(S(404), S(24)),
                BackColor = Color.Transparent,
                FlowDirection = FlowDirection.LeftToRight,
                WrapContents = false,
                Visible = false
            };
            BuildHubLinks();

            Controls.Add(pathCard);
            Controls.Add(featuresCard);
            Controls.Add(systemCard);
            Controls.Add(_lblNotice);
            Controls.Add(_btnPrimary);
            Controls.Add(_lnkWizardBack);
            Controls.Add(_hubLinksFlow);

            KeyDown += (s, e) => { if (e.KeyCode == Keys.Escape) Hide(); };
            var drags = new List<Control>(headerDrags) { _hubAccountBar, _lblHubAccount, pathCard, lblPathTitle, _lblFreeSpace, featuresCard, systemCard, _lblNotice };
            UiHelper.AttachWindowDrag(this, drags.ToArray());
        }

        private ModernToggle AddToggleRow(RoundedCardPanel card, int rowIndex, string title, string desc, string key, bool isLast)
        {
            int rowH = S(45);
            int y = S(1) + rowIndex * rowH;
            var bg = Color.FromArgb(242, 246, 252);

            var lblTitle = new Label
            {
                Text = title,
                ForeColor = Color.FromArgb(24, 28, 34),
                BackColor = bg,
                Font = _fontRowTitle,
                Location = new Point(S(14), y + S(6)),
                Size = new Size(S(318), S(18)),
                UseCompatibleTextRendering = false
            };
            var lblDesc = new Label
            {
                Text = desc,
                ForeColor = Color.FromArgb(106, 116, 130),
                BackColor = bg,
                Font = _fontSmallSub,
                Location = new Point(S(14), y + S(24)),
                Size = new Size(S(318), S(15)),
                UseCompatibleTextRendering = false
            };
            var toggle = new ModernToggle
            {
                Location = new Point(S(348), y + S(12)),
                Size = new Size(S(42), S(22)),
                BackColor = bg
            };
            string featureKey = key;
            toggle.CheckedChanged += (s, e) =>
            {
                if (_syncingPrefs || _previewMode) return;
                if (_onFeatureChanged != null) _onFeatureChanged(featureKey, toggle.Checked);
                UpdateFeatureNotice(featureKey, toggle.Checked);
            };

            card.Controls.Add(lblTitle);
            card.Controls.Add(lblDesc);
            card.Controls.Add(toggle);
            if (!isLast)
            {
                card.Controls.Add(new Panel
                {
                    Location = new Point(S(14), y + rowH - 1),
                    Size = new Size(S(376), 1),
                    BackColor = Color.FromArgb(226, 232, 242)
                });
            }
            return toggle;
        }

        private void UpdateFeatureNotice(string key, bool val)
        {
            _lblNotice.ForeColor = Color.FromArgb(22, 130, 74);
            switch (key)
            {
                case "clipboard": _lblNotice.Text = val ? "✓ 已开启跨设备剪贴板同步" : "已关闭跨设备剪贴板同步"; break;
                case "autoAccept": _lblNotice.Text = val ? "✓ 已开启自动接收来文件（免弹窗）" : "已恢复来文件确认弹窗"; break;
                case "showPopup": _lblNotice.Text = val ? "✓ 已开启传输进度悬浮窗" : "已关闭悬浮窗（后台静默传输）"; break;
                case "autoOpenFolder": _lblNotice.Text = val ? "✓ 接收完成后将自动打开保存目录" : "已关闭自动打开目录"; break;
                case "autoStart": _lblNotice.Text = val ? "✓ 已开启开机自动启动" : "已关闭开机自动启动"; break;
                case "showTray":
                    _lblNotice.ForeColor = Color.FromArgb(90, 99, 114);
                    _lblNotice.Text = val ? "已恢复在系统托盘显示图标" : "已隐藏托盘图标；双击 EXE 或启动脚本可唤起";
                    break;
            }
        }

        private void BuildHubLinks()
        {
            var items = new[]
            {
                new KeyValuePair<string, EventHandler>("启动向导", (s, e) => { if (_previewMode) return; Hide(); if (_goToLaunchStage != null) _goToLaunchStage(false); }),
                new KeyValuePair<string, EventHandler>("打开原版小米互联", (s, e) => { if (_previewMode) return; if (_openOfficialApp != null) _openOfficialApp(); }),
                new KeyValuePair<string, EventHandler>("运行日志", (s, e) => { if (_previewMode) return; if (_openLogs != null) _openLogs(); })
            };
            int totalW = 0;
            for (int i = 0; i < items.Length; i++)
            {
                if (i > 0)
                {
                    var dot = new Label
                    {
                        Text = "·",
                        ForeColor = Color.FromArgb(176, 186, 200),
                        BackColor = Color.Transparent,
                        Font = _fontSmall,
                        AutoSize = true,
                        Margin = new Padding(S(8), S(2), S(8), 0),
                        UseCompatibleTextRendering = false
                    };
                    _hubLinksFlow.Controls.Add(dot);
                    totalW += dot.PreferredWidth + dot.Margin.Horizontal;
                }
                var lnk = UiHelper.CreateQuietLink(
                    items[i].Key,
                    _fontSmall,
                    Color.FromArgb(88, 100, 118),
                    Color.FromArgb(37, 118, 246),
                    items[i].Value);
                lnk.Margin = new Padding(0, S(2), 0, 0);
                _hubLinksFlow.Controls.Add(lnk);
                totalW += lnk.PreferredWidth + lnk.Margin.Horizontal;
            }
            _hubLinksFlow.Padding = new Padding(Math.Max(0, (_hubLinksFlow.Width - totalW) / 2), 0, 0, 0);
        }

        private void ApplyModeChrome(bool hubMode)
        {
            _hubMode = hubMode;
            if (_wizardHeaderStrip != null) _wizardHeaderStrip.Visible = !hubMode;
            _hubAccountBar.Visible = hubMode;
            _lnkWizardBack.Visible = !hubMode;
            _hubLinksFlow.Visible = hubMode;
            _lblSub.Text = hubMode ? ("v" + Program.AppVersion + " · 功能与设置") : ("v" + Program.AppVersion + " · 偏好设置");
            Text = hubMode ? (Program.AppTitle + " · 功能与设置") : (Program.AppTitle + " · 偏好设置");
            _btnPrimary.Text = hubMode ? "保存并收起至后台" : "下一步：启动服务 →";
            if (hubMode) RefreshAccountBar();
        }

        public void RefreshAccountBar()
        {
            if (IsDisposed) return;
            string name = _getAccountChipText != null ? _getAccountChipText() : "未登录小米账号";
            bool loggedIn = _getAccountLoggedIn != null && _getAccountLoggedIn();
            _lblHubAccount.ForeColor = loggedIn ? Color.FromArgb(22, 110, 68) : Color.FromArgb(146, 98, 18);
            _lblHubAccount.Text = (loggedIn ? "● " : "○ ") + name;
        }

        public void ApplyPreviewState(string demoPath, string freeSpaceText, FeatureSettingsSnapshot snap, string accountName)
        {
            ApplyModeChrome(true);
            _initialPathOnShow = demoPath;
            _txtSavePath.Text = demoPath;
            _txtSavePath.SelectionStart = _txtSavePath.TextLength;
            _txtSavePath.SelectionLength = 0;
            ActiveControl = _btnPrimary;
            _lblFreeSpace.Text = freeSpaceText;
            _lblPathValidation.ForeColor = Color.FromArgb(22, 130, 74);
            _lblPathValidation.Text = "✓ 目录已存在，后续新功能将统一收纳于本页";
            _lblHubAccount.ForeColor = Color.FromArgb(22, 110, 68);
            _lblHubAccount.Text = "● " + accountName + "（已连接）";
            SyncFeatures(snap);
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            _nativeRound = UiHelper.ApplyWindowRounding(this, S(14));
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                if (_ownedIcon != null) _ownedIcon.Dispose();
                if (_fontTitle != null) _fontTitle.Dispose();
                if (_fontSection != null) _fontSection.Dispose();
                if (_fontRowTitle != null) _fontRowTitle.Dispose();
                if (_fontBody != null) _fontBody.Dispose();
                if (_fontBtnBold != null) _fontBtnBold.Dispose();
                if (_fontSmall != null) _fontSmall.Dispose();
                if (_fontSmallSub != null) _fontSmallSub.Dispose();
                if (_fontClose != null) _fontClose.Dispose();
            }
            base.Dispose(disposing);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            if (_nativeRound) return;
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), S(14)))
            using (var pen = new Pen(Color.FromArgb(216, 222, 232), Math.Max(1f, _dpi)))
                e.Graphics.DrawPath(pen, path);
        }

        public void SyncFeatures(FeatureSettingsSnapshot snap)
        {
            if (IsDisposed || snap == null) return;
            _syncingPrefs = true;
            try
            {
                _tglClipboard.Checked = snap.ClipboardSync;
                _tglAutoAccept.Checked = snap.AutoAcceptIncoming;
                _tglShowPopup.Checked = snap.ShowTransferPopup;
                _tglAutoOpenFolder.Checked = snap.AutoOpenFolderOnReceive;
                _tglAutoStart.Checked = snap.AutoStart;
                _tglShowTray.Checked = snap.ShowTrayIcon;
            }
            finally { _syncingPrefs = false; }
        }

        public void ShowStage(string notice)
        {
            ShowInternal(false, notice);
        }

        public void ShowFeatureHub(string notice)
        {
            ShowInternal(true, notice);
        }

        private void ShowInternal(bool hubMode, string notice)
        {
            if (IsDisposed) return;
            ApplyModeChrome(hubMode);
            string cur = _getCurrentReceiveDir != null ? _getCurrentReceiveDir() : HyperConnectLocator.GetReceiveDirectoryFromRegistry();
            _initialPathOnShow = cur;
            _txtSavePath.Text = cur;
            _lblNotice.ForeColor = string.IsNullOrEmpty(notice) ? Color.FromArgb(124, 134, 148) : Color.FromArgb(22, 130, 74);
            _lblNotice.Text = string.IsNullOrEmpty(notice) ? "所有功能开关即时生效并自动保存" : notice;
            UpdatePathValidationPreview();
            _txtSavePath.SelectionStart = _txtSavePath.TextLength;
            _txtSavePath.SelectionLength = 0;
            ActiveControl = _btnPrimary;
            if (_getFeatures != null) SyncFeatures(_getFeatures());
            CenterToScreen();
            Show();
            Activate();
        }

        private void UpdatePathValidationPreview()
        {
            if (_previewMode || _lblPathValidation == null || _lblPathValidation.IsDisposed) return;
            string raw = (_txtSavePath.Text ?? "").Trim().Trim('"');
            if (string.IsNullOrEmpty(raw))
            {
                _lblFreeSpace.Text = "";
                _lblPathValidation.ForeColor = Color.FromArgb(180, 35, 24);
                _lblPathValidation.Text = "请输入完整路径，或点击「浏览...」选择文件夹";
                return;
            }
            if (raw.IndexOfAny(Path.GetInvalidPathChars()) >= 0 || !Path.IsPathRooted(raw))
            {
                _lblFreeSpace.Text = "";
                _lblPathValidation.ForeColor = Color.FromArgb(180, 35, 24);
                _lblPathValidation.Text = "请输入有效的绝对路径（例如 D:\\小米互联服务）";
                return;
            }
            string free = HyperConnectLocator.GetDriveFreeSpaceText(raw);
            _lblFreeSpace.Text = free;
            bool exists = false;
            try { exists = Directory.Exists(raw); } catch { }
            _lblPathValidation.ForeColor = Color.FromArgb(90, 99, 114);
            _lblPathValidation.Text = string.IsNullOrEmpty(free)
                ? "请确认目标磁盘存在且可访问"
                : (exists ? "目录已存在 · 点击下方按钮保存" : "保存时将自动创建该目录");
        }

        private void BrowseReceiveFolder()
        {
            if (_previewMode) return;
            try
            {
                using (var dlg = new FolderBrowserDialog())
                {
                    dlg.Description = "选择接收手机、平板文件的默认存储文件夹";
                    dlg.ShowNewFolderButton = true;
                    string cur = (_txtSavePath.Text ?? "").Trim().Trim('"');
                    if (!string.IsNullOrEmpty(cur) && Directory.Exists(cur))
                        dlg.SelectedPath = cur;
                    if (dlg.ShowDialog(this) == DialogResult.OK && !string.IsNullOrWhiteSpace(dlg.SelectedPath))
                        _txtSavePath.Text = dlg.SelectedPath;
                }
            }
            catch (Exception ex)
            {
                _lblNotice.ForeColor = Color.FromArgb(180, 35, 24);
                _lblNotice.Text = "打开选择器失败：" + ex.Message;
            }
        }

        private void OpenCurrentReceiveDirectory()
        {
            if (_previewMode) return;
            try
            {
                string cur = _getCurrentReceiveDir != null ? _getCurrentReceiveDir() : HyperConnectLocator.GetReceiveDirectoryFromRegistry();
                if (!Directory.Exists(cur)) Directory.CreateDirectory(cur);
                Process.Start("explorer.exe", "\"" + cur + "\"");
            }
            catch (Exception ex)
            {
                _lblNotice.ForeColor = Color.FromArgb(180, 35, 24);
                _lblNotice.Text = "打开目录失败：" + ex.Message;
            }
        }

        private async Task OnPrimaryClickAsync()
        {
            if (_previewMode) return;
            string desired = (_txtSavePath.Text ?? "").Trim().Trim('"');
            bool pathChanged = !string.Equals(desired, _initialPathOnShow, StringComparison.OrdinalIgnoreCase);

            if (_hubMode)
            {
                if (pathChanged && _applyReceiveDirAsync != null)
                {
                    _btnPrimary.Enabled = false;
                    _lblNotice.ForeColor = Color.FromArgb(37, 118, 246);
                    _lblNotice.Text = "正在校验并应用新存储路径...";
                    try
                    {
                        await _applyReceiveDirAsync(desired, true);
                        if (IsDisposed) return;
                    }
                    catch (Exception ex)
                    {
                        if (!IsDisposed)
                        {
                            _lblNotice.ForeColor = Color.FromArgb(180, 35, 24);
                            _lblNotice.Text = "路径无效：" + ex.Message;
                            _btnPrimary.Enabled = true;
                        }
                        return;
                    }
                    finally
                    {
                        if (!IsDisposed) _btnPrimary.Enabled = true;
                    }
                }
                Hide();
                return;
            }

            bool pathModified = false;
            try
            {
                if (pathChanged && _stageReceiveDir != null)
                    pathModified = _stageReceiveDir(desired);
            }
            catch (Exception ex)
            {
                _lblNotice.ForeColor = Color.FromArgb(180, 35, 24);
                _lblNotice.Text = "路径无效：" + ex.Message;
                return;
            }
            Hide();
            if (_goToLaunchStage != null) _goToLaunchStage(pathModified);
        }
    }

    /// <summary>
    /// 第三界面（启动运行）：汇总配置并一键启动底层服务，随后自动关闭窗口转入后台静默运行
    /// </summary>
    class LaunchReadyForm : Form
    {
        private readonly float _dpi;
        private readonly Func<string> _getAccountSummary;
        private readonly Func<string> _getReceiveDir;
        private readonly Func<bool> _getAutoStart;
        private readonly Func<bool> _getShowTray;
        private readonly Func<bool> _getPrivacyAccepted;
        private readonly Func<string> _getEngineSummary;
        private readonly Func<bool, Task<string>> _startServiceAsync;
        private readonly Action _backToSettings;
        private readonly bool _previewMode;
        private bool _allowClose = false;
        private bool _nativeRound = false;
        private bool _launching = false;

        private readonly Label _lblHeroTitle;
        private readonly Label _lblHeroSub;
        private readonly Label _lblValAccount;
        private readonly Label _lblValPath;
        private readonly Label _lblValPrefs;
        private readonly Label _lblValEngine;
        private readonly CheckBox _chkPrivacy;
        private readonly Label _lblPrivacyOk;
        private readonly RoundedButton _btnLaunch;
        private readonly Label _lblResult;

        private readonly Icon _ownedIcon;
        private readonly Font _fontTitle;
        private readonly Font _fontHero;
        private readonly Font _fontBody;
        private readonly Font _fontBtnBold;
        private readonly Font _fontSmall;
        private readonly Font _fontClose;

        private int S(int px) { return (int)Math.Round(px * _dpi); }
        public void AllowClose() { _allowClose = true; }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            if (!_allowClose && e.CloseReason == CloseReason.UserClosing)
            {
                e.Cancel = true;
                Hide();
                return;
            }
            base.OnFormClosing(e);
        }

        public LaunchReadyForm(
            string iconsDir,
            Func<string> getAccountSummary,
            Func<string> getReceiveDir,
            Func<bool> getAutoStart,
            Func<bool> getShowTray,
            Func<bool> getPrivacyAccepted,
            Func<string> getEngineSummary,
            Func<bool, Task<string>> startServiceAsync,
            Action backToSettings,
            bool previewMode = false)
        {
            _getAccountSummary = getAccountSummary;
            _getReceiveDir = getReceiveDir;
            _getAutoStart = getAutoStart;
            _getShowTray = getShowTray;
            _getPrivacyAccepted = getPrivacyAccepted;
            _getEngineSummary = getEngineSummary;
            _startServiceAsync = startServiceAsync;
            _backToSettings = backToSettings;
            _previewMode = previewMode;
            using (var g = Graphics.FromHwnd(IntPtr.Zero)) _dpi = g.DpiX / 96.0f;

            _fontTitle = new Font("Microsoft YaHei UI", 12f, FontStyle.Bold, GraphicsUnit.Point);
            _fontHero = new Font("Microsoft YaHei UI", 12.2f, FontStyle.Bold, GraphicsUnit.Point);
            _fontBody = new Font("Microsoft YaHei UI", 8.6f, FontStyle.Regular, GraphicsUnit.Point);
            _fontBtnBold = new Font("Microsoft YaHei UI", 9.8f, FontStyle.Bold, GraphicsUnit.Point);
            _fontSmall = new Font("Microsoft YaHei UI", 8f, FontStyle.Regular, GraphicsUnit.Point);
            _fontClose = new Font("Segoe UI", 12f, FontStyle.Regular, GraphicsUnit.Point);

            AutoScaleMode = AutoScaleMode.None;
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.CenterScreen;
            ShowInTaskbar = !previewMode;
            Text = Program.AppTitle + " · 启动运行";
            BackColor = Color.FromArgb(252, 253, 255);
            Size = new Size(S(448), S(516));
            DoubleBuffered = true;
            KeyPreview = true;
            _ownedIcon = UiHelper.LoadAppIcon(iconsDir);
            Icon = _ownedIcon;

            Label lblSub;
            var headerDrags = StepHeaderHelper.Attach(
                this, _dpi, 3, "v" + Program.AppVersion + " · 启动运行",
                _fontTitle, _fontSmall, _fontClose,
                () => Hide(),
                out lblSub);

            var emblem = new Panel
            {
                Location = new Point(S(194), S(104)),
                Size = new Size(S(60), S(60)),
                BackColor = Color.Transparent
            };
            emblem.Paint += (s, e) =>
            {
                var g = e.Graphics;
                g.SmoothingMode = SmoothingMode.AntiAlias;
                using (var br = new LinearGradientBrush(new Rectangle(0, 0, emblem.Width, emblem.Height), Color.FromArgb(228, 247, 236), Color.FromArgb(219, 236, 255), 45f))
                    g.FillEllipse(br, 1, 1, emblem.Width - 2, emblem.Height - 2);
                using (var penRing = new Pen(Color.FromArgb(182, 226, 206), 1.5f))
                    g.DrawEllipse(penRing, 1, 1, emblem.Width - 2, emblem.Height - 2);
                using (var penCheck = new Pen(Color.FromArgb(22, 148, 86), Math.Max(2.8f, 3.2f * _dpi)))
                {
                    penCheck.StartCap = LineCap.Round;
                    penCheck.EndCap = LineCap.Round;
                    penCheck.LineJoin = LineJoin.Round;
                    g.DrawLines(penCheck, new[]
                    {
                        new PointF(emblem.Width * 0.30f, emblem.Height * 0.52f),
                        new PointF(emblem.Width * 0.44f, emblem.Height * 0.66f),
                        new PointF(emblem.Width * 0.72f, emblem.Height * 0.36f)
                    });
                }
            };

            _lblHeroTitle = new Label
            {
                Text = "准备就绪，启动轻量服务",
                ForeColor = Color.FromArgb(24, 28, 34),
                Font = _fontHero,
                Location = new Point(S(22), S(172)),
                Size = new Size(S(404), S(28)),
                TextAlign = ContentAlignment.MiddleCenter,
                UseCompatibleTextRendering = false
            };

            _lblHeroSub = new Label
            {
                Text = "启动后将关闭本窗口并在后台静默运行，平时内存仅 ~90 MB",
                ForeColor = Color.FromArgb(100, 110, 124),
                Font = _fontSmall,
                Location = new Point(S(22), S(202)),
                Size = new Size(S(404), S(20)),
                TextAlign = ContentAlignment.MiddleCenter,
                UseCompatibleTextRendering = false
            };

            var summaryCard = new RoundedCardPanel
            {
                Location = new Point(S(22), S(232)),
                Size = new Size(S(404), S(138)),
                CornerRadius = S(12),
                CardBackColor = Color.FromArgb(242, 246, 252),
                CardBorderColor = Color.FromArgb(228, 234, 244)
            };

            _lblValAccount = AddSummaryRow(summaryCard, 0, "登录账号", "—", false);
            _lblValPath = AddSummaryRow(summaryCard, 1, "接收目录", "—", false);
            _lblValPrefs = AddSummaryRow(summaryCard, 2, "启动与托盘", "—", false);
            _lblValEngine = AddSummaryRow(summaryCard, 3, "底层引擎", "—", true);

            _chkPrivacy = new CheckBox
            {
                Text = "我已阅读并同意小米互联服务隐私政策",
                ForeColor = Color.FromArgb(64, 72, 84),
                BackColor = Color.Transparent,
                Font = _fontSmall,
                Location = new Point(S(26), S(380)),
                Size = new Size(S(396), S(22)),
                Checked = false,
                Visible = false,
                UseCompatibleTextRendering = false
            };
            _chkPrivacy.CheckedChanged += (s, e) => UpdateLaunchButtonState();

            _lblPrivacyOk = new Label
            {
                Text = "✓ 已同意隐私政策 · 跨设备剪贴板同步将一并启动",
                ForeColor = Color.FromArgb(22, 130, 74),
                Font = _fontSmall,
                Location = new Point(S(22), S(380)),
                Size = new Size(S(404), S(22)),
                TextAlign = ContentAlignment.MiddleCenter,
                Visible = true,
                UseCompatibleTextRendering = false
            };

            _lblResult = new Label
            {
                Text = "",
                ForeColor = Color.FromArgb(22, 130, 74),
                Font = _fontSmall,
                Location = new Point(S(22), S(402)),
                Size = new Size(S(404), S(18)),
                TextAlign = ContentAlignment.MiddleCenter,
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            _btnLaunch = new RoundedButton
            {
                Text = "启动服务并关闭窗口",
                ForeColor = Color.White,
                NormalBackColor = Color.FromArgb(37, 118, 246),
                HoverBackColor = Color.FromArgb(25, 103, 228),
                CornerRadius = S(10),
                Font = _fontBtnBold,
                Location = new Point(S(22), S(424)),
                Size = new Size(S(404), S(44))
            };
            _btnLaunch.Click += async (s, e) => await OnLaunchClickAsync();

            var lnkBack = UiHelper.CreateQuietLink(
                "← 返回偏好设置",
                _fontSmall,
                Color.FromArgb(100, 112, 128),
                Color.FromArgb(37, 118, 246),
                (s, e) =>
                {
                    if (_previewMode || _launching) return;
                    Hide();
                    if (_backToSettings != null) _backToSettings();
                });
            lnkBack.AutoSize = false;
            lnkBack.TextAlign = ContentAlignment.MiddleCenter;
            lnkBack.Location = new Point(S(22), S(476));
            lnkBack.Size = new Size(S(404), S(24));

            Controls.Add(emblem);
            Controls.Add(_lblHeroTitle);
            Controls.Add(_lblHeroSub);
            Controls.Add(summaryCard);
            Controls.Add(_chkPrivacy);
            Controls.Add(_lblPrivacyOk);
            Controls.Add(_lblResult);
            Controls.Add(_btnLaunch);
            Controls.Add(lnkBack);

            KeyDown += (s, e) => { if (e.KeyCode == Keys.Escape && !_launching) Hide(); };
            var drags = new List<Control>(headerDrags) { emblem, _lblHeroTitle, _lblHeroSub, summaryCard, _lblPrivacyOk, _lblResult };
            UiHelper.AttachWindowDrag(this, drags.ToArray());
        }

        private Label AddSummaryRow(Panel card, int rowIdx, string key, string val, bool isLast)
        {
            int y = S(4) + rowIdx * S(33);
            var lblKey = new Label
            {
                Text = key,
                ForeColor = Color.FromArgb(100, 112, 128),
                BackColor = Color.FromArgb(242, 246, 252),
                Font = _fontSmall,
                Location = new Point(S(14), y),
                Size = new Size(S(88), S(32)),
                TextAlign = ContentAlignment.MiddleLeft,
                UseCompatibleTextRendering = false
            };
            var lblVal = new Label
            {
                Text = val,
                ForeColor = Color.FromArgb(24, 28, 34),
                BackColor = Color.FromArgb(242, 246, 252),
                Font = _fontBody,
                Location = new Point(S(102), y),
                Size = new Size(S(288), S(32)),
                TextAlign = ContentAlignment.MiddleRight,
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };
            card.Controls.Add(lblKey);
            card.Controls.Add(lblVal);
            if (!isLast)
            {
                card.Controls.Add(new Panel
                {
                    Location = new Point(S(14), y + S(32)),
                    Size = new Size(S(376), 1),
                    BackColor = Color.FromArgb(226, 232, 242)
                });
            }
            return lblVal;
        }

        public void ApplyPreviewState(string account, string path, string prefs, string engine)
        {
            _lblValAccount.Text = account;
            _lblValPath.Text = path;
            _lblValPrefs.Text = prefs;
            _lblValEngine.ForeColor = Color.FromArgb(22, 130, 74);
            _lblValEngine.Text = engine;
            _chkPrivacy.Visible = false;
            _lblPrivacyOk.Visible = true;
            _btnLaunch.Enabled = true;
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            _nativeRound = UiHelper.ApplyWindowRounding(this, S(14));
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                if (_ownedIcon != null) _ownedIcon.Dispose();
                if (_fontTitle != null) _fontTitle.Dispose();
                if (_fontHero != null) _fontHero.Dispose();
                if (_fontBody != null) _fontBody.Dispose();
                if (_fontBtnBold != null) _fontBtnBold.Dispose();
                if (_fontSmall != null) _fontSmall.Dispose();
                if (_fontClose != null) _fontClose.Dispose();
            }
            base.Dispose(disposing);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            if (_nativeRound) return;
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), S(14)))
            using (var pen = new Pen(Color.FromArgb(216, 222, 232), Math.Max(1f, _dpi)))
                e.Graphics.DrawPath(pen, path);
        }

        public void RefreshSummary()
        {
            if (IsDisposed || _previewMode) return;
            _lblValAccount.Text = _getAccountSummary != null ? _getAccountSummary() : "—";
            _lblValPath.Text = _getReceiveDir != null ? _getReceiveDir() : "—";
            bool autoStart = _getAutoStart != null ? _getAutoStart() : true;
            bool showTray = _getShowTray != null ? _getShowTray() : true;
            _lblValPrefs.Text = string.Format("自启{0} · 托盘{1}", autoStart ? "开启" : "关闭", showTray ? "显示" : "隐藏");
            string eng = _getEngineSummary != null ? _getEngineSummary() : "等待启动";
            _lblValEngine.Text = eng;
            _lblValEngine.ForeColor = eng.Contains("已就绪") || eng.Contains("已连接")
                ? Color.FromArgb(22, 130, 74)
                : Color.FromArgb(52, 60, 72);

            bool accepted = _getPrivacyAccepted != null && _getPrivacyAccepted();
            _chkPrivacy.Visible = !accepted;
            _lblPrivacyOk.Visible = accepted;
            if (!accepted) _chkPrivacy.Checked = true;
            UpdateLaunchButtonState();
        }

        public void ShowStage()
        {
            if (IsDisposed) return;
            _launching = false;
            _lblResult.Text = "";
            _lblResult.ForeColor = Color.FromArgb(22, 130, 74);
            _btnLaunch.Text = "启动服务并关闭窗口";
            RefreshSummary();
            CenterToScreen();
            Show();
            Activate();
        }

        private void UpdateLaunchButtonState()
        {
            bool accepted = (_getPrivacyAccepted != null && _getPrivacyAccepted()) || _chkPrivacy.Checked;
            _btnLaunch.Enabled = !_launching && accepted;
        }

        private async Task OnLaunchClickAsync()
        {
            if (_previewMode || _launching) return;
            _launching = true;
            _btnLaunch.Enabled = false;
            _btnLaunch.Text = "正在启动服务...";
            _lblResult.ForeColor = Color.FromArgb(37, 118, 246);
            _lblResult.Text = "正在同步设置并启动后台互传与剪贴板引擎...";
            try
            {
                bool acceptedNow = _chkPrivacy.Visible && _chkPrivacy.Checked;
                string msg = _startServiceAsync != null ? await _startServiceAsync(acceptedNow) : "已启动";
                if (IsDisposed) return;
                _lblResult.ForeColor = Color.FromArgb(22, 130, 74);
                _lblResult.Text = "✓ " + msg;
                _btnLaunch.Text = "已启动，正在关闭窗口...";
                await Task.Delay(550);
                if (!IsDisposed) Hide();
            }
            catch (Exception ex)
            {
                if (!IsDisposed)
                {
                    _lblResult.ForeColor = Color.FromArgb(180, 35, 24);
                    _lblResult.Text = "启动遇到问题：" + ex.Message;
                    _btnLaunch.Text = "重试启动并关闭窗口";
                }
            }
            finally
            {
                _launching = false;
                if (!IsDisposed) UpdateLaunchButtonState();
            }
        }
    }

    /// <summary>
    /// 隐私安全的界面预览截图导出器（仅使用示例演示数据，不包含任何真实账号或本地隐私）
    /// </summary>
    static class PreviewRenderer
    {
        private static Bitmap CreateDemoAvatar(int size)
        {
            var bmp = new Bitmap(size, size);
            using (var g = Graphics.FromImage(bmp))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                using (var bg = new LinearGradientBrush(new Rectangle(0, 0, size, size), Color.FromArgb(72, 149, 255), Color.FromArgb(99, 102, 241), 45f))
                    g.FillRectangle(bg, 0, 0, size, size);
                // 柔和光晕
                using (var glow = new SolidBrush(Color.FromArgb(65, 255, 255, 255)))
                    g.FillEllipse(glow, (int)(size * -0.15f), (int)(size * -0.18f), (int)(size * 0.85f), (int)(size * 0.85f));
                // 简约几何人物剪影
                using (var white = new SolidBrush(Color.FromArgb(245, 255, 255, 255)))
                {
                    int head = (int)(size * 0.34f);
                    g.FillEllipse(white, (size - head) / 2, (int)(size * 0.22f), head, head);
                    int bodyW = (int)(size * 0.64f);
                    int bodyH = (int)(size * 0.48f);
                    g.FillEllipse(white, (size - bodyW) / 2, (int)(size * 0.62f), bodyW, bodyH);
                }
            }
            return bmp;
        }

        public static void SaveStepPreview(int step, string outputPath)
        {
            Form form = null;
            Bitmap demoAvatar = null;
            try
            {
                if (step == 1)
                {
                    var f1 = new AccountLoginForm("", "preview", null, null, null, null, null, null, null, null, true);
                    demoAvatar = CreateDemoAvatar(160);
                    f1.ApplyPreviewState(demoAvatar, "小米用户", "小米账号 ID：1234567890 · 凭证就绪", "在线可互传设备：2 台 · 剪贴板已开启");
                    form = f1;
                }
                else if (step == 2)
                {
                    var f2 = new SettingsForm("", null, null, null, null, null, null, null, null, null, null, null, true);
                    f2.ApplyPreviewState(
                        @"D:\小米互联服务",
                        "可用 214.8 GB",
                        new FeatureSettingsSnapshot
                        {
                            ClipboardSync = true,
                            AutoAcceptIncoming = false,
                            ShowTransferPopup = true,
                            AutoOpenFolderOnReceive = false,
                            AutoStart = true,
                            ShowTrayIcon = true
                        },
                        "小米用户");
                    form = f2;
                }
                else
                {
                    var f3 = new LaunchReadyForm("", null, null, null, null, () => true, null, null, null, true);
                    f3.ApplyPreviewState("小米用户", @"D:\小米互联服务", "自启开启 · 托盘显示", "已就绪 · 在线 2 台设备");
                    form = f3;
                }

                form.StartPosition = FormStartPosition.Manual;
                form.Location = new Point(-3200, -3200);
                form.Opacity = 0;
                form.Show();
                Application.DoEvents();
                Thread.Sleep(60);
                Application.DoEvents();

                using (var winBmp = new Bitmap(form.Width, form.Height))
                {
                    form.DrawToBitmap(winBmp, new Rectangle(0, 0, form.Width, form.Height));
                    int pad = 32;
                    int canvasW = winBmp.Width + pad * 2;
                    int canvasH = winBmp.Height + pad * 2;
                    using (var canvas = new Bitmap(canvasW, canvasH))
                    using (var g = Graphics.FromImage(canvas))
                    {
                        g.SmoothingMode = SmoothingMode.AntiAlias;
                        g.InterpolationMode = InterpolationMode.HighQualityBicubic;
                        using (var bg = new LinearGradientBrush(new Rectangle(0, 0, canvasW, canvasH), Color.FromArgb(241, 245, 251), Color.FromArgb(228, 236, 247), 135f))
                            g.FillRectangle(bg, 0, 0, canvasW, canvasH);

                        // 多层柔和投影
                        var winRect = new Rectangle(pad, pad - 4, winBmp.Width, winBmp.Height);
                        for (int i = 10; i >= 1; i--)
                        {
                            var sr = new Rectangle(winRect.X - i / 2, winRect.Y + i, winRect.Width + i, winRect.Height + i / 2);
                            using (var sp = UiHelper.CreateRoundedRect(sr, 16))
                            using (var sbr = new SolidBrush(Color.FromArgb(8, 15, 23, 42)))
                                g.FillPath(sbr, sp);
                        }

                        using (var clipPath = UiHelper.CreateRoundedRect(winRect, 14))
                        {
                            g.SetClip(clipPath);
                            g.DrawImage(winBmp, winRect);
                            g.ResetClip();
                            using (var border = new Pen(Color.FromArgb(210, 220, 234), 1.2f))
                                g.DrawPath(border, clipPath);
                        }

                        string dir = Path.GetDirectoryName(Path.GetFullPath(outputPath));
                        if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                        canvas.Save(outputPath, System.Drawing.Imaging.ImageFormat.Png);
                    }
                }
            }
            finally
            {
                if (form != null)
                {
                    if (form is AccountLoginForm) ((AccountLoginForm)form).AllowClose();
                    else if (form is SettingsForm) ((SettingsForm)form).AllowClose();
                    else if (form is LaunchReadyForm) ((LaunchReadyForm)form).AllowClose();
                    form.Close();
                    form.Dispose();
                }
                if (demoAvatar != null) demoAvatar.Dispose();
            }
        }
    }

    /// <summary>
    /// 浅色非阻塞来文件确认弹窗（替代会冻结 UI 线程的 MessageBox.Show）
    /// </summary>
    class TransferConfirmForm : Form
    {
        private readonly float _dpi;
        private readonly Action<string, bool> _onRespond;
        private readonly Func<int> _getBottomOffset;
        private readonly Label _lblTitle;
        private readonly Label _lblDesc;
        private readonly Font _fontTitle;
        private readonly Font _fontBody;
        private readonly Font _fontBtn;
        private readonly Icon _ownedIcon;
        private string _activeOperationId = "";
        private readonly Queue<IncomingTransferRequest> _pendingQueue = new Queue<IncomingTransferRequest>();
        private bool _allowClose = false;
        private bool _nativeRound = false;

        public string ActiveOperationId { get { return _activeOperationId; } }
        private int S(int px) { return (int)Math.Round(px * _dpi); }
        public void AllowClose() { _allowClose = true; }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            if (!_allowClose && e.CloseReason == CloseReason.UserClosing)
            {
                e.Cancel = true;
                Respond(false);
                return;
            }
            base.OnFormClosing(e);
        }

        public TransferConfirmForm(string iconsDir, Action<string, bool> onRespond, Func<int> getBottomOffset = null)
        {
            _onRespond = onRespond;
            _getBottomOffset = getBottomOffset;
            using (var g = Graphics.FromHwnd(IntPtr.Zero)) _dpi = g.DpiX / 96.0f;

            _fontTitle = new Font("Microsoft YaHei UI", 10f, FontStyle.Bold, GraphicsUnit.Point);
            _fontBody = new Font("Microsoft YaHei UI", 8.8f, FontStyle.Regular, GraphicsUnit.Point);
            _fontBtn = new Font("Microsoft YaHei UI", 8.6f, FontStyle.Regular, GraphicsUnit.Point);

            AutoScaleMode = AutoScaleMode.None;
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.Manual;
            ShowInTaskbar = false;
            TopMost = true;
            BackColor = Color.FromArgb(252, 253, 255);
            Size = new Size(S(364), S(148));
            DoubleBuffered = true;
            _ownedIcon = UiHelper.LoadAppIcon(iconsDir);
            Icon = _ownedIcon;

            _lblTitle = new Label
            {
                Text = "收到文件传输请求",
                ForeColor = Color.FromArgb(24, 28, 34),
                Font = _fontTitle,
                Location = new Point(S(16), S(14)),
                Size = new Size(S(332), S(24)),
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            _lblDesc = new Label
            {
                Text = "",
                ForeColor = Color.FromArgb(72, 80, 92),
                Font = _fontBody,
                Location = new Point(S(16), S(44)),
                Size = new Size(S(332), S(46)),
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            var btnReject = new Button
            {
                Text = "拒绝",
                ForeColor = Color.FromArgb(72, 80, 92),
                BackColor = Color.FromArgb(234, 238, 244),
                FlatStyle = FlatStyle.Flat,
                Font = _fontBtn,
                Location = new Point(S(172), S(102)),
                Size = new Size(S(82), S(30)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            btnReject.FlatAppearance.BorderSize = 0;
            btnReject.FlatAppearance.MouseOverBackColor = Color.FromArgb(218, 224, 234);
            btnReject.Click += (s, e) => Respond(false);
            UiHelper.RoundControl(btnReject, S(7));

            var btnAccept = new Button
            {
                Text = "接收",
                ForeColor = Color.White,
                BackColor = Color.FromArgb(37, 118, 246),
                FlatStyle = FlatStyle.Flat,
                Font = _fontBtn,
                Location = new Point(S(264), S(102)),
                Size = new Size(S(84), S(30)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            btnAccept.FlatAppearance.BorderSize = 0;
            btnAccept.FlatAppearance.MouseOverBackColor = Color.FromArgb(25, 103, 228);
            btnAccept.Click += (s, e) => Respond(true);
            UiHelper.RoundControl(btnAccept, S(7));

            Controls.Add(_lblTitle);
            Controls.Add(_lblDesc);
            Controls.Add(btnReject);
            Controls.Add(btnAccept);
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            _nativeRound = UiHelper.ApplyWindowRounding(this, S(10));
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                if (_ownedIcon != null) _ownedIcon.Dispose();
                if (_fontTitle != null) _fontTitle.Dispose();
                if (_fontBody != null) _fontBody.Dispose();
                if (_fontBtn != null) _fontBtn.Dispose();
            }
            base.Dispose(disposing);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            if (_nativeRound) return;
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), S(10)))
            using (var pen = new Pen(Color.FromArgb(216, 222, 232), Math.Max(1f, _dpi)))
                e.Graphics.DrawPath(pen, path);
        }

        public void Reposition()
        {
            if (IsDisposed) return;
            var wa = Screen.PrimaryScreen.WorkingArea;
            int offset = 0;
            if (_getBottomOffset != null)
            {
                try { offset = Math.Max(0, _getBottomOffset()); } catch { offset = 0; }
            }
            int x = Math.Max(wa.Left + S(8), wa.Right - Width - S(14));
            int y = Math.Max(wa.Top + S(8), wa.Bottom - Height - S(14) - offset);
            Location = new Point(x, y);
        }

        public void ShowRequest(IncomingTransferRequest req)
        {
            if (IsDisposed || req == null || string.IsNullOrEmpty(req.OperationId)) return;
            if (string.Equals(_activeOperationId, req.OperationId, StringComparison.Ordinal)) return;
            if (_pendingQueue.Any(x => string.Equals(x.OperationId, req.OperationId, StringComparison.Ordinal))) return;

            if (!string.IsNullOrEmpty(_activeOperationId) && Visible)
            {
                _pendingQueue.Enqueue(req);
                return;
            }
            DisplayRequest(req);
        }

        private void DisplayRequest(IncomingTransferRequest req)
        {
            _activeOperationId = req.OperationId;
            int qCnt = _pendingQueue.Count;
            string prefix = string.Format("「{0}」想要发送文件", string.IsNullOrEmpty(req.DeviceName) ? "附近设备" : req.DeviceName);
            _lblTitle.Text = qCnt > 0 ? string.Format("{0} (+{1})", prefix, qCnt) : prefix;
            string detail = string.IsNullOrEmpty(req.FileName) ? "文件" : req.FileName;
            if (req.FileCount > 1) detail += string.Format(" 等 {0} 项", req.FileCount);
            if (req.TotalSize > 0) detail += "（" + UiHelper.FormatBytes(req.TotalSize) + "）";
            _lblDesc.Text = detail;

            Reposition();
            Show();
            NativeMethods.SetWindowPos(Handle, NativeMethods.HWND_TOPMOST, Left, Top, Width, Height,
                NativeMethods.SWP_NOACTIVATE | NativeMethods.SWP_NOMOVE | NativeMethods.SWP_NOSIZE);
        }

        public void DismissActive()
        {
            _pendingQueue.Clear();
            if (!IsDisposed)
            {
                _activeOperationId = "";
                if (Visible) Hide();
            }
        }

        public void DismissIfMatches(string opId)
        {
            if (IsDisposed || string.IsNullOrEmpty(opId)) return;
            if (_pendingQueue.Count > 0)
            {
                var keep = _pendingQueue.Where(x => !string.Equals(x.OperationId, opId, StringComparison.Ordinal)).ToList();
                _pendingQueue.Clear();
                foreach (var k in keep) _pendingQueue.Enqueue(k);
            }
            if (string.Equals(_activeOperationId, opId, StringComparison.Ordinal))
            {
                _activeOperationId = "";
                Hide();
                ShowNextIfAny();
            }
        }

        private void ShowNextIfAny()
        {
            if (IsDisposed || _pendingQueue.Count == 0) return;
            var next = _pendingQueue.Dequeue();
            DisplayRequest(next);
        }

        private void Respond(bool accept)
        {
            string opId = _activeOperationId;
            _activeOperationId = "";
            Hide();
            if (!string.IsNullOrEmpty(opId) && _onRespond != null)
                _onRespond(opId, accept);
            ShowNextIfAny();
        }
    }

    /// <summary>
    /// 浅色双向悬浮进度窗（最多并发显示 3 条，高 DPI 锐利，无 GDI 泄漏，永不抢焦点）
    /// </summary>
    class ProgressPopupForm : Form
    {
        private const int WM_MOUSEACTIVATE = 0x0021;
        private const int MA_NOACTIVATE = 3;

        private readonly float _dpi;
        private readonly Action<TransferItem> _onCancel;
        private readonly Func<string> _getFallbackReceiveDir;
        private readonly Panel _container;
        private readonly Label _lblHeader;
        private readonly Button _btnClose;
        private readonly Font _fontHeader;
        private readonly Font _fontClose;
        private readonly Font _fontFile;
        private readonly Font _fontDetail;
        private readonly Font _fontBtn;
        private bool _isShown = false;
        private bool _allowClose = false;
        private bool _nativeRound = false;

        public event Action GeometryChanged;
        public int StackGapPx { get { return S(10); } }
        public bool IsPopupVisible { get { return _isShown && Visible; } }
        protected override bool ShowWithoutActivation { get { return true; } }
        public void AllowClose() { _allowClose = true; }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            if (!_allowClose && e.CloseReason == CloseReason.UserClosing)
            {
                e.Cancel = true;
                HideSilent();
                return;
            }
            base.OnFormClosing(e);
        }

        protected override CreateParams CreateParams
        {
            get
            {
                var cp = base.CreateParams;
                cp.ExStyle |= 0x08000000; // WS_EX_NOACTIVATE
                cp.ExStyle |= 0x00000080; // WS_EX_TOOLWINDOW
                cp.ExStyle |= 0x00000008; // WS_EX_TOPMOST
                return cp;
            }
        }

        protected override void WndProc(ref Message m)
        {
            if (m.Msg == WM_MOUSEACTIVATE)
            {
                m.Result = (IntPtr)MA_NOACTIVATE;
                return;
            }
            base.WndProc(ref m);
        }

        private int S(int px) { return (int)Math.Round(px * _dpi); }

        public ProgressPopupForm(Action<TransferItem> onCancel, Func<string> getFallbackReceiveDir)
        {
            _onCancel = onCancel;
            _getFallbackReceiveDir = getFallbackReceiveDir;
            using (var g = Graphics.FromHwnd(IntPtr.Zero)) _dpi = g.DpiX / 96.0f;

            _fontHeader = new Font("Microsoft YaHei UI", 9.5f, FontStyle.Bold, GraphicsUnit.Point);
            _fontClose = new Font("Segoe UI", 11f, FontStyle.Regular, GraphicsUnit.Point);
            _fontFile = new Font("Microsoft YaHei UI", 8.8f, FontStyle.Regular, GraphicsUnit.Point);
            _fontDetail = new Font("Microsoft YaHei UI", 8.2f, FontStyle.Regular, GraphicsUnit.Point);
            _fontBtn = new Font("Microsoft YaHei UI", 8f, FontStyle.Regular, GraphicsUnit.Point);

            AutoScaleMode = AutoScaleMode.None;
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.Manual;
            ShowInTaskbar = false;
            TopMost = true;
            BackColor = Color.FromArgb(250, 251, 253);
            DoubleBuffered = true;
            Size = new Size(S(364), S(124));

            _lblHeader = new Label
            {
                Text = "小米互联 · 文件传输",
                ForeColor = Color.FromArgb(28, 32, 38),
                Font = _fontHeader,
                Location = new Point(S(14), S(10)),
                Size = new Size(S(304), S(22)),
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            _btnClose = new Button
            {
                Text = "×",
                ForeColor = Color.FromArgb(110, 118, 129),
                BackColor = Color.FromArgb(250, 251, 253),
                FlatStyle = FlatStyle.Flat,
                Font = _fontClose,
                Location = new Point(S(328), S(7)),
                Size = new Size(S(26), S(24)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            _btnClose.FlatAppearance.BorderSize = 0;
            _btnClose.FlatAppearance.MouseOverBackColor = Color.FromArgb(234, 238, 244);
            _btnClose.Click += (s, e) => HideSilent();

            _container = new Panel
            {
                Location = new Point(S(12), S(36)),
                Size = new Size(S(340), S(80)),
                BackColor = Color.Transparent
            };

            Controls.Add(_lblHeader);
            Controls.Add(_btnClose);
            Controls.Add(_container);
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            _nativeRound = UiHelper.ApplyWindowRounding(this, S(10));
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                UiHelper.ClearAndDisposeControls(_container);
                if (_fontHeader != null) _fontHeader.Dispose();
                if (_fontClose != null) _fontClose.Dispose();
                if (_fontFile != null) _fontFile.Dispose();
                if (_fontDetail != null) _fontDetail.Dispose();
                if (_fontBtn != null) _fontBtn.Dispose();
            }
            base.Dispose(disposing);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            if (_nativeRound) return;
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), S(10)))
            using (var pen = new Pen(Color.FromArgb(216, 222, 232), Math.Max(1f, _dpi)))
                e.Graphics.DrawPath(pen, path);
        }

        public void PositionBottomRight()
        {
            var wa = Screen.PrimaryScreen.WorkingArea;
            int x = Math.Max(wa.Left + S(8), wa.Right - Width - S(14));
            int y = Math.Max(wa.Top + S(8), wa.Bottom - Height - S(14));
            Location = new Point(x, y);
            var gc = GeometryChanged;
            if (gc != null) gc();
        }

        public void ShowSilent()
        {
            if (IsDisposed) return;
            if (!_isShown || !Visible)
            {
                _isShown = true;
                PositionBottomRight();
                Show();
                NativeMethods.SetWindowPos(Handle, NativeMethods.HWND_TOPMOST, Left, Top, Width, Height,
                    NativeMethods.SWP_NOACTIVATE | NativeMethods.SWP_NOMOVE | NativeMethods.SWP_NOSIZE);
                Invalidate(true);
                Update();
                var gc = GeometryChanged;
                if (gc != null) gc();
            }
        }

        public void HideSilent()
        {
            if (IsDisposed) return;
            if (_isShown || Visible)
            {
                Hide();
                _isShown = false;
                var gc = GeometryChanged;
                if (gc != null) gc();
            }
        }

        public void RenderItems(List<TransferItem> items)
        {
            if (IsDisposed) return;
            if (items == null || items.Count == 0)
            {
                HideSilent();
                return;
            }

            var visibleItems = items.Take(3).ToList();
            int extra = items.Count - visibleItems.Count;

            _lblHeader.Text = extra > 0
                ? string.Format("小米互联 · 文件传输 (+{0} 项)", extra)
                : (visibleItems.Count == 1
                    ? (visibleItems[0].Direction == "send"
                        ? ("小米互联 · 发送到 " + (string.IsNullOrEmpty(visibleItems[0].DeviceName) ? "小米设备" : visibleItems[0].DeviceName))
                        : ("小米互联 · 来自 " + (string.IsNullOrEmpty(visibleItems[0].DeviceName) ? "小米设备" : visibleItems[0].DeviceName)))
                    : string.Format("小米互联 · {0} 项文件传输", items.Count));

            int totalH = S(42);
            var rowHeights = new int[visibleItems.Count];
            for (int i = 0; i < visibleItems.Count; i++)
            {
                var it = visibleItems[i];
                bool hasLongErr = (it.Status == "failed" || it.Status == "rejected" || it.Status == "cancelled") &&
                                  !string.IsNullOrEmpty(it.ErrorMessage);
                rowHeights[i] = hasLongErr ? S(112) : S(80);
                totalH += rowHeights[i];
            }
            if (Height != totalH)
            {
                Height = totalH;
                _container.Height = totalH - S(42);
                if (!_nativeRound) UiHelper.SetRoundedRegion(this, S(10));
                PositionBottomRight();
            }

            _container.SuspendLayout();
            UiHelper.ClearAndDisposeControls(_container);

            int curY = 0;
            for (int i = 0; i < visibleItems.Count; i++)
            {
                var item = visibleItems[i];
                int rowH = rowHeights[i];
                bool hasLongErr = (item.Status == "failed" || item.Status == "rejected" || item.Status == "cancelled") &&
                                  !string.IsNullOrEmpty(item.ErrorMessage);
                var row = new Panel
                {
                    Location = new Point(0, curY),
                    Size = new Size(_container.Width, rowH - S(6)),
                    BackColor = Color.FromArgb(241, 244, 249)
                };
                UiHelper.RoundControl(row, S(8));
                curY += rowH;

                string titlePrefix = visibleItems.Count > 1
                    ? (item.Direction == "send" ? "[发] " : "[收] ")
                    : "";
                string displayFile = string.IsNullOrEmpty(item.FileName) ? "准备中..." : item.FileName;
                if (item.FileCount > 1) displayFile += string.Format(" 等 {0} 项", item.FileCount);

                var lblFile = new Label
                {
                    Text = titlePrefix + displayFile,
                    ForeColor = Color.FromArgb(28, 32, 38),
                    Font = _fontFile,
                    Location = new Point(S(10), S(8)),
                    Size = new Size(row.Width - S(20), S(19)),
                    AutoEllipsis = true,
                    UseCompatibleTextRendering = false
                };

                var barBg = new Panel
                {
                    BackColor = Color.FromArgb(220, 226, 235),
                    Location = new Point(S(10), S(33)),
                    Size = new Size(row.Width - S(20), S(5))
                };
                UiHelper.SetRoundedRegion(barBg, S(2));
                double p = Math.Max(0.0, Math.Min(1.0, item.Progress));
                Color barColor = Color.FromArgb(37, 118, 246);
                if (item.Status == "completed") { p = 1.0; barColor = Color.FromArgb(34, 178, 98); }
                else if (item.Status == "failed" || item.Status == "cancelled" || item.Status == "rejected")
                    barColor = Color.FromArgb(229, 72, 77);

                var barFg = new Panel
                {
                    BackColor = barColor,
                    Location = new Point(0, 0),
                    Size = new Size((int)Math.Round(barBg.Width * p), S(5))
                };
                if (barFg.Width >= S(4)) UiHelper.SetRoundedRegion(barFg, S(2));
                barBg.Controls.Add(barFg);

                string detail;
                if (item.Status == "completed")
                {
                    detail = item.Direction == "send" ? "发送完成" : "接收完成";
                    if (item.TotalSize > 0) detail += " (" + UiHelper.FormatBytes(item.TotalSize) + ")";
                }
                else if (item.Status == "waitingPeerConfirm") detail = "等待对方确认...";
                else if (item.Status == "pending") detail = "正在连接设备...";
                else if (item.Status == "cancelled") detail = !string.IsNullOrEmpty(item.ErrorMessage) ? item.ErrorMessage : "已取消";
                else if (item.Status == "rejected") detail = !string.IsNullOrEmpty(item.ErrorMessage) ? item.ErrorMessage : "对方已拒绝";
                else if (item.Status == "failed") detail = !string.IsNullOrEmpty(item.ErrorMessage) ? item.ErrorMessage : "传输失败";
                else
                {
                    double pct = Math.Round(p * 100.0, 1);
                    string spd = item.SpeedBps > 1024 ? (" · " + UiHelper.FormatBytes(item.SpeedBps) + "/s") : "";
                    detail = item.TotalSize > 0
                        ? string.Format("{0:0.#}% ({1} / {2}){3}", pct, UiHelper.FormatBytes(item.CurrentSize), UiHelper.FormatBytes(item.TotalSize), spd)
                        : string.Format("{0:0.#}%{1}", pct, spd);
                }

                var lblDetail = new Label
                {
                    Text = detail,
                    ForeColor = hasLongErr ? Color.FromArgb(180, 35, 24) : Color.FromArgb(100, 108, 120),
                    Font = _fontDetail,
                    Location = new Point(S(10), S(45)),
                    Size = hasLongErr ? new Size(row.Width - S(20), S(54)) : new Size(row.Width - S(104), S(20)),
                    AutoEllipsis = true,
                    UseCompatibleTextRendering = false
                };

                row.Controls.Add(lblFile);
                row.Controls.Add(barBg);
                row.Controls.Add(lblDetail);

                if (item.Status == "completed" && item.Direction == "receive")
                {
                    var capturedPath = item.DstPath;
                    var btnOpen = new Button
                    {
                        Text = "打开文件夹",
                        ForeColor = Color.White,
                        BackColor = Color.FromArgb(37, 118, 246),
                        FlatStyle = FlatStyle.Flat,
                        Font = _fontBtn,
                        Location = new Point(row.Width - S(86), S(43)),
                        Size = new Size(S(76), S(24)),
                        Cursor = Cursors.Hand,
                        TabStop = false
                    };
                    btnOpen.FlatAppearance.BorderSize = 0;
                    btnOpen.FlatAppearance.MouseOverBackColor = Color.FromArgb(25, 103, 228);
                    btnOpen.Click += (s, e) =>
                    {
                        try
                        {
                            string target = capturedPath;
                            if (string.IsNullOrEmpty(target) || (!File.Exists(target) && !Directory.Exists(target)))
                                target = _getFallbackReceiveDir != null ? _getFallbackReceiveDir() : HyperConnectLocator.GetReceiveDirectoryFromRegistry();
                            if (!string.IsNullOrEmpty(target) && File.Exists(target))
                                Process.Start("explorer.exe", "/select,\"" + target + "\"");
                            else if (!string.IsNullOrEmpty(target) && Directory.Exists(target))
                                Process.Start("explorer.exe", "\"" + target + "\"");
                        }
                        catch { }
                        HideSilent();
                    };
                    row.Controls.Add(btnOpen);
                    UiHelper.RoundControl(btnOpen, S(6));
                }
                else if (item.Status == "running" || item.Status == "pending" || item.Status == "waitingPeerConfirm")
                {
                    var capturedItem = item;
                    var btnCancel = new Button
                    {
                        Text = "取消",
                        ForeColor = Color.FromArgb(72, 80, 92),
                        BackColor = Color.FromArgb(226, 232, 240),
                        FlatStyle = FlatStyle.Flat,
                        Font = _fontBtn,
                        Location = new Point(row.Width - S(64), S(43)),
                        Size = new Size(S(54), S(24)),
                        Cursor = Cursors.Hand,
                        TabStop = false
                    };
                    btnCancel.FlatAppearance.BorderSize = 0;
                    btnCancel.FlatAppearance.MouseOverBackColor = Color.FromArgb(212, 220, 230);
                    btnCancel.Click += (s, e) => { if (_onCancel != null) _onCancel(capturedItem); };
                    row.Controls.Add(btnCancel);
                    UiHelper.RoundControl(btnCancel, S(6));
                }

                _container.Controls.Add(row);
            }

            _container.ResumeLayout();
            ShowSilent();
            Invalidate(true);
            Update();
        }
    }

    /// <summary>
    /// 浅色电脑→手机发送设备选择窗口（防关闭销毁、无 GDI 泄漏）
    /// </summary>
    class DevicePickerForm : Form
    {
        private readonly float _dpi;
        private readonly string _iconsDir;
        private readonly Func<Task<List<DeviceInfo>>> _refreshDevices;
        private readonly Action<DeviceInfo, List<string>> _onSend;
        private readonly Action _onOpenLogin;

        private readonly Label _lblSubtitle;
        private readonly FlowLayoutPanel _devicePanel;
        private readonly Label _lblStatus;
        private readonly Button _btnRefresh;
        private readonly Font _fontTitle;
        private readonly Font _fontBtn;
        private readonly Font _fontClose;
        private readonly Font _fontSub;
        private readonly Font _fontStatus;
        private readonly Font _fontCardName;
        private readonly Font _fontCardTag;
        private readonly Icon _ownedIcon;

        private List<string> _filePaths = new List<string>();
        private readonly Dictionary<string, Image> _iconCache = new Dictionary<string, Image>();
        private bool _allowClose = false;
        private bool _nativeRound = false;
        private int _loadGen = 0;

        private int S(int px) { return (int)Math.Round(px * _dpi); }
        public void AllowClose() { _allowClose = true; }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            if (!_allowClose && e.CloseReason == CloseReason.UserClosing)
            {
                e.Cancel = true;
                Hide();
                return;
            }
            base.OnFormClosing(e);
        }

        public DevicePickerForm(
            string iconsDir,
            Func<Task<List<DeviceInfo>>> refreshDevices,
            Action<DeviceInfo, List<string>> onSend,
            Action onOpenLogin)
        {
            _iconsDir = iconsDir;
            _refreshDevices = refreshDevices;
            _onSend = onSend;
            _onOpenLogin = onOpenLogin;
            using (var g = Graphics.FromHwnd(IntPtr.Zero)) _dpi = g.DpiX / 96.0f;

            _fontTitle = new Font("Microsoft YaHei UI", 11.5f, FontStyle.Bold, GraphicsUnit.Point);
            _fontBtn = new Font("Microsoft YaHei UI", 8.5f, FontStyle.Regular, GraphicsUnit.Point);
            _fontClose = new Font("Segoe UI", 12f, FontStyle.Regular, GraphicsUnit.Point);
            _fontSub = new Font("Microsoft YaHei UI", 8.8f, FontStyle.Regular, GraphicsUnit.Point);
            _fontStatus = new Font("Microsoft YaHei UI", 8.2f, FontStyle.Regular, GraphicsUnit.Point);
            _fontCardName = new Font("Microsoft YaHei UI", 8.5f, FontStyle.Regular, GraphicsUnit.Point);
            _fontCardTag = new Font("Microsoft YaHei UI", 7.5f, FontStyle.Regular, GraphicsUnit.Point);

            AutoScaleMode = AutoScaleMode.None;
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.CenterScreen;
            ShowInTaskbar = true;
            TopMost = true;
            Text = "用小米互联发送";
            BackColor = Color.FromArgb(252, 253, 255);
            Size = new Size(S(444), S(320));
            DoubleBuffered = true;
            KeyPreview = true;
            _ownedIcon = UiHelper.LoadAppIcon(_iconsDir);
            Icon = _ownedIcon;

            LoadIcons();

            var lblTitle = new Label
            {
                Text = "发送到小米设备",
                ForeColor = Color.FromArgb(24, 28, 34),
                Font = _fontTitle,
                Location = new Point(S(18), S(14)),
                Size = new Size(S(210), S(26)),
                UseCompatibleTextRendering = false
            };

            var btnAccount = new Button
            {
                Text = "账号",
                ForeColor = Color.FromArgb(37, 118, 246),
                BackColor = Color.FromArgb(236, 243, 255),
                FlatStyle = FlatStyle.Flat,
                Font = _fontBtn,
                Location = new Point(S(270), S(14)),
                Size = new Size(S(54), S(26)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            btnAccount.FlatAppearance.BorderSize = 0;
            btnAccount.FlatAppearance.MouseOverBackColor = Color.FromArgb(220, 233, 255);
            btnAccount.Click += (s, e) => { Hide(); if (_onOpenLogin != null) _onOpenLogin(); };

            _btnRefresh = new Button
            {
                Text = "刷新",
                ForeColor = Color.FromArgb(52, 60, 72),
                BackColor = Color.FromArgb(238, 242, 247),
                FlatStyle = FlatStyle.Flat,
                Font = _fontBtn,
                Location = new Point(S(332), S(14)),
                Size = new Size(S(56), S(26)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            _btnRefresh.FlatAppearance.BorderSize = 0;
            _btnRefresh.FlatAppearance.MouseOverBackColor = Color.FromArgb(225, 231, 240);
            _btnRefresh.Click += async (s, e) => await ReloadDevicesAsync();

            var btnClose = new Button
            {
                Text = "×",
                ForeColor = Color.FromArgb(110, 118, 129),
                BackColor = Color.FromArgb(252, 253, 255),
                FlatStyle = FlatStyle.Flat,
                Font = _fontClose,
                Location = new Point(S(398), S(12)),
                Size = new Size(S(30), S(28)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            btnClose.FlatAppearance.BorderSize = 0;
            btnClose.FlatAppearance.MouseOverBackColor = Color.FromArgb(236, 240, 246);
            btnClose.Click += (s, e) => Hide();

            _lblSubtitle = new Label
            {
                Text = "",
                ForeColor = Color.FromArgb(100, 108, 120),
                Font = _fontSub,
                Location = new Point(S(18), S(44)),
                Size = new Size(S(406), S(20)),
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            _devicePanel = new FlowLayoutPanel
            {
                Location = new Point(S(16), S(74)),
                Size = new Size(S(412), S(204)),
                BackColor = Color.FromArgb(252, 253, 255),
                AutoScroll = true,
                WrapContents = true
            };

            _lblStatus = new Label
            {
                Text = "点击设备卡片即可开始发送（Esc 关闭）",
                ForeColor = Color.FromArgb(120, 128, 140),
                Font = _fontStatus,
                Location = new Point(S(18), S(286)),
                Size = new Size(S(406), S(20)),
                UseCompatibleTextRendering = false
            };

            Controls.Add(lblTitle);
            Controls.Add(btnAccount);
            Controls.Add(_btnRefresh);
            Controls.Add(btnClose);
            Controls.Add(_lblSubtitle);
            Controls.Add(_devicePanel);
            Controls.Add(_lblStatus);

            KeyDown += (s, e) => { if (e.KeyCode == Keys.Escape) Hide(); };

            UiHelper.AttachWindowDrag(this, lblTitle, _lblSubtitle, _lblStatus);
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            _nativeRound = UiHelper.ApplyWindowRounding(this, S(12));
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                UiHelper.ClearAndDisposeControls(_devicePanel);
                foreach (var img in _iconCache.Values) { try { img.Dispose(); } catch { } }
                _iconCache.Clear();
                if (_ownedIcon != null) _ownedIcon.Dispose();
                if (_fontTitle != null) _fontTitle.Dispose();
                if (_fontBtn != null) _fontBtn.Dispose();
                if (_fontClose != null) _fontClose.Dispose();
                if (_fontSub != null) _fontSub.Dispose();
                if (_fontStatus != null) _fontStatus.Dispose();
                if (_fontCardName != null) _fontCardName.Dispose();
                if (_fontCardTag != null) _fontCardTag.Dispose();
            }
            base.Dispose(disposing);
        }

        private void LoadIcons()
        {
            string[] names = { "my_phone", "my_pad", "my_pc", "other_phone", "other_pad", "other_computer" };
            string[] dirs = new[] { _iconsDir, StateStore.LocalIconsDir };
            foreach (var n in names)
            {
                bool loaded = false;
                foreach (var d in dirs)
                {
                    if (string.IsNullOrEmpty(d)) continue;
                    string p = Path.Combine(d, n + ".png");
                    if (File.Exists(p))
                    {
                        try
                        {
                            using (var fs = new FileStream(p, FileMode.Open, FileAccess.Read))
                            using (var tmp = Image.FromStream(fs))
                                _iconCache[n] = new Bitmap(tmp);
                            loaded = true;
                            break;
                        }
                        catch { }
                    }
                }
                if (loaded) continue;
                bool same = n.StartsWith("my_");
                string kind = n.Contains("pad") ? "pad" : (n.Contains("pc") || n.Contains("computer") ? "pc" : "phone");
                _iconCache[n] = UiHelper.CreateFallbackDeviceIcon(kind, same);
            }
        }

        private Image GetDeviceIcon(DeviceInfo dev)
        {
            string key;
            string t = (dev.Type ?? "phone").ToLowerInvariant();
            if (t.Contains("pad") || t.Contains("tablet"))
                key = dev.SameAccount ? "my_pad" : "other_pad";
            else if (t.Contains("pc") || t.Contains("computer") || t.Contains("mac") || t.Contains("windows"))
                key = dev.SameAccount ? "my_pc" : "other_computer";
            else
                key = dev.SameAccount ? "my_phone" : "other_phone";

            Image img;
            return _iconCache.TryGetValue(key, out img) ? img : null;
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            if (_nativeRound) return;
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), S(12)))
            using (var pen = new Pen(Color.FromArgb(216, 222, 232), Math.Max(1f, _dpi)))
                e.Graphics.DrawPath(pen, path);
        }

        public async void ShowForFiles(List<string> files)
        {
            try
            {
                if (IsDisposed) return;
                _filePaths = files.Distinct(StringComparer.OrdinalIgnoreCase)
                    .Where(p => File.Exists(p) || Directory.Exists(p))
                    .ToList();
                if (_filePaths.Count == 0) return;

                long totalBytes = 0;
                foreach (var f in _filePaths)
                {
                    try { if (File.Exists(f)) totalBytes += new FileInfo(f).Length; } catch { }
                }

                string first = UiHelper.GetDisplayName(_filePaths[0]);
                _lblSubtitle.Text = _filePaths.Count == 1
                    ? string.Format("1 项：{0} ({1})", first, totalBytes > 0 ? UiHelper.FormatBytes(totalBytes) : "文件夹")
                    : string.Format("{0} 项：{1} 等 (共 {2})", _filePaths.Count, first, UiHelper.FormatBytes(totalBytes));

                CenterToScreen();
                Show();
                Activate();
                await ReloadDevicesAsync();
            }
            catch { }
        }

        private async Task ReloadDevicesAsync()
        {
            if (IsDisposed) return;
            int myGen = Interlocked.Increment(ref _loadGen);
            _btnRefresh.Enabled = false;
            _lblStatus.Text = "正在搜索附近在线设备...";
            UiHelper.ClearAndDisposeControls(_devicePanel);

            List<DeviceInfo> devices;
            try
            {
                devices = await _refreshDevices();
            }
            catch (Exception ex)
            {
                if (!IsDisposed && myGen == _loadGen)
                {
                    _lblStatus.Text = "获取设备失败：" + ex.Message;
                    _btnRefresh.Enabled = true;
                }
                return;
            }

            if (IsDisposed || myGen != _loadGen) return;
            _devicePanel.SuspendLayout();
            UiHelper.ClearAndDisposeControls(_devicePanel);

            var onlineDevices = devices.Where(d => d.Online && d.CanFileTransfer).ToList();
            if (onlineDevices.Count == 0)
            {
                _devicePanel.Controls.Add(new Label
                {
                    Text = "未发现可接收文件的在线小米设备\n请确认已登录小米账号、手机已开启「小米互传」并在同一局域网下，点击右上角「刷新」重试。",
                    ForeColor = Color.FromArgb(108, 116, 128),
                    Font = _fontSub,
                    Size = new Size(S(392), S(88)),
                    Padding = new Padding(S(8), S(18), S(8), 0),
                    TextAlign = ContentAlignment.MiddleCenter,
                    UseCompatibleTextRendering = false
                });
                _lblStatus.Text = "无在线设备";
            }
            else
            {
                foreach (var dev in onlineDevices)
                    _devicePanel.Controls.Add(CreateDeviceCard(dev));
                _lblStatus.Text = string.Format("发现 {0} 台在线设备，点击即可发送", onlineDevices.Count);
            }

            _devicePanel.ResumeLayout();
            _btnRefresh.Enabled = true;
        }

        private Control CreateDeviceCard(DeviceInfo dev)
        {
            var card = new Panel
            {
                Size = new Size(S(116), S(128)),
                Margin = new Padding(S(5)),
                BackColor = Color.FromArgb(242, 245, 250),
                Cursor = Cursors.Hand
            };
            UiHelper.RoundControl(card, S(10), Color.FromArgb(228, 234, 244));

            var pic = new PictureBox
            {
                Size = new Size(S(56), S(56)),
                Location = new Point(S(30), S(12)),
                SizeMode = PictureBoxSizeMode.Zoom,
                BackColor = Color.Transparent,
                Image = GetDeviceIcon(dev),
                Cursor = Cursors.Hand
            };

            string displayName = !string.IsNullOrEmpty(dev.Name) ? dev.Name : (!string.IsNullOrEmpty(dev.MarketName) ? dev.MarketName : dev.Id);
            var lblName = new Label
            {
                Text = displayName,
                ForeColor = Color.FromArgb(28, 32, 38),
                Font = _fontCardName,
                Location = new Point(S(6), S(74)),
                Size = new Size(S(104), S(32)),
                TextAlign = ContentAlignment.TopCenter,
                AutoEllipsis = true,
                Cursor = Cursors.Hand,
                UseCompatibleTextRendering = false
            };

            var lblTag = new Label
            {
                Text = dev.SameAccount ? "我的设备" : "附近设备",
                ForeColor = dev.SameAccount ? Color.FromArgb(37, 118, 246) : Color.FromArgb(120, 128, 140),
                Font = _fontCardTag,
                Location = new Point(S(6), S(106)),
                Size = new Size(S(104), S(16)),
                TextAlign = ContentAlignment.MiddleCenter,
                Cursor = Cursors.Hand,
                UseCompatibleTextRendering = false
            };

            EventHandler onClick = (s, e) =>
            {
                Hide();
                if (_onSend != null) _onSend(dev, new List<string>(_filePaths));
            };
            EventHandler onEnter = (s, e) => card.BackColor = Color.FromArgb(228, 237, 252);
            EventHandler onLeave = (s, e) =>
            {
                if (!card.IsDisposed && !card.ClientRectangle.Contains(card.PointToClient(Control.MousePosition)))
                    card.BackColor = Color.FromArgb(242, 245, 250);
            };

            foreach (Control c in new Control[] { card, pic, lblName, lblTag })
            {
                c.Click += onClick;
                c.MouseEnter += onEnter;
                c.MouseLeave += onLeave;
            }

            card.Controls.Add(pic);
            card.Controls.Add(lblName);
            card.Controls.Add(lblTag);
            return card;
        }
    }

    class DaemonContext : ApplicationContext
    {
        private const string MiLogFile = @"C:\ProgramData\MI\AIoT\Log\smart_share_log.txt";
        private readonly string _daemonLogFile;
        private readonly string _exeDir;
        private readonly string _iconsDir;
        private readonly SynchronizationContext _uiCtx;
        private readonly AppState _state;
        private StoredAccount _savedAccount;

        private readonly InterconnectPipeHost _pipeHost;
        private readonly ProgressPopupForm _popup;
        private readonly DevicePickerForm _picker;
        private readonly AccountLoginForm _loginForm;
        private readonly SettingsForm _settingsForm;
        private readonly LaunchReadyForm _launchForm;
        private readonly TransferConfirmForm _confirmForm;
        private bool _pendingPathRestart = false;
        private readonly NotifyIcon _trayIcon;
        private readonly Icon _trayIconImg;
        private readonly System.Windows.Forms.Timer _uiTimer;
        private readonly System.Windows.Forms.Timer _guardTimer;
        private readonly System.Windows.Forms.Timer _sendBatchTimer;

        private readonly ConcurrentDictionary<string, TransferItem> _transfers = new ConcurrentDictionary<string, TransferItem>();
        private readonly ConcurrentDictionary<string, string> _deviceNames = new ConcurrentDictionary<string, string>();
        private readonly List<string> _pendingSendBatch = new List<string>();
        private readonly object _batchLock = new object();

        private EventWaitHandle _yieldEvent;
        private EventWaitHandle _showLoginEvent;
        private readonly ManualResetEvent _shutdownEvent = new ManualResetEvent(false);
        private CancellationTokenSource _sendQueueCts;
        private readonly List<Task> _bgTasks = new List<Task>();
        private long _logOffset = 0;
        private bool _wasHyperRunning = false;
        private bool _conflictActive = false;
        private int _startingContinuity = 0;
        private volatile bool _exiting = false;
        private string _cachedReceiveDir = "";
        private DateTime _yieldUntil = DateTime.MinValue;
        private DateTime _lastContinuityStart = DateTime.MinValue;
        private DateTime _lastDisconnectUtc = DateTime.MinValue;
        private DateTime _continuityNextRetryUtc = DateTime.MinValue;
        private int _continuityRetryCount = 0;
        private int _pipeConnGen = 0;
        private bool _lastCoreServiceOk = true;
        private string _lastNetworkSummary = "";
        private string _lastErrorHint = "";
        private DateTime _lastTransferFailToastUtc = DateTime.MinValue;
        private DateTime _lastAutoOpenFolderUtc = DateTime.MinValue;
        private DateTime _lastPopupRender = DateTime.MinValue;
        private bool _popupDirty = false;

        private static readonly Regex RxArrive = new Regex(@"OnTaskArrive task_id (\d+), device_hash_id \d+, name ([^,]+),", RegexOptions.Compiled);
        private static readonly Regex RxTotalSize = new Regex(@"OnTaskArrive files_total_size=(\d+)", RegexOptions.Compiled);
        private static readonly Regex RxFileList = new Regex(@"OnTaskArrive files_list=([^:]+):", RegexOptions.Compiled);
        private static readonly Regex RxDstPath = new Regex(@"(?:SetFileDstPath file_dst_path|RenameDownloadFile path)=(.+)$", RegexOptions.Compiled);
        private static readonly Regex RxProgChange = new Regex(@"OnTaskProgressChange, task_id (\d+), device_id \d+, current_size (\d+), total_size (\d+)", RegexOptions.Compiled);
        private static readonly Regex RxChannelProg = new Regex(@"OnChannelTransferProgressUpdate (\w+) current_download_size_=(\d+)", RegexOptions.Compiled);
        private static readonly Regex RxSucceed = new Regex(@"(OnTaskSucceed task_id|OnReceiveSucceeded: taskId=|set state 12, kDone|OnChannelReceive kSendFileComplete)", RegexOptions.Compiled);

        public DaemonContext(bool openLoginOnStart, bool silentStart)
        {
            _uiCtx = SynchronizationContext.Current ?? new WindowsFormsSynchronizationContext();
            _exeDir = Path.GetDirectoryName(Process.GetCurrentProcess().MainModule.FileName);
            _iconsDir = StateStore.LocalIconsDir;
            Directory.CreateDirectory(StateStore.StateDir);
            UiHelper.EnsureLocalIconCache(_iconsDir);
            _state = StateStore.Load();
            _savedAccount = AccountStore.Load();
            _daemonLogFile = Path.Combine(StateStore.StateDir, "daemon.log");

            // 默认开启开机自启；启动时同步注册表启动项路径（若已存在计划任务则保持计划任务不重复写入）
            if (_state.AutoStartEnabled)
                AutoStartHelper.SetEnabled(true, Process.GetCurrentProcess().MainModule.FileName);

            _cachedReceiveDir = HyperConnectLocator.GetEffectiveReceiveDirectory(_state.CustomReceiveDir);
            if (!string.IsNullOrWhiteSpace(_state.CustomReceiveDir) && Directory.Exists(_cachedReceiveDir))
                HyperConnectLocator.SetReceiveDirectoryInRegistry(_cachedReceiveDir);

            _popup = new ProgressPopupForm(HandleCancelTransfer, GetCurrentReceiveDirectory);
            var h1 = _popup.Handle;
            _popup.HideSilent();

            _confirmForm = new TransferConfirmForm(_iconsDir, HandleTransferRespond, () =>
                _popup.IsPopupVisible ? (_popup.Height + _popup.StackGapPx) : 0);
            _popup.GeometryChanged += () => { if (_confirmForm.Visible) _confirmForm.Reposition(); };
            var h4 = _confirmForm.Handle;
            _confirmForm.Hide();

            _settingsForm = new SettingsForm(
                _iconsDir,
                GetCurrentReceiveDirectory,
                StageReceiveDirectory,
                ApplyReceiveDirectoryAsync,
                ShowStartPage,
                ShowLaunchWindow,
                LaunchOfficialHyperConnect,
                OpenDaemonLog,
                GetAccountChipTextForHub,
                IsAnyAccountLoggedIn,
                GetFeatureSnapshot,
                HandleFeatureChanged);
            var h5 = _settingsForm.Handle;
            _settingsForm.Hide();

            _launchForm = new LaunchReadyForm(
                _iconsDir,
                GetAccountSummaryForLaunch,
                GetCurrentReceiveDirectory,
                () => _state.AutoStartEnabled,
                () => _state.ShowTrayIcon,
                () => _state.PrivacyAcceptedInLite,
                GetEngineSummaryForLaunch,
                StartServiceFromWizardAsync,
                () => ShowSettingsWindow(""));
            var h6 = _launchForm.Handle;
            _launchForm.Hide();

            _loginForm = new AccountLoginForm(
                _iconsDir,
                _state.DeviceId,
                FetchAccountStatusAsync,
                OnQrLoginSuccessAsync,
                OnProfileRefreshed,
                LogoutAsync,
                StopOfficialAndTakeOver,
                async () => (await FetchOnlineDevicesAsync()).Count(d => d.Online && d.CanFileTransfer),
                () => ShowSettingsWindow(""),
                () =>
                {
                    if (!_conflictActive && !_wasHyperRunning)
                    {
                        _continuityNextRetryUtc = DateTime.MinValue;
                        _pipeHost.Start();
                        EnsureContinuityConnectedAsync(true, false);
                    }
                });
            var h3 = _loginForm.Handle;
            _loginForm.Hide();

            _picker = new DevicePickerForm(_iconsDir, FetchOnlineDevicesAsync, HandleSendToDevice, ShowStartPage);
            var h2 = _picker.Handle;
            _picker.Hide();

            _trayIconImg = UiHelper.LoadAppIcon(_iconsDir);
            _trayIcon = CreateTrayIcon();

            if (File.Exists(MiLogFile))
                _logOffset = new FileInfo(MiLogFile).Length;

            _pipeHost = new InterconnectPipeHost(WriteLog);
            _pipeHost.OnEventReceived += (topic, payload) => _uiCtx.Post(_ => HandlePipeEvent(topic, payload), null);
            _pipeHost.OnConnectionChanged += connected => _uiCtx.Post(_ => HandlePipeConnectionChanged(connected), null);
            _pipeHost.OnLoginRequested += () => _uiCtx.Post(_ => ShowStartPage(), null);

            StartEventListeners();
            StartSendQueueListener();

            WriteLog(Program.AppTitle + " v" + Program.AppVersion + " started.");
            RemoveHyperConnectAutoRun();

            _conflictActive = HyperConnectLocator.IsXiaomiPcManagerConflictActive();
            if (_conflictActive)
            {
                WriteLog("Xiaomi PC Manager conflict detected; standing by without killing MiPcContinuity.exe.");
                UpdateTrayTooltip();
            }
            else if (!IsProcessRunning("hyperConnect"))
            {
                _pipeHost.Start();
                EnsureContinuityConnectedAsync(true);
            }
            else
            {
                _wasHyperRunning = true;
                WriteLog("hyperConnect.exe already running at startup; standing by.");
            }

            _sendBatchTimer = new System.Windows.Forms.Timer { Interval = 450 };
            _sendBatchTimer.Tick += (s, e) => FlushSendBatch();

            _uiTimer = new System.Windows.Forms.Timer { Interval = 150 };
            _uiTimer.Tick += (s, e) => OnUiTick();
            _uiTimer.Start();

            _guardTimer = new System.Windows.Forms.Timer { Interval = 4000 };
            _guardTimer.Tick += (s, e) => CheckProcesses();
            _guardTimer.Start();

            if (openLoginOnStart || (!silentStart && !_state.FirstRunPrompted))
            {
                _state.FirstRunPrompted = true;
                StateStore.Save(_state);
                _uiCtx.Post(_ => ShowStartPage(), null);
            }
        }

        private void SetAutoStartPreference(bool enable)
        {
            string exePath = Process.GetCurrentProcess().MainModule.FileName;
            bool ok = AutoStartHelper.SetEnabled(enable, exePath);
            _state.AutoStartEnabled = enable;
            StateStore.Save(_state);
            WriteLog(string.Format("Auto-start preference updated: enabled={0}, applied={1}", enable, ok));
            SyncPreferenceUi();
        }

        private void SetShowTrayPreference(bool show)
        {
            _state.ShowTrayIcon = show;
            StateStore.Save(_state);
            if (_trayIcon != null) _trayIcon.Visible = show;
            WriteLog("Tray icon visibility updated: visible=" + show);
            SyncPreferenceUi();
        }

        private FeatureSettingsSnapshot GetFeatureSnapshot()
        {
            return new FeatureSettingsSnapshot
            {
                ClipboardSync = _state.ClipboardSyncEnabled,
                AutoAcceptIncoming = _state.AutoAcceptIncoming,
                ShowTransferPopup = _state.ShowTransferPopup,
                AutoOpenFolderOnReceive = _state.AutoOpenFolderOnReceive,
                AutoStart = _state.AutoStartEnabled,
                ShowTrayIcon = _state.ShowTrayIcon
            };
        }

        private void HandleFeatureChanged(string key, bool val)
        {
            switch (key)
            {
                case "clipboard":
                    _state.ClipboardSyncEnabled = val;
                    StateStore.Save(_state);
                    WriteLog("Clipboard sync preference updated: enabled=" + val);
                    var _ = PushClipboardSettingAsync(val);
                    break;
                case "autoAccept":
                    _state.AutoAcceptIncoming = val;
                    StateStore.Save(_state);
                    WriteLog("Auto-accept incoming preference updated: enabled=" + val);
                    break;
                case "showPopup":
                    _state.ShowTransferPopup = val;
                    StateStore.Save(_state);
                    WriteLog("Transfer popup preference updated: enabled=" + val);
                    if (!val) _popup.HideSilent();
                    break;
                case "autoOpenFolder":
                    _state.AutoOpenFolderOnReceive = val;
                    StateStore.Save(_state);
                    WriteLog("Auto-open folder preference updated: enabled=" + val);
                    break;
                case "autoStart":
                    SetAutoStartPreference(val);
                    break;
                case "showTray":
                    SetShowTrayPreference(val);
                    break;
            }
            UpdateTrayTooltip();
            SyncPreferenceUi();
        }

        private async Task PushClipboardSettingAsync(bool enabled)
        {
            if (_pipeHost == null || !_pipeHost.IsConnected) return;
            try
            {
                var res = await _pipeHost.CallRpcAsync("interconnect.setFeatureSetting", new Dictionary<string, object>
                {
                    { "key", "crossDeviceClipboardEnabled" },
                    { "value", enabled }
                }, 5000);
                WriteLog("RPC setFeatureSetting(crossDeviceClipboardEnabled=" + enabled + "): " + (res != null ? new JavaScriptSerializer().Serialize(res) : "ok"));
            }
            catch (Exception ex)
            {
                WriteLog("RPC setFeatureSetting(crossDeviceClipboardEnabled) warning: " + ex.Message);
            }
        }

        private bool IsAnyAccountLoggedIn()
        {
            if (_savedAccount != null && _savedAccount.IsValid) return true;
            string n, u;
            return HyperConnectLocator.ReadNativeAccountProfile(out n, out u) && !string.IsNullOrEmpty(n);
        }

        private string GetAccountChipTextForHub()
        {
            string baseName = GetAccountSummaryForLaunch();
            if (_conflictActive) return baseName + "（已避让管家）";
            if (_wasHyperRunning) return baseName + "（原版运行中）";
            if (_pipeHost != null && _pipeHost.IsConnected) return baseName + "（已连接）";
            return baseName + "（连接中...）";
        }

        private void OpenDaemonLog()
        {
            try
            {
                if (File.Exists(_daemonLogFile))
                {
                    Process.Start("notepad.exe", "\"" + _daemonLogFile + "\"");
                }
                else
                {
                    string dir = Path.GetDirectoryName(_daemonLogFile);
                    if (!string.IsNullOrEmpty(dir))
                    {
                        Directory.CreateDirectory(dir);
                        Process.Start("explorer.exe", "\"" + dir + "\"");
                    }
                    if (_trayIcon != null)
                        _trayIcon.ShowBalloonTip(2500, Program.AppTitle, "暂无日志文件，已打开日志目录。", ToolTipIcon.Info);
                }
            }
            catch { }
        }

        private void SyncPreferenceUi()
        {
            try { if (_settingsForm != null && !_settingsForm.IsDisposed) { _settingsForm.SyncFeatures(GetFeatureSnapshot()); if (_settingsForm.Visible) _settingsForm.RefreshAccountBar(); } } catch { }
            try { if (_launchForm != null && !_launchForm.IsDisposed && _launchForm.Visible) _launchForm.RefreshSummary(); } catch { }
        }

        private void ShowStartPage()
        {
            if (_exiting) return;
            try { if (_settingsForm != null && _settingsForm.Visible) _settingsForm.Hide(); } catch { }
            try { if (_launchForm != null && _launchForm.Visible) _launchForm.Hide(); } catch { }
            _loginForm.ShowAndRefresh();
        }

        private void ShowSettingsWindow(string banner)
        {
            if (_exiting) return;
            try { if (_loginForm != null && _loginForm.Visible) _loginForm.Hide(); } catch { }
            try { if (_launchForm != null && _launchForm.Visible) _launchForm.Hide(); } catch { }
            _settingsForm.ShowStage(banner);
        }

        private void ShowFeatureHub(string banner)
        {
            if (_exiting) return;
            try { if (_loginForm != null && _loginForm.Visible) _loginForm.Hide(); } catch { }
            try { if (_launchForm != null && _launchForm.Visible) _launchForm.Hide(); } catch { }
            _settingsForm.ShowFeatureHub(banner);
        }

        private void ShowLaunchWindow(bool pathModified)
        {
            if (_exiting) return;
            if (pathModified) _pendingPathRestart = true;
            try { if (_loginForm != null && _loginForm.Visible) _loginForm.Hide(); } catch { }
            try { if (_settingsForm != null && _settingsForm.Visible) _settingsForm.Hide(); } catch { }
            _launchForm.ShowStage();
        }

        private string GetAccountSummaryForLaunch()
        {
            if (_savedAccount != null && _savedAccount.IsValid)
            {
                string nick = !string.IsNullOrEmpty(_savedAccount.NickName) ? _savedAccount.NickName : "";
                if (string.IsNullOrEmpty(nick))
                {
                    string n, u;
                    if (HyperConnectLocator.ReadNativeAccountProfile(out n, out u)) nick = n;
                }
                return !string.IsNullOrEmpty(nick) ? nick : ("已登录 (" + _savedAccount.UserId + ")");
            }
            string ln, lu;
            if (HyperConnectLocator.ReadNativeAccountProfile(out ln, out lu) && !string.IsNullOrEmpty(ln))
                return ln;
            return _pipeHost != null && _pipeHost.IsConnected ? "跟随系统已登录账号" : "未登录（可稍后补充）";
        }

        private string GetEngineSummaryForLaunch()
        {
            if (_conflictActive) return "已避让小米电脑管家";
            if (_wasHyperRunning) return "原版运行中，待切回轻量版";
            bool allOk;
            string svc = HyperConnectLocator.CheckCoreServices(out allOk);
            if (!allOk) return svc;
            if (_pipeHost != null && _pipeHost.IsConnected)
            {
                return _pendingPathRestart ? "已连接（启动后应用新路径）" : "已就绪 · 剪贴板已开启";
            }
            return "等待启动连接...";
        }

        private bool StageReceiveDirectory(string rawPath)
        {
            string normalized, err;
            if (!HyperConnectLocator.ValidateAndPrepareReceiveDir(rawPath, out normalized, out err))
                throw new Exception(err);
            string current = GetCurrentReceiveDirectory();
            bool changed = !string.Equals(normalized, current, StringComparison.OrdinalIgnoreCase);
            _state.CustomReceiveDir = normalized;
            StateStore.Save(_state);
            _cachedReceiveDir = normalized;
            bool regOk = HyperConnectLocator.SetReceiveDirectoryInRegistry(normalized);
            WriteLog(string.Format("Custom receive directory staged: {0} (changed={1}, regOk={2})", normalized, changed, regOk));
            return changed;
        }

        private async Task<string> StartServiceFromWizardAsync(bool acceptPrivacyNow)
        {
            if (_conflictActive)
                return "检测到小米电脑管家运行中，退出管家后将自动接管。";
            if (_wasHyperRunning || IsProcessRunning("hyperConnect"))
                return "已保存设置；关闭原版小米互联后将自动接管。";

            if (!_pipeHost.ProtocolMismatch)
            {
                _pipeHost.Start();
                if (!_pipeHost.IsConnected)
                {
                    _continuityNextRetryUtc = DateTime.MinValue;
                    EnsureContinuityConnectedAsync(true, false);
                }
            }

            for (int i = 0; i < 20 && !_pipeHost.IsConnected; i++)
                await Task.Delay(200);

            if (!_pipeHost.IsConnected)
                throw new Exception("底层互联服务尚未连接，请检查系统服务状态");

            if (acceptPrivacyNow || !_state.PrivacyAcceptedInLite)
            {
                await AcceptPrivacyConsentAsync();
            }
            else if (_savedAccount != null && _savedAccount.IsValid)
            {
                await SyncSavedAccountToPipeAsync();
            }

            try
            {
                await _pipeHost.CallRpcAsync("interconnect.setFeatureSetting", new Dictionary<string, object>
                {
                    { "key", "crossDeviceClipboardEnabled" },
                    { "value", _state.ClipboardSyncEnabled }
                }, 5000);
            }
            catch { }

            string targetDir = GetCurrentReceiveDirectory();
            if (_pendingPathRestart)
            {
                _pendingPathRestart = false;
                string applyMsg = await ApplyReceiveDirectoryAsync(targetDir, !HasActiveTransfer());
                WriteLog("Wizard launch applied pending receive dir: " + applyMsg);
            }
            else if (!string.IsNullOrWhiteSpace(_state.CustomReceiveDir))
            {
                await PushReceiveDirToPipeAsync(targetDir);
            }

            UpdateTrayTooltip();
            return "服务已启动并转入后台运行，正在关闭窗口...";
        }

        private string GetCurrentReceiveDirectory()
        {
            return HyperConnectLocator.GetEffectiveReceiveDirectory(
                !string.IsNullOrEmpty(_state.CustomReceiveDir) ? _state.CustomReceiveDir : _cachedReceiveDir);
        }

        private bool HasActiveTransfer()
        {
            foreach (var kv in _transfers.ToArray())
            {
                string st = kv.Value.Status;
                if (st == "running" || st == "pending" || st == "waitingPeerConfirm")
                    return true;
            }
            return false;
        }

        private string GetEnvironmentSummary()
        {
            if (_conflictActive) return "检测到小米电脑管家冲突，轻量版已自动避让";
            if (_wasHyperRunning) return "原版小米互联运行中，轻量版已让出通道";
            bool allOk;
            string svc = HyperConnectLocator.CheckCoreServices(out allOk);
            string exe = HyperConnectLocator.FindContinuityExe();
            if (string.IsNullOrEmpty(exe)) return "未找到官方小米互联组件 · 请先安装官方版本";
            if (!allOk) return svc;
            string net = !string.IsNullOrEmpty(_lastNetworkSummary) ? _lastNetworkSummary : HyperConnectLocator.GetLocalNetworkSummary();
            string baseInfo = string.IsNullOrEmpty(net) ? svc : (svc + " · " + net);
            if (!string.IsNullOrEmpty(_lastErrorHint))
                return "最近异常：" + _lastErrorHint;
            return baseInfo;
        }

        private void UpdateTrayTooltip()
        {
            try
            {
                string text = Program.AppTitle;
                if (_conflictActive) text += "（已避让小米电脑管家）";
                else if (_wasHyperRunning) text += "（原版运行中）";
                else if (!_lastCoreServiceOk) text += "（系统服务异常）";
                else if (_pipeHost != null && _pipeHost.IsConnected) text += "（已就绪 · 互传+剪贴板）";
                else text += "（正在连接引擎...）";
                if (text.Length > 63) text = text.Substring(0, 63);
                _trayIcon.Text = text;
            }
            catch { }
        }

        private NotifyIcon CreateTrayIcon()
        {
            var menu = new ContextMenuStrip();
            menu.BackColor = Color.FromArgb(252, 253, 255);
            menu.ForeColor = Color.FromArgb(28, 32, 38);

            var mSettings = new ToolStripMenuItem("功能与设置...");
            mSettings.Font = new Font(menu.Font, FontStyle.Bold);
            mSettings.Click += (s, e) => ShowFeatureHub("");

            var mAccount = new ToolStripMenuItem("账号与登录...");
            mAccount.Click += (s, e) => ShowStartPage();

            var mLaunch = new ToolStripMenuItem("启动运行状态...");
            mLaunch.Click += (s, e) => ShowLaunchWindow(false);

            var mOfficial = new ToolStripMenuItem("打开原版小米互联服务");
            mOfficial.Click += (s, e) => LaunchOfficialHyperConnect();

            var mLog = new ToolStripMenuItem("查看运行日志");
            mLog.Click += (s, e) => OpenDaemonLog();

            var mExit = new ToolStripMenuItem("退出轻量版");
            mExit.Click += (s, e) => ExitDaemon();

            menu.Items.Add(mSettings);
            menu.Items.Add(mAccount);
            menu.Items.Add(mLaunch);
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add(mOfficial);
            menu.Items.Add(mLog);
            menu.Items.Add(mExit);

            var ni = new NotifyIcon
            {
                Icon = _trayIconImg,
                Text = Program.AppTitle + "（文件互传+剪贴板）",
                ContextMenuStrip = menu,
                Visible = _state.ShowTrayIcon
            };
            ni.DoubleClick += (s, e) => ShowFeatureHub("");
            return ni;
        }

        private void ExitDaemon()
        {
            if (_exiting) return;
            _exiting = true;

            try { _uiTimer.Stop(); _guardTimer.Stop(); _sendBatchTimer.Stop(); } catch { }
            try { _shutdownEvent.Set(); } catch { }
            try { if (_sendQueueCts != null) _sendQueueCts.Cancel(); } catch { }
            try { _trayIcon.Visible = false; if (_trayIcon.ContextMenuStrip != null) _trayIcon.ContextMenuStrip.Dispose(); _trayIcon.Dispose(); } catch { }
            try { if (_trayIconImg != null) _trayIconImg.Dispose(); } catch { }
            try { _pipeHost.Stop(); } catch { }
            if (!_conflictActive && !_wasHyperRunning) KillStandaloneContinuity();

            // 等待后台监听线程退出后再释放 WaitHandle 与 CTS，避免 ObjectDisposedException 竞态
            try
            {
                Task[] tasks;
                lock (_bgTasks) tasks = _bgTasks.ToArray();
                if (tasks.Length > 0) Task.WaitAll(tasks, 1000);
            }
            catch { }

            try { if (_sendQueueCts != null) _sendQueueCts.Dispose(); } catch { }
            try { _popup.AllowClose(); _popup.Close(); _popup.Dispose(); } catch { }
            try { _picker.AllowClose(); _picker.Close(); _picker.Dispose(); } catch { }
            try { _loginForm.AllowClose(); _loginForm.Close(); _loginForm.Dispose(); } catch { }
            try { _settingsForm.AllowClose(); _settingsForm.Close(); _settingsForm.Dispose(); } catch { }
            try { _launchForm.AllowClose(); _launchForm.Close(); _launchForm.Dispose(); } catch { }
            try { _confirmForm.AllowClose(); _confirmForm.Close(); _confirmForm.Dispose(); } catch { }
            try { if (_yieldEvent != null) _yieldEvent.Dispose(); } catch { }
            try { if (_showLoginEvent != null) _showLoginEvent.Dispose(); } catch { }
            try { _shutdownEvent.Dispose(); } catch { }

            ExitThread();
        }

        private void StopOfficialAndTakeOver()
        {
            _yieldUntil = DateTime.MinValue;
            var procs = Process.GetProcessesByName("hyperConnect");
            foreach (var p in procs)
            {
                try { p.Kill(); } catch { }
                finally { try { p.Dispose(); } catch { } }
            }
            for (int i = 0; i < 15 && IsProcessRunning("hyperConnect"); i++)
                Thread.Sleep(100);
            _wasHyperRunning = false;
            WriteLog("Stopped official hyperConnect.exe by user request; resuming lightweight host.");
            _uiCtx.Post(_ =>
            {
                if (_exiting) return;
                UpdateTrayTooltip();
                if (!_conflictActive && !_pipeHost.ProtocolMismatch)
                {
                    _pipeHost.Start();
                    EnsureContinuityConnectedAsync(true);
                }
            }, null);
        }

        private void OnProfileRefreshed(string userId, string nickName, string avatarUrl)
        {
            if (string.IsNullOrEmpty(userId)) return;
            var acc = _savedAccount;
            if (acc == null || !acc.IsValid || !string.Equals(acc.UserId, userId, StringComparison.Ordinal)) return;
            bool changed = false;
            if (!string.IsNullOrEmpty(nickName) && !string.Equals(acc.NickName, nickName, StringComparison.Ordinal))
            {
                acc.NickName = nickName;
                changed = true;
            }
            if (!string.IsNullOrEmpty(avatarUrl) && !string.Equals(acc.AvatarUrl, avatarUrl, StringComparison.Ordinal))
            {
                acc.AvatarUrl = avatarUrl;
                changed = true;
            }
            if (changed)
            {
                AccountStore.Save(acc);
                WriteLog("Account profile refreshed from usersCard (avatarOk=" + (!string.IsNullOrEmpty(acc.AvatarUrl)) + ").");
            }
        }

        private async Task OnQrLoginSuccessAsync(StoredAccount acc)
        {
            if (acc == null || !acc.IsValid) return;

            // 小米扫码登录接口不返回昵称与头像，通过公开 usersCard 接口补齐最新昵称和头像 URL
            if (string.IsNullOrEmpty(acc.NickName) || string.IsNullOrEmpty(acc.AvatarUrl))
            {
                try
                {
                    using (var cts = new CancellationTokenSource(8000))
                    {
                        var prof = await XiaomiQrLoginClient.FetchUserProfileAsync(acc.UserId, cts.Token);
                        if (prof != null)
                        {
                            if (string.IsNullOrEmpty(acc.NickName) && !string.IsNullOrEmpty(prof.NickName))
                                acc.NickName = prof.NickName;
                            if (string.IsNullOrEmpty(acc.AvatarUrl) && !string.IsNullOrEmpty(prof.AvatarUrl))
                                acc.AvatarUrl = prof.AvatarUrl;
                        }
                    }
                }
                catch { }
            }

            _savedAccount = acc;
            bool saved = AccountStore.Save(acc);
            WriteLog(string.Format("QR login succeeded (userId={0}, dpapiSaved={1}, hasNick={2}, hasAvatarUrl={3}).",
                acc.UserId, saved, !string.IsNullOrEmpty(acc.NickName), !string.IsNullOrEmpty(acc.AvatarUrl)));

            // 异步下载并缩放缓存头像到本机（不随软件分发）
            if (HyperConnectLocator.IsAllowedXiaomiAvatarUrl(acc.AvatarUrl))
            {
                try
                {
                    using (var cts = new CancellationTokenSource(8000))
                    using (var bmp = await XiaomiQrLoginClient.DownloadBitmapAsync(acc.AvatarUrl, 8000, cts.Token))
                    {
                        if (bmp != null)
                        {
                            string p = Path.Combine(_iconsDir, AccountLoginForm.GetAvatarFileName(acc.UserId));
                            if (UiHelper.SaveResizedAvatarPng(bmp, p, 192))
                            {
                                try { File.WriteAllText(p + ".urlhash", UiHelper.ComputeShortUrlHash(acc.AvatarUrl), Encoding.UTF8); } catch { }
                                WriteLog("QR avatar cached locally (ok=True, source=usersCard).");
                            }
                        }
                    }
                }
                catch { }
            }

            await SyncSavedAccountToPipeAsync();
        }

        private async Task SyncSavedAccountToPipeAsync()
        {
            var acc = _savedAccount;
            if (acc == null || !acc.IsValid || !_pipeHost.IsConnected) return;
            try
            {
                var payload = new Dictionary<string, object>
                {
                    { "loggedIn", true },
                    { "userId", acc.UserId },
                    { "cUserId", acc.CUserId ?? "" },
                    { "passToken", acc.PassToken },
                    { "nickName", acc.NickName ?? "" },
                    { "avatarUrl", acc.AvatarUrl ?? "" }
                };
                await _pipeHost.CallRpcAsync("interconnect.syncAccount", payload, 6000);
                WriteLog("RPC interconnect.syncAccount completed (connected=" + _pipeHost.IsConnected + ").");
            }
            catch (Exception ex)
            {
                WriteLog("RPC interconnect.syncAccount warning: " + ex.Message);
            }
        }

        private async Task LogoutAsync()
        {
            string oldUid = _savedAccount != null ? _savedAccount.UserId : "";
            _savedAccount = null;
            AccountStore.Clear();
            if (!string.IsNullOrEmpty(oldUid))
            {
                try
                {
                    string av = Path.Combine(_iconsDir, AccountLoginForm.GetAvatarFileName(oldUid));
                    if (File.Exists(av)) File.Delete(av);
                    if (File.Exists(av + ".urlhash")) File.Delete(av + ".urlhash");
                }
                catch { }
            }
            WriteLog("Local DPAPI account cleared by logout.");
            if (_pipeHost.IsConnected)
            {
                try
                {
                    await _pipeHost.CallRpcAsync("interconnect.syncAccount", new Dictionary<string, object> { { "loggedIn", false } }, 5000);
                    WriteLog("RPC interconnect.syncAccount(loggedOut) sent.");
                }
                catch (Exception ex)
                {
                    WriteLog("RPC logout sync warning: " + ex.Message);
                }
            }
        }

        private void LaunchOfficialHyperConnect()
        {
            _yieldUntil = DateTime.UtcNow.AddSeconds(12);
            _wasHyperRunning = true;
            UpdateTrayTooltip();
            _pipeHost.Stop();
            _popup.HideSilent();
            _confirmForm.DismissActive();
            _picker.Hide();
            if (!_conflictActive) KillStandaloneContinuity();

            string exe = HyperConnectLocator.FindHyperConnectExe();
            if (!string.IsNullOrEmpty(exe))
            {
                try
                {
                    Process.Start(new ProcessStartInfo
                    {
                        FileName = exe,
                        WorkingDirectory = Path.GetDirectoryName(exe),
                        UseShellExecute = true
                    });
                }
                catch (Exception ex)
                {
                    MessageBox.Show("启动原版小米互联失败：" + ex.Message, Program.AppTitle, MessageBoxButtons.OK, MessageBoxIcon.Warning);
                }
            }
            else
            {
                MessageBox.Show("未在本机找到小米互联服务，请先安装官方小米互联服务（Windows 版）。", Program.AppTitle, MessageBoxButtons.OK, MessageBoxIcon.Information);
            }
        }

        private void WriteLog(string msg)
        {
            try
            {
                if (File.Exists(_daemonLogFile) && new FileInfo(_daemonLogFile).Length > 2 * 1024 * 1024)
                {
                    File.Copy(_daemonLogFile, _daemonLogFile + ".old", true);
                    File.WriteAllText(_daemonLogFile, "", Encoding.UTF8);
                }
                File.AppendAllText(_daemonLogFile, string.Format("[{0:yyyy-MM-dd HH:mm:ss}] {1}\r\n", DateTime.Now, msg), Encoding.UTF8);
            }
            catch { }
        }

        private void StartEventListeners()
        {
            try
            {
                _yieldEvent = new EventWaitHandle(false, EventResetMode.AutoReset, Program.YieldEventName);
                var yieldTask = Task.Run(() =>
                {
                    var waits = new WaitHandle[] { _shutdownEvent, _yieldEvent };
                    while (!_exiting)
                    {
                        try
                        {
                            int idx = WaitHandle.WaitAny(waits);
                            if (idx == 0) break;
                        }
                        catch (ObjectDisposedException)
                        {
                            break;
                        }
                        catch (AbandonedMutexException)
                        {
                            continue;
                        }
                        _uiCtx.Post(_ =>
                        {
                            if (_exiting) return;
                            WriteLog("Received --yield signal; releasing pipe and standalone MiPcContinuity.");
                            _yieldUntil = DateTime.UtcNow.AddSeconds(12);
                            _wasHyperRunning = true;
                            UpdateTrayTooltip();
                            _pipeHost.Stop();
                            _popup.HideSilent();
                            _confirmForm.DismissActive();
                            _picker.Hide();
                            if (!_conflictActive) KillStandaloneContinuity();
                        }, null);
                    }
                });
                lock (_bgTasks) _bgTasks.Add(yieldTask);

                _showLoginEvent = new EventWaitHandle(false, EventResetMode.AutoReset, Program.ShowLoginEventName);
                var loginTask = Task.Run(() =>
                {
                    var waits = new WaitHandle[] { _shutdownEvent, _showLoginEvent };
                    while (!_exiting)
                    {
                        try
                        {
                            int idx = WaitHandle.WaitAny(waits);
                            if (idx == 0) break;
                        }
                        catch (ObjectDisposedException)
                        {
                            break;
                        }
                        catch (AbandonedMutexException)
                        {
                            continue;
                        }
                        _uiCtx.Post(_ =>
                        {
                            if (_exiting) return;
                            if (_state.PrivacyAcceptedInLite || _state.FirstRunPrompted)
                                ShowFeatureHub("");
                            else
                                ShowStartPage();
                        }, null);
                    }
                });
                lock (_bgTasks) _bgTasks.Add(loginTask);
            }
            catch (Exception ex)
            {
                WriteLog("EventListener error: " + ex.Message);
            }
        }

        private void StartSendQueueListener()
        {
            _sendQueueCts = new CancellationTokenSource();
            var token = _sendQueueCts.Token;
            var sendTask = Task.Run(async () =>
            {
                const int MaxChars = 256 * 1024;
                while (!token.IsCancellationRequested)
                {
                    bool err = false;
                    try
                    {
                        using (var server = PipeSecurityHelper.CreateCurrentUserServer(Program.SendQueuePipeName, PipeDirection.In, 4))
                        {
                            using (token.Register(() => { try { server.Dispose(); } catch { } }))
                            {
                                await Task.Factory.FromAsync(server.BeginWaitForConnection, server.EndWaitForConnection, null);
                            }
                            if (token.IsCancellationRequested) break;
                            using (var sr = new StreamReader(server, Encoding.UTF8))
                            {
                                var sb = new StringBuilder(1024);
                                char[] chunk = new char[4096];
                                int read;
                                while (sb.Length < MaxChars && (read = await sr.ReadAsync(chunk, 0, Math.Min(chunk.Length, MaxChars - sb.Length))) > 0)
                                {
                                    sb.Append(chunk, 0, read);
                                }
                                string body = sb.ToString();
                                var lines = body.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries)
                                    .Select(Program.NormalizeInputPath)
                                    .Where(x => !string.IsNullOrEmpty(x))
                                    .ToList();
                                if (lines.Count > 0)
                                {
                                    lock (_batchLock) _pendingSendBatch.AddRange(lines);
                                    _uiCtx.Post(_ =>
                                    {
                                        if (_exiting) return;
                                        _sendBatchTimer.Stop();
                                        _sendBatchTimer.Start();
                                    }, null);
                                }
                            }
                        }
                    }
                    catch (ObjectDisposedException)
                    {
                        if (token.IsCancellationRequested) break;
                    }
                    catch
                    {
                        err = true;
                    }
                    if (err) { try { await Task.Delay(200, token); } catch { } }
                }
            });
            lock (_bgTasks) _bgTasks.Add(sendTask);
        }

        private void FlushSendBatch()
        {
            _sendBatchTimer.Stop();
            List<string> batch;
            lock (_batchLock)
            {
                batch = new List<string>(_pendingSendBatch);
                _pendingSendBatch.Clear();
            }
            if (batch.Count == 0) return;

            if (_conflictActive)
            {
                WriteLog("Send requested while Xiaomi PC Manager conflict active.");
                ShowTransientError("检测到小米电脑管家运行中，请使用管家发送", "系统提示", UiHelper.GetDisplayName(batch[0]));
                return;
            }
            if (_wasHyperRunning || _pipeHost.ProtocolMismatch)
            {
                WriteLog("Send requested while hyperConnect active or fallback mode.");
                ShowTransientError("原版小米互联运行中，请直接在原版界面发送", "系统提示", UiHelper.GetDisplayName(batch[0]));
                return;
            }

            if (!_pipeHost.IsConnected)
            {
                _pipeHost.Start();
                EnsureContinuityConnectedAsync(true);
            }

            _picker.ShowForFiles(batch);
        }

        private void RemoveHyperConnectAutoRun()
        {
            try
            {
                using (var key = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Run", true))
                {
                    if (key != null && key.GetValue("com.xiaomi.hyperConnect") != null)
                    {
                        key.DeleteValue("com.xiaomi.hyperConnect", false);
                        WriteLog("Removed re-added HKCU Run entry: com.xiaomi.hyperConnect");
                    }
                }
            }
            catch { }
        }

        private static bool IsProcessRunning(string name)
        {
            var procs = Process.GetProcessesByName(name);
            try { return procs.Length > 0; }
            finally { foreach (var p in procs) { try { p.Dispose(); } catch { } } }
        }

        private void KillStandaloneContinuity()
        {
            if (IsProcessRunning("XiaomiPCManager")) return;
            var procs = Process.GetProcessesByName("MiPcContinuity");
            foreach (var p in procs)
            {
                try { p.Kill(); } catch { }
                finally { try { p.Dispose(); } catch { } }
            }
        }

        private void EnsureContinuityConnectedAsync(bool restartIfUnconnected, bool forceRestart = false)
        {
            if (_exiting || _conflictActive || _wasHyperRunning) return;
            if (!forceRestart && DateTime.UtcNow < _continuityNextRetryUtc) return;
            if (Interlocked.CompareExchange(ref _startingContinuity, 1, 0) != 0) return;

            Task.Run(async () =>
            {
                try
                {
                    bool servicesOk;
                    string svcMsg = HyperConnectLocator.CheckCoreServices(out servicesOk);
                    if (servicesOk != _lastCoreServiceOk)
                    {
                        _lastCoreServiceOk = servicesOk;
                        WriteLog("Core services status changed: " + svcMsg);
                        _uiCtx.Post(_ => UpdateTrayTooltip(), null);
                    }
                    if (!servicesOk)
                    {
                        _continuityNextRetryUtc = DateTime.UtcNow.AddSeconds(15);
                        return;
                    }

                    var procs = Process.GetProcessesByName("MiPcContinuity");
                    int procCount = procs.Length;
                    foreach (var pr in procs) { try { pr.Dispose(); } catch { } }

                    DateTime now = DateTime.UtcNow;
                    bool staleOrphan = procCount > 0 && !_pipeHost.IsConnected &&
                        ((now - _lastContinuityStart).TotalSeconds > 18 ||
                         (_lastDisconnectUtc > DateTime.MinValue && (now - _lastDisconnectUtc).TotalSeconds > 18));

                    if (forceRestart || (procCount > 0 && !_pipeHost.IsConnected && ((restartIfUnconnected && (now - _lastContinuityStart).TotalSeconds > 10) || staleOrphan)))
                    {
                        WriteLog(forceRestart
                            ? "Restarting MiPcContinuity.exe to apply updated settings."
                            : "Restarting unconnected MiPcContinuity.exe to bind cleanly to PipeHost.");
                        KillStandaloneContinuity();
                        for (int w = 0; w < 25; w++)
                        {
                            if (!IsProcessRunning("MiPcContinuity")) break;
                            await Task.Delay(100);
                        }
                        procCount = IsProcessRunning("MiPcContinuity") ? 1 : 0;
                    }

                    if (procCount == 0 && !_exiting && !_wasHyperRunning && !_conflictActive)
                    {
                        string exe = HyperConnectLocator.FindContinuityExe();
                        if (!string.IsNullOrEmpty(exe))
                        {
                            var psi = new ProcessStartInfo
                            {
                                FileName = exe,
                                Arguments = "--socket " + _pipeHost.PipeFullPath,
                                WorkingDirectory = Path.GetDirectoryName(exe),
                                UseShellExecute = false,
                                CreateNoWindow = true
                            };
                            psi.EnvironmentVariables["MICLAW_INTERCONNECT_SOCK"] = _pipeHost.PipeFullPath;
                            psi.EnvironmentVariables["MICLAW_INTERCONNECT_NATIVE_HOST"] = "1";
                            using (var p = Process.Start(psi))
                            {
                                _lastContinuityStart = DateTime.UtcNow;
                                _continuityRetryCount = Math.Min(_continuityRetryCount + 1, 5);
                                int backoffSec = Math.Min(60, 5 * (1 << Math.Max(0, _continuityRetryCount - 1)));
                                _continuityNextRetryUtc = _lastContinuityStart.AddSeconds(forceRestart ? 5 : backoffSec);
                                WriteLog(string.Format("Started MiPcContinuity.exe with PipeHost (PID={0}, attempt={1})", p != null ? p.Id : -1, _continuityRetryCount));
                            }
                        }
                        else
                        {
                            _continuityNextRetryUtc = DateTime.UtcNow.AddSeconds(30);
                            WriteLog("ERROR: MiPcContinuity.exe not found on this machine.");
                        }
                    }
                }
                catch (Exception ex)
                {
                    _continuityNextRetryUtc = DateTime.UtcNow.AddSeconds(10);
                    WriteLog("ERROR starting MiPcContinuity.exe: " + ex.Message);
                }
                finally
                {
                    Interlocked.Exchange(ref _startingContinuity, 0);
                }
            });
        }

        private void CheckProcesses()
        {
            if (_exiting) return;
            RemoveHyperConnectAutoRun();

            bool conflict = HyperConnectLocator.IsXiaomiPcManagerConflictActive();
            if (conflict)
            {
                if (!_conflictActive)
                {
                    _conflictActive = true;
                    WriteLog("Detected Xiaomi PC Manager conflict; releasing pipe without killing MiPcContinuity.exe.");
                    _pipeHost.Stop();
                    _popup.HideSilent();
                    _confirmForm.DismissActive();
                    _picker.Hide();
                    UpdateTrayTooltip();
                }
                return;
            }
            else if (_conflictActive)
            {
                _conflictActive = false;
                WriteLog("Xiaomi PC Manager conflict cleared; resuming lightweight host.");
                UpdateTrayTooltip();
            }

            bool hyperRunning = IsProcessRunning("hyperConnect");
            if (hyperRunning)
            {
                if (!_wasHyperRunning)
                {
                    _wasHyperRunning = true;
                    WriteLog("Detected hyperConnect.exe running; yielding pipe & control.");
                    _pipeHost.Stop();
                    _popup.HideSilent();
                    _confirmForm.DismissActive();
                    _picker.Hide();
                    KillStandaloneContinuity();
                    UpdateTrayTooltip();
                    if (_loginForm.Visible) { var _ = _loginForm.RefreshStatusAsync(); }
                }
                return;
            }

            if (DateTime.UtcNow < _yieldUntil) return;

            if (_wasHyperRunning)
            {
                _wasHyperRunning = false;
                WriteLog("hyperConnect.exe exited; resuming PipeHost and standalone MiPcContinuity.exe.");
                UpdateTrayTooltip();
                _pipeHost.Start();
                EnsureContinuityConnectedAsync(false);
                if (_loginForm.Visible) { var _ = _loginForm.RefreshStatusAsync(); }
                return;
            }

            if (!_pipeHost.ProtocolMismatch)
            {
                _pipeHost.Start();
                EnsureContinuityConnectedAsync(false);
            }
        }

        private async void HandlePipeConnectionChanged(bool connected)
        {
            int myGen = Interlocked.Increment(ref _pipeConnGen);
            try
            {
                WriteLog("PipeHost connection state: " + connected);
                if (_exiting) return;
                if (!connected)
                {
                    _lastDisconnectUtc = DateTime.UtcNow;
                    _confirmForm.DismissActive();
                    UpdateTrayTooltip();
                    return;
                }

                _continuityRetryCount = 0;
                _continuityNextRetryUtc = DateTime.MinValue;
                _lastDisconnectUtc = DateTime.MinValue;
                UpdateTrayTooltip();

                // 1. 若用户此前已在轻量版显式确认隐私政策，重连时同步启用底层运行时
                if (_state.PrivacyAcceptedInLite)
                {
                    if (_exiting || myGen != _pipeConnGen || !_pipeHost.IsConnected) return;
                    try
                    {
                        await _pipeHost.CallRpcAsync("interconnect.acceptPrivacyConsent", new Dictionary<string, object>
                        {
                            { "reason", "reconnect-restore" },
                            { "source", "mi-hyperconnect-lite" },
                            { "requestedAt", DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() }
                        }, 5000);
                    }
                    catch (Exception ex)
                    {
                        WriteLog("RPC acceptPrivacyConsent restore warning: " + ex.Message);
                    }
                }

                // 2. 若本机保存有 DPAPI 加密的小米账号，重连时自动同步至底层引擎
                if (_exiting || myGen != _pipeConnGen || !_pipeHost.IsConnected) return;
                if (_savedAccount != null && _savedAccount.IsValid)
                {
                    await SyncSavedAccountToPipeAsync();
                }

                // 3. 同步跨设备剪贴板开关偏好
                if (_exiting || myGen != _pipeConnGen || !_pipeHost.IsConnected) return;
                await PushClipboardSettingAsync(_state.ClipboardSyncEnabled);

                // 4. 同步自定义接收目录（若已配置），并缓存原生接收目录（兼容 settings 嵌套结构）
                if (_exiting || myGen != _pipeConnGen || !_pipeHost.IsConnected) return;
                if (!string.IsNullOrWhiteSpace(_state.CustomReceiveDir))
                {
                    string norm, err;
                    if (HyperConnectLocator.ValidateAndPrepareReceiveDir(_state.CustomReceiveDir, out norm, out err))
                    {
                        HyperConnectLocator.SetReceiveDirectoryInRegistry(norm);
                        _cachedReceiveDir = norm;
                        await PushReceiveDirToPipeAsync(norm);
                    }
                }

                if (_exiting || myGen != _pipeConnGen || !_pipeHost.IsConnected) return;
                try
                {
                    var feat = await _pipeHost.CallRpcAsync("interconnect.getFeatureSettings", new Dictionary<string, object>(), 5000) as Dictionary<string, object>;
                    string dir = ExtractReceiveDirFromFeatureSettings(feat);
                    if (!string.IsNullOrEmpty(dir) && Directory.Exists(dir))
                        _cachedReceiveDir = dir;
                }
                catch { }

                // 5. 获取底层网络可用状态摘要（只读诊断，避免刚启动时误报未就绪）
                if (_exiting || myGen != _pipeConnGen || !_pipeHost.IsConnected) return;
                try
                {
                    var netRes = await _pipeHost.CallRpcAsync("interconnect.getNetworkStatus", new Dictionary<string, object>(), 4000) as Dictionary<string, object>;
                    string localHint = HyperConnectLocator.GetLocalNetworkSummary();
                    if (netRes != null)
                    {
                        bool lanOk = ValueHelper.GetBool(netRes, "lanAvailable", false);
                        bool wifiOk = ValueHelper.GetBool(netRes, "wifi", false);
                        if (lanOk) _lastNetworkSummary = "局域网就绪（" + (string.IsNullOrEmpty(localHint) ? (wifiOk ? "Wi-Fi" : "以太网") : localHint) + "）";
                        else if (!string.IsNullOrEmpty(localHint) && localHint != "未检测到局域网") _lastNetworkSummary = "网络：" + localHint;
                        else _lastNetworkSummary = "未检测到可用局域网";
                    }
                    else if (!string.IsNullOrEmpty(localHint))
                    {
                        _lastNetworkSummary = "网络：" + localHint;
                    }
                }
                catch { }

                // 6. 预热设备列表（不在每次重连时强行弹窗打扰用户）
                if (_exiting || myGen != _pipeConnGen || !_pipeHost.IsConnected) return;
                try { await FetchOnlineDevicesAsync(); } catch { }

                if (_loginForm.Visible && myGen == _pipeConnGen)
                {
                    await _loginForm.RefreshStatusAsync();
                }
                if (_launchForm.Visible)
                {
                    _launchForm.RefreshSummary();
                }

                // 7. 原生 MiPcContinuity 的 GetUserInfo/GetServiceToken 约需 1~2 秒异步返回，延迟补刷一次状态
                await Task.Delay(1800);
                if (_exiting || myGen != _pipeConnGen || !_pipeHost.IsConnected) return;
                if (_loginForm.Visible)
                {
                    await _loginForm.RefreshStatusAsync();
                }
            }
            catch (Exception ex)
            {
                WriteLog("HandlePipeConnectionChanged error: " + ex.Message);
            }
        }

        private static string ExtractReceiveDirFromFeatureSettings(Dictionary<string, object> feat)
        {
            if (feat == null) return "";
            var nested = feat.ContainsKey("settings") ? feat["settings"] as Dictionary<string, object> : null;
            if (nested != null)
            {
                string d1 = GetStr(nested, "fileTransferSaveDirectory", GetStr(nested, "downloadPath", ""));
                if (!string.IsNullOrEmpty(d1)) return d1;
            }
            return GetStr(feat, "fileTransferSaveDirectory", GetStr(feat, "downloadPath", ""));
        }

        private async Task PushReceiveDirToPipeAsync(string normalizedDir)
        {
            if (!_pipeHost.IsConnected || string.IsNullOrEmpty(normalizedDir)) return;
            foreach (var key in new[] { "fileTransferSaveDirectory", "downloadPath" })
            {
                try
                {
                    await _pipeHost.CallRpcAsync("interconnect.setFeatureSetting", new Dictionary<string, object>
                    {
                        { "key", key },
                        { "value", normalizedDir }
                    }, 5000);
                }
                catch (Exception ex)
                {
                    WriteLog("RPC setFeatureSetting(" + key + ") warning: " + ex.Message);
                }
            }
        }

        private async Task<string> ApplyReceiveDirectoryAsync(string rawPath, bool restartContinuity)
        {
            string normalized, err;
            if (!HyperConnectLocator.ValidateAndPrepareReceiveDir(rawPath, out normalized, out err))
                throw new Exception(err);

            _state.CustomReceiveDir = normalized;
            StateStore.Save(_state);
            _cachedReceiveDir = normalized;
            bool regOk = HyperConnectLocator.SetReceiveDirectoryInRegistry(normalized);
            WriteLog(string.Format("Custom receive directory saved: {0} (regOk={1})", normalized, regOk));

            if (_pipeHost.IsConnected)
                await PushReceiveDirToPipeAsync(normalized);

            if (restartContinuity && !_wasHyperRunning && !_conflictActive && !HasActiveTransfer())
            {
                int prevGen = Volatile.Read(ref _pipeConnGen);
                _continuityNextRetryUtc = DateTime.MinValue;
                EnsureContinuityConnectedAsync(true, true);
                for (int i = 0; i < 32; i++)
                {
                    await Task.Delay(250);
                    if (_pipeHost.IsConnected && Volatile.Read(ref _pipeConnGen) > prevGen) break;
                }
                if (_pipeHost.IsConnected && Volatile.Read(ref _pipeConnGen) > prevGen)
                {
                    try
                    {
                        var feat = await _pipeHost.CallRpcAsync("interconnect.getFeatureSettings", new Dictionary<string, object>(), 4000) as Dictionary<string, object>;
                        string actual = ExtractReceiveDirFromFeatureSettings(feat);
                        if (!string.IsNullOrEmpty(actual)) _cachedReceiveDir = actual;
                    }
                    catch { }
                    return "已保存并重启底层引擎，新接收路径已生效。";
                }
                return "已保存新路径，底层引擎正在重连中...";
            }

            if (HasActiveTransfer())
                return "已保存并通知引擎；因当前正在传输，建议传输完成后再重启生效。";
            if (_wasHyperRunning)
                return "已保存路径；原版小米互联运行中，切回轻量版后自动生效。";
            return "已保存新接收路径并写入注册表。";
        }

        private async Task<string> AcceptPrivacyConsentAsync()
        {
            for (int i = 0; i < 15 && !_pipeHost.IsConnected; i++)
                await Task.Delay(200);

            if (!_pipeHost.IsConnected)
                throw new Exception("底层互联服务尚未连接");

            var res = await _pipeHost.CallRpcAsync("interconnect.acceptPrivacyConsent", new Dictionary<string, object>
            {
                { "reason", "user-explicit-consent" },
                { "source", "mi-hyperconnect-lite" },
                { "requestedAt", DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() }
            }, 8000);

            _state.PrivacyAcceptedInLite = true;
            StateStore.Save(_state);
            WriteLog("RPC interconnect.acceptPrivacyConsent result: " + (res != null ? new JavaScriptSerializer().Serialize(res) : "null"));

            if (_savedAccount != null && _savedAccount.IsValid)
                await SyncSavedAccountToPipeAsync();

            try
            {
                await _pipeHost.CallRpcAsync("interconnect.setFeatureSetting", new Dictionary<string, object>
                {
                    { "key", "crossDeviceClipboardEnabled" },
                    { "value", _state.ClipboardSyncEnabled }
                }, 5000);
            }
            catch { }

            return "底层互传引擎已启用。";
        }

        private static void EnrichAccountFromNativeLog(AccountInfo info)
        {
            if (info == null || !info.LoggedIn) return;
            if (!string.IsNullOrEmpty(info.DisplayName) && !string.IsNullOrEmpty(info.AvatarUrl)) return;
            string n, u;
            if (HyperConnectLocator.ReadNativeAccountProfile(out n, out u))
            {
                if (string.IsNullOrEmpty(info.DisplayName) && !string.IsNullOrEmpty(n)) info.DisplayName = n;
                if (string.IsNullOrEmpty(info.AvatarUrl) && !string.IsNullOrEmpty(u)) info.AvatarUrl = u;
            }
        }

        private async Task<AccountInfo> FetchAccountStatusAsync()
        {
            if (_conflictActive)
            {
                var cInfo = new AccountInfo { ConflictActive = true, LoggedIn = (_savedAccount != null && _savedAccount.IsValid), UserId = _savedAccount != null ? _savedAccount.UserId : "", DisplayName = _savedAccount != null ? _savedAccount.NickName : "", AvatarUrl = _savedAccount != null ? _savedAccount.AvatarUrl : "", StatusMessage = "检测到小米电脑管家运行中，已自动避让" };
                if (cInfo.LoggedIn) EnrichAccountFromNativeLog(cInfo);
                return cInfo;
            }

            if (_wasHyperRunning || IsProcessRunning("hyperConnect"))
            {
                var oInfo = new AccountInfo { OfficialAppRunning = true, LoggedIn = (_savedAccount != null && _savedAccount.IsValid), UserId = _savedAccount != null ? _savedAccount.UserId : "", DisplayName = _savedAccount != null ? _savedAccount.NickName : "", AvatarUrl = _savedAccount != null ? _savedAccount.AvatarUrl : "", StatusMessage = "原版小米互联运行中，轻量版已自动让出通道" };
                if (oInfo.LoggedIn) EnrichAccountFromNativeLog(oInfo);
                return oInfo;
            }

            for (int i = 0; i < 15 && !_pipeHost.IsConnected; i++)
            {
                if (_conflictActive) return new AccountInfo { ConflictActive = true };
                if (_wasHyperRunning || IsProcessRunning("hyperConnect")) return new AccountInfo { OfficialAppRunning = true };
                await Task.Delay(200);
            }

            if (!_pipeHost.IsConnected)
                throw new Exception("底层互联服务尚未连接，请确认已安装原版小米互联且系统服务已运行");

            var res = await _pipeHost.CallRpcAsync("interconnect.getAccountStatus", new Dictionary<string, object>(), 5000) as Dictionary<string, object>;
            var info = ParseAccountInfo(res);

            // 原生刚启动时 GetUserInfo/GetServiceToken 仍在异步加载，最多短暂等待 2.5s 避免误判未登录
            int waitTries = 0;
            while (!info.LoggedIn && (_savedAccount == null || !_savedAccount.IsValid) &&
                   waitTries < 5 && _pipeHost.IsConnected &&
                   (DateTime.UtcNow - _lastContinuityStart).TotalSeconds < 5.0)
            {
                waitTries++;
                await Task.Delay(500);
                if (!_pipeHost.IsConnected) break;
                res = await _pipeHost.CallRpcAsync("interconnect.getAccountStatus", new Dictionary<string, object>(), 5000) as Dictionary<string, object>;
                info = ParseAccountInfo(res);
            }

            WriteLog(string.Format("AccountStatus check: loggedIn={0}, tokenAvailable={1}, hasUserId={2}, hasSavedDpapi={3}",
                info.LoggedIn, info.TokenAvailable, !string.IsNullOrEmpty(info.UserId), _savedAccount != null && _savedAccount.IsValid));

            // 若原生尚未同步账号但本机存在 DPAPI 凭据，尝试自动补同步一次
            if (!info.LoggedIn && _savedAccount != null && _savedAccount.IsValid)
            {
                await SyncSavedAccountToPipeAsync();
                await Task.Delay(250);
                res = await _pipeHost.CallRpcAsync("interconnect.getAccountStatus", new Dictionary<string, object>(), 5000) as Dictionary<string, object>;
                info = ParseAccountInfo(res);
            }

            // 原生 getAccountStatus 不含昵称/头像，优先用本机 DPAPI 资料补齐
            if (_savedAccount != null && _savedAccount.IsValid)
            {
                if (!info.LoggedIn)
                {
                    info.LoggedIn = true;
                    info.StatusMessage = "已通过内置扫码登录（等待底层同步）";
                }
                if (string.IsNullOrEmpty(info.UserId)) info.UserId = _savedAccount.UserId;
                if (string.IsNullOrEmpty(info.DisplayName) && !string.IsNullOrEmpty(_savedAccount.NickName))
                    info.DisplayName = _savedAccount.NickName;
                if (string.IsNullOrEmpty(info.AvatarUrl)) info.AvatarUrl = _savedAccount.AvatarUrl;
            }
            // 原生登录（非内置扫码）场景下，从本机官方日志安全补齐昵称与头像（仅读 name 与 icon，不接触 token）
            EnrichAccountFromNativeLog(info);
            return info;
        }

        private static AccountInfo ParseAccountInfo(Dictionary<string, object> res)
        {
            var info = new AccountInfo();
            if (res == null)
            {
                info.LoggedIn = false;
                info.StatusMessage = "未获取到账号状态";
                return info;
            }

            var current = res.ContainsKey("current") ? res["current"] as Dictionary<string, object> : res;
            if (current == null) current = res;

            string uid = GetStr(current, "userId", GetStr(current, "cUserId", GetStr(current, "accountId", GetStr(current, "uid", ""))));
            string name = GetStr(current, "nickName", GetStr(current, "nickname", GetStr(current, "displayName", GetStr(current, "userName", GetStr(current, "name", "")))));
            bool tokenOk = ValueHelper.GetBool(current, "tokenAvailable", false);
            bool loggedIn = false;
            if (current.ContainsKey("loggedIn") && current["loggedIn"] != null)
                loggedIn = ValueHelper.ToBool(current["loggedIn"], false);
            else if (current.ContainsKey("isLoggedIn") && current["isLoggedIn"] != null)
                loggedIn = ValueHelper.ToBool(current["isLoggedIn"], false);
            else if (res.ContainsKey("loggedIn") && res["loggedIn"] != null)
                loggedIn = ValueHelper.ToBool(res["loggedIn"], false);
            else if (!string.IsNullOrEmpty(uid))
                loggedIn = true;

            info.LoggedIn = loggedIn;
            info.TokenAvailable = tokenOk;
            info.UserId = uid;
            info.DisplayName = name;
            info.StatusMessage = loggedIn ? "已登录" : "当前未登录小米账号";
            return info;
        }

        private async Task<List<DeviceInfo>> FetchOnlineDevicesAsync()
        {
            var map = new Dictionary<string, DeviceInfo>(StringComparer.OrdinalIgnoreCase);

            for (int i = 0; i < 15 && !_pipeHost.IsConnected; i++)
                await Task.Delay(200);

            if (!_pipeHost.IsConnected)
                throw new Exception("底层互联引擎尚未就绪，请稍候重试");

            try { await _pipeHost.CallRpcAsync("interconnect.refreshFileTransferDiscovery", new Dictionary<string, object>(), 4000); } catch { }

            var res = await _pipeHost.CallRpcAsync("interconnect.listDevices", new Dictionary<string, object>(), 5000);
            ParseDevicesIntoMap(res, map);

            foreach (var d in map.Values)
            {
                if (!string.IsNullOrEmpty(d.Id) && !string.IsNullOrEmpty(d.Name))
                    _deviceNames[d.Id] = d.Name;
            }

            return map.Values.OrderByDescending(d => d.SameAccount).ThenBy(d => d.Name).ToList();
        }

        private void ParseDevicesIntoMap(object res, Dictionary<string, DeviceInfo> map)
        {
            IEnumerable<object> list = null;
            var dict = res as Dictionary<string, object>;
            if (dict != null && dict.ContainsKey("devices"))
                list = dict["devices"] as IEnumerable<object>;
            else if (res is IEnumerable<object>)
                list = res as IEnumerable<object>;

            if (list == null) return;
            foreach (var itemObj in list)
            {
                var d = itemObj as Dictionary<string, object>;
                if (d == null) continue;
                string id = GetStr(d, "id", GetStr(d, "deviceId", ""));
                if (string.IsNullOrEmpty(id)) continue;

                var info = map.ContainsKey(id) ? map[id] : new DeviceInfo { Id = id };
                string name = GetStr(d, "name", GetStr(d, "deviceName", ""));
                if (!string.IsNullOrEmpty(name)) info.Name = name;
                string market = GetStr(d, "marketName", "");
                if (!string.IsNullOrEmpty(market)) info.MarketName = market;
                string type = GetStr(d, "type", GetStr(d, "deviceType", ""));
                if (!string.IsNullOrEmpty(type)) info.Type = type;

                if (d.ContainsKey("online")) info.Online = ValueHelper.ToBool(d["online"], true);
                else info.Online = true;

                if (d.ContainsKey("sameAccount")) info.SameAccount = ValueHelper.ToBool(d["sameAccount"], false);

                var caps = d.ContainsKey("capabilities") ? d["capabilities"] as Dictionary<string, object> : null;
                if (caps != null && caps.ContainsKey("fileTransfer"))
                    info.CanFileTransfer = ValueHelper.ToBool(caps["fileTransfer"], true);

                map[id] = info;
            }
        }

        private async void HandleSendToDevice(DeviceInfo dev, List<string> filePaths)
        {
            if (filePaths == null || filePaths.Count == 0) return;
            string firstFile = UiHelper.GetDisplayName(filePaths[0]);
            WriteLog(string.Format("Sending {0} item(s) to {1}", filePaths.Count, dev.Id));

            try
            {
                var resObj = await _pipeHost.CallRpcAsync("interconnect.sendFileTransfer", new Dictionary<string, object>
                {
                    { "deviceId", dev.Id },
                    { "filePaths", filePaths.ToArray() }
                }, 15000);

                var res = resObj as Dictionary<string, object>;
                bool accepted = res != null && ValueHelper.GetBool(res, "accepted", false);
                string opId = res != null ? GetStr(res, "operationId", "") : "";
                string safeDevName = !string.IsNullOrEmpty(dev.Name) ? dev.Name : (!string.IsNullOrEmpty(dev.MarketName) ? dev.MarketName : dev.Id);

                if (accepted && !string.IsNullOrEmpty(opId))
                {
                    bool existed = _transfers.ContainsKey(opId);
                    var item = _transfers.GetOrAdd(opId, k => new TransferItem
                    {
                        OperationId = k,
                        Direction = "send",
                        DeviceId = dev.Id,
                        DeviceName = safeDevName,
                        FileName = firstFile,
                        FileCount = filePaths.Count,
                        Status = "pending",
                        Progress = 0.0,
                        LastUpdate = DateTime.UtcNow
                    });
                    if (existed)
                    {
                        if (string.IsNullOrEmpty(item.DeviceId)) item.DeviceId = dev.Id;
                        if (string.IsNullOrEmpty(item.DeviceName)) item.DeviceName = safeDevName;
                        if (string.IsNullOrEmpty(item.FileName)) item.FileName = firstFile;
                        if (item.FileCount < filePaths.Count) item.FileCount = filePaths.Count;
                    }
                    MarkPopupDirty(true);
                }
                else
                {
                    string reason = res != null ? GetStr(res, "reason", "设备忙或拒绝发送") : "未知错误";
                    WriteLog("sendFileTransfer rejected: " + reason);
                    ShowTransientError("发送未启动：" + reason, safeDevName, firstFile);
                }
            }
            catch (Exception ex)
            {
                string safeDevName = !string.IsNullOrEmpty(dev.Name) ? dev.Name : (!string.IsNullOrEmpty(dev.MarketName) ? dev.MarketName : dev.Id);
                WriteLog("sendFileTransfer error: " + ex.Message);
                ShowTransientError("发送失败：" + ex.Message, safeDevName, firstFile);
            }
        }

        private void ShowTransientError(string msg, string devName, string fileName, string direction = "send", string errorCode = "")
        {
            _lastTransferFailToastUtc = DateTime.UtcNow;
            string opId = "err-" + Guid.NewGuid().ToString("N").Substring(0, 8);
            _transfers[opId] = new TransferItem
            {
                OperationId = opId,
                Direction = string.IsNullOrEmpty(direction) ? "send" : direction,
                DeviceName = devName,
                FileName = fileName,
                ErrorCode = errorCode,
                ErrorMessage = msg,
                Status = "failed",
                FinishedAt = DateTime.UtcNow,
                LastUpdate = DateTime.UtcNow
            };
            MarkPopupDirty(true);
        }

        private string FormatTransferConnectError(string errCode, string errInfo, string direction, string peerType)
        {
            string avHint = HyperConnectLocator.DetectSecuritySoftwareHint();
            if (errCode == "1000000")
            {
                string line1 = "建连超时(1000000)：请查对端代理/VPN 是否绕过局域网、同网且亮屏";
                if (!string.IsNullOrEmpty(avHint))
                    return line1 + "\r\n若仍失败，请查 " + avHint + " / 防火墙是否放行入站";
                return line1;
            }
            string detail = !string.IsNullOrEmpty(errInfo) && errInfo != "unknown" ? errInfo : "连接失败";
            if (!string.IsNullOrEmpty(errCode)) detail += " (" + errCode + ")";
            return (direction == "receive" ? "接收" : "发送") + detail;
        }

        private async void HandleCancelTransfer(TransferItem item)
        {
            if (item == null || string.IsNullOrEmpty(item.OperationId)) return;
            try
            {
                string method = item.Direction == "send" ? "interconnect.cancelFileTransfer" : "interconnect.cancelReceiveTransfer";
                await _pipeHost.CallRpcAsync(method, new Dictionary<string, object> { { "operationId", item.OperationId } }, 5000);
                item.Status = "cancelled";
                item.FinishedAt = DateTime.UtcNow;
                MarkPopupDirty(true);
            }
            catch (Exception ex)
            {
                WriteLog("Cancel transfer error: " + ex.Message);
            }
        }

        private async void HandleTransferRespond(string opId, bool accept)
        {
            try
            {
                await _pipeHost.CallRpcAsync("interconnect.respondToTransfer", new Dictionary<string, object>
                {
                    { "operationId", opId },
                    { "accept", accept }
                }, 5000);
            }
            catch (Exception ex)
            {
                WriteLog("respondToTransfer error: " + ex.Message);
            }
        }

        private void HandlePipeEvent(string topic, Dictionary<string, object> p)
        {
            if (_exiting) return;

            if (topic == "interconnect.accountChanged")
            {
                if (_loginForm.Visible)
                {
                    var _ = _loginForm.RefreshStatusAsync();
                }
                return;
            }

            if (topic == "interconnect.transferProgress")
            {
                string opId = GetStr(p, "operationId", "");
                if (string.IsNullOrEmpty(opId)) return;

                var item = _transfers.GetOrAdd(opId, k => new TransferItem { OperationId = k });
                string dir = GetStr(p, "direction", item.Direction);
                if (!string.IsNullOrEmpty(dir)) item.Direction = dir;

                string devId = GetStr(p, "deviceId", item.DeviceId);
                if (!string.IsNullOrEmpty(devId))
                {
                    item.DeviceId = devId;
                    string dn;
                    if (string.IsNullOrEmpty(item.DeviceName) && _deviceNames.TryGetValue(devId, out dn))
                        item.DeviceName = dn;
                }

                string fn = GetStr(p, "fileName", "");
                if (!string.IsNullOrEmpty(fn)) item.FileName = fn;

                if (p.ContainsKey("fileCount") && p["fileCount"] != null)
                {
                    int fc = ValueHelper.ToInt32(p["fileCount"], 0);
                    if (fc > 0) item.FileCount = fc;
                }

                string rfp = GetStr(p, "receiveFilePath", GetStr(p, "receiveDirectory", ""));
                if (!string.IsNullOrEmpty(rfp)) item.DstPath = rfp;

                long cur = item.CurrentSize;
                long tot = item.TotalSize;
                double prog = item.Progress;
                if (p.ContainsKey("currentSize") && p["currentSize"] != null)
                    cur = Math.Max(0L, ValueHelper.ToInt64(p["currentSize"], cur));
                if (p.ContainsKey("totalSize") && p["totalSize"] != null)
                    tot = Math.Max(0L, ValueHelper.ToInt64(p["totalSize"], tot));
                if (p.ContainsKey("progress") && p["progress"] != null)
                    prog = ValueHelper.ToDouble(p["progress"], prog);

                // 防御性归一化：兼容 0~100 百分比或仅传 currentSize/totalSize
                if (prog > 1.0 && prog <= 100.0) prog = prog / 100.0;
                if (tot > 0 && cur >= 0 && prog <= 0.0 && cur > 0) prog = (double)cur / tot;
                prog = Math.Max(0.0, Math.Min(1.0, prog));

                string rawSt = GetStr(p, "status", item.Status);
                string st = NormalizeTransferStatus(rawSt);

                // 防止状态回退（如终态被迟到的 running 覆盖，或 running 被迟到的 pending/waitingPeerConfirm 覆盖）
                bool oldTerminal = IsTerminalStatus(item.Status);
                bool newTerminal = IsTerminalStatus(st);
                if (oldTerminal && !newTerminal) return;
                if (item.Status == "running" && (st == "pending" || st == "waitingPeerConfirm")) return;

                var now = DateTime.UtcNow;
                double dt = (now - item.LastSpeedTime).TotalSeconds;
                if (dt >= 0.35 && cur > item.LastSpeedBytes)
                {
                    item.SpeedBps = (cur - item.LastSpeedBytes) / dt;
                    item.LastSpeedBytes = cur;
                    item.LastSpeedTime = now;
                }

                if (st == "running" && item.Status == "running" && cur >= item.CurrentSize && prog < item.Progress)
                    prog = item.Progress;

                item.CurrentSize = cur;
                item.TotalSize = tot;
                item.Progress = newTerminal && st == "completed" ? 1.0 : prog;
                item.Status = st;
                item.LastUpdate = now;

                if (newTerminal && !item.FinishedAt.HasValue)
                {
                    item.FinishedAt = now;
                    _confirmForm.DismissIfMatches(opId);
                    if (st == "completed")
                    {
                        _lastErrorHint = "";
                        if (_state.AutoOpenFolderOnReceive && string.Equals(item.Direction, "receive", StringComparison.OrdinalIgnoreCase))
                        {
                            if ((now - _lastAutoOpenFolderUtc).TotalSeconds >= 2.5)
                            {
                                _lastAutoOpenFolderUtc = now;
                                try
                                {
                                    string openDir = "";
                                    if (!string.IsNullOrEmpty(item.DstPath))
                                    {
                                        string d = Path.GetDirectoryName(item.DstPath);
                                        if (!string.IsNullOrEmpty(d) && Directory.Exists(d)) openDir = d;
                                    }
                                    if (string.IsNullOrEmpty(openDir)) openDir = GetCurrentReceiveDirectory();
                                    if (!Directory.Exists(openDir)) Directory.CreateDirectory(openDir);
                                    Process.Start("explorer.exe", "\"" + openDir + "\"");
                                }
                                catch { }
                            }
                        }
                    }
                    else if (st == "failed")
                    {
                        string ec = GetStr(p, "errorCode", "");
                        string em = GetStr(p, "errorMessage", GetStr(p, "reason", GetStr(p, "error", "")));
                        if (!string.IsNullOrEmpty(ec)) item.ErrorCode = ec;
                        if (!string.IsNullOrEmpty(em)) item.ErrorMessage = em;
                        _lastTransferFailToastUtc = now;
                        if (!string.IsNullOrEmpty(em)) _lastErrorHint = em;
                    }
                }
                else if (st == "running")
                {
                    _confirmForm.DismissIfMatches(opId);
                }

                MarkPopupDirty(newTerminal);
            }
            else if (topic == "interconnect.analytics.transferConnectResult")
            {
                bool ok = ValueHelper.GetBool(p, "success", true);
                if (!ok)
                {
                    string dir = GetStr(p, "direction", "receive");
                    string peerType = GetStr(p, "peerType", "");
                    string ec = GetStr(p, "errorCode", "");
                    string ei = GetStr(p, "errorInformation", "");
                    string msg = FormatTransferConnectError(ec, ei, dir, peerType);
                    WriteLog(string.Format("Transfer connect failed: dir={0}, peer={1}, code={2}, info={3}", dir, peerType, ec, ei));
                    _lastErrorHint = (ec == "1000000") ? "最近建连超时(1000000)，请查对端代理/VPN绕过局域网" : msg;
                    if ((DateTime.UtcNow - _lastTransferFailToastUtc).TotalSeconds >= 2.0)
                    {
                        string peerLabel = peerType == "pad" ? "平板" : (peerType == "phone" ? "手机" : "附近设备");
                        ShowTransientError(msg, peerLabel, dir == "receive" ? "接收文件连接失败" : "发送文件连接失败", dir, ec);
                    }
                }
            }
            else if (topic == "interconnect.analytics.transferResult")
            {
                bool ok = ValueHelper.GetBool(p, "success", true);
                string st = GetStr(p, "status", "");
                if (!ok || string.Equals(st, "failed", StringComparison.OrdinalIgnoreCase))
                {
                    string ec = GetStr(p, "errorCode", "");
                    string ei = GetStr(p, "errorInformation", GetStr(p, "errorMessage", GetStr(p, "reason", "")));
                    string dir = GetStr(p, "direction", "receive");
                    WriteLog(string.Format("Transfer result failed: dir={0}, code={1}, info={2}", dir, ec, ei));
                    if ((DateTime.UtcNow - _lastTransferFailToastUtc).TotalSeconds >= 2.0)
                    {
                        string msg = !string.IsNullOrEmpty(ei) ? ei : ("传输未完成" + (!string.IsNullOrEmpty(ec) ? " (" + ec + ")" : ""));
                        _lastErrorHint = msg;
                        ShowTransientError(msg, "小米设备", dir == "receive" ? "文件接收失败" : "文件发送失败", dir, ec);
                    }
                }
            }
            else if (topic == "interconnect.nativeError")
            {
                string msg = GetStr(p, "message", GetStr(p, "error", "底层互联组件报告异常"));
                WriteLog("Native error event: " + msg);
                _lastErrorHint = msg;
                ShowTransientError(msg, "底层引擎", "互传服务异常", "receive", GetStr(p, "code", ""));
            }
            else if (topic == "interconnect.permissionRequired")
            {
                string perm = GetStr(p, "permission", GetStr(p, "message", "需要系统权限"));
                WriteLog("Permission required event: " + perm);
                _lastErrorHint = "权限提示：" + perm;
                ShowTransientError("请检查权限或隐私授权：" + perm, "系统提示", "需要授权", "receive", "");
            }
            else if (topic == "interconnect.sendFileListConfirmed")
            {
                var listObj = p.ContainsKey("fileList") ? p["fileList"] as IEnumerable<object> : null;
                if (listObj != null)
                {
                    var paths = new List<string>();
                    foreach (var o in listObj)
                    {
                        var d = o as Dictionary<string, object>;
                        if (d != null)
                        {
                            string fp = Program.NormalizeInputPath(GetStr(d, "filePath", ""));
                            if (!string.IsNullOrEmpty(fp)) paths.Add(fp);
                        }
                    }
                    if (paths.Count > 0) _picker.ShowForFiles(paths);
                }
            }
            else if (topic == "interconnect.transferArrived")
            {
                string opId = GetStr(p, "operationId", "");
                if (string.IsNullOrEmpty(opId)) return;
                long tot = 0;
                int cnt = 1;
                if (p.ContainsKey("totalSize") && p["totalSize"] != null) tot = ValueHelper.ToInt64(p["totalSize"], 0);
                if (p.ContainsKey("fileCount") && p["fileCount"] != null) cnt = ValueHelper.ToInt32(p["fileCount"], 1);

                if (_state.AutoAcceptIncoming)
                {
                    WriteLog("Auto-accepted incoming transfer: opId=" + opId);
                    HandleTransferRespond(opId, true);
                    return;
                }

                _confirmForm.ShowRequest(new IncomingTransferRequest
                {
                    OperationId = opId,
                    DeviceName = GetStr(p, "deviceName", GetStr(p, "deviceId", "附近设备")),
                    FileName = GetStr(p, "fileName", "文件"),
                    FileCount = Math.Max(1, cnt),
                    TotalSize = Math.Max(0, tot)
                });
            }
        }

        private void MarkPopupDirty(bool immediate)
        {
            _popupDirty = true;
            if (immediate || (DateTime.UtcNow - _lastPopupRender).TotalMilliseconds >= 120)
            {
                RefreshPopupUi();
            }
        }

        private void OnUiTick()
        {
            if (_exiting) return;
            if (_wasHyperRunning || _conflictActive)
            {
                if (File.Exists(MiLogFile)) _logOffset = new FileInfo(MiLogFile).Length;
                _popup.HideSilent();
                return;
            }

            if (!_pipeHost.IsConnected)
                PollFallbackLog();
            else if (File.Exists(MiLogFile))
                _logOffset = new FileInfo(MiLogFile).Length;

            var now = DateTime.UtcNow;
            bool mouseOver = _popup.IsPopupVisible && _popup.Bounds.Contains(Cursor.Position);
            bool removedAny = false;

            foreach (var kv in _transfers.ToArray())
            {
                var it = kv.Value;
                if (it.Status == "completed" && it.FinishedAt.HasValue)
                {
                    double el = (now - it.FinishedAt.Value).TotalSeconds;
                    if ((!mouseOver && el >= 3.5) || el >= 8.0)
                    {
                        TransferItem dummy;
                        if (_transfers.TryRemove(kv.Key, out dummy)) removedAny = true;
                    }
                }
                else if ((it.Status == "failed" || it.Status == "cancelled" || it.Status == "rejected") && it.FinishedAt.HasValue)
                {
                    double el = (now - it.FinishedAt.Value).TotalSeconds;
                    if ((!mouseOver && el >= 7.0) || el >= 16.0)
                    {
                        TransferItem dummy;
                        if (_transfers.TryRemove(kv.Key, out dummy)) removedAny = true;
                    }
                }
                else if (it.Status == "pending" || it.Status == "waitingPeerConfirm")
                {
                    if ((now - it.LastUpdate).TotalSeconds >= 90.0)
                    {
                        TransferItem dummy;
                        if (_transfers.TryRemove(kv.Key, out dummy)) removedAny = true;
                    }
                }
                else if ((now - it.LastUpdate).TotalSeconds >= 60.0)
                {
                    TransferItem dummy;
                    if (_transfers.TryRemove(kv.Key, out dummy)) removedAny = true;
                }
            }

            if (removedAny || (_popupDirty && (now - _lastPopupRender).TotalMilliseconds >= 120))
                RefreshPopupUi();
        }

        private void RefreshPopupUi()
        {
            _popupDirty = false;
            _lastPopupRender = DateTime.UtcNow;
            if (!_state.ShowTransferPopup)
            {
                _popup.HideSilent();
                return;
            }
            var list = _transfers.Values.OrderByDescending(x => x.LastUpdate).ToList();
            _popup.RenderItems(list);
        }

        private void PollFallbackLog()
        {
            if (!File.Exists(MiLogFile)) return;
            try
            {
                var fi = new FileInfo(MiLogFile);
                if (fi.Length < _logOffset) _logOffset = 0;
                if (fi.Length <= _logOffset) return;

                bool changed = false;
                using (var fs = new FileStream(MiLogFile, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                {
                    fs.Seek(_logOffset, SeekOrigin.Begin);
                    using (var sr = new StreamReader(fs, Encoding.UTF8, true, 4096, true))
                    {
                        string line;
                        while ((line = sr.ReadLine()) != null)
                        {
                            if (ParseFallbackLine(line)) changed = true;
                        }
                    }
                    _logOffset = fs.Position;
                }
                if (changed) MarkPopupDirty(false);
            }
            catch { }
        }

        private bool ParseFallbackLine(string line)
        {
            const string key = "fallback-recv";
            Match m;
            if ((m = RxArrive.Match(line)).Success)
            {
                _transfers[key] = new TransferItem
                {
                    OperationId = key,
                    Direction = "receive",
                    DeviceName = m.Groups[2].Value.Trim(),
                    Status = "running",
                    LastUpdate = DateTime.UtcNow
                };
                return true;
            }
            TransferItem it;
            if (!_transfers.TryGetValue(key, out it)) return false;

            if ((m = RxTotalSize.Match(line)).Success) { long sz; if (long.TryParse(m.Groups[1].Value, NumberStyles.Integer, CultureInfo.InvariantCulture, out sz)) it.TotalSize = sz; it.LastUpdate = DateTime.UtcNow; return true; }
            if ((m = RxFileList.Match(line)).Success) { it.FileName = m.Groups[1].Value.Trim(); it.LastUpdate = DateTime.UtcNow; return true; }
            if ((m = RxDstPath.Match(line)).Success) { it.DstPath = m.Groups[1].Value.Trim(); it.LastUpdate = DateTime.UtcNow; return true; }
            if ((m = RxProgChange.Match(line)).Success)
            {
                long cur, tot;
                if (long.TryParse(m.Groups[2].Value, NumberStyles.Integer, CultureInfo.InvariantCulture, out cur) &&
                    long.TryParse(m.Groups[3].Value, NumberStyles.Integer, CultureInfo.InvariantCulture, out tot))
                {
                    it.CurrentSize = cur;
                    if (tot > 0) it.TotalSize = tot;
                    if (it.TotalSize > 0) it.Progress = Math.Min(1.0, (double)cur / it.TotalSize);
                    it.LastUpdate = DateTime.UtcNow;
                    return true;
                }
            }
            if ((m = RxChannelProg.Match(line)).Success)
            {
                long cur;
                if (long.TryParse(m.Groups[2].Value, NumberStyles.Integer, CultureInfo.InvariantCulture, out cur))
                {
                    it.CurrentSize = cur;
                    if (it.TotalSize > 0) it.Progress = Math.Min(1.0, (double)cur / it.TotalSize);
                    if (m.Groups[1].Value.IndexOf("Succeeded", StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        it.Progress = 1.0; it.Status = "completed"; it.FinishedAt = DateTime.UtcNow;
                    }
                    it.LastUpdate = DateTime.UtcNow;
                    return true;
                }
            }
            if (RxSucceed.IsMatch(line) && it.Status == "running")
            {
                it.Progress = 1.0; it.Status = "completed"; it.FinishedAt = DateTime.UtcNow; it.LastUpdate = DateTime.UtcNow; return true;
            }
            return false;
        }

        private static string NormalizeTransferStatus(string s)
        {
            if (string.IsNullOrWhiteSpace(s)) return "running";
            string k = s.Trim().ToLowerInvariant();
            if (k == "canceled" || k == "cancelled") return "cancelled";
            if (k == "reject" || k == "rejected" || k == "declined") return "rejected";
            if (k == "completed" || k == "complete" || k == "done" || k == "succeeded" || k == "success") return "completed";
            if (k == "failed" || k == "fail" || k == "error") return "failed";
            if (k == "waitingpeerconfirm" || k == "waiting_peer_confirm") return "waitingPeerConfirm";
            if (k == "pending") return "pending";
            return "running";
        }

        private static bool IsTerminalStatus(string s)
        {
            return s == "completed" || s == "failed" || s == "cancelled" || s == "rejected";
        }

        private static string GetStr(Dictionary<string, object> d, string key, string def)
        {
            object v;
            if (d != null && d.TryGetValue(key, out v) && v != null) return Convert.ToString(v);
            return def;
        }
    }
}
