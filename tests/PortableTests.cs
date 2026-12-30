using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;

// The only publisher is FFmpeg's synthetic testsrc2. No real desktop or input.
static class PortableTests {
    static readonly string Root = AppDomain.CurrentDomain.BaseDirectory;
    static readonly string Server = Path.Combine(Root, "server");
    static readonly string Logs = Path.Combine(Root, "logs-" + Guid.NewGuid().ToString("N"));
    static readonly List<Process> viewers = new List<Process>();
    static readonly List<Process> patterns = new List<Process>();
    static readonly List<TcpClient> clients = new List<TcpClient>();
    const string Direct = "viewer.log", First = "viewer-127.0.0.1.log", Second = "viewer-127.0.0.2.log";

    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd, StringBuilder title, int capacity);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr SendMessage(IntPtr hwnd, uint msg, IntPtr w, string l);
    [DllImport("user32.dll")] static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);
    [StructLayout(LayoutKind.Sequential)]
    struct IoCounters { public ulong Reads, Writes, Other, ReadBytes, WrittenBytes, OtherBytes; }
    [DllImport("kernel32.dll")] static extern bool GetProcessIoCounters(IntPtr process, out IoCounters counters);

    static void Measure(Process viewer, int width, int height) {
        IoCounters before, after;
        Check(GetProcessIoCounters(viewer.Handle, out before), "Cannot measure initial I/O");
        var watch = Stopwatch.StartNew();
        Thread.Sleep(3000);
        Check(GetProcessIoCounters(viewer.Handle, out after), "Cannot measure final I/O");
        double rate = (after.ReadBytes - before.ReadBytes) / watch.Elapsed.TotalSeconds;
        Console.WriteLine("Viewer reads at {0}x{1}: {2:F1} MB/s", width, height, rate / 1000000);
        double fps = rate / (width * height * 3);
        Check(fps > 15 && fps < 33 && Title(viewer).Contains("영상 연결"), "Stalled or duplicated frames");
    }
    static IntPtr Find(Process viewer) {
        IntPtr hwnd = IntPtr.Zero;
        int owner;
        while ((hwnd = FindWindowEx(IntPtr.Zero, hwnd, "TinyRemoteRustViewer", null)) != IntPtr.Zero) {
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner == viewer.Id) break;
        }
        return hwnd;
    }
    static string Title(Process viewer) {
        var title = new StringBuilder(512);
        GetWindowText(Find(viewer), title, title.Capacity);
        return title.ToString();
    }
    static void PressCtrlShiftC(IntPtr hwnd) {
        keybd_event(0x11, 0, 0, UIntPtr.Zero);
        keybd_event(0x10, 0, 0, UIntPtr.Zero);
        try {
            Check(PostMessage(hwnd, 0x100, new IntPtr(0x43), new IntPtr(0x2E << 16)), "PostMessage failed");
            Thread.Sleep(300);
        } finally {
            keybd_event(0x10, 0, 2, UIntPtr.Zero);
            keybd_event(0x11, 0, 2, UIntPtr.Zero);
        }
    }
    static void Wait(string label, Func<bool> condition) {
        var watch = Stopwatch.StartNew();
        while (!condition()) {
            if (watch.ElapsedMilliseconds >= 12000) throw new Exception("Timed out: " + label);
            Thread.Sleep(75);
        }
        Console.WriteLine("PASS {0} ({1} ms)", label, watch.ElapsedMilliseconds);
    }
    static void Check(bool condition, string message) {
        if (!condition) throw new Exception(message);
    }
    static bool Listening(int port) {
        foreach (var address in IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpListeners())
            if (address.Port == port && (address.Address.Equals(IPAddress.Loopback) ||
                address.Address.Equals(IPAddress.Any) || address.Address.Equals(IPAddress.IPv6Any))) return true;
        return false;
    }
    static string Log(string file) {
        string path = Path.Combine(Logs, file);
        if (!File.Exists(path)) return "";
        using (var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
        using (var reader = new StreamReader(stream)) return reader.ReadToEnd();
    }
    static Process OpenViewer(string options) {
        var start = new ProcessStartInfo(Path.Combine(Server, "tr_viewer.exe"), options) {
            WorkingDirectory = Server, UseShellExecute = false, WindowStyle = ProcessWindowStyle.Hidden
        };
        start.EnvironmentVariables["TINY_REMOTE_LOG_DIR"] = Logs;
        start.EnvironmentVariables["TINY_REMOTE_SETTINGS_DIR"] = Path.Combine(Logs, "panels");
        var p = Process.Start(start);
        viewers.Add(p);
        Wait("viewer window", () => Title(p).StartsWith("Tiny Remote"));
        return p;
    }
    static void Close(Process p) {
        if (p.HasExited) return;
        var hwnd = Find(p);
        if (hwnd != IntPtr.Zero) PostMessage(hwnd, 0x10, IntPtr.Zero, IntPtr.Zero);
        if (!p.WaitForExit(5000)) {
            p.Kill();
            throw new Exception("Viewer did not exit");
        }
        Check(p.ExitCode == 0, "Viewer exited with an error");
    }
    static NetworkStream Connect(string ip) {
        var c = new TcpClient(new IPEndPoint(IPAddress.Parse(ip), 0));
        clients.Add(c);
        c.ReceiveTimeout = 5500;
        c.Connect(IPAddress.Loopback, 7010);
        return c.GetStream();
    }
    static string Packet(NetworkStream stream) {
        var data = new byte[8];
        for (int offset = 0; offset < data.Length; ) {
            int n = stream.Read(data, offset, data.Length - offset);
            if (n == 0) throw new EndOfStreamException();
            offset += n;
        }
        return BitConverter.ToString(data);
    }
    static Process Pattern(string path) {
        string args = "-nostdin -hide_banner -loglevel error -re -f lavfi -i testsrc2=size=1920x1080:rate=25 " +
            "-c:v libx264 -preset ultrafast -tune zerolatency -g 25 -bf 0 -pix_fmt yuv420p " +
            "-rtsp_transport tcp -f rtsp rtsp://127.0.0.1:8554/" + path;
        var p = Process.Start(new ProcessStartInfo(Path.Combine(Server, "ffmpeg.exe"), args) {
            UseShellExecute = false, CreateNoWindow = true
        });
        patterns.Add(p);
        return p;
    }
    static void StopPattern(Process p) {
        if (!p.HasExited) { p.Kill(); p.WaitForExit(3000); }
    }

    static void TestAgentAutoAccept() {
        var start=new ProcessStartInfo(Path.Combine(Server,"tr_transfer.exe"),"mcp-clipboard-send loopback") {
            UseShellExecute=false,RedirectStandardInput=true,RedirectStandardOutput=true,
            WindowStyle=ProcessWindowStyle.Hidden
        };
        using(var helper=Process.Start(start)) {
            try {
                var data=Encoding.UTF8.GetBytes(new String('한',10000));
                using(var output=new BinaryWriter(helper.StandardInput.BaseStream)) {
                    output.Write(data.Length); output.Write(data); output.Flush();
                    var wire=new TransferChannel(1,delegate(byte[] payload) {
                        output.Write((ushort)payload.Length); output.Write(payload); output.Flush();
                    });
                    var test=System.Threading.Tasks.Task.Run(delegate {
                        var exchange=new Exchange(wire,Logs,delegate{});
                        var items=exchange.Manifest();
                        var received=exchange.Receive(items);
                        wire.Ack();
                        Check(received.Count==0 && items.Length==1 && items[0].Kind==1 &&
                            System.Linq.Enumerable.SequenceEqual(data,items[0].Data),"agent Unicode payload");
                    });
                    var pump=System.Threading.Tasks.Task.Run(delegate {
                        try {
                            var input=new BinaryReader(helper.StandardOutput.BaseStream);
                            while(true) {
                                int n=input.ReadUInt16();
                                if(n==0) break;
                                if(n==65535) { input.ReadBytes(6); continue; }
                                wire.Push(input.ReadBytes(n));
                            }
                        } finally { wire.Stop(); }
                    });
                    Check(test.Wait(12000) && pump.Wait(8000) && helper.WaitForExit(3000) && helper.ExitCode==0,"Agent helper timeout");
                }
                Console.WriteLine("PASS agent Unicode transfer proceeds without approval");
            } finally { if(!helper.HasExited) helper.Kill(); }
        }
    }
    static void TestHelper() {
        var source=Path.Combine(Logs,"파일 전송.bin");
        var payload=new byte[1200011];
        new Random(7).NextBytes(payload);
        File.WriteAllBytes(source,payload);
        var start=new ProcessStartInfo(Path.Combine(Server,"tr_transfer.exe"),"send loopback \""+source+"\"") {
            UseShellExecute=false,RedirectStandardInput=true,RedirectStandardOutput=true,
            WindowStyle=ProcessWindowStyle.Hidden
        };
        using(var helper=Process.Start(start)) {
            try {
                var input=new BinaryReader(helper.StandardOutput.BaseStream);
                var output=new BinaryWriter(helper.StandardInput.BaseStream);
                var wire=new TransferChannel(1,delegate(byte[] data) {
                    output.Write((ushort)data.Length); output.Write(data); output.Flush();
                });
                var test=System.Threading.Tasks.Task.Run(delegate {
                    var receive=new Exchange(wire,Logs,delegate{});
                    var items=receive.Manifest();
                    var files=receive.Receive(items);
                    wire.Ack();
                    Check(files.Count==1 && System.Linq.Enumerable.SequenceEqual(payload,File.ReadAllBytes(files[0])),"helper payload");
                });
                var pump=System.Threading.Tasks.Task.Run(delegate {
                    try {
                        while(true) {
                            int n=input.ReadUInt16();
                            if(n==0) break;
                            wire.Push(input.ReadBytes(n));
                        }
                    } finally { wire.Stop(); }
                });
                Check(test.Wait(12000),"helper exchange timed out");
                Check(pump.Wait(8000) && helper.WaitForExit(3000) && helper.ExitCode==0,"helper shutdown");
                Console.WriteLine("PASS packaged transfer helper and file integrity");
            } finally { if(!helper.HasExited) helper.Kill(); }
        }
    }
    static void TestTransferCancel(Process viewer, NetworkStream socket) {
        // Simulate a denied reverse request. Never touch the system clipboard.
        PressCtrlShiftC(Find(viewer));
        var reader=new BinaryReader(socket);
        byte[] header;
        var clock=Stopwatch.StartNew();
        do {
            header=reader.ReadBytes(8);
            Check(clock.ElapsedMilliseconds<9000 && header.Length==8,"Missing transfer request");
        } while(header[0]==0 || header[0]==3);
        Check(header[0]==6 && header[1]==2,"Unexpected transfer request");
        header[1]=0;
        socket.Write(header,0,header.Length);
        do {
            header=reader.ReadBytes(8);
            Check(clock.ElapsedMilliseconds<14000 && header.Length==8,"No helper shutdown");
        } while(header[0]==0 || header[0]==3);
        Check(header[0]==6 && header[1]==0 && BitConverter.ToUInt16(header,2)==0,"Unexpected transfer data");
        Check(Title(viewer).Contains("입력 연결"),"Transfer cancellation disconnected viewer");
        Console.WriteLine("PASS transfer cancellation over control session");
    }
    static void TestDirect() {
        var direct = OpenViewer("--max-width 1280");
        Wait("direct RTSP listener", () => Listening(8554));
        var socket = Connect("127.0.0.1");
        Check(Packet(socket) == "00-00-00-00-00-00-00-00", "Expected heartbeat");
        socket.WriteByte(2);
        Wait("busy reply", () => Title(direct).Contains("다른 메인 PC에서 사용 중"));
        socket.WriteByte(1);
        Wait("ready reply", () => Title(direct).Contains("입력 연결"));
        var pattern = Pattern("screen");
        Wait("1080p decoded at 1280x720", () => Log(Direct).Contains("Video ready 1280x720") && Title(direct).Contains("영상 연결"));
        Measure(direct, 1280, 720);
        TestTransferCancel(direct,socket);
        string root = Path.Combine(Logs, "panels", "direct");
        Wait("PowerShell prompt", () => File.Exists(Path.Combine(root, "cwd.txt")));
        Check(!Log(Direct).Contains("Direct2D:"), "Renderer initialization failed");
        string width = Path.Combine(root, "width");
        foreach (var percent in new[] {"15", "30"}) {
            PostMessage(Find(direct), 0x111, new IntPtr(14), IntPtr.Zero);
            Wait("panel " + percent + "%", () => File.Exists(width) && File.ReadAllText(width) == percent);
        }
        PostMessage(Find(direct), 0x111, new IntPtr(16), IntPtr.Zero);
        Thread.Sleep(150);
        PostMessage(Find(direct), 0x111, new IntPtr(16), IntPtr.Zero);
        var previous = File.GetLastWriteTimeUtc(Path.Combine(root, "cwd.txt"));
        PostMessage(Find(direct), 0x111, new IntPtr(15), IntPtr.Zero);
        Wait("PowerShell restart without disconnect", () =>
            File.GetLastWriteTimeUtc(Path.Combine(root, "cwd.txt")) > previous &&
            Title(direct).Contains("영상 연결") && Title(direct).Contains("입력 연결"));
        Check(Regex.Matches(Log(Direct), "Video ready").Count == 1 &&
            Regex.Matches(Log(Direct), "Input connected").Count == 1, "Panel disturbed remote session");
        var match = Regex.Match(Log(Direct), @"MediaMTX started on 127\.0\.0\.1:8554, pid (\d+)");
        Check(match.Success, "Missing test server PID");
        using (var media = Process.GetProcessById(int.Parse(match.Groups[1].Value))) {
            Check(String.Equals(media.MainModule.FileName, Path.Combine(Server, "mediamtx.exe"),
                StringComparison.OrdinalIgnoreCase) && media.StartTime >= direct.StartTime, "Unexpected process identity");
            media.Kill();
        }
        Wait("MediaMTX fault reported in title", () => Title(direct).Contains("서버 오류"));
        StopPattern(pattern);
        Wait("automatic MediaMTX restart", () => Listening(8554) && Regex.Matches(Log(Direct), "MediaMTX started").Count >= 2);
        pattern = Pattern("screen");
        Wait("video recovers after restart", () => Regex.Matches(Log(Direct), "Video ready 1280x720").Count >= 2 && Title(direct).Contains("영상 연결"));
        var hwnd=Find(direct);
        var edit=GetDlgItem(hwnd,9);
        Check(edit!=IntPtr.Zero && GetDlgItem(hwnd,6)!=IntPtr.Zero,"Missing IP controls");
        PostMessage(hwnd,0x111,new IntPtr(6),IntPtr.Zero);
        Check(SendMessage(edit,0x000C,IntPtr.Zero,"127.0.0.3")!=IntPtr.Zero,"Set IP");
        PostMessage(hwnd,0x111,new IntPtr(7),IntPtr.Zero);
        Wait("client IP button switches active viewer",()=>Title(direct).Contains("127.0.0.3") &&
            !Title(direct).Contains("영상 연결") && Listening(7010) && Listening(8554));
        StopPattern(pattern);
        socket.Close();
        var standby=Connect("127.0.0.2");
        Check(Packet(standby).StartsWith("04-"),"Non-selected IP not on standby");
        var selected=Connect("127.0.0.3");
        Check(Packet(selected)=="05-00-7F-00-00-03-00-00","Wrong IP selected");
        selected.WriteByte(1);
        pattern=Pattern("screen/127.0.0.3");
        Wait("selected client input and video",()=>Title(direct).Contains("영상 연결") && Title(direct).Contains("입력 연결"));
        Check(File.ReadAllText(Path.Combine(Logs,"panels","last-client-ip"))=="127.0.0.3","IP preference");
        StopPattern(pattern);
        standby.Close();
        selected.Close();
        Close(direct);
        Wait("direct listeners released", () => !Listening(8554) && !Listening(7010));
    }

    static void TestRouting() {
        var first = OpenViewer("--client-ip 127.0.0.1 --max-width 640");
        Wait("router started", () => Listening(7010) && Listening(8554));
        var routed = Connect("127.0.0.2");
        Check(Packet(routed) == "04-00-00-00-00-00-00-00", "Expected standby");
        var hwnd = Find(first);
        var edit = GetDlgItem(hwnd,9);
        PostMessage(hwnd,0x111,new IntPtr(6),IntPtr.Zero);
        Check(SendMessage(edit,0x000C,IntPtr.Zero,"127.0.0.2")!=IntPtr.Zero,"Set second IP");
        PostMessage(hwnd,0x111,new IntPtr(7),IntPtr.Zero);
        Process second = null;
        Wait("IP picker opens a separate viewer",delegate {
            foreach(var p in Process.GetProcessesByName("tr_viewer")) {
                if(p.Id!=first.Id && p.StartTime>=first.StartTime &&
                    Title(p).Contains("127.0.0.2") &&
                    String.Equals(p.MainModule.FileName,Path.Combine(Server,"tr_viewer.exe"),StringComparison.OrdinalIgnoreCase)) {
                    second=p;
                    viewers.Add(p);
                    return true;
                }
                p.Dispose();
            }
            return false;
        });
        string packet;
        var watch = Stopwatch.StartNew();
        do { packet = Packet(routed); } while (packet == "04-00-00-00-00-00-00-00" && watch.ElapsedMilliseconds < 6000);
        Check(packet == "05-00-7F-00-00-02-00-00", "Unexpected route " + packet);
        routed.WriteByte(1);
        Wait("routed control reaches second viewer", () => Title(second).Contains("입력 연결"));
        var duplicate = Connect("127.0.0.2");
        Wait("duplicate IP rejected", () => Log(First).Contains("Duplicate client IP"));
        duplicate.Close();
        var pattern = Pattern("screen/127.0.0.2");
        Wait("routed stream at 640x360", () => Log(Second).Contains("Video ready 640x360") && Title(second).Contains("영상 연결"));
        Measure(second, 640, 360);
        Check(!Regex.IsMatch(Log(First), "Video ready|Input ready"), "Crossed client streams");
        StopPattern(pattern);
        Close(first);
        Wait("remaining viewer takes ownership", () => Log(Second).Contains("Router listening") && Listening(8554));
        var next = Connect("127.0.0.2");
        Check(Packet(next) == "05-00-7F-00-00-02-00-00", "Failed to route after takeover");
        next.WriteByte(1);
        Wait("control recovers after takeover", () => Regex.Matches(Log(Second), "Input ready").Count >= 2);
        Close(second);
        Wait("all listeners released", () => !Listening(8554) && !Listening(7010));
    }

    static void TestNativeAndCleanup() {
        string prior = Log(Direct);
        var native = OpenViewer("");
        Wait("native RTSP listener", () => Listening(8554));
        var pattern = Pattern("screen");
        Wait("native 1080p without input", () => Log(Direct).Substring(prior.Length).Contains("Video ready 1920x1080")
            && Title(native).Contains("영상 연결"));
        Measure(native, 1920, 1080);
        Check(!Log(Direct).Contains("cleanup job"), "Could not attach to cleanup job");
        native.Kill();
        Wait("unexpected viewer exit releases ports", () => !Listening(8554) && !Listening(7010));
        StopPattern(pattern);
    }

    sealed class SyntheticDesktop : SharedDesktop {
        public static volatile Process Publisher;
        public volatile bool ReceivedDown, ReceivedUp;
        public SyntheticDesktop() : base(StartPattern) {}
        static Process StartPattern(string host, string path, System.Drawing.Size size) {
            if (host != "127.0.0.1" || path != "screen/127.0.0.1") throw new IOException("Unexpected route");
            var args = EncoderArgs(host, path, new System.Drawing.Size(640,360));
            string output = args.Substring(args.IndexOf(" -an ", StringComparison.Ordinal));
            var encoder = RunEncoder(Path.Combine(Root, "client", "ffmpeg.exe"),
                "-nostdin -loglevel error -re -f lavfi -i testsrc2=size=640x360:rate=25" + output);
            Publisher = encoder;
            return encoder;
        }
        // Inspect only the canned toolbar command. Never forward anything to Windows.
        public override void Input(ControlPacket packet) {
            if (packet.Type != 2 || packet.X != 0xe05b) return;
            if (packet.Flags == 1) ReceivedDown = true;
            else if (ReceivedDown) ReceivedUp = true;
        }
    }

    static void TestClientAndViewer() {
        var viewer = OpenViewer("--client-ip 127.0.0.1");
        Wait("test client router", () => Listening(7010) && Listening(8554));
        var desktop = new SyntheticDesktop();
        var client = new MainConnection("127.0.0.1", 7010, desktop);
        try {
            Wait("C# publisher to Rust viewer", () => Title(viewer).Contains("영상 연결") && Title(viewer).Contains("입력 연결"));
            Check(PostMessage(Find(viewer), 0x111, new IntPtr(1), IntPtr.Zero), "Could not request toolbar command");
            Wait("toolbar press and release decoded by mock", () => desktop.ReceivedUp);
            var first = SyntheticDesktop.Publisher;
            first.Kill();
            Wait("encoder fault releases control", () => desktop.ActiveHost == null && !Title(viewer).Contains("입력 연결"));
            Wait("automatic C# reconnect and republish", () => SyntheticDesktop.Publisher != first &&
                Title(viewer).Contains("영상 연결") && Title(viewer).Contains("입력 연결"));
        } finally {
            client.Stop();
            client.Join();
        }
        Wait("client shutdown releases control and video", () => !Title(viewer).Contains("입력 연결") && !Title(viewer).Contains("영상 연결"));
        Close(viewer);
    }

    static int Main() {
        Directory.CreateDirectory(Logs);
        Environment.SetEnvironmentVariable("TINY_REMOTE_LOG_DIR", Logs);
        Console.WriteLine("Portable test logs: " + Logs);
        try {
            Check(!Listening(7010) && !Listening(8554), "Test requires unused loopback ports 7010 and 8554");
            Check(File.ReadAllText(Path.Combine(Server, "listen-ip.txt")).Trim() == "127.0.0.1", "Non-local configuration");
            TestAgentAutoAccept();
            TestHelper();
            TestDirect();
            TestRouting();
            TestNativeAndCleanup();
            TestClientAndViewer();
            return 0;
        } catch (Exception e) {
            Console.Error.WriteLine(e);
            return 1;
        } finally {
            foreach (var c in clients) c.Close();
            foreach (var p in patterns) StopPattern(p);
            foreach (var v in viewers) {
                try { Close(v); } catch (Exception e) { Console.Error.WriteLine(e.Message); }
            }
        }
    }
}
