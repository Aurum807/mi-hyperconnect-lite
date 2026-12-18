using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;
using Microsoft.Win32;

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

        public static readonly IntPtr DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = new IntPtr(-4);
        public static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
        public const uint SWP_NOSIZE = 0x0001;
        public const uint SWP_NOMOVE = 0x0002;
        public const uint SWP_NOACTIVATE = 0x0010;
    }

    static class Program
    {
        public const string AppTitle = "小米互联轻量版";
        public const string AppVersion = "1.0.0";
        public const string SendQueuePipeName = "MiHyperConnectLite_SendQueue_v1";
        public const string YieldEventName = "Local\\MiHyperConnectLite_YieldEvent_v1";
        public const string ShowLoginEventName = "Local\\MiHyperConnectLite_ShowLogin_v1";
        private static Mutex _mutex;

        [STAThread]
        static void Main(string[] args)
        {
            try
            {
                if (!NativeMethods.SetProcessDpiAwarenessContext(NativeMethods.DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2))
                    NativeMethods.SetProcessDPIAware();
            }
            catch
            {
                try { NativeMethods.SetProcessDPIAware(); } catch { }
            }

            // 模式 1：让权指令（由 open-hyperconnect.ps1 调用）
            if (args != null && args.Any(a => string.Equals(a, "--yield", StringComparison.OrdinalIgnoreCase)))
            {
                SignalEvent(YieldEventName);
                return;
            }

            // 模式 2：打开登录与状态界面 --login
            bool openLoginOnStart = args != null && args.Any(a => string.Equals(a, "--login", StringComparison.OrdinalIgnoreCase));

            // 模式 3：右键发送指令 --send <path1> [path2 ...]
            if (args != null && args.Length >= 2 && string.Equals(args[0], "--send", StringComparison.OrdinalIgnoreCase))
            {
                var paths = args.Skip(1).Where(p => !string.IsNullOrWhiteSpace(p)).ToArray();
                if (paths.Length > 0)
                    ForwardPathsToDaemon(paths);
                return;
            }

            // 模式 4：常驻守护进程
            bool createdNew;
            _mutex = new Mutex(true, "Local\\MiHyperConnectLite_SingleInstance_v1", out createdNew);
            if (!createdNew)
            {
                // 已在运行：若用户双击 exe 或传入 --login，则唤起登录与状态界面
                SignalEvent(ShowLoginEventName);
                return;
            }

            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            Application.Run(new DaemonContext(openLoginOnStart));

            try { _mutex.ReleaseMutex(); } catch { }
            _mutex.Dispose();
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
            bool sent = TrySendToPipe(paths, 800);
            if (!sent)
            {
                try
                {
                    var exe = Process.GetCurrentProcess().MainModule.FileName;
                    Process.Start(new ProcessStartInfo
                    {
                        FileName = exe,
                        WorkingDirectory = Path.GetDirectoryName(exe),
                        UseShellExecute = false,
                        CreateNoWindow = true
                    });
                }
                catch { }
                for (int i = 0; i < 10 && !sent; i++)
                {
                    Thread.Sleep(300);
                    sent = TrySendToPipe(paths, 800);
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

    class AccountInfo
    {
        public bool LoggedIn = false;
        public string UserId = "";
        public string DisplayName = "";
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
        public double SpeedBps = 0;
        public long LastSpeedBytes = 0;
        public DateTime LastSpeedTime = DateTime.UtcNow;
        public DateTime LastUpdate = DateTime.UtcNow;
        public DateTime? FinishedAt = null;
    }

    /// <summary>
    /// 4 字节大端长度前缀 + JSON-RPC 2.0 命名管道服务端
    /// </summary>
    class InterconnectPipeHost
    {
        private readonly string _pipeShortName;
        private readonly Action<string> _log;
        private readonly JavaScriptSerializer _json = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 };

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
            if (_cts != null) return;
            _cts = new CancellationTokenSource();
            var token = _cts.Token;
            Task.Run(() => AcceptLoop(token));
            _log("PipeHost listening on " + PipeFullPath);
        }

        public void Stop()
        {
            if (_cts == null) return;
            try { _cts.Cancel(); } catch { }
            _cts = null;
            CloseActivePipe();
            _log("PipeHost stopped.");
        }

        private void CloseActivePipe()
        {
            var p = Interlocked.Exchange(ref _activePipe, null);
            if (p != null) { try { p.Dispose(); } catch { } }
            if (IsConnected)
            {
                IsConnected = false;
                if (OnConnectionChanged != null) OnConnectionChanged(false);
            }
            foreach (var kv in _pendingRpcs.ToArray())
            {
                TaskCompletionSource<object> tcs;
                if (_pendingRpcs.TryRemove(kv.Key, out tcs))
                    tcs.TrySetException(new Exception("Pipe disconnected"));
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
                    server = new NamedPipeServerStream(
                        _pipeShortName,
                        PipeDirection.InOut,
                        4,
                        PipeTransmissionMode.Byte,
                        PipeOptions.Asynchronous);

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
            if (pipe == null || !pipe.IsConnected) return;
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
                if (pipe.IsConnected)
                {
                    pipe.Write(frame, 0, frame.Length);
                    pipe.Flush();
                }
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

                    SendFrame(pipe, new Dictionary<string, object>
                    {
                        { "jsonrpc", "2.0" },
                        { "id", id },
                        { "result", new Dictionary<string, object>
                            {
                                { "protocolVersion", "1.0.0" },
                                { "serverName", "miclaw-node-server" },
                                { "serverVersion", "0.1.0" },
                                { "capabilities", new[] { "binary-channel", "interconnect-hosted-tools" } }
                            }
                        }
                    });

                    IsConnected = true;
                    if (OnConnectionChanged != null) OnConnectionChanged(true);
                    return;
                }

                if (method == "interconnect.login")
                {
                    SendFrame(pipe, new Dictionary<string, object>
                    {
                        { "jsonrpc", "2.0" },
                        { "id", id },
                        { "result", new Dictionary<string, object>
                            {
                                { "accepted", true },
                                { "message", "Login dialog opened" }
                            }
                        }
                    });
                    if (OnLoginRequested != null) OnLoginRequested();
                    return;
                }

                SendFrame(pipe, new Dictionary<string, object>
                {
                    { "jsonrpc", "2.0" },
                    { "id", id },
                    { "result", new Dictionary<string, object>() }
                });
                return;
            }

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

            if (string.IsNullOrEmpty(id) && !string.IsNullOrEmpty(method))
            {
                if (OnEventReceived != null)
                    OnEventReceived(method, parms ?? new Dictionary<string, object>());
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
            catch (Exception ex)
            {
                TaskCompletionSource<object> removed;
                _pendingRpcs.TryRemove(id, out removed);
                throw ex;
            }

            var completed = await Task.WhenAny(tcs.Task, Task.Delay(timeoutMs));
            if (completed != tcs.Task)
            {
                TaskCompletionSource<object> removed;
                _pendingRpcs.TryRemove(id, out removed);
                throw new TimeoutException("RPC 超时: " + method);
            }
            return await tcs.Task;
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

        public static GraphicsPath CreateRoundedRect(Rectangle bounds, int radius)
        {
            var path = new GraphicsPath();
            int d = radius * 2;
            path.AddArc(bounds.X, bounds.Y, d, d, 180, 90);
            path.AddArc(bounds.Right - d, bounds.Y, d, d, 270, 90);
            path.AddArc(bounds.Right - d, bounds.Bottom - d, d, d, 0, 90);
            path.AddArc(bounds.X, bounds.Bottom - d, d, d, 90, 90);
            path.CloseFigure();
            return path;
        }

        /// <summary>
        /// 内置浅色风格矢量兜底图标（当未从本机原版提取官方 PNG 图标时使用）
        /// </summary>
        public static Bitmap CreateFallbackDeviceIcon(string kind, bool sameAccount)
        {
            var bmp = new Bitmap(96, 96);
            using (var g = Graphics.FromImage(bmp))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.Clear(Color.Transparent);

                Color accent = sameAccount ? Color.FromArgb(37, 118, 246) : Color.FromArgb(100, 112, 128);
                Color bodyFill = Color.FromArgb(255, 255, 255);
                Color screenFill = sameAccount ? Color.FromArgb(232, 241, 255) : Color.FromArgb(238, 241, 246);

                using (var pen = new Pen(accent, 4f))
                using (var bBody = new SolidBrush(bodyFill))
                using (var bScr = new SolidBrush(screenFill))
                {
                    if (kind == "pad")
                    {
                        var r = new Rectangle(14, 20, 68, 56);
                        using (var p = CreateRoundedRect(r, 8)) { g.FillPath(bBody, p); g.DrawPath(pen, p); }
                        g.FillRectangle(bScr, 22, 28, 52, 40);
                    }
                    else if (kind == "pc")
                    {
                        var r = new Rectangle(14, 18, 68, 46);
                        using (var p = CreateRoundedRect(r, 6)) { g.FillPath(bBody, p); g.DrawPath(pen, p); }
                        g.FillRectangle(bScr, 21, 25, 54, 32);
                        g.DrawLine(pen, 36, 74, 60, 74);
                        g.DrawLine(pen, 48, 64, 48, 74);
                    }
                    else
                    {
                        var r = new Rectangle(26, 12, 44, 72);
                        using (var p = CreateRoundedRect(r, 9)) { g.FillPath(bBody, p); g.DrawPath(pen, p); }
                        g.FillRectangle(bScr, 32, 22, 32, 50);
                        using (var bDot = new SolidBrush(accent))
                            g.FillEllipse(bDot, 45, 75, 6, 6);
                    }
                }
            }
            return bmp;
        }

        public static Icon CreateTrayIcon(string iconsDir)
        {
            try
            {
                string icoPath = Path.Combine(iconsDir, "midrop_logo.ico");
                if (File.Exists(icoPath)) return new Icon(icoPath);
            }
            catch { }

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
                return Icon.FromHandle(hIcon);
            }
        }
    }

    /// <summary>
    /// 浅色账号登录与状态管理界面
    /// </summary>
    class AccountLoginForm : Form
    {
        private readonly float _dpi;
        private readonly Func<Task<AccountInfo>> _fetchAccount;
        private readonly Func<Task<string>> _triggerNativeLogin;
        private readonly Func<Task<string>> _triggerLogout;
        private readonly Action _openOfficialApp;
        private readonly Func<Task<int>> _refreshOnlineCount;

        private readonly Panel _statusBadge;
        private readonly Label _lblAccountName;
        private readonly Label _lblAccountSub;
        private readonly Label _lblServiceInfo;
        private readonly Label _lblTip;
        private readonly Button _btnNativeLogin;
        private readonly Button _btnOfficialLogin;
        private readonly Button _btnLogout;
        private readonly Button _btnRefresh;

        private int S(int px) { return (int)Math.Round(px * _dpi); }

        public AccountLoginForm(
            string iconsDir,
            Func<Task<AccountInfo>> fetchAccount,
            Func<Task<string>> triggerNativeLogin,
            Func<Task<string>> triggerLogout,
            Action openOfficialApp,
            Func<Task<int>> refreshOnlineCount)
        {
            _fetchAccount = fetchAccount;
            _triggerNativeLogin = triggerNativeLogin;
            _triggerLogout = triggerLogout;
            _openOfficialApp = openOfficialApp;
            _refreshOnlineCount = refreshOnlineCount;
            using (var g = Graphics.FromHwnd(IntPtr.Zero)) _dpi = g.DpiX / 96.0f;

            AutoScaleMode = AutoScaleMode.None;
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.CenterScreen;
            ShowInTaskbar = true;
            Text = Program.AppTitle + " · 账号登录";
            BackColor = Color.FromArgb(252, 253, 255);
            Size = new Size(S(420), S(356));
            DoubleBuffered = true;
            KeyPreview = true;
            Icon = UiHelper.CreateTrayIcon(iconsDir);

            var lblTitle = new Label
            {
                Text = Program.AppTitle,
                ForeColor = Color.FromArgb(24, 28, 34),
                Font = new Font("Microsoft YaHei UI", 12f, FontStyle.Bold, GraphicsUnit.Point),
                Location = new Point(S(22), S(16)),
                Size = new Size(S(240), S(26)),
                UseCompatibleTextRendering = false
            };

            var lblVer = new Label
            {
                Text = "v" + Program.AppVersion + " · 轻量后台版",
                ForeColor = Color.FromArgb(120, 128, 140),
                Font = new Font("Microsoft YaHei UI", 8.2f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(22), S(43)),
                Size = new Size(S(240), S(18)),
                UseCompatibleTextRendering = false
            };

            var btnClose = new Button
            {
                Text = "×",
                ForeColor = Color.FromArgb(110, 118, 129),
                BackColor = Color.FromArgb(252, 253, 255),
                FlatStyle = FlatStyle.Flat,
                Font = new Font("Segoe UI", 12f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(376), S(12)),
                Size = new Size(S(30), S(28)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            btnClose.FlatAppearance.BorderSize = 0;
            btnClose.FlatAppearance.MouseOverBackColor = Color.FromArgb(236, 240, 246);
            btnClose.Click += (s, e) => Hide();

            // 账号信息卡片
            var card = new Panel
            {
                Location = new Point(S(20), S(74)),
                Size = new Size(S(380), S(104)),
                BackColor = Color.FromArgb(242, 246, 252)
            };

            _statusBadge = new Panel
            {
                Location = new Point(S(16), S(20)),
                Size = new Size(S(10), S(10)),
                BackColor = Color.FromArgb(180, 188, 200)
            };
            using (var gp = new GraphicsPath())
            {
                gp.AddEllipse(0, 0, _statusBadge.Width, _statusBadge.Height);
                _statusBadge.Region = new Region(gp);
            }

            _lblAccountName = new Label
            {
                Text = "正在检测小米账号...",
                ForeColor = Color.FromArgb(24, 28, 34),
                Font = new Font("Microsoft YaHei UI", 10.5f, FontStyle.Bold, GraphicsUnit.Point),
                Location = new Point(S(34), S(14)),
                Size = new Size(S(256), S(24)),
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            _btnRefresh = new Button
            {
                Text = "刷新",
                ForeColor = Color.FromArgb(52, 60, 72),
                BackColor = Color.FromArgb(230, 236, 245),
                FlatStyle = FlatStyle.Flat,
                Font = new Font("Microsoft YaHei UI", 8.2f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(310), S(14)),
                Size = new Size(S(54), S(24)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            _btnRefresh.FlatAppearance.BorderSize = 0;
            _btnRefresh.FlatAppearance.MouseOverBackColor = Color.FromArgb(216, 224, 236);
            _btnRefresh.Click += async (s, e) => await RefreshStatusAsync();

            _lblAccountSub = new Label
            {
                Text = "连接小米互联原生服务中...",
                ForeColor = Color.FromArgb(95, 104, 118),
                Font = new Font("Microsoft YaHei UI", 8.5f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(16), S(46)),
                Size = new Size(S(348), S(20)),
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            _lblServiceInfo = new Label
            {
                Text = "文件双向互传 · 跨设备剪贴板（文字/图片/文件）",
                ForeColor = Color.FromArgb(37, 118, 246),
                Font = new Font("Microsoft YaHei UI", 8.2f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(16), S(72)),
                Size = new Size(S(348), S(18)),
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            card.Controls.Add(_statusBadge);
            card.Controls.Add(_lblAccountName);
            card.Controls.Add(_btnRefresh);
            card.Controls.Add(_lblAccountSub);
            card.Controls.Add(_lblServiceInfo);

            // 主操作按钮：原生登录小米账号
            _btnNativeLogin = new Button
            {
                Text = "登录小米账号（原生 SSO）",
                ForeColor = Color.White,
                BackColor = Color.FromArgb(37, 118, 246),
                FlatStyle = FlatStyle.Flat,
                Font = new Font("Microsoft YaHei UI", 9.5f, FontStyle.Bold, GraphicsUnit.Point),
                Location = new Point(S(20), S(194)),
                Size = new Size(S(380), S(38)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            _btnNativeLogin.FlatAppearance.BorderSize = 0;
            _btnNativeLogin.FlatAppearance.MouseOverBackColor = Color.FromArgb(25, 103, 228);
            _btnNativeLogin.Click += async (s, e) => await OnNativeLoginClickAsync();

            // 次操作按钮：打开原版扫码/密码登录
            _btnOfficialLogin = new Button
            {
                Text = "打开原版小米互联完成扫码登录",
                ForeColor = Color.FromArgb(44, 52, 64),
                BackColor = Color.FromArgb(238, 242, 248),
                FlatStyle = FlatStyle.Flat,
                Font = new Font("Microsoft YaHei UI", 9f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(20), S(242)),
                Size = new Size(S(258), S(34)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            _btnOfficialLogin.FlatAppearance.BorderSize = 0;
            _btnOfficialLogin.FlatAppearance.MouseOverBackColor = Color.FromArgb(225, 232, 242);
            _btnOfficialLogin.Click += (s, e) =>
            {
                _lblTip.Text = "正在切换到原版小米互联进行登录，登录完成后关闭原版即可自动接管。";
                if (_openOfficialApp != null) _openOfficialApp();
            };

            // 退出登录按钮
            _btnLogout = new Button
            {
                Text = "退出账号",
                ForeColor = Color.FromArgb(205, 58, 62),
                BackColor = Color.FromArgb(252, 239, 240),
                FlatStyle = FlatStyle.Flat,
                Font = new Font("Microsoft YaHei UI", 8.8f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(288), S(242)),
                Size = new Size(S(112), S(34)),
                Cursor = Cursors.Hand,
                TabStop = false
            };
            _btnLogout.FlatAppearance.BorderSize = 0;
            _btnLogout.FlatAppearance.MouseOverBackColor = Color.FromArgb(248, 224, 226);
            _btnLogout.Click += async (s, e) => await OnLogoutClickAsync();

            _lblTip = new Label
            {
                Text = "登录复用本机小米互联官方安全通道，不保存任何密码。关闭此窗口后服务仍在托盘后台运行。",
                ForeColor = Color.FromArgb(120, 128, 140),
                Font = new Font("Microsoft YaHei UI", 8f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(20), S(290)),
                Size = new Size(S(380), S(48)),
                UseCompatibleTextRendering = false
            };

            Controls.Add(lblTitle);
            Controls.Add(lblVer);
            Controls.Add(btnClose);
            Controls.Add(card);
            Controls.Add(_btnNativeLogin);
            Controls.Add(_btnOfficialLogin);
            Controls.Add(_btnLogout);
            Controls.Add(_lblTip);

            KeyDown += (s, e) => { if (e.KeyCode == Keys.Escape) Hide(); };

            bool dragging = false;
            Point dragStart = Point.Empty;
            MouseDown += (s, e) => { if (e.Button == MouseButtons.Left) { dragging = true; dragStart = e.Location; } };
            MouseMove += (s, e) => { if (dragging) Location = new Point(Left + e.X - dragStart.X, Top + e.Y - dragStart.Y); };
            MouseUp += (s, e) => { dragging = false; };

            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width, Height), S(12)))
                Region = new Region(path);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), S(12)))
            using (var pen = new Pen(Color.FromArgb(216, 222, 232), Math.Max(1f, _dpi)))
                e.Graphics.DrawPath(pen, path);
        }

        public async void ShowAndRefresh()
        {
            CenterToScreen();
            Show();
            Activate();
            await RefreshStatusAsync();
        }

        public async Task RefreshStatusAsync()
        {
            _btnRefresh.Enabled = false;
            try
            {
                var info = await _fetchAccount();
                ApplyAccountInfo(info);
                if (info.LoggedIn && _refreshOnlineCount != null)
                {
                    int cnt = await _refreshOnlineCount();
                    _lblServiceInfo.Text = string.Format("在线可互传设备：{0} 台 · 剪贴板同步已开启", cnt);
                }
            }
            catch (Exception ex)
            {
                _statusBadge.BackColor = Color.FromArgb(229, 72, 77);
                _lblAccountName.Text = "未连接到底层互联服务";
                _lblAccountSub.Text = ex.Message;
            }
            finally
            {
                _btnRefresh.Enabled = true;
            }
        }

        public void ApplyAccountInfo(AccountInfo info)
        {
            if (info == null) return;
            if (info.LoggedIn)
            {
                _statusBadge.BackColor = Color.FromArgb(34, 178, 98);
                _lblAccountName.Text = !string.IsNullOrEmpty(info.DisplayName) ? info.DisplayName : "已登录小米账号";
                _lblAccountSub.Text = !string.IsNullOrEmpty(info.UserId)
                    ? ("小米账号 ID：" + info.UserId + "（已就绪）")
                    : "小米账号已通过本机 SSO 认证";
                _btnNativeLogin.Text = "重新同步账号状态";
                _btnLogout.Enabled = true;
            }
            else
            {
                _statusBadge.BackColor = Color.FromArgb(245, 158, 11);
                _lblAccountName.Text = "未登录小米账号";
                _lblAccountSub.Text = !string.IsNullOrEmpty(info.StatusMessage) ? info.StatusMessage : "请先登录小米账号以启用双向文件互传与剪贴板同步";
                _btnNativeLogin.Text = "登录小米账号（原生 SSO）";
                _lblServiceInfo.Text = "登录后即可后台免启动主程序进行文件互传与剪贴板同步";
                _btnLogout.Enabled = false;
            }
        }

        private async Task OnNativeLoginClickAsync()
        {
            _btnNativeLogin.Enabled = false;
            _lblTip.Text = "正在调用小米互联原生登录通道，请在弹出的登录窗口中完成操作...";
            try
            {
                string msg = await _triggerNativeLogin();
                _lblTip.Text = msg;
                await Task.Delay(1200);
                await RefreshStatusAsync();
            }
            catch (Exception ex)
            {
                _lblTip.Text = "原生登录未完成：" + ex.Message + "。可点击下方「打开原版小米互联完成扫码登录」。";
            }
            finally
            {
                _btnNativeLogin.Enabled = true;
            }
        }

        private async Task OnLogoutClickAsync()
        {
            var dr = MessageBox.Show(
                "确定要退出当前小米账号吗？退出后将暂停跨设备文件互传与剪贴板同步。",
                Program.AppTitle,
                MessageBoxButtons.YesNo,
                MessageBoxIcon.Question);
            if (dr != DialogResult.Yes) return;

            _btnLogout.Enabled = false;
            try
            {
                string msg = await _triggerLogout();
                _lblTip.Text = msg;
                await Task.Delay(800);
                await RefreshStatusAsync();
            }
            catch (Exception ex)
            {
                _lblTip.Text = "退出失败：" + ex.Message;
                _btnLogout.Enabled = true;
            }
        }
    }

    /// <summary>
    /// 浅色双向悬浮进度窗（最多并发显示 3 条，高 DPI 锐利，永不抢焦点）
    /// </summary>
    class ProgressPopupForm : Form
    {
        private const int WM_MOUSEACTIVATE = 0x0021;
        private const int MA_NOACTIVATE = 3;

        private readonly float _dpi;
        private readonly Action<TransferItem> _onCancel;
        private readonly Panel _container;
        private readonly Label _lblHeader;
        private readonly Button _btnClose;
        private bool _isShown = false;

        public bool IsPopupVisible { get { return _isShown; } }
        protected override bool ShowWithoutActivation { get { return true; } }

        protected override CreateParams CreateParams
        {
            get
            {
                var cp = base.CreateParams;
                cp.ExStyle |= 0x08000000;
                cp.ExStyle |= 0x00000080;
                cp.ExStyle |= 0x00000008;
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

        public ProgressPopupForm(Action<TransferItem> onCancel)
        {
            _onCancel = onCancel;
            using (var g = Graphics.FromHwnd(IntPtr.Zero)) _dpi = g.DpiX / 96.0f;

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
                Font = new Font("Microsoft YaHei UI", 9.5f, FontStyle.Bold, GraphicsUnit.Point),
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
                Font = new Font("Segoe UI", 11f, FontStyle.Regular, GraphicsUnit.Point),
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
            ApplyShape();
        }

        private void ApplyShape()
        {
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width, Height), S(10)))
                Region = new Region(path);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), S(10)))
            using (var pen = new Pen(Color.FromArgb(216, 222, 232), Math.Max(1f, _dpi)))
                e.Graphics.DrawPath(pen, path);
        }

        public void PositionBottomRight()
        {
            var wa = Screen.PrimaryScreen.WorkingArea;
            Location = new Point(wa.Right - Width - S(14), wa.Bottom - Height - S(14));
        }

        public void ShowSilent()
        {
            if (!_isShown || !Visible)
            {
                PositionBottomRight();
                Show();
                NativeMethods.SetWindowPos(Handle, NativeMethods.HWND_TOPMOST, Left, Top, Width, Height,
                    NativeMethods.SWP_NOACTIVATE | NativeMethods.SWP_NOMOVE | NativeMethods.SWP_NOSIZE);
                Invalidate(true);
                Update();
                _isShown = true;
            }
        }

        public void HideSilent()
        {
            if (_isShown || Visible)
            {
                Hide();
                _isShown = false;
            }
        }

        public void RenderItems(List<TransferItem> items)
        {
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

            int rowH = S(80);
            int totalH = S(42) + visibleItems.Count * rowH;
            if (Height != totalH)
            {
                Height = totalH;
                _container.Height = visibleItems.Count * rowH;
                ApplyShape();
                PositionBottomRight();
            }

            _container.SuspendLayout();
            _container.Controls.Clear();

            for (int i = 0; i < visibleItems.Count; i++)
            {
                var item = visibleItems[i];
                var row = new Panel
                {
                    Location = new Point(0, i * rowH),
                    Size = new Size(_container.Width, rowH - S(6)),
                    BackColor = Color.FromArgb(241, 244, 249)
                };

                string titlePrefix = visibleItems.Count > 1
                    ? (item.Direction == "send" ? "[发] " : "[收] ")
                    : "";
                string displayFile = string.IsNullOrEmpty(item.FileName) ? "准备中..." : item.FileName;
                if (item.FileCount > 1) displayFile += string.Format(" 等 {0} 项", item.FileCount);

                var lblFile = new Label
                {
                    Text = titlePrefix + displayFile,
                    ForeColor = Color.FromArgb(28, 32, 38),
                    Font = new Font("Microsoft YaHei UI", 8.8f, FontStyle.Regular, GraphicsUnit.Point),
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
                barBg.Controls.Add(barFg);

                string detail;
                if (item.Status == "completed")
                {
                    detail = item.Direction == "send" ? "发送完成" : "接收完成";
                    if (item.TotalSize > 0) detail += " (" + UiHelper.FormatBytes(item.TotalSize) + ")";
                }
                else if (item.Status == "waitingPeerConfirm") detail = "等待对方确认...";
                else if (item.Status == "pending") detail = "正在连接设备...";
                else if (item.Status == "cancelled") detail = "已取消";
                else if (item.Status == "rejected") detail = "对方已拒绝";
                else if (item.Status == "failed") detail = "传输失败";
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
                    ForeColor = Color.FromArgb(100, 108, 120),
                    Font = new Font("Microsoft YaHei UI", 8.2f, FontStyle.Regular, GraphicsUnit.Point),
                    Location = new Point(S(10), S(46)),
                    Size = new Size(row.Width - S(104), S(20)),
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
                        Font = new Font("Microsoft YaHei UI", 8f, FontStyle.Regular, GraphicsUnit.Point),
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
                            if (string.IsNullOrEmpty(target))
                                target = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Downloads");
                            if (File.Exists(target))
                                Process.Start("explorer.exe", "/select,\"" + target + "\"");
                            else if (Directory.Exists(target))
                                Process.Start("explorer.exe", "\"" + target + "\"");
                        }
                        catch { }
                        HideSilent();
                    };
                    row.Controls.Add(btnOpen);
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
                        Font = new Font("Microsoft YaHei UI", 8f, FontStyle.Regular, GraphicsUnit.Point),
                        Location = new Point(row.Width - S(64), S(43)),
                        Size = new Size(S(54), S(24)),
                        Cursor = Cursors.Hand,
                        TabStop = false
                    };
                    btnCancel.FlatAppearance.BorderSize = 0;
                    btnCancel.FlatAppearance.MouseOverBackColor = Color.FromArgb(212, 220, 230);
                    btnCancel.Click += (s, e) => { if (_onCancel != null) _onCancel(capturedItem); };
                    row.Controls.Add(btnCancel);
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
    /// 浅色电脑→手机发送设备选择窗口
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
        private List<string> _filePaths = new List<string>();
        private readonly Dictionary<string, Image> _iconCache = new Dictionary<string, Image>();

        private int S(int px) { return (int)Math.Round(px * _dpi); }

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

            AutoScaleMode = AutoScaleMode.None;
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.CenterScreen;
            ShowInTaskbar = true;
            TopMost = true;
            Text = "用小米互联发送";
            BackColor = Color.FromArgb(252, 253, 255);
            Size = new Size(S(430), S(320));
            DoubleBuffered = true;
            KeyPreview = true;
            Icon = UiHelper.CreateTrayIcon(_iconsDir);

            LoadIcons();

            var lblTitle = new Label
            {
                Text = "发送到小米设备",
                ForeColor = Color.FromArgb(24, 28, 34),
                Font = new Font("Microsoft YaHei UI", 11.5f, FontStyle.Bold, GraphicsUnit.Point),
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
                Font = new Font("Microsoft YaHei UI", 8.5f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(256), S(14)),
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
                Font = new Font("Microsoft YaHei UI", 8.5f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(318), S(14)),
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
                Font = new Font("Segoe UI", 12f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(384), S(12)),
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
                Font = new Font("Microsoft YaHei UI", 8.8f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(18), S(44)),
                Size = new Size(S(392), S(20)),
                AutoEllipsis = true,
                UseCompatibleTextRendering = false
            };

            _devicePanel = new FlowLayoutPanel
            {
                Location = new Point(S(16), S(74)),
                Size = new Size(S(398), S(204)),
                BackColor = Color.FromArgb(252, 253, 255),
                AutoScroll = true,
                WrapContents = true
            };

            _lblStatus = new Label
            {
                Text = "点击设备卡片即可开始发送（Esc 关闭）",
                ForeColor = Color.FromArgb(120, 128, 140),
                Font = new Font("Microsoft YaHei UI", 8.2f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(18), S(286)),
                Size = new Size(S(392), S(20)),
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

            bool dragging = false;
            Point dragStart = Point.Empty;
            MouseDown += (s, e) => { if (e.Button == MouseButtons.Left) { dragging = true; dragStart = e.Location; } };
            MouseMove += (s, e) => { if (dragging) Location = new Point(Left + e.X - dragStart.X, Top + e.Y - dragStart.Y); };
            MouseUp += (s, e) => { dragging = false; };

            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width, Height), S(12)))
                Region = new Region(path);
        }

        private void LoadIcons()
        {
            string[] names = { "my_phone", "my_pad", "my_pc", "other_phone", "other_pad", "other_computer" };
            foreach (var n in names)
            {
                string p = Path.Combine(_iconsDir, n + ".png");
                if (File.Exists(p))
                {
                    try
                    {
                        using (var fs = new FileStream(p, FileMode.Open, FileAccess.Read))
                            _iconCache[n] = Image.FromStream(fs);
                        continue;
                    }
                    catch { }
                }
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
            e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
            using (var path = UiHelper.CreateRoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), S(12)))
            using (var pen = new Pen(Color.FromArgb(216, 222, 232), Math.Max(1f, _dpi)))
                e.Graphics.DrawPath(pen, path);
        }

        public async void ShowForFiles(List<string> files)
        {
            _filePaths = files.Distinct(StringComparer.OrdinalIgnoreCase).Where(p => File.Exists(p) || Directory.Exists(p)).ToList();
            if (_filePaths.Count == 0) return;

            long totalBytes = 0;
            foreach (var f in _filePaths)
            {
                try { if (File.Exists(f)) totalBytes += new FileInfo(f).Length; } catch { }
            }

            string first = Path.GetFileName(_filePaths[0]);
            _lblSubtitle.Text = _filePaths.Count == 1
                ? string.Format("1 项：{0} ({1})", first, totalBytes > 0 ? UiHelper.FormatBytes(totalBytes) : "文件夹")
                : string.Format("{0} 项：{1} 等 (共 {2})", _filePaths.Count, first, UiHelper.FormatBytes(totalBytes));

            CenterToScreen();
            Show();
            Activate();
            await ReloadDevicesAsync();
        }

        private async Task ReloadDevicesAsync()
        {
            _btnRefresh.Enabled = false;
            _lblStatus.Text = "正在搜索附近在线设备...";
            _devicePanel.Controls.Clear();

            List<DeviceInfo> devices = new List<DeviceInfo>();
            try
            {
                devices = await _refreshDevices();
            }
            catch (Exception ex)
            {
                _lblStatus.Text = "获取设备失败：" + ex.Message;
                _btnRefresh.Enabled = true;
                return;
            }

            _devicePanel.SuspendLayout();
            _devicePanel.Controls.Clear();

            var onlineDevices = devices.Where(d => d.Online && d.CanFileTransfer).ToList();
            if (onlineDevices.Count == 0)
            {
                _devicePanel.Controls.Add(new Label
                {
                    Text = "未发现可接收文件的在线小米设备\n请确认已登录小米账号、手机已开启「小米互传」并在同一局域网下，点击右上角「刷新」重试。",
                    ForeColor = Color.FromArgb(108, 116, 128),
                    Font = new Font("Microsoft YaHei UI", 9f, FontStyle.Regular, GraphicsUnit.Point),
                    Size = new Size(S(380), S(88)),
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
                Size = new Size(S(118), S(128)),
                Margin = new Padding(S(6)),
                BackColor = Color.FromArgb(242, 245, 250),
                Cursor = Cursors.Hand
            };

            var pic = new PictureBox
            {
                Size = new Size(S(56), S(56)),
                Location = new Point(S(31), S(12)),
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
                Font = new Font("Microsoft YaHei UI", 8.5f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(6), S(74)),
                Size = new Size(S(106), S(32)),
                TextAlign = ContentAlignment.TopCenter,
                AutoEllipsis = true,
                Cursor = Cursors.Hand,
                UseCompatibleTextRendering = false
            };

            var lblTag = new Label
            {
                Text = dev.SameAccount ? "我的设备" : "附近设备",
                ForeColor = dev.SameAccount ? Color.FromArgb(37, 118, 246) : Color.FromArgb(120, 128, 140),
                Font = new Font("Microsoft YaHei UI", 7.5f, FontStyle.Regular, GraphicsUnit.Point),
                Location = new Point(S(6), S(106)),
                Size = new Size(S(106), S(16)),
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
            EventHandler onLeave = (s, e) => card.BackColor = Color.FromArgb(242, 245, 250);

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

        private readonly InterconnectPipeHost _pipeHost;
        private readonly ProgressPopupForm _popup;
        private readonly DevicePickerForm _picker;
        private readonly AccountLoginForm _loginForm;
        private readonly NotifyIcon _trayIcon;
        private readonly System.Windows.Forms.Timer _uiTimer;
        private readonly System.Windows.Forms.Timer _guardTimer;
        private readonly System.Windows.Forms.Timer _sendBatchTimer;

        private readonly ConcurrentDictionary<string, TransferItem> _transfers = new ConcurrentDictionary<string, TransferItem>();
        private readonly ConcurrentDictionary<string, string> _deviceNames = new ConcurrentDictionary<string, string>();
        private readonly List<string> _pendingSendBatch = new List<string>();
        private readonly object _batchLock = new object();

        private EventWaitHandle _yieldEvent;
        private EventWaitHandle _showLoginEvent;
        private CancellationTokenSource _sendQueueCts;
        private long _logOffset = 0;
        private bool _wasHyperRunning = false;
        private DateTime _yieldUntil = DateTime.MinValue;
        private DateTime _lastContinuityStart = DateTime.MinValue;

        private static readonly Regex RxArrive = new Regex(@"OnTaskArrive task_id (\d+), device_hash_id \d+, name ([^,]+),", RegexOptions.Compiled);
        private static readonly Regex RxTotalSize = new Regex(@"OnTaskArrive files_total_size=(\d+)", RegexOptions.Compiled);
        private static readonly Regex RxFileList = new Regex(@"OnTaskArrive files_list=([^:]+):", RegexOptions.Compiled);
        private static readonly Regex RxDstPath = new Regex(@"(?:SetFileDstPath file_dst_path|RenameDownloadFile path)=(.+)$", RegexOptions.Compiled);
        private static readonly Regex RxProgChange = new Regex(@"OnTaskProgressChange, task_id (\d+), device_id \d+, current_size (\d+), total_size (\d+)", RegexOptions.Compiled);
        private static readonly Regex RxChannelProg = new Regex(@"OnChannelTransferProgressUpdate (\w+) current_download_size_=(\d+)", RegexOptions.Compiled);
        private static readonly Regex RxSucceed = new Regex(@"(OnTaskSucceed task_id|OnReceiveSucceeded: taskId=|set state 12, kDone|OnChannelReceive kSendFileComplete)", RegexOptions.Compiled);

        public DaemonContext(bool openLoginOnStart)
        {
            _uiCtx = SynchronizationContext.Current ?? new WindowsFormsSynchronizationContext();
            _exeDir = Path.GetDirectoryName(Process.GetCurrentProcess().MainModule.FileName);
            _iconsDir = Path.Combine(_exeDir, "icons");

            string logDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "mi-hyperconnect-lite");
            Directory.CreateDirectory(logDir);
            _daemonLogFile = Path.Combine(logDir, "daemon.log");

            _popup = new ProgressPopupForm(HandleCancelTransfer);
            var h1 = _popup.Handle;
            _popup.HideSilent();

            _loginForm = new AccountLoginForm(
                _iconsDir,
                FetchAccountStatusAsync,
                TriggerNativeLoginAsync,
                TriggerNativeLogoutAsync,
                LaunchOfficialHyperConnect,
                async () => (await FetchOnlineDevicesAsync()).Count(d => d.Online && d.CanFileTransfer));
            var h3 = _loginForm.Handle;
            _loginForm.Hide();

            _picker = new DevicePickerForm(_iconsDir, FetchOnlineDevicesAsync, HandleSendToDevice, () => _loginForm.ShowAndRefresh());
            var h2 = _picker.Handle;
            _picker.Hide();

            _trayIcon = CreateTrayIcon();

            if (File.Exists(MiLogFile))
                _logOffset = new FileInfo(MiLogFile).Length;

            _pipeHost = new InterconnectPipeHost(WriteLog);
            _pipeHost.OnEventReceived += (topic, payload) => _uiCtx.Post(_ => HandlePipeEvent(topic, payload), null);
            _pipeHost.OnConnectionChanged += connected => _uiCtx.Post(_ => HandlePipeConnectionChanged(connected), null);
            _pipeHost.OnLoginRequested += () => _uiCtx.Post(_ => _loginForm.ShowAndRefresh(), null);

            StartEventListeners();
            StartSendQueueListener();

            WriteLog(Program.AppTitle + " v" + Program.AppVersion + " started.");
            RemoveHyperConnectAutoRun();

            if (Process.GetProcessesByName("hyperConnect").Length == 0)
            {
                _pipeHost.Start();
                EnsureContinuityConnected(true);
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

            if (openLoginOnStart)
                _uiCtx.Post(_ => _loginForm.ShowAndRefresh(), null);
        }

        private NotifyIcon CreateTrayIcon()
        {
            var menu = new ContextMenuStrip();
            menu.BackColor = Color.FromArgb(252, 253, 255);
            menu.ForeColor = Color.FromArgb(28, 32, 38);

            var mAccount = new ToolStripMenuItem("账号登录与状态...");
            mAccount.Click += (s, e) => _loginForm.ShowAndRefresh();

            var mOfficial = new ToolStripMenuItem("打开原版小米互联服务");
            mOfficial.Click += (s, e) => LaunchOfficialHyperConnect();

            var mLog = new ToolStripMenuItem("查看运行日志");
            mLog.Click += (s, e) => { try { if (File.Exists(_daemonLogFile)) Process.Start("notepad.exe", _daemonLogFile); } catch { } };

            var mExit = new ToolStripMenuItem("退出轻量版");
            mExit.Click += (s, e) => ExitDaemon();

            menu.Items.Add(mAccount);
            menu.Items.Add(mOfficial);
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add(mLog);
            menu.Items.Add(mExit);

            var ni = new NotifyIcon
            {
                Icon = UiHelper.CreateTrayIcon(_iconsDir),
                Text = Program.AppTitle + "（文件互传 + 剪贴板同步）",
                ContextMenuStrip = menu,
                Visible = true
            };
            ni.DoubleClick += (s, e) => _loginForm.ShowAndRefresh();
            return ni;
        }

        private void ExitDaemon()
        {
            try { _trayIcon.Visible = false; _trayIcon.Dispose(); } catch { }
            try { _pipeHost.Stop(); } catch { }
            try { if (_sendQueueCts != null) _sendQueueCts.Cancel(); } catch { }
            KillStandaloneContinuity();
            ExitThread();
        }

        private void LaunchOfficialHyperConnect()
        {
            _yieldUntil = DateTime.UtcNow.AddSeconds(12);
            _wasHyperRunning = true;
            _pipeHost.Stop();
            _popup.HideSilent();
            _picker.Hide();
            KillStandaloneContinuity();

            string exe = GetLatestHyperConnectExe();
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
                MessageBox.Show("未在本机找到小米互联服务（C:\\Program Files\\MI\\HyperConnect），请先安装官方版本。", Program.AppTitle, MessageBoxButtons.OK, MessageBoxIcon.Information);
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
                Task.Run(() =>
                {
                    while (true)
                    {
                        _yieldEvent.WaitOne();
                        _uiCtx.Post(_ =>
                        {
                            WriteLog("Received --yield signal; releasing pipe and standalone MiPcContinuity.");
                            _yieldUntil = DateTime.UtcNow.AddSeconds(12);
                            _wasHyperRunning = true;
                            _pipeHost.Stop();
                            _popup.HideSilent();
                            _picker.Hide();
                            KillStandaloneContinuity();
                        }, null);
                    }
                });

                _showLoginEvent = new EventWaitHandle(false, EventResetMode.AutoReset, Program.ShowLoginEventName);
                Task.Run(() =>
                {
                    while (true)
                    {
                        _showLoginEvent.WaitOne();
                        _uiCtx.Post(_ => _loginForm.ShowAndRefresh(), null);
                    }
                });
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
            Task.Run(async () =>
            {
                while (!token.IsCancellationRequested)
                {
                    bool err = false;
                    try
                    {
                        using (var server = new NamedPipeServerStream(Program.SendQueuePipeName, PipeDirection.In, 4, PipeTransmissionMode.Byte, PipeOptions.Asynchronous))
                        {
                            await Task.Factory.FromAsync(server.BeginWaitForConnection, server.EndWaitForConnection, null);
                            using (var sr = new StreamReader(server, Encoding.UTF8))
                            {
                                string body = await sr.ReadToEndAsync();
                                var lines = body.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries)
                                    .Select(x => x.Trim().Trim('"'))
                                    .Where(x => !string.IsNullOrEmpty(x))
                                    .ToList();
                                if (lines.Count > 0)
                                {
                                    lock (_batchLock) _pendingSendBatch.AddRange(lines);
                                    _uiCtx.Post(_ =>
                                    {
                                        _sendBatchTimer.Stop();
                                        _sendBatchTimer.Start();
                                    }, null);
                                }
                            }
                        }
                    }
                    catch { err = true; }
                    if (err) { try { await Task.Delay(200, token); } catch { } }
                }
            });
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

            if (_wasHyperRunning || _pipeHost.ProtocolMismatch)
            {
                WriteLog("Send requested while hyperConnect active or fallback mode.");
                return;
            }

            if (!_pipeHost.IsConnected)
            {
                _pipeHost.Start();
                EnsureContinuityConnected(true);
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

        private string GetLatestInstallDir()
        {
            const string root = @"C:\Program Files\MI\HyperConnect";
            if (!Directory.Exists(root)) return null;
            var best = Directory.GetDirectories(root)
                .Where(d => File.Exists(Path.Combine(d, @"resources\native-interconnect\win32\MiPcContinuity.exe")))
                .OrderByDescending(d =>
                {
                    Version v;
                    return Version.TryParse(Path.GetFileName(d), out v) ? v : new Version(0, 0, 0, 0);
                })
                .FirstOrDefault();
            return best;
        }

        private string GetLatestContinuityExe()
        {
            string dir = GetLatestInstallDir();
            return string.IsNullOrEmpty(dir) ? null : Path.Combine(dir, @"resources\native-interconnect\win32\MiPcContinuity.exe");
        }

        private string GetLatestHyperConnectExe()
        {
            string dir = GetLatestInstallDir();
            if (string.IsNullOrEmpty(dir)) return null;
            string exe = Path.Combine(dir, "hyperConnect.exe");
            return File.Exists(exe) ? exe : null;
        }

        private void KillStandaloneContinuity()
        {
            foreach (var p in Process.GetProcessesByName("MiPcContinuity"))
            {
                try { p.Kill(); } catch { }
            }
        }

        private void EnsureContinuityConnected(bool restartIfUnconnected)
        {
            var procs = Process.GetProcessesByName("MiPcContinuity");
            if (procs.Length > 0 && !_pipeHost.IsConnected && restartIfUnconnected && (DateTime.UtcNow - _lastContinuityStart).TotalSeconds > 15)
            {
                WriteLog("Restarting MiPcContinuity.exe to bind immediately to PipeHost.");
                KillStandaloneContinuity();
                Thread.Sleep(400);
                procs = new Process[0];
            }

            if (procs.Length == 0)
            {
                string exe = GetLatestContinuityExe();
                if (!string.IsNullOrEmpty(exe))
                {
                    try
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
                        var p = Process.Start(psi);
                        _lastContinuityStart = DateTime.UtcNow;
                        WriteLog(string.Format("Started MiPcContinuity.exe with PipeHost (PID={0})", p != null ? p.Id : -1));
                    }
                    catch (Exception ex)
                    {
                        WriteLog("ERROR starting MiPcContinuity.exe: " + ex.Message);
                    }
                }
            }
        }

        private void CheckProcesses()
        {
            RemoveHyperConnectAutoRun();

            bool hyperRunning = Process.GetProcessesByName("hyperConnect").Length > 0;
            if (hyperRunning)
            {
                if (!_wasHyperRunning)
                {
                    _wasHyperRunning = true;
                    WriteLog("Detected hyperConnect.exe running; yielding pipe & control.");
                    _pipeHost.Stop();
                    _popup.HideSilent();
                    _picker.Hide();
                    KillStandaloneContinuity();
                }
                return;
            }

            if (DateTime.UtcNow < _yieldUntil) return;

            if (_wasHyperRunning)
            {
                _wasHyperRunning = false;
                WriteLog("hyperConnect.exe exited; resuming PipeHost and standalone MiPcContinuity.exe.");
                _pipeHost.Start();
                EnsureContinuityConnected(false);
                return;
            }

            if (!_pipeHost.ProtocolMismatch)
            {
                _pipeHost.Start();
                EnsureContinuityConnected(false);
            }
        }

        private async void HandlePipeConnectionChanged(bool connected)
        {
            WriteLog("PipeHost connection state: " + connected);
            if (connected)
            {
                try
                {
                    var clipRes = await _pipeHost.CallRpcAsync("interconnect.setFeatureSetting", new Dictionary<string, object>
                    {
                        { "key", "crossDeviceClipboardEnabled" },
                        { "value", true }
                    }, 5000);
                    WriteLog("Cross-device clipboard sync ensured enabled: " + (clipRes != null ? new JavaScriptSerializer().Serialize(clipRes) : "ok"));
                }
                catch (Exception ex)
                {
                    WriteLog("RPC setFeatureSetting(crossDeviceClipboardEnabled) warning: " + ex.Message);
                }

                try
                {
                    var acc = await FetchAccountStatusAsync();
                    if (!acc.LoggedIn)
                    {
                        WriteLog("Account not logged in; prompting login UI.");
                        _loginForm.ShowAndRefresh();
                    }
                }
                catch { }

                try { await FetchOnlineDevicesAsync(); } catch { }
            }
        }

        private async Task<AccountInfo> FetchAccountStatusAsync()
        {
            for (int i = 0; i < 15 && !_pipeHost.IsConnected; i++)
                await Task.Delay(200);

            if (!_pipeHost.IsConnected)
                return new AccountInfo { LoggedIn = false, StatusMessage = "底层互联服务尚未连接（请确认已安装原版小米互联）" };

            var res = await _pipeHost.CallRpcAsync("interconnect.getAccountStatus", new Dictionary<string, object>(), 5000) as Dictionary<string, object>;
            var info = new AccountInfo();
            if (res == null)
            {
                info.LoggedIn = false;
                info.StatusMessage = "未获取到账号状态";
                return info;
            }

            var current = res.ContainsKey("current") ? res["current"] as Dictionary<string, object> : res;
            if (current == null) current = res;

            string uid = GetStr(current, "userId", GetStr(current, "accountId", GetStr(current, "uid", "")));
            string name = GetStr(current, "nickname", GetStr(current, "displayName", GetStr(current, "userName", GetStr(current, "name", ""))));
            bool loggedIn = false;
            if (current.ContainsKey("loggedIn") && current["loggedIn"] != null)
                loggedIn = Convert.ToBoolean(current["loggedIn"]);
            else if (current.ContainsKey("isLoggedIn") && current["isLoggedIn"] != null)
                loggedIn = Convert.ToBoolean(current["isLoggedIn"]);
            else if (res.ContainsKey("loggedIn") && res["loggedIn"] != null)
                loggedIn = Convert.ToBoolean(res["loggedIn"]);
            else if (!string.IsNullOrEmpty(uid))
                loggedIn = true;

            info.LoggedIn = loggedIn;
            info.UserId = uid;
            info.DisplayName = name;
            info.StatusMessage = loggedIn ? "已登录" : "当前未登录小米账号";
            return info;
        }

        private async Task<string> TriggerNativeLoginAsync()
        {
            if (!_pipeHost.IsConnected)
            {
                _pipeHost.Start();
                EnsureContinuityConnected(true);
                for (int i = 0; i < 15 && !_pipeHost.IsConnected; i++)
                    await Task.Delay(200);
            }
            var res = await _pipeHost.CallRpcAsync("interconnect.login", new Dictionary<string, object>(), 10000);
            WriteLog("RPC interconnect.login result: " + (res != null ? new JavaScriptSerializer().Serialize(res) : "null"));
            return "已发起原生登录请求，如未弹出登录窗口请点击下方「打开原版小米互联完成扫码登录」。";
        }

        private async Task<string> TriggerNativeLogoutAsync()
        {
            var res = await _pipeHost.CallRpcAsync("interconnect.logout", new Dictionary<string, object>(), 8000);
            WriteLog("RPC interconnect.logout result: " + (res != null ? new JavaScriptSerializer().Serialize(res) : "null"));
            return "已发送退出账号指令。";
        }

        private async Task<List<DeviceInfo>> FetchOnlineDevicesAsync()
        {
            var map = new Dictionary<string, DeviceInfo>(StringComparer.OrdinalIgnoreCase);

            for (int i = 0; i < 15 && !_pipeHost.IsConnected; i++)
                await Task.Delay(200);

            if (!_pipeHost.IsConnected)
                throw new Exception("底层互联引擎尚未就绪，请稍候重试");

            try { await _pipeHost.CallRpcAsync("interconnect.refreshFileTransferDiscovery", new Dictionary<string, object>(), 4000); } catch { }

            string[] methods = { "interconnect.listDevices", "interconnect.listFileTransferDevices" };
            foreach (var m in methods)
            {
                try
                {
                    var res = await _pipeHost.CallRpcAsync(m, new Dictionary<string, object>(), 5000);
                    ParseDevicesIntoMap(res, map);
                }
                catch (Exception ex)
                {
                    WriteLog("RPC " + m + " skipped: " + ex.Message);
                }
            }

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

                if (d.ContainsKey("online")) info.Online = Convert.ToBoolean(d["online"]);
                else info.Online = true;

                if (d.ContainsKey("sameAccount")) info.SameAccount = Convert.ToBoolean(d["sameAccount"]);

                var caps = d.ContainsKey("capabilities") ? d["capabilities"] as Dictionary<string, object> : null;
                if (caps != null && caps.ContainsKey("fileTransfer"))
                    info.CanFileTransfer = Convert.ToBoolean(caps["fileTransfer"]);

                map[id] = info;
            }
        }

        private async void HandleSendToDevice(DeviceInfo dev, List<string> filePaths)
        {
            if (filePaths == null || filePaths.Count == 0) return;
            string firstFile = Path.GetFileName(filePaths[0]);
            WriteLog(string.Format("Sending {0} file(s) to {1}", filePaths.Count, dev.Id));

            try
            {
                var resObj = await _pipeHost.CallRpcAsync("interconnect.sendFileTransfer", new Dictionary<string, object>
                {
                    { "deviceId", dev.Id },
                    { "filePaths", filePaths.ToArray() }
                }, 15000);

                var res = resObj as Dictionary<string, object>;
                bool accepted = res != null && res.ContainsKey("accepted") && Convert.ToBoolean(res["accepted"]);
                string opId = res != null ? GetStr(res, "operationId", "") : "";

                if (accepted && !string.IsNullOrEmpty(opId))
                {
                    _transfers[opId] = new TransferItem
                    {
                        OperationId = opId,
                        Direction = "send",
                        DeviceId = dev.Id,
                        DeviceName = !string.IsNullOrEmpty(dev.Name) ? dev.Name : dev.MarketName,
                        FileName = firstFile,
                        FileCount = filePaths.Count,
                        Status = "pending",
                        Progress = 0.0,
                        LastUpdate = DateTime.UtcNow
                    };
                    RefreshPopupUi();
                }
                else
                {
                    string reason = res != null ? GetStr(res, "reason", "设备忙或拒绝发送") : "未知错误";
                    WriteLog("sendFileTransfer rejected: " + reason);
                    ShowTransientError("发送未启动：" + reason, dev.Name, firstFile);
                }
            }
            catch (Exception ex)
            {
                WriteLog("sendFileTransfer error: " + ex.Message);
                ShowTransientError("发送失败：" + ex.Message, dev.Name, firstFile);
            }
        }

        private void ShowTransientError(string msg, string devName, string fileName)
        {
            string opId = "err-" + Guid.NewGuid().ToString("N").Substring(0, 8);
            _transfers[opId] = new TransferItem
            {
                OperationId = opId,
                Direction = "send",
                DeviceName = devName,
                FileName = fileName + " (" + msg + ")",
                Status = "failed",
                FinishedAt = DateTime.UtcNow,
                LastUpdate = DateTime.UtcNow
            };
            RefreshPopupUi();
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
                RefreshPopupUi();
            }
            catch (Exception ex)
            {
                WriteLog("Cancel transfer error: " + ex.Message);
            }
        }

        private void HandlePipeEvent(string topic, Dictionary<string, object> p)
        {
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
                    item.FileCount = Convert.ToInt32(p["fileCount"]);

                string rfp = GetStr(p, "receiveFilePath", GetStr(p, "receiveDirectory", ""));
                if (!string.IsNullOrEmpty(rfp)) item.DstPath = rfp;

                long cur = p.ContainsKey("currentSize") && p["currentSize"] != null ? Convert.ToInt64(p["currentSize"]) : item.CurrentSize;
                long tot = p.ContainsKey("totalSize") && p["totalSize"] != null ? Convert.ToInt64(p["totalSize"]) : item.TotalSize;
                double prog = p.ContainsKey("progress") && p["progress"] != null ? Convert.ToDouble(p["progress"]) : item.Progress;
                string st = GetStr(p, "status", item.Status);

                var now = DateTime.UtcNow;
                double dt = (now - item.LastSpeedTime).TotalSeconds;
                if (dt >= 0.35 && cur > item.LastSpeedBytes)
                {
                    item.SpeedBps = (cur - item.LastSpeedBytes) / dt;
                    item.LastSpeedBytes = cur;
                    item.LastSpeedTime = now;
                }

                item.CurrentSize = cur;
                item.TotalSize = tot;
                item.Progress = prog;
                item.Status = st;
                item.LastUpdate = now;

                if ((st == "completed" || st == "failed" || st == "cancelled" || st == "rejected") && !item.FinishedAt.HasValue)
                    item.FinishedAt = now;

                RefreshPopupUi();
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
                            string fp = GetStr(d, "filePath", "");
                            if (!string.IsNullOrEmpty(fp)) paths.Add(fp);
                        }
                    }
                    if (paths.Count > 0) _picker.ShowForFiles(paths);
                }
            }
            else if (topic == "interconnect.transferArrived")
            {
                string opId = GetStr(p, "operationId", "");
                string devName = GetStr(p, "deviceName", GetStr(p, "deviceId", "附近设备"));
                string fileName = GetStr(p, "fileName", "文件");
                if (!string.IsNullOrEmpty(opId))
                {
                    var dr = MessageBox.Show(
                        string.Format("「{0}」想要发送文件给你：\n{1}\n\n是否接收？", devName, fileName),
                        "小米互联 · 接收文件确认",
                        MessageBoxButtons.YesNo,
                        MessageBoxIcon.Question);
                    bool accept = (dr == DialogResult.Yes);
                    Task.Run(async () =>
                    {
                        try
                        {
                            await _pipeHost.CallRpcAsync("interconnect.respondToTransfer", new Dictionary<string, object>
                            {
                                { "operationId", opId },
                                { "accept", accept }
                            }, 5000);
                        }
                        catch { }
                    });
                }
            }
        }

        private void OnUiTick()
        {
            if (_wasHyperRunning)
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
                    if ((now - it.FinishedAt.Value).TotalSeconds >= 2.5)
                    {
                        TransferItem dummy;
                        if (_transfers.TryRemove(kv.Key, out dummy)) removedAny = true;
                    }
                }
                else if ((now - it.LastUpdate).TotalSeconds >= 15.0)
                {
                    TransferItem dummy;
                    if (_transfers.TryRemove(kv.Key, out dummy)) removedAny = true;
                }
            }

            if (removedAny) RefreshPopupUi();
        }

        private void RefreshPopupUi()
        {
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
                if (changed) RefreshPopupUi();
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

            if ((m = RxTotalSize.Match(line)).Success) { long sz; if (long.TryParse(m.Groups[1].Value, out sz)) it.TotalSize = sz; it.LastUpdate = DateTime.UtcNow; return true; }
            if ((m = RxFileList.Match(line)).Success) { it.FileName = m.Groups[1].Value.Trim(); it.LastUpdate = DateTime.UtcNow; return true; }
            if ((m = RxDstPath.Match(line)).Success) { it.DstPath = m.Groups[1].Value.Trim(); it.LastUpdate = DateTime.UtcNow; return true; }
            if ((m = RxProgChange.Match(line)).Success)
            {
                long cur, tot;
                if (long.TryParse(m.Groups[2].Value, out cur) && long.TryParse(m.Groups[3].Value, out tot))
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
                if (long.TryParse(m.Groups[2].Value, out cur))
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

        private static string GetStr(Dictionary<string, object> d, string key, string def)
        {
            object v;
            if (d != null && d.TryGetValue(key, out v) && v != null) return Convert.ToString(v);
            return def;
        }
    }
}
