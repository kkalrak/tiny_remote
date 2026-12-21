using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Threading;

// Compiled together with the client using /main:ClientTests. No desktop capture
// or real input is used. The child process only stands in for the encoder.
static class ClientTests {
    static int passed;
    static void Check(bool condition, string message) {
        if (!condition) throw new Exception(message);
    }
    static void Expect<T>(Action action) where T : Exception {
        try { action(); }
        catch (T) { return; }
        throw new Exception("Expected " + typeof(T).Name);
    }
    static void Test(Action action) {
        action();
        Console.WriteLine("PASS " + action.Method.Name);
        passed++;
    }
    static void Until(Func<bool> condition) {
        var clock = Stopwatch.StartNew();
        while (!condition()) {
            Check(clock.ElapsedMilliseconds < 6000, "Timed out waiting for state");
            Thread.Sleep(10);
        }
    }
    static ControlPacket Read(params byte[] bytes) {
        return ControlPacket.Parse(bytes);
    }
    static void ValidPackets() {
        var mouse = Read(1, 4, 52, 18, 255, 255, 136, 255);
        Check(mouse.Wheel == -120 && mouse.X == 0x1234 && mouse.Y == 65535, "mouse");
        Check(Read(2, 1, 91, 224, 0, 0, 0, 0).X == 0xe05b, "scan");
        Check(Read(5, 0, 192, 168, 100, 22, 0, 0).StreamPath == "screen/192.168.100.22", "route");
        foreach (byte type in new byte[] { 0, 3, 4 }) Read(type, 0, 0, 0, 0, 0, 0, 0);
    }
    static void MalformedPackets() {
        Expect<InvalidDataException>(() => Read(0, 0, 0, 0, 0, 0, 0));
        Expect<InvalidDataException>(() => Read(1, 8, 0, 0, 0, 0, 0, 0));
        Expect<InvalidDataException>(() => Read(2, 2, 0, 0, 0, 0, 0, 0));
        Expect<InvalidDataException>(() => Read(3, 0, 0, 0, 0, 0, 1, 0));
        Expect<InvalidDataException>(() => Read(255, 0, 0, 0, 0, 0, 0, 0));
        Expect<InvalidDataException>(() => Read(0, 0, 1, 0, 0, 0, 0, 0));
    }
    static void Settings() {
        var names = NetworkClient.ParseHosts(new[] { "  Main-PC ", "main-pc", " ", "127.0.0.1" });
        Check(names.Count == 2 && names[0] == "Main-PC", "duplicate host");
        Expect<InvalidDataException>(() => NetworkClient.ParseHosts(new[] { " " }));
        Expect<InvalidDataException>(() => NetworkClient.ParseHosts(new[] { "host:7010" }));
        Check(NetworkClient.ParsePort("65535") == 65535, "port");
        foreach (var port in new[] { "-1", "0", "65536", "bad" })
            Expect<InvalidDataException>(() => NetworkClient.ParsePort(port));
    }
    static void PrimaryMonitor() {
        string args = SharedDesktop.EncoderArgs("127.0.0.1", "screen/10.0.0.1", new Size(1920,1080));
        Check(args.Contains("-offset_x 0 -offset_y 0 -video_size 1920x1080 -i desktop"), "capture region");
        Check(args.EndsWith("rtsp://127.0.0.1:8554/screen/10.0.0.1"), "stream");
        Expect<IOException>(() => SharedDesktop.EncoderArgs("localhost", "screen", Size.Empty));
    }
    static void LogRotation() {
        Check(Path.GetFullPath(ClientLog.FileName) == Path.Combine(
            Path.GetDirectoryName(typeof(ClientTests).Assembly.Location), "logs", "client.log"),
            "Run via Test.ps1 to isolate test logs");
        ClientLog.Write("initial");
        File.WriteAllBytes(ClientLog.FileName, new byte[1024 * 1024]);
        ClientLog.Write("first\r\nsecond");
        Check(new FileInfo(ClientLog.FileName + ".1").Length == 1024 * 1024, "backup");
        Check(File.ReadAllLines(ClientLog.FileName).Length == 1, "multiline log");
    }

    static Process FakeEncoder(string host, string path, Size size) {
        return Process.Start(new ProcessStartInfo(typeof(ClientTests).Assembly.Location, "--idle") {
            UseShellExecute = false, CreateNoWindow = true
        });
    }
    sealed class MainPC : IDisposable {
        readonly TcpListener listener = new TcpListener(IPAddress.Loopback, 0);
        readonly MainConnection client;
        TcpClient peer;
        public MainPC(SharedDesktop desktop) {
            listener.Start();
            client = new MainConnection("127.0.0.1", ((IPEndPoint)listener.LocalEndpoint).Port, desktop);
        }
        public void Accept() {
            Until(() => listener.Pending());
            if (peer != null) peer.Close();
            peer = listener.AcceptTcpClient();
            peer.ReceiveTimeout = 3000;
        }
        public void Send(params byte[] data) {
            peer.GetStream().Write(data, 0, data.Length);
        }
        public void Claim(int status) {
            Send(new byte[8]);
            Check(peer.GetStream().ReadByte() == status, "claim " + status);
        }
        public void Dispose() {
            client.Stop();
            client.Join();
            if (peer != null) peer.Close();
            listener.Stop();
        }
    }
    static void InvalidPacketReleasesOwnershipAndReconnects() {
        var desktop = new SharedDesktop(FakeEncoder);
        using (var main = new MainPC(desktop)) {
            main.Accept();
            main.Claim(1);
            main.Send(2, 9, 0, 0, 0, 0, 0, 0);
            Until(() => desktop.ActiveHost == null);
            main.Accept();
            main.Claim(1);
            Check(File.ReadAllText(ClientLog.FileName).Contains("InvalidDataException"), "invalid data log");
        }
        Check(desktop.ActiveHost == null, "release at shutdown");
    }
    static void TwoMainsHandOver() {
        var desktop = new SharedDesktop(FakeEncoder);
        using (var second = new MainPC(desktop)) {
            second.Accept();
            using (var first = new MainPC(desktop)) {
                first.Accept();
                first.Claim(1);
                second.Claim(2);
            }
            second.Claim(1);
        }
        Check(desktop.ActiveHost == null, "owner after exit");
    }
    static void ShutdownInterruptsPartialRead() {
        var desktop = new SharedDesktop(FakeEncoder);
        var clock = new Stopwatch();
        using (var main = new MainPC(desktop)) {
            main.Accept();
            main.Claim(1);
            main.Send(0, 0, 0);
            Thread.Sleep(100);
            clock.Start();
        }
        Check(clock.ElapsedMilliseconds < 2000, "shutdown waited for read timeout");
        Check(desktop.ActiveHost == null, "encoder was not released");
    }
    static void MissingEncoderIsRecoverable() {
        int attempts = 0;
        var desktop = new SharedDesktop((host, path, size) => {
            if (++attempts == 1) throw new System.ComponentModel.Win32Exception(2);
            return FakeEncoder(host, path, size);
        });
        using (var main = new MainPC(desktop)) {
            main.Accept();
            main.Send(new byte[8]);
            main.Accept();
            main.Claim(1);
            Check(attempts == 2, "encoder retry");
        }
    }
    static void CleanupOnUnexpectedExit() {
        var start = new ProcessStartInfo(typeof(ClientTests).Assembly.Location, "--host") {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true
        };
        using (var host = Process.Start(start)) {
            using (var child = Process.GetProcessById(int.Parse(host.StandardOutput.ReadLine()))) {
                host.Kill();
                Check(child.WaitForExit(2500), "encoder outlived host");
            }
        }
    }
    static int Main(string[] args) {
        if (args.Length == 1 && args[0] == "--idle") { Thread.Sleep(15000); return 0; }
        if (args.Length == 1 && args[0] == "--host") {
            var child = FakeEncoder("", "", Size.Empty);
            EncoderJob.Attach(child);
            Console.WriteLine(child.Id);
            Thread.Sleep(10000);
            return 0;
        }
        try {
            Test(ValidPackets);
            Test(MalformedPackets);
            Test(Settings);
            Test(PrimaryMonitor);
            Test(LogRotation);
            Test(InvalidPacketReleasesOwnershipAndReconnects);
            Test(TwoMainsHandOver);
            Test(ShutdownInterruptsPartialRead);
            Test(MissingEncoderIsRecoverable);
            Test(CleanupOnUnexpectedExit);
            Console.WriteLine("{0} C# tests passed", passed);
            return 0;
        } catch (Exception e) {
            Console.Error.WriteLine(e);
            return 1;
        }
    }
}
