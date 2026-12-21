using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Drawing;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.ComponentModel;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32.SafeHandles;

// Keep the encoder tied to the tray process even on an unexpected exit.
static class EncoderJob {
    [StructLayout(LayoutKind.Sequential)]
    struct BasicLimits {
        public long ProcessTime, JobTime;
        public uint Flags;
        public UIntPtr MinWorkingSet, MaxWorkingSet;
        public uint ProcessLimit;
        public UIntPtr Affinity;
        public uint Priority, Scheduling;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct ExtendedLimits {
        public BasicLimits Basic;
        public ulong Reads, Writes, Other, ReadBytes, WrittenBytes, OtherBytes;
        public UIntPtr ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
    }
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern SafeFileHandle CreateJobObject(IntPtr attributes, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetInformationJobObject(SafeFileHandle job, int kind, ref ExtendedLimits info, int size);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool AssignProcessToJobObject(SafeFileHandle job, IntPtr process);
    static readonly SafeFileHandle job = CreateJobObject(IntPtr.Zero, null);
    static EncoderJob() {
        var limits = new ExtendedLimits();
        limits.Basic.Flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if (job.IsInvalid || !SetInformationJobObject(job, 9, ref limits, Marshal.SizeOf(limits))) {
            ClientLog.Write("Cannot create encoder cleanup job: " + Marshal.GetLastWin32Error());
            job.Dispose();
        }
    }
    public static void Attach(Process encoder) {
        if (!job.IsClosed && !AssignProcessToJobObject(job, encoder.Handle))
            ClientLog.Write("Cannot attach encoder to cleanup job: " + Marshal.GetLastWin32Error());
    }
}

static class ClientLog {
    static readonly object gate = new object();
    static readonly string directory = Environment.GetEnvironmentVariable("TINY_REMOTE_LOG_DIR") ??
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "TinyRemote", "logs");
    public static readonly string FileName = Path.Combine(directory, "client.log");

    public static void Write(string message) {
        lock (gate) {
            try {
                Directory.CreateDirectory(directory);
                if (File.Exists(FileName) && new FileInfo(FileName).Length >= 1024 * 1024) {
                    File.Delete(FileName + ".1");
                    File.Move(FileName, FileName + ".1");
                }
                message = message.Replace('\r', ' ').Replace('\n', ' ');
                File.AppendAllText(FileName, DateTime.UtcNow.ToString("o") + " " +
                    message.Substring(0, Math.Min(1024, message.Length)) + Environment.NewLine);
            } catch (IOException) {} catch (UnauthorizedAccessException) {} catch (ArgumentException) {}
        }
    }
}

class NetworkClient : ApplicationContext {
    [DllImport("user32.dll")] static extern bool SetProcessDPIAware();
    readonly List<MainConnection> connections = new List<MainConnection>();
    readonly SharedDesktop desktop = new SharedDesktop();
    readonly NotifyIcon tray;
    readonly ContextMenuStrip menu = new ContextMenuStrip();
    readonly ToolStripMenuItem status = new ToolStripMenuItem();
    readonly System.Windows.Forms.Timer timer = new System.Windows.Forms.Timer { Interval = 500 };

    NetworkClient(List<string> hosts, int port) {
        status.Enabled = false;
        menu.Items.Add(status);
        menu.Items.Add("로그 열기", null, delegate {
            try { Process.Start("notepad.exe", "\"" + ClientLog.FileName + "\""); }
            catch (Win32Exception e) { MessageBox.Show(e.Message, "Tiny Remote"); }
        });
        menu.Items.Add("공유 종료", null, delegate { ExitThread(); });
        tray = new NotifyIcon { Icon = SystemIcons.Application, ContextMenuStrip = menu, Visible = true };
        foreach (string host in hosts) connections.Add(new MainConnection(host, port, desktop));
        timer.Tick += delegate { UpdateStatus(); };
        UpdateStatus();
        timer.Start();
    }

    void UpdateStatus() {
        string active = desktop.ActiveHost;
        int online = connections.FindAll(c => c.Online).Count;
        status.Text = active != null ? active + " · 화면·입력 공유 중" :
            online > 0 ? String.Format("뷰어 선택 대기 · 메인 PC {0}/{1} 연결", online, connections.Count) :
            "메인 PC 연결 대기 · 자세한 내용은 로그 확인";
        string label = "Tiny Remote · " + status.Text;
        tray.Text = label.Substring(0, Math.Min(63, label.Length));
    }

    protected override void ExitThreadCore() {
        timer.Stop();
        foreach (var connection in connections) connection.Stop();
        foreach (var connection in connections) connection.Join();
        tray.Visible = false;
        tray.Dispose();
        menu.Dispose();
        timer.Dispose();
        ClientLog.Write("Client stopped");
        base.ExitThreadCore();
    }

    internal static List<string> ParseHosts(IEnumerable<string> lines) {
        var hosts = new List<string>();
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (string line in lines) {
            string host = line.Trim();
            if (host.Length == 0) continue;
            if (Uri.CheckHostName(host) == UriHostNameType.Unknown)
                throw new InvalidDataException("main-pc.txt 주소를 확인하세요. " + host);
            if (seen.Add(host)) hosts.Add(host);
        }
        if (hosts.Count == 0)
            throw new InvalidDataException("main-pc.txt에 메인 PC 주소를 한 줄에 하나씩 입력하세요.");
        return hosts;
    }

    internal static int ParsePort(string value) {
        int port;
        if (!int.TryParse(value, out port) || port < 1 || port > 65535)
            throw new InvalidDataException("포트는 1~65535 사이의 숫자여야 합니다.");
        return port;
    }

    [STAThread]
    static void Main(string[] args) {
        bool first;
        using (var instance = new Mutex(false, @"Local\TinyRemote.NetworkClient", out first)) {
            if (!first) return;
            SetProcessDPIAware();
            Application.EnableVisualStyles();
            string settings = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "main-pc.txt");
            List<string> hosts;
            int port;
            try {
                if (args.Length > 2) throw new InvalidDataException("TinyRemoteClient.exe [host [port]]");
                hosts = ParseHosts(args.Length > 0 ? new[] { args[0] } :
                    File.Exists(settings) ? File.ReadAllLines(settings) : new[] { "10.0.2.2" });
                port = args.Length > 1 ? ParsePort(args[1]) : 7010;
            } catch (Exception e) {
                ClientLog.Write("Configuration: " + e.Message);
                MessageBox.Show(e.Message, "Tiny Remote"); return;
            }
            ClientLog.Write("Client started, main PC count: " + hosts.Count);
            Application.Run(new NetworkClient(hosts, port));
        }
    }
}

struct ControlPacket {
    public byte Type, Flags;
    public ushort X, Y;
    public short Wheel;

    public const int Length = 8;
    public static ControlPacket Parse(byte[] data) {
        if (data.Length != Length) throw new InvalidDataException("Invalid control packet size");
        var p = new ControlPacket {
            Type = data[0], Flags = data[1],
            X = BitConverter.ToUInt16(data, 2), Y = BitConverter.ToUInt16(data, 4),
            Wheel = BitConverter.ToInt16(data, 6)
        };
        if (p.Type == 6) {
            if (p.Flags > 2 || p.X > TransferChannel.Chunk || (p.Flags != 0 && p.X != 0))
                throw new InvalidDataException("Invalid transfer frame");
            return p;
        }
        if (p.Type > 5 || p.Flags > (p.Type == 1 ? 7 : p.Type == 2 ? 1 : 0) ||
            (p.Type != 1 && p.Wheel != 0) || (p.Type == 2 && p.Y != 0) ||
            ((p.Type == 0 || p.Type == 3 || p.Type == 4) && (p.X != 0 || p.Y != 0)))
            throw new InvalidDataException("Invalid control packet");
        return p;
    }

    public string StreamPath {
        get { return String.Format("screen/{0}.{1}.{2}.{3}", X & 255, X >> 8, Y & 255, Y >> 8); }
    }
}

class MainConnection {
    const int PacketTimeout = 5000;
    public readonly string Host;
    public volatile bool Online;
    readonly int port;
    readonly SharedDesktop desktop;
    readonly ManualResetEvent stop = new ManualResetEvent(false);
    readonly Thread worker;
    readonly object gate = new object();
    TcpClient current;

    public MainConnection(string host, int port, SharedDesktop desktop) {
        Host = host;
        this.port = port;
        this.desktop = desktop;
        worker = new Thread(Run) { IsBackground = true };
        worker.Start();
    }

    public void Stop() {
        lock (gate) {
            stop.Set();
            // Close() alone may leave a synchronous Read waiting for its timeout.
            var socket = current == null ? null : current.Client;
            if (socket != null) {
                try { socket.Shutdown(SocketShutdown.Both); }
                catch (SocketException) {} catch (ObjectDisposedException) {}
            }
        }
    }
    public void Join() { worker.Join(); stop.Dispose(); }

    void Run() {
        int delay = 1;
        while (!stop.WaitOne(0)) {
            using (var peer = new TcpClient(Uri.CheckHostName(Host) == UriHostNameType.IPv6 ?
                AddressFamily.InterNetworkV6 : AddressFamily.InterNetwork)) {
                lock (gate) {
                    if (stop.WaitOne(0)) return;
                    current = peer;
                }
                try {
                    var pending = peer.BeginConnect(Host, port, null, null);
                    using (var wait = pending.AsyncWaitHandle) {
                        int index = WaitHandle.WaitAny(new WaitHandle[] { stop, wait }, 1500);
                        if (index == 0) return;
                        if (index == WaitHandle.WaitTimeout) throw new IOException("연결 시간 초과");
                        peer.EndConnect(pending);
                    }
                    peer.NoDelay = true;
                    peer.ReceiveTimeout = PacketTimeout;
                    peer.SendTimeout = 2000;
                    Online = true;
                    ClientLog.Write(Host + " connected");
                    var connected = Stopwatch.StartNew();
                    try { Receive(peer); }
                    finally { if (connected.ElapsedMilliseconds >= 5000) delay = 1; }
                } catch (InvalidDataException e) { LogFailure(e, delay); }
                  catch (IOException e) { LogFailure(e, delay); }
                  catch (Win32Exception e) { LogFailure(e, delay); }
                  catch (InvalidOperationException e) { LogFailure(e, delay); }
                finally {
                    Online = false;
                    desktop.Release(this);
                    lock (gate) current = null;
                }
            }
            if (stop.WaitOne(delay * 1000)) return;
            delay = Math.Min(delay * 2, 30);
        }
    }

    void LogFailure(Exception e, int delay) {
        if (!stop.WaitOne(0))
            ClientLog.Write(Host + ":" + port + " " + e.GetType().Name + " " + e.Message +
                " (retry in " + delay + "s)");
    }

    TransferChannel transfer;
    void Receive(TcpClient peer) {
        try { ReceiveLoop(peer); }
        finally {
            if (transfer != null) transfer.Stop();
            transfer = null;
        }
    }

    void Transfer(NetworkStream stream, ControlPacket packet) {
        uint id = (uint)packet.Y | ((uint)(ushort)packet.Wheel << 16);
        if (packet.Flags == 0) {
            var payload = new byte[packet.X];
            int pos = 0;
            var clock = Stopwatch.StartNew();
            while (pos < payload.Length) {
                int n = stream.Read(payload,pos,payload.Length-pos);
                if (n == 0 || clock.ElapsedMilliseconds > PacketTimeout) throw new IOException("Transfer frame incomplete");
                pos += n;
            }
            if (transfer != null && transfer.Id == id) transfer.Push(payload);
            return;
        }
        if (transfer != null && !transfer.Closed) throw new InvalidDataException("Transfer already active");
        desktop.ReleaseInput();
        var channel = new TransferChannel(id, delegate(byte[] payload) {
            var frame = new byte[8+payload.Length];
            frame[0] = 6;
            BitConverter.GetBytes((ushort)payload.Length).CopyTo(frame,2);
            BitConverter.GetBytes(id).CopyTo(frame,4);
            payload.CopyTo(frame,8);
            lock (stream) stream.Write(frame,0,frame.Length);
        });
        transfer = channel;
        var ui = new Thread(new ThreadStart(delegate {
            try { TransferWindow.Run(channel,packet.Flags == 2,true,Host,new string[0]); }
            catch (Exception e) { channel.Stop(); ClientLog.Write("Transfer " + e.GetType().Name); }
        }));
        ui.IsBackground = true;
        ui.SetApartmentState(ApartmentState.STA);
        ui.Start();
    }

    void ReceiveLoop(TcpClient peer) {
        string path = null;
        int reported = -1;
        var stream = peer.GetStream();
        var data = new byte[ControlPacket.Length];
        var deadline = Stopwatch.StartNew();
        while (!stop.WaitOne(0)) {
            // Bound the whole packet, including a stalled partial read.
            int offset = 0;
            deadline.Restart();
            while (offset < data.Length) {
                if (stop.WaitOne(0)) return;
                if (deadline.ElapsedMilliseconds >= PacketTimeout)
                    throw new IOException("Control packet timed out");
                if (!peer.Client.Poll(100000, SelectMode.SelectRead)) continue;
                int n = stream.Read(data, offset, data.Length - offset);
                if (n == 0) throw new EndOfStreamException("Control connection closed");
                offset += n;
            }
            var packet = ControlPacket.Parse(data);
            if (stop.WaitOne(0)) return;
            if (packet.Type == 4) continue;
            if (packet.Type == 5) {
                if (reported != -1) throw new InvalidDataException("Unexpected stream selection");
                path = packet.StreamPath;
            }
            if (packet.Type == 0 || packet.Type == 5) {
                int state = desktop.Claim(this, path ?? "screen") ? 1 : 2;
                if (reported != state) {
                    if (state != 1 && transfer != null) transfer.Stop();
                    lock (stream) stream.WriteByte((byte)state);
                    ClientLog.Write(Host + (state == 1 ? " sharing" : " waiting for other main PC"));
                }
                reported = state;
            } else if (reported == 1) {
                if (packet.Type == 6) Transfer(stream,packet);
                else if (transfer == null || transfer.Closed) desktop.Input(packet);
            }
        }
    }
}

class SharedDesktop {
    readonly object gate = new object();
    readonly Func<string, string, Size, Process> startEncoder;
    MainConnection owner;
    Process encoder;
    Size captureSize;
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int index);
    public SharedDesktop() : this(StartEncoder) {}
    internal SharedDesktop(Func<string, string, Size, Process> start) { startEncoder = start; }
    public string ActiveHost { get { lock (gate) return owner == null ? null : owner.Host; } }

    public bool Claim(MainConnection connection, string path) {
        lock (gate) {
            if (owner == connection) {
                if (encoder.HasExited) throw new IOException("FFmpeg exited: " + encoder.ExitCode);
                if (captureSize != PrimarySize()) throw new IOException("Primary resolution changed");
                return true;
            }
            if (owner != null) return false;
            captureSize = PrimarySize();
            encoder = startEncoder(connection.Host, path, captureSize);
            owner = connection;
            return true;
        }
    }

    public void Release(MainConnection connection) {
        lock (gate) {
            if (owner != connection) return;
            ReleaseInput();
            StopEncoder(encoder);
            encoder = null;
            owner = null;
            ClientLog.Write(connection.Host + " sharing stopped");
        }
    }

    static void StopEncoder(Process process) {
        try {
            if (!process.HasExited) process.Kill();
            if (!process.WaitForExit(2000)) ClientLog.Write("FFmpeg shutdown timed out");
        } catch (InvalidOperationException e) { ClientLog.Write("FFmpeg shutdown: " + e.Message); }
          catch (Win32Exception e) { ClientLog.Write("FFmpeg shutdown: " + e.Message); }
        finally { process.Dispose(); }
    }

    static Size PrimarySize() {
        // Match mouse_event's absolute coordinates, which refer to the primary display.
        return new Size(GetSystemMetrics(0), GetSystemMetrics(1));
    }

    internal static string EncoderArgs(string host, string path, Size size) {
        if (size.Width < 2 || size.Height < 2) throw new IOException("Primary display unavailable");
        string destination = new UriBuilder("rtsp", host, 8554, path).Uri.AbsoluteUri;
        return "-nostdin -loglevel error -f gdigrab -framerate 25 -offset_x 0 -offset_y 0 " +
            "-video_size " + size.Width + "x" + size.Height + " -i desktop -an " +
            "-vf scale=trunc(iw/2)*2:trunc(ih/2)*2 -c:v libx264 -preset ultrafast " +
            "-tune zerolatency -pix_fmt yuv420p -g 25 -bf 0 -b:v 2M -maxrate 3M " +
            "-bufsize 512k -f rtsp -rtsp_transport tcp " + destination;
    }

    static Process StartEncoder(string host, string path, Size size) {
        string exe = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "ffmpeg.exe");
        if (!File.Exists(exe)) exe = "ffmpeg.exe";
        return RunEncoder(exe, EncoderArgs(host, path, size));
    }

    internal static Process RunEncoder(string exe, string arguments) {
        var process = Process.Start(new ProcessStartInfo(exe, arguments) {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardError = true });
        try {
            EncoderJob.Attach(process);
            process.ErrorDataReceived += delegate(object sender, DataReceivedEventArgs e) {
                if (!String.IsNullOrWhiteSpace(e.Data)) ClientLog.Write("FFmpeg: " + e.Data);
            };
            process.BeginErrorReadLine();
            return process;
        } catch {
            StopEncoder(process);
            throw;
        }
    }
    readonly HashSet<ushort> held = new HashSet<ushort>();
    byte buttons;
    [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, uint x, uint y, int data, UIntPtr extra);
    [DllImport("user32.dll")] static extern uint MapVirtualKey(uint scan, uint mode);

    void Key(ushort scan, bool down) {
        uint ext = (uint)(scan >> 8);
        if ((ext != 0 && ext != 0xe0) || (scan & 255) == 0 || (scan & 255) >= 128)
            return; // Ignore unsupported keys without dropping the active session.
        if (down) held.Add(scan);
        else if (!held.Remove(scan)) return;
        keybd_event((byte)MapVirtualKey(scan, 3), (byte)scan,
                    (ext != 0 ? 1u : 0u) | (down ? 0u : 2u), UIntPtr.Zero);
    }
    void Buttons(byte next) {
        uint flags = 0;
        if (((buttons ^ next) & 1) != 0) flags |= (next & 1) != 0 ? 2u : 4u;
        if (((buttons ^ next) & 2) != 0) flags |= (next & 2) != 0 ? 8u : 16u;
        if (((buttons ^ next) & 4) != 0) flags |= (next & 4) != 0 ? 32u : 64u;
        if (flags != 0) mouse_event(flags, 0, 0, 0, UIntPtr.Zero);
        buttons = next;
    }
    public void ReleaseInput() {
        foreach (ushort scan in new List<ushort>(held)) Key(scan, false);
        Buttons(0);
    }
    public virtual void Input(ControlPacket packet) {
        switch (packet.Type) {
            case 1:
                mouse_event(0x8001, packet.X, packet.Y, 0, UIntPtr.Zero);
                Buttons(packet.Flags);
                if (packet.Wheel != 0) mouse_event(0x0800, 0, 0, packet.Wheel, UIntPtr.Zero);
                break;
            case 2:
                Key(packet.X, packet.Flags == 1); break;
            case 3: ReleaseInput(); break;
            default: throw new InvalidDataException();
        }
    }
}
