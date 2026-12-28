using System;
using System.Collections.Concurrent;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Forms;

partial class Bridge
{
    private static readonly ConcurrentQueue<int> navigation = new ConcurrentQueue<int>();

    private static void FlushNavigation()
    {
        int code;
        while (navigation.TryDequeue(out code))
        {
            foreach (bool down in new[] { true, false })
            {
                var body = Join(
                    sc == 0 ? new byte[0] : Num(1, sc),
                    down ? Num(2, 1) : new byte[0],
                    code == 0 ? new byte[0] : Num(3, (ulong)code));
                byte[] frame = Join(new byte[] { 9 }, BitConverter.GetBytes(body.Length), body);
                Push(new { type = "official_input", session_id = sid, screen_id = sc, frame = frame });
            }
        }
    }

    private static void StartNavigation()
    {
        if (sc != 0) return;
        var t = new Thread(delegate ()
        {
            try
            {
                Application.EnableVisualStyles();
                using (var bar = new NavBar()) bar.Loop();
            }
            catch (Exception e)
            {
                Log("navigation " + e.GetType().Name);
            }
        });
        t.SetApartmentState(ApartmentState.STA);
        t.IsBackground = true;
        t.Name = "mi-mirror-navbar";
        t.Start();
    }

    private class NavBar : Form
    {
        [StructLayout(LayoutKind.Sequential)]
        private struct BoundsNative { public int L, T, R, B; }

        [StructLayout(LayoutKind.Sequential)]
        private struct MonitorInfoNative
        {
            public uint cbSize;
            public BoundsNative rcMonitor;
            public BoundsNative rcWork;
            public uint dwFlags;
        }

        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr h, out BoundsNative r);

        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr h);

        [DllImport("user32.dll")]
        private static extern bool IsIconic(IntPtr h);

        [DllImport("user32.dll")]
        private static extern uint GetDpiForWindow(IntPtr h);

        [DllImport("user32.dll")]
        private static extern IntPtr WindowFromPoint(Point pt);

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);

        [DllImport("user32.dll")]
        private static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);

        [DllImport("user32.dll")]
        private static extern bool EnumWindows(Callback cb, IntPtr param);

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        private static extern IntPtr MonitorFromRect(ref BoundsNative rc, uint flags);

        [DllImport("user32.dll")]
        private static extern bool GetMonitorInfoW(IntPtr monitor, ref MonitorInfoNative info);

        private delegate bool Callback(IntPtr hwnd, IntPtr param);

        private class OwnerRef : IWin32Window { public IntPtr Handle { get; set; } }

        private const uint MONITOR_DEFAULTTONEAREST = 2;

        private int hover = -1;
        private int pressedIndex = -1;
        private IntPtr owner;
        private int leave;
        private bool transparentTitleSeen;
        private bool? lastTitle;
        private readonly int[] codes = { 2, 0, 1 };

        protected override void WndProc(ref Message m)
        {
            // WM_MOUSEACTIVATE -> MA_NOACTIVATE (keep focus on official mirror window)
            if (m.Msg == 0x21)
            {
                m.Result = new IntPtr(3);
                return;
            }
            base.WndProc(ref m);
        }

        protected override bool ShowWithoutActivation { get { return true; } }

        protected override CreateParams CreateParams
        {
            get
            {
                var cp = base.CreateParams;
                // WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
                cp.ExStyle |= 0x08000080;
                return cp;
            }
        }

        public NavBar()
        {
            Text = "妙享桌面导航";
            FormBorderStyle = FormBorderStyle.None;
            ShowInTaskbar = false;
            StartPosition = FormStartPosition.Manual;
            DoubleBuffered = true;
            AutoScaleMode = AutoScaleMode.None;
            BackColor = Color.FromArgb(248, 248, 248);
            Cursor = Cursors.Hand;
        }

        private bool Belongs(IntPtr hwnd)
        {
            if (hwnd == IntPtr.Zero || child == null) return false;
            uint id;
            GetWindowThreadProcessId(hwnd, out id);
            return id == (uint)child.Id;
        }

        private IntPtr FindMainWindow()
        {
            long best = 0;
            IntPtr match = IntPtr.Zero;
            EnumWindows(delegate (IntPtr hw, IntPtr arg)
            {
                BoundsNative r;
                if (IsWindowVisible(hw) && Belongs(hw) && !IsIconic(hw) && GetWindowRect(hw, out r))
                {
                    long w = r.R - r.L;
                    long h = r.B - r.T;
                    long area = w * h;
                    if (area > best && w >= 155 && h > 140)
                    {
                        best = area;
                        match = hw;
                    }
                }
                return true;
            }, IntPtr.Zero);
            return match;
        }

        private static uint SafeGetDpi(IntPtr hwnd)
        {
            try
            {
                uint dpi = GetDpiForWindow(hwnd);
                return dpi >= 72 ? dpi : 96u;
            }
            catch
            {
                return 96u;
            }
        }

        private static Rectangle GetMonitorWorkAreaPhysical(BoundsNative rect)
        {
            IntPtr mon = MonitorFromRect(ref rect, MONITOR_DEFAULTTONEAREST);
            if (mon != IntPtr.Zero)
            {
                var info = new MonitorInfoNative { cbSize = (uint)Marshal.SizeOf(typeof(MonitorInfoNative)) };
                if (GetMonitorInfoW(mon, ref info))
                {
                    return Rectangle.FromLTRB(
                        info.rcWork.L, info.rcWork.T, info.rcWork.R, info.rcWork.B);
                }
            }
            var fallback = Rectangle.FromLTRB(rect.L, rect.T, rect.R, rect.B);
            return Screen.FromRectangle(fallback).WorkingArea;
        }

        public void Loop()
        {
            // Prefer PerMonitorAwareV2 (-4); fall back to PerMonitorAware (-3) on older Win10 builds.
            try
            {
                if (SetThreadDpiAwarenessContext(new IntPtr(-4)) == IntPtr.Zero)
                    SetThreadDpiAwarenessContext(new IntPtr(-3));
            }
            catch
            {
                // Ignore on legacy systems without SetThreadDpiAwarenessContext.
            }

            using (var timer = new System.Windows.Forms.Timer { Interval = 20 })
            {
                timer.Tick += delegate
                {
                    try { TickBar(); }
                    catch (Exception e)
                    {
                        Log("nav timer " + e.GetType().Name);
                        Application.ExitThread();
                    }
                };
                timer.Start();
                Application.Run();
            }
        }

        private static bool InEdgeZone(Point p, Rectangle r, int h)
        {
            return r.Contains(p) && (
                p.Y < r.Top + 2 * h
                || p.Y >= r.Bottom - h
                || p.X < r.Left + h / 2
                || p.X >= r.Right - h / 2);
        }

        private void TickBar()
        {
            if (child == null || child.HasExited || hostClosed)
            {
                Application.ExitThread();
                return;
            }
            BoundsNative r;
            if (owner == IntPtr.Zero || !IsWindowVisible(owner) || IsIconic(owner) || !Belongs(owner))
            {
                owner = FindMainWindow();
                transparentTitleSeen = false;
                lastTitle = null;
            }
            if (owner == IntPtr.Zero || !GetWindowRect(owner, out r))
            {
                Hide();
                return;
            }
            var rect = Rectangle.FromLTRB(r.L, r.T, r.R, r.B);
            var work = GetMonitorWorkAreaPhysical(r);
            if (rect.Width < 155 || rect.Height < 140 || !work.IntersectsWith(rect))
            {
                Hide();
                return;
            }

            double scale = Math.Max(1.0, SafeGetDpi(owner) / 96.0);
            int h = (int)Math.Round(40.0 * scale);
            int y = rect.Bottom - 1;
            if (y + h > work.Bottom) y = Math.Min(rect.Bottom, work.Bottom) - h - 2;
            var next = new Rectangle(rect.Left, y, rect.Width, h);

            var pt = Cursor.Position;
            var hit = WindowFromPoint(pt);
            bool over = Visible && Handle == hit;
            bool front = Belongs(GetForegroundWindow());
            bool inside = Belongs(hit);

            // Dual-point hit-test probes follow the official top title bar visibility
            // cleanly on both portrait and landscape windows (even when cursor covers one point).
            int bodyProbeY = rect.Top + h + Math.Max(12, h / 2);
            Point probeLeft = new Point(rect.Left + rect.Width / 3, rect.Top + h / 2);
            Point probeRight = new Point(rect.Left + (rect.Width * 2) / 3, rect.Top + h / 2);
            bool canProbe = front
                && work.Contains(probeLeft)
                && work.Contains(probeRight)
                && Belongs(WindowFromPoint(new Point(probeLeft.X, bodyProbeY)));
            bool title = canProbe && (Belongs(WindowFromPoint(probeLeft)) || Belongs(WindowFromPoint(probeRight)));

            if (canProbe)
            {
                if (!title) transparentTitleSeen = true;
                if (lastTitle != title)
                {
                    lastTitle = title;
                    Log(title ? "title hit visible" : "title hit transparent");
                }
            }

            bool edge = InEdgeZone(pt, rect, h) && (inside || front);
            bool near = over || edge || (canProbe && transparentTitleSeen && title);
            if (!near && !Capture)
            {
                int threshold = (transparentTitleSeen && canProbe) ? 2 : 9;
                if (Visible && ++leave >= threshold)
                {
                    Hide();
                    hover = -1;
                    pressedIndex = -1;
                }
                return;
            }

            leave = 0;
            bool boundsChanged = Bounds != next;
            if (boundsChanged) Bounds = next;
            if (!Visible)
            {
                Show(new OwnerRef { Handle = owner });
                if (Bounds != next) Bounds = next;
                Invalidate();
            }
            else if (boundsChanged)
            {
                Invalidate();
            }
        }

        protected override void OnResize(EventArgs e)
        {
            base.OnResize(e);
            if (Height < 8 || Width < Height) return;
            int d = Math.Max(4, Height * 2 / 5);
            using (var path = new GraphicsPath())
            {
                path.AddLine(0, 0, Width, 0);
                path.AddArc(Width - d, Height - d, d, d, 0, 90);
                path.AddArc(0, Height - d, d, d, 90, 90);
                path.CloseFigure();
                var old = Region;
                Region = new Region(path);
                if (old != null) old.Dispose();
            }
        }

        private int IndexAt(Point pt)
        {
            return ClientRectangle.Contains(pt) ? Math.Min(2, (3 * pt.X) / Math.Max(1, Width)) : -1;
        }

        protected override void OnMouseMove(MouseEventArgs e)
        {
            int next = IndexAt(e.Location);
            if (next != hover)
            {
                hover = next;
                Invalidate();
            }
        }

        protected override void OnMouseLeave(EventArgs e)
        {
            if (hover != -1)
            {
                hover = -1;
                Invalidate();
            }
        }

        protected override void OnMouseDown(MouseEventArgs e)
        {
            if (e.Button == MouseButtons.Left)
            {
                pressedIndex = IndexAt(e.Location);
                Capture = true;
                Invalidate();
            }
        }

        protected override void OnMouseUp(MouseEventArgs e)
        {
            int i = IndexAt(e.Location);
            if (e.Button == MouseButtons.Left && i >= 0 && pressedIndex == i)
                navigation.Enqueue(codes[i]);
            pressedIndex = -1;
            Capture = false;
            Invalidate();
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            var g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;
            float s = Height / 40f;
            using (var pen = new Pen(Color.FromArgb(32, 32, 34), 1.35f * s))
            using (var border = new Pen(Color.FromArgb(201, 201, 204), 1))
            using (var bg = new SolidBrush(pressedIndex >= 0
                ? Color.FromArgb(212, 215, 221)
                : Color.FromArgb(231, 232, 235)))
            {
                pen.StartCap = pen.EndCap = LineCap.Round;
                pen.LineJoin = LineJoin.Round;
                for (int i = 0; i < 3; i++)
                {
                    float x = (i + 0.5f) * Width / 3f;
                    float y = Height / 2f;
                    if (hover == i) g.FillRectangle(bg, i * Width / 3f, 0, Width / 3f, Height);
                    if (i == 0)
                        for (int j = -1; j <= 1; j++)
                            g.DrawLine(pen, x - 6 * s, y + j * 4 * s, x + 6 * s, y + j * 4 * s);
                    if (i == 1)
                        g.DrawEllipse(pen, x - 6 * s, y - 6 * s, 12 * s, 12 * s);
                    if (i == 2)
                        g.DrawLines(pen, new[]
                        {
                            new PointF(x + 3 * s, y - 6 * s),
                            new PointF(x - 3 * s, y),
                            new PointF(x + 3 * s, y + 6 * s)
                        });
                }
                g.DrawLine(border, 0, 0, Width, 0);
                int d = Math.Max(4, Height * 2 / 5);
                g.DrawLine(border, 0, 0, 0, Height - d / 2);
                g.DrawLine(border, Width - 1, 0, Width - 1, Height - d / 2);
                g.DrawArc(border, 0, Height - d - 1, d, d, 90, 90);
                g.DrawArc(border, Width - d - 1, Height - d - 1, d, d, 0, 90);
                g.DrawLine(border, d / 2, Height - 1, Width - d / 2, Height - 1);
            }
        }
    }
}
