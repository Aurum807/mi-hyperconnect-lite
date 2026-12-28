using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using J = System.Collections.Generic.Dictionary<string, object>;

partial class Bridge
{
    private const string PipeName = @"\\.\pipe\0CFC131D-4331-42F1-B393-E3FC05DE248F";
    private const string ApiVersion = "mirror-ipc-v1";
    private const string RequiredSignerHint = "北京小米智能科技有限公司";
    private const long MaxLogBytes = 2L * 1024 * 1024;
    private const int MaxIpcLineBytes = 65536;
    private const int MaxPipeMessageBytes = 65536;

    // Win32 named pipe & job object imports
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateNamedPipe(
        string name, uint openMode, uint pipeMode, uint maxInstances,
        uint outBufSize, uint inBufSize, uint defaultTimeout, IntPtr securityAttrs);

    [DllImport("kernel32.dll")]
    private static extern bool ConnectNamedPipe(IntPtr pipe, IntPtr overlapped);

    [DllImport("kernel32.dll")]
    private static extern bool GetNamedPipeClientProcessId(IntPtr pipe, out uint pid);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool ReadFile(IntPtr file, byte[] buffer, int bytesToRead, out int bytesRead, IntPtr overlapped);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool WriteFile(IntPtr file, byte[] buffer, int bytesToWrite, out int bytesWritten, IntPtr overlapped);

    [DllImport("kernel32.dll")]
    private static extern bool CloseHandle(IntPtr handle);

    [DllImport("kernel32.dll")]
    private static extern IntPtr CreateJobObject(IntPtr securityAttrs, string name);

    [DllImport("kernel32.dll")]
    private static extern bool SetInformationJobObject(IntPtr job, int infoClass, byte[] info, int length);

    [DllImport("kernel32.dll")]
    private static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);

    // WinVerifyTrust for offline Authenticode check when signed_override is active
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct WINTRUST_FILE_INFO
    {
        public uint cbStruct;
        public string pcwszFilePath;
        public IntPtr hFile;
        public IntPtr pgKnownSubject;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WINTRUST_DATA
    {
        public uint cbStruct;
        public IntPtr pPolicyCallbackData;
        public IntPtr pSIPClientData;
        public uint dwUIChoice;
        public uint fdwRevocationChecks;
        public uint dwUnionChoice;
        public IntPtr pFile;
        public uint dwStateAction;
        public IntPtr hWVTStateData;
        public IntPtr pwszURLReference;
        public uint dwProvFlags;
        public uint dwUIContext;
        public IntPtr pSignatureSettings;
    }

    [DllImport("wintrust.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int WinVerifyTrust(IntPtr hwnd, [MarshalAs(UnmanagedType.LPStruct)] Guid actionId, ref WINTRUST_DATA data);

    private static readonly Guid WintrustActionGenericVerifyV2 = new Guid("00AAC56B-CD44-11d0-8CC2-00C04FC295EE");

    private static readonly object writeLock = new object();
    private static readonly object logLock = new object();
    private static readonly Encoding utf = new UTF8Encoding(false, true);
    private static readonly JavaScriptSerializer json = new JavaScriptSerializer();

    private static readonly string moduleRoot = AppDomain.CurrentDomain.BaseDirectory;
    private static string runtimeDir;
    private static string logDir;

    private static IntPtr pipeHandle = IntPtr.Zero;
    private static IntPtr jobHandle = IntPtr.Zero;
    private static TcpClient client = new TcpClient();
    private static StreamWriter wr;
    private static StreamReader rd;
    private static Thread readerThread;

    private static ulong sid;
    private static uint sc;
    private static Process child;
    private static volatile bool hostClosed;

    private struct ScreenGeometry
    {
        public ulong SessionId;
        public uint ScreenId;
        public uint Width;
        public uint Height;
        public uint RealWidth;
        public uint RealHeight;
    }

    private static readonly ConcurrentQueue<ScreenGeometry> screenUpdates = new ConcurrentQueue<ScreenGeometry>();

    private static string DefaultDataDir()
    {
        string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        return Path.Combine(local, "aurum807", "mi-hyperconnect-lite", "data");
    }

    private static string ResolveRuntimeDir(string cliOverride)
    {
        if (!string.IsNullOrEmpty(cliOverride))
            return Path.GetFullPath(cliOverride);

        string beside = Path.Combine(moduleRoot, "Xiaomi");
        if (Directory.Exists(beside))
            return beside;

        return Path.Combine(DefaultDataDir(), "modules", "mi-mirror-runtime", "Xiaomi");
    }

    private static string ResolveLogDir(string cliOverride)
    {
        if (!string.IsNullOrEmpty(cliOverride))
            return Path.GetFullPath(cliOverride);
        return Path.Combine(DefaultDataDir(), "logs");
    }

    private static void Log(string msg)
    {
        try
        {
            lock (logLock)
            {
                if (string.IsNullOrEmpty(logDir))
                    logDir = ResolveLogDir(null);
                Directory.CreateDirectory(logDir);
                string logPath = Path.Combine(logDir, "mi-mirror.log");
                string backupPath = Path.Combine(logDir, "mi-mirror.log.1");
                if (File.Exists(logPath) && new FileInfo(logPath).Length >= MaxLogBytes)
                {
                    if (File.Exists(backupPath)) File.Delete(backupPath);
                    File.Move(logPath, backupPath);
                }
                File.AppendAllText(
                    logPath,
                    DateTime.UtcNow.ToString("o") + " " + msg + Environment.NewLine,
                    utf);
            }
        }
        catch
        {
            // Logging must never crash the bridge.
        }
    }

    private static void Check(bool ok, string msg)
    {
        if (!ok) throw new InvalidOperationException(msg);
    }

    private static string Hex(byte[] b)
    {
        return BitConverter.ToString(b).Replace("-", "").ToLowerInvariant();
    }

    private static string Proof(string token, string msg)
    {
        using (var hmac = new HMACSHA256(utf.GetBytes(token)))
            return Hex(hmac.ComputeHash(utf.GetBytes(msg)));
    }

    private static bool ProofsEqual(string a, string b)
    {
        if (a == null || b == null || a.Length != b.Length) return false;
        int diff = 0;
        for (int i = 0; i < a.Length; i++) diff |= a[i] ^ b[i];
        return diff == 0;
    }

    private static void Push(object obj)
    {
        string line = json.Serialize(obj);
        lock (writeLock)
        {
            if (wr == null || hostClosed) return;
            try
            {
                wr.WriteLine(line);
            }
            catch
            {
                hostClosed = true;
            }
        }
    }

    private static J ReadJsonLine()
    {
        var sb = new StringBuilder();
        while (true)
        {
            int c = rd.Read();
            if (c < 0) return null;
            if (c == '\n') break;
            if (c == '\r') continue;
            Check(sb.Length < MaxIpcLineBytes, "oversized RS IPC line");
            sb.Append((char)c);
        }
        if (sb.Length == 0) return new J();
        return json.Deserialize<J>(sb.ToString());
    }

    private static J NextRequired()
    {
        J obj = ReadJsonLine();
        Check(obj != null, "host disconnected during handshake");
        return obj;
    }

    private static bool VerifyAuthenticodeOffline(string filePath)
    {
        IntPtr fileInfoPtr = IntPtr.Zero;
        try
        {
            var fileInfo = new WINTRUST_FILE_INFO
            {
                cbStruct = (uint)Marshal.SizeOf(typeof(WINTRUST_FILE_INFO)),
                pcwszFilePath = filePath,
                hFile = IntPtr.Zero,
                pgKnownSubject = IntPtr.Zero
            };
            fileInfoPtr = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(WINTRUST_FILE_INFO)));
            Marshal.StructureToPtr(fileInfo, fileInfoPtr, false);

            var data = new WINTRUST_DATA
            {
                cbStruct = (uint)Marshal.SizeOf(typeof(WINTRUST_DATA)),
                dwUIChoice = 2, // WTD_UI_NONE
                fdwRevocationChecks = 0, // WTD_REVOKE_NONE
                dwUnionChoice = 1, // WTD_CHOICE_FILE
                pFile = fileInfoPtr,
                dwStateAction = 0, // WTD_STATEACTION_IGNORE
                dwProvFlags = 0x80 // WTD_CACHE_ONLY_URL_RETRIEVAL
            };
            int status = WinVerifyTrust(IntPtr.Zero, WintrustActionGenericVerifyV2, ref data);
            return status == 0;
        }
        catch
        {
            return false;
        }
        finally
        {
            if (fileInfoPtr != IntPtr.Zero)
            {
                Marshal.DestroyStructure(fileInfoPtr, typeof(WINTRUST_FILE_INFO));
                Marshal.FreeHGlobal(fileInfoPtr);
            }
        }
    }

    private static void EnsureNotReparsePoint(string path, bool isDirectory)
    {
        FileAttributes attrs = isDirectory
            ? File.GetAttributes(path)
            : File.GetAttributes(path);
        Check((attrs & FileAttributes.ReparsePoint) == 0, "reparse point rejected: " + Path.GetFileName(path));
    }

    private static void VerifyOfficialRuntime()
    {
        Check(Directory.Exists(runtimeDir), "official runtime directory missing");
        EnsureNotReparsePoint(runtimeDir, true);

        string manifestPath = Path.Combine(moduleRoot, "module-manifest.json");
        Check(File.Exists(manifestPath), "module-manifest.json missing");
        var manifest = json.Deserialize<J>(File.ReadAllText(manifestPath, utf));
        Check(manifest != null && manifest.ContainsKey("official_dependencies"), "invalid module-manifest.json");
        var officialDeps = (J)manifest["official_dependencies"];
        var manifestFiles = (System.Collections.ArrayList)officialDeps["files"];
        Check(manifestFiles != null && manifestFiles.Count > 0, "empty official dependency list");

        // Optional signed_override lock written by mi-mirror-extract --allow-signed-newer
        bool signedOverride = false;
        var expectedHashes = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (J entry in manifestFiles)
        {
            string name = Convert.ToString(entry["name"]);
            string sha = Convert.ToString(entry["sha256"]).ToLowerInvariant();
            Check(!string.IsNullOrEmpty(name) && name.IndexOfAny(new[] { '/', '\\', ':' }) < 0 && !name.Contains(".."),
                "unsafe dependency filename");
            Check(sha.Length == 64, "invalid manifest sha256");
            expectedHashes[name] = sha;
        }

        string lockPath = Path.Combine(runtimeDir, "components.lock.json");
        if (File.Exists(lockPath))
        {
            EnsureNotReparsePoint(lockPath, false);
            var lockObj = json.Deserialize<J>(File.ReadAllText(lockPath, utf));
            if (lockObj != null && lockObj.ContainsKey("signed_override") && Convert.ToBoolean(lockObj["signed_override"]))
            {
                signedOverride = true;
                var lockFiles = (System.Collections.ArrayList)lockObj["files"];
                Check(lockFiles != null && lockFiles.Count == expectedHashes.Count, "incomplete components.lock.json");
                var overrideHashes = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                foreach (J lf in lockFiles)
                {
                    string name = Convert.ToString(lf["name"]);
                    string sha = Convert.ToString(lf["sha256"]).ToLowerInvariant();
                    string signer = lf.ContainsKey("signer") ? Convert.ToString(lf["signer"]) : "";
                    Check(expectedHashes.ContainsKey(name), "unexpected lock file entry");
                    Check(sha.Length == 64, "invalid lock sha256");
                    Check(signer.IndexOf(RequiredSignerHint, StringComparison.OrdinalIgnoreCase) >= 0,
                        "invalid signer in components.lock.json for " + name);
                    overrideHashes[name] = sha;
                }
                expectedHashes = overrideHashes;
            }
        }

        using (var sha256 = SHA256.Create())
        {
            foreach (var kv in expectedHashes)
            {
                string filePath = Path.Combine(runtimeDir, kv.Key);
                Check(File.Exists(filePath), "missing official file: " + kv.Key);
                EnsureNotReparsePoint(filePath, false);
                using (var fs = File.OpenRead(filePath))
                {
                    string actual = Hex(sha256.ComputeHash(fs));
                    Check(actual == kv.Value, "official file hash mismatch: " + kv.Key);
                }
            }
        }

        if (signedOverride)
        {
            Check(VerifyAuthenticodeOffline(Path.Combine(runtimeDir, "MiScreenShare.exe")),
                "MiScreenShare.exe Authenticode verification failed");
            Check(VerifyAuthenticodeOffline(Path.Combine(runtimeDir, "libmirror.dll")),
                "libmirror.dll Authenticode verification failed");
            Log("official runtime verified via signed_override");
        }
    }

    private static void Auth(int port)
    {
        string token = Environment.GetEnvironmentVariable("MI_MIRROR_IPC_TOKEN");
        Environment.SetEnvironmentVariable("MI_MIRROR_IPC_TOKEN", null);
        Check(token != null && token.Length == 64, "missing host token");

        client.Connect(IPAddress.Loopback, port);
        client.ReceiveTimeout = 8000;
        client.SendTimeout = 2500;
        client.NoDelay = true;
        wr = new StreamWriter(client.GetStream(), utf) { AutoFlush = true, NewLine = "\n" };
        rd = new StreamReader(client.GetStream(), utf);

        byte[] nonce = new byte[32];
        using (var rng = RandomNumberGenerator.Create()) rng.GetBytes(nonce);
        string cn = Hex(nonce);
        Push(new { op = "hello_init", role = "mirror", api_version = ApiVersion, client_nonce = cn });

        J challenge = NextRequired();
        string sn = Convert.ToString(challenge["server_nonce"]);
        string sp = Convert.ToString(challenge["server_proof"]);
        Check(sn != null && sn.Length == 64 && sp != null && sp.Length == 64, "bad challenge");
        Check(ProofsEqual(Proof(token, "srv:" + cn + ":" + sn), sp), "wrong host proof");

        Push(new { op = "hello_auth", role = "mirror", client_proof = Proof(token, "cli:" + cn + ":" + sn) });
        J ack = NextRequired();
        Check(ack.ContainsKey("ok") && Convert.ToBoolean(ack["ok"]), "host rejected auth");
    }

    private static void StartHostReader()
    {
        client.ReceiveTimeout = Timeout.Infinite;
        readerThread = new Thread(delegate ()
        {
            try
            {
                while (!hostClosed)
                {
                    J msg = ReadJsonLine();
                    if (msg == null) break;
                    if (!msg.ContainsKey("type")) continue;
                    string kind = Convert.ToString(msg["type"]);
                    if (kind == "disconnected")
                    {
                        Log("host sent disconnected");
                        break;
                    }
                    if (kind == "screen_update")
                    {
                        ulong usid = Convert.ToUInt64(msg["session_id"]);
                        uint uscid = Convert.ToUInt32(msg["screen_id"]);
                        uint uw = Convert.ToUInt32(msg["width"]);
                        uint uh = Convert.ToUInt32(msg["height"]);
                        uint urw = msg.ContainsKey("real_width") ? Convert.ToUInt32(msg["real_width"]) : uw;
                        uint urh = msg.ContainsKey("real_height") ? Convert.ToUInt32(msg["real_height"]) : uh;
                        if (usid == sid && uscid == sc && uw > 0 && uh > 0 && uw <= 8192 && uh <= 8192)
                        {
                            screenUpdates.Enqueue(new ScreenGeometry
                            {
                                SessionId = usid,
                                ScreenId = uscid,
                                Width = uw,
                                Height = uh,
                                RealWidth = urw > 0 && urw <= 8192 ? urw : uw,
                                RealHeight = urh > 0 && urh <= 8192 ? urh : uh
                            });
                        }
                    }
                }
            }
            catch (Exception ex)
            {
                Log("host reader stopped: " + ex.GetType().Name);
            }
            finally
            {
                hostClosed = true;
            }
        });
        readerThread.IsBackground = true;
        readerThread.Name = "mi-mirror-ipc-rx";
        readerThread.Start();
    }

    private static byte[] Join(params byte[][] parts)
    {
        using (var m = new MemoryStream())
        {
            foreach (var b in parts) m.Write(b, 0, b.Length);
            return m.ToArray();
        }
    }

    private static byte[] V(ulong n)
    {
        var b = new List<byte>();
        while (n >= 128)
        {
            b.Add((byte)(128 | (n & 127)));
            n >>= 7;
        }
        b.Add((byte)n);
        return b.ToArray();
    }

    private static byte[] Num(int i, ulong n) { return Join(V((ulong)i * 8), V(n)); }
    private static byte[] Blob(int i, byte[] b) { return Join(V((ulong)i * 8 + 2), V((ulong)b.Length), b); }

    private static ulong ReadV(byte[] b, ref int i)
    {
        ulong n = 0;
        for (int m = 0; m < 64; m += 7)
        {
            byte v = b[i++];
            n |= (ulong)(v & 127) << m;
            if (v < 128) return n;
        }
        throw new InvalidDataException("invalid varint");
    }

    private class Fields
    {
        private readonly Dictionary<int, ulong> nums = new Dictionary<int, ulong>();
        private readonly Dictionary<int, byte[]> blobs = new Dictionary<int, byte[]>();
        public ulong N(int k) { return nums.ContainsKey(k) ? nums[k] : 0; }
        public byte[] B(int k) { return blobs.ContainsKey(k) ? blobs[k] : new byte[0]; }
        public Fields(byte[] b)
        {
            int i = 0;
            while (i < b.Length)
            {
                int t = checked((int)ReadV(b, ref i));
                int k = t >> 3;
                int wire = t & 7;
                if (wire == 0) nums[k] = ReadV(b, ref i);
                else if (wire == 2)
                {
                    int n = checked((int)ReadV(b, ref i));
                    Check(n >= 0 && n <= b.Length - i, "bad field");
                    var a = new byte[n];
                    Buffer.BlockCopy(b, i, a, 0, n);
                    i += n;
                    blobs[k] = a;
                }
                else if (wire == 1) i += 8;
                else if (wire == 5) i += 4;
                else throw new InvalidDataException("unsupported wire type");
            }
        }
    }

    private static void Send(int cmd, byte[] body)
    {
        byte[] data = Join(new byte[4], utf.GetBytes(((char)cmd).ToString()), body);
        var sw = Stopwatch.StartNew();
        while (true)
        {
            int written;
            if (WriteFile(pipeHandle, data, data.Length, out written, IntPtr.Zero) && written == data.Length)
                return;
            int err = Marshal.GetLastWin32Error();
            if ((err == 231 || err == 232) && sw.ElapsedMilliseconds < 50)
            {
                Thread.Sleep(2);
                continue;
            }
            throw new InvalidOperationException("pipe write failed err=" + err);
        }
    }

    private static bool TryReadPipeMessage(byte[] chunkBuf, out byte[] message, out bool broken)
    {
        message = null;
        broken = false;
        int n;
        bool ok = ReadFile(pipeHandle, chunkBuf, chunkBuf.Length, out n, IntPtr.Zero);
        if (ok)
        {
            if (n <= 0) return false;
            message = new byte[n];
            Buffer.BlockCopy(chunkBuf, 0, message, 0, n);
            return true;
        }
        int err = Marshal.GetLastWin32Error();
        if (err == 234) // ERROR_MORE_DATA: assemble full pipe message
        {
            using (var ms = new MemoryStream())
            {
                ms.Write(chunkBuf, 0, n);
                while (err == 234)
                {
                    if (ms.Length >= MaxPipeMessageBytes)
                    {
                        Log("dropped oversized pipe message");
                        return false;
                    }
                    ok = ReadFile(pipeHandle, chunkBuf, chunkBuf.Length, out n, IntPtr.Zero);
                    if (n > 0) ms.Write(chunkBuf, 0, Math.Min(n, (int)(MaxPipeMessageBytes - ms.Length)));
                    if (ok) break;
                    err = Marshal.GetLastWin32Error();
                    if (err == 109 || err == 233) { broken = true; return false; }
                }
                message = ms.ToArray();
                return true;
            }
        }
        if (err == 109 || err == 233) // ERROR_BROKEN_PIPE / ERROR_PIPE_NOT_CONNECTED
        {
            broken = true;
            return false;
        }
        return false;
    }

    private static long inputCount;

    private static void HandleOfficialInput(Fields msg)
    {
        ulong kind = msg.N(1);
        if (kind != 3 && kind != 4 && kind != 9) return;
        byte[] frame = msg.B(2);
        if (frame.Length < 5 || frame.Length > 16384 || frame[0] != kind || BitConverter.ToUInt32(frame, 1) != frame.Length - 5)
            return;
        if (kind == 3)
        {
            var payload = new byte[frame.Length - 5];
            Buffer.BlockCopy(frame, 5, payload, 0, payload.Length);
            var m = new Fields(payload);
            // Drop idle hover pointer motion so clicks/drags are never queued behind noise.
            if (m.N(3) == 5 && m.N(4) == 0) return;
        }
        Push(new { type = "official_input", session_id = sid, screen_id = sc, frame = frame });
        long c = Interlocked.Increment(ref inputCount);
        if (c == 1 || c % 500 == 0) Log("forwarded input count=" + c);
    }

    private static void Run(int port)
    {
        Auth(port);
        J s = NextRequired();
        J e = NextRequired();
        Check(Convert.ToString(s["type"]) == "screen_update" && Convert.ToString(e["type"]) == "media_endpoint",
            "bad session bootstrap");
        sid = Convert.ToUInt64(s["session_id"]);
        sc = Convert.ToUInt32(s["screen_id"]);
        Check(sid == Convert.ToUInt64(e["session_id"]) && sc == Convert.ToUInt32(e["screen_id"]),
            "stale session bootstrap");

        var ip = IPAddress.Parse(Convert.ToString(e["host"]));
        uint mediaPort = Convert.ToUInt16(e["port"]);
        uint w = Convert.ToUInt32(s["width"]);
        uint h = Convert.ToUInt32(s["height"]);
        Check(ip.AddressFamily == AddressFamily.InterNetwork && mediaPort > 0 && w > 0 && h > 0 && w <= 8192 && h <= 8192,
            "bad media endpoint");

        Log("authenticated screen=" + sc + " port=" + mediaPort + " size=" + w + "x" + h);

        // Now that handshake completed, keep reading HostEvents on a background thread (BUG-B1 fix).
        StartHostReader();

        Check(Process.GetProcessesByName("MiScreenShare").Length == 0
            && Process.GetProcessesByName("MiPcContinuity").Length == 0,
            "official session busy");

        VerifyOfficialRuntime();

        // PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE = 0x80003
        // PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_NOWAIT? Keep 15 = MESSAGE|NOWAIT
        pipeHandle = CreateNamedPipe(PipeName, 0x80003, 15, 1, 65536, 65536, 0, IntPtr.Zero);
        Check(pipeHandle != new IntPtr(-1), "pipe busy");

        jobHandle = CreateJobObject(IntPtr.Zero, null);
        var lim = new byte[144];
        lim[17] = 32; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE (0x2000)
        Check(jobHandle != IntPtr.Zero && SetInformationJobObject(jobHandle, 9, lim, lim.Length), "job setup");

        var psi = new ProcessStartInfo(
            Path.Combine(runtimeDir, "MiScreenShare.exe"),
            "--prepare_screen=1 --is_lyra=1")
        {
            UseShellExecute = false,
            WorkingDirectory = runtimeDir
        };
        child = Process.Start(psi);
        Check(child != null && AssignProcessToJobObject(jobHandle, child.Handle), "job assignment");

        var clock = Stopwatch.StartNew();
        uint clientPid;
        while (true)
        {
            if (hostClosed) return;
            ConnectNamedPipe(pipeHandle, IntPtr.Zero);
            if (GetNamedPipeClientProcessId(pipeHandle, out clientPid)) break;
            Check(!child.HasExited && clock.ElapsedMilliseconds < 9000, "no official client connected");
            Thread.Sleep(15);
        }
        Check(clientPid == (uint)child.Id, "unexpected pipe client");
        Log("official client verified");

        var chunkBuf = new byte[65536];
        bool ready = false, registered = false, started = false;
        int skipped = 0;
        var lastActivity = Stopwatch.StartNew();

        while (!child.HasExited && !hostClosed)
        {
            if (started)
            {
                FlushNavigation();
                ScreenGeometry upd;
                while (screenUpdates.TryDequeue(out upd))
                {
                    var updScreen = Join(
                        Num(1, upd.SessionId),
                        Num(2, upd.ScreenId),
                        Num(5, mediaPort),
                        Num(6, upd.Width),
                        Num(7, upd.Height),
                        Num(23, upd.RealWidth),
                        Num(24, upd.RealHeight));
                    Send(1023, Join(Num(1, 5), Blob(2, updScreen)));
                    Log("pushed screen geometry update " + upd.Width + "x" + upd.Height);
                }
            }

            Check(started || clock.ElapsedMilliseconds < 12000, "no ready message from official client");

            byte[] msg;
            bool broken;
            if (!TryReadPipeMessage(chunkBuf, out msg, out broken))
            {
                if (broken) break;
                Thread.Sleep(lastActivity.ElapsedMilliseconds < 100 ? 1 : 3);
                continue;
            }
            lastActivity.Restart();

            if (msg.Length < 6) continue;
            if (msg[0] == 1)
            {
                registered = utf.GetString(msg, 4, msg.Length - 4) == "miscreenshare_pipe_group_miscreenshare";
                continue;
            }
            if (msg[0] != 0 || msg[1] != 0 || msg[2] != 0 || msg[3] != 0 || msg[4] < 192 || msg[4] >= 224)
                continue;

            int cmd = ((msg[4] & 31) << 6) | (msg[5] & 63);
            var data = new byte[msg.Length - 6];
            Buffer.BlockCopy(msg, 6, data, 0, data.Length);

            if (cmd == 1022 && registered)
                ready = utf.GetString(new Fields(data).B(1)) == "miscreenshare";

            try
            {
                if (ready && !started && cmd == 1033)
                {
                    Send(1029, Join(Num(1, 9), Blob(3, utf.GetBytes(ip.ToString()))));
                    var screen = Join(
                        Num(1, sid),
                        Num(2, sc),
                        Num(5, mediaPort),
                        Num(6, w),
                        Num(7, h),
                        Num(23, w),
                        Num(24, h));
                    Send(1023, Join(Num(1, 5), Blob(2, screen)));
                    started = true;
                    StartNavigation();
                    Log("sent DO_SET_IP + ScreenUpdate");
                }
                else if (started && cmd == 1023)
                {
                    HandleOfficialInput(new Fields(data));
                }
                else if (started && cmd == 1037)
                {
                    var evt = utf.GetString(new Fields(data).B(2));
                    if (evt == "mirror_connect_success") Log("official mirror_connect_success");
                }
            }
            catch (Exception ex)
            {
                if (!started || !(ex is InvalidDataException || ex is IndexOutOfRangeException
                    || ex is OverflowException || ex is DecoderFallbackException
                    || (ex is InvalidOperationException && ex.Message == "bad field")))
                {
                    throw;
                }
                if (++skipped <= 4) Log("ignored unsupported event cmd=" + cmd + " size=" + msg.Length);
            }
        }

        if (!hostClosed)
            Push(new { type = "close_screen", session_id = sid, screen_id = sc });
    }

    private static int Main(string[] args)
    {
        int port = 0;
        string cliRuntime = null;
        string cliLog = null;

        for (int i = 0; i < args.Length; i++)
        {
            if (args[i] == "--ipc-port" && i + 1 < args.Length)
            {
                int.TryParse(args[++i], out port);
            }
            else if (args[i] == "--runtime-dir" && i + 1 < args.Length)
            {
                cliRuntime = args[++i];
            }
            else if (args[i] == "--log-dir" && i + 1 < args.Length)
            {
                cliLog = args[++i];
            }
        }

        logDir = ResolveLogDir(cliLog);
        runtimeDir = ResolveRuntimeDir(cliRuntime);

        try
        {
            Check(port > 0 && port <= 65535, "start through RS host (--ipc-port required)");
            Run(port);
            return 0;
        }
        catch (Exception e)
        {
            Log(e.GetType().Name + " " + (e is InvalidOperationException ? e.Message : ""));
            return 1;
        }
        finally
        {
            hostClosed = true;
            try { if (pipeHandle != IntPtr.Zero && pipeHandle != new IntPtr(-1)) CloseHandle(pipeHandle); } catch { }
            try
            {
                if (child != null && !child.HasExited)
                {
                    child.CloseMainWindow();
                    if (!child.WaitForExit(750)) child.Kill();
                }
            }
            catch { }
            try { if (jobHandle != IntPtr.Zero) CloseHandle(jobHandle); } catch { }
            try { client.Close(); } catch { }
        }
    }
}
