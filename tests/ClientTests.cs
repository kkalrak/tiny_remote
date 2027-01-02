using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Threading;
using System.Security.Cryptography.X509Certificates;
using System.Threading.Tasks;
using System.Security.Cryptography;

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
        }
        Check(File.ReadAllText(ClientLog.FileName).Contains("InvalidDataException"), "invalid data log");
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
    static void TransferValidation() {
        Read(6,2,0,0,1,2,3,4);
        Expect<InvalidDataException>(()=>Read(6,1,1,0,0,0,0,0));
        Expect<InvalidDataException>(()=>Read(6,0,1,128,0,0,0,0));
        foreach(var name in new[]{"..","../x","x:stream","NUL.txt","com1.","a\\x","x\u202Etxt"," LPT1","x."})
            Expect<InvalidDataException>(()=>TransferItem.ValidateName(name));
        Expect<InvalidDataException>(()=>new TransferItem {Kind=2,Name="image",Width=9000,Height=9000,Size=4}.Validate());
        var stopped=new TransferChannel(1,data=>{});
        stopped.Stop();
        Expect<OperationCanceledException>(()=>stopped.Read());
        Expect<OperationCanceledException>(()=>stopped.Ack());
    }
    static void QuietClipboardSend() {
        CheckPromptClose("mcp-clipboard-send","test");
    }
    static void FileSendClosesOnSuccess() {
        string path=Path.GetTempFileName();
        try {
            File.WriteAllText(path,"test");
            CheckPromptClose("mcp-file-send",path);
        } finally { File.Delete(path); }
    }
    static void CheckPromptClose(string mode,string payload) {
        // Use an explicit payload and a simulated receiver to leave the desktop clipboard intact.
        byte result=0;
        int packets=0;
        TransferChannel wire=null;
        wire=new TransferChannel(1, data=>{
            if(data.Length==0) return;
            if(++packets==1) wire.Push(BitConverter.GetBytes(0L));
            else { wire.Push(new byte[]{1}); wire.Push(new byte[]{1}); wire.Stop(); }
        });
        var thread=new Thread(new ThreadStart(delegate {
            TransferWindow.Run(wire,true,false,"test",new string[0],mode,payload,
                (phase,percent,speed)=>result=phase);
        }));
        thread.IsBackground=true;
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        Check(thread.Join(3000),mode+" remained open after completion");
        Check(result==5 && packets==2 && wire.Closed,mode+" did not finish");
    }
    static void TransferRoundTrip() {
        string root=Path.Combine(Path.GetTempPath(),"TinyRemoteTests-"+Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(root);
        try {
            var path=Path.Combine(root,"한글.bin");
            var bytes=new byte[2000003];
            new Random(53).NextBytes(bytes);
            File.WriteAllBytes(path,bytes);
            var text=TransferItem.Utf8.GetBytes("복사한 문장\nClipboard 한글 ✨");
            using(var bmp=new Bitmap(7,5)) {
                bmp.SetPixel(2,3,Color.Red);
                foreach(var batch in new[]{
                    new[]{new TransferItem { Name="텍스트", Kind=1, Data=text, Size=text.Length }},
                    new[]{TransferItem.BitmapItem(bmp)},
                    new[]{TransferItem.FileItem(path),TransferItem.FileItem(path)}
                }) {
                    TransferChannel sender=null, receiver=null;
                    long offset=-1;
                    sender=new TransferChannel(1,data=>receiver.Push(data));
                    receiver=new TransferChannel(1,data=>{
                        if(data.Length==8 && offset<0) offset=BitConverter.ToInt64(data,0);
                        sender.Push(data);
                    });
                    var a=new Exchange(sender,root,delegate{});
                    var b=new Exchange(receiver,root,delegate{});
                    var task=System.Threading.Tasks.Task.Run(()=>a.Send(batch));
                    var received=b.Manifest();
                    if(batch.Length==2) {
                        var interrupted=new TransferChannel(2,delegate{});
                        interrupted.Push(System.Linq.Enumerable.ToArray(System.Linq.Enumerable.Take(bytes,TransferChannel.Chunk)));
                        var interruptedReceiver=new Exchange(interrupted,root,delegate { interrupted.Stop(); });
                        Expect<OperationCanceledException>(()=>interruptedReceiver.Receive(received));
                    }
                    var files=b.Receive(received);
                    receiver.Ack();
                    Check(task.Wait(5000),"sender timed out");
                    if(batch.Length==2) {
                        Check(offset==TransferChannel.Chunk && files.Count==2 && files[0]!=files[1],"resume / duplicate");
                        foreach(string file in files) Check(System.Linq.Enumerable.SequenceEqual(bytes,File.ReadAllBytes(file)),"file mismatch");
                    } else if(batch[0].Kind==1) Check(System.Linq.Enumerable.SequenceEqual(text,received[0].Data),"text");
                    else using(var image=received[0].ToBitmap()) Check(image.GetPixel(2,3).ToArgb()==Color.Red.ToArgb(),"image");
                }
            }
        } finally { Directory.Delete(root,true); }
    }
    static void SignedTransfers() {
        using(var viewer=CngKey.Create(CngAlgorithm.ECDsaP256))
        using(var client=CngKey.Create(CngAlgorithm.ECDsaP256)) {
            byte[] pin=null;
            int prompts=0;
            foreach(string scenario in new[]{"cancel","first","reverse","tamper","changed","direction"}) {
                TransferChannel a=null,b=null;
                bool corrupt=false;
                a=new TransferChannel(1,data=>{
                    if(corrupt && data.Length==TransferChannel.Chunk) data[0]^=1;
                    b.Push(data);
                });
                b=new TransferChannel(1,data=>a.Push(data));
                bool send=scenario!="reverse";
                var task=Task.Run(()=>{
                    try { b.SignedHandshake(true,scenario=="direction" || !send,new ECDsaCng(client),
                        viewer.Export(CngKeyBlobFormat.EccPublicBlob),null); }
                    catch { b.End(); throw; }
                });
                try {
                    a.SignedHandshake(false,send,new ECDsaCng(viewer),
                        scenario=="changed"?new byte[72]:pin,remote=>{
                            if(scenario=="cancel") return false;
                            prompts++;
                            pin=remote;
                            return true;
                        });
                    task.Wait();
                } catch {
                    a.End();
                    try { task.Wait(); } catch(AggregateException) {}
                    if(scenario!="cancel" && scenario!="changed" && scenario!="direction") throw;
                    Check(!a.Paired && !b.Paired,"invalid signed session");
                    continue;
                }
                Check(scenario=="first" || scenario=="reverse" || scenario=="tamper","invalid signed handshake");
                var dataBlock=new byte[TransferChannel.Chunk];
                new Random(42).NextBytes(dataBlock);
                corrupt=scenario=="tamper";
                var sender=send?a:b;
                var receiver=send?b:a;
                for(int i=0;i<16;i++) sender.Send((byte[])dataBlock.Clone());
                if(corrupt) Expect<System.Security.Authentication.AuthenticationException>(()=>receiver.Read());
                else {
                    for(int i=0;i<16;i++) Check(System.Linq.Enumerable.SequenceEqual(dataBlock,receiver.Read()),"signed data");
                    receiver.Ack(); sender.WaitAck();
                }
                a.End(); b.End();
            }
            Check(prompts==1,"expected one viewer approval");
        }
    }
    static void PairedTransfers(string viewerId,string clientId) {
        using(var store=new X509Store(StoreName.My,StoreLocation.CurrentUser)) {
            store.Open(OpenFlags.ReadOnly);
            var viewer=store.Certificates.Find(X509FindType.FindByThumbprint,viewerId,false)[0];
            var client=store.Certificates.Find(X509FindType.FindByThumbprint,clientId,false)[0];
            foreach(string scenario in new[]{"send","receive","wrong-client","wrong-viewer","direction"}) {
                TransferChannel a=null,b=null;
                a=new TransferChannel(1,data=>b.Push(data));
                b=new TransferChannel(1,data=>a.Push(data));
                bool send=scenario!="receive";
                var server=Task.Run(()=>{
                    try { b.Authenticate(true,scenario=="direction" || !send,client,
                        scenario=="wrong-viewer"?client.RawData:viewer.RawData); }
                    catch { b.End(); throw; }
                });
                try {
                    a.Authenticate(false,send,viewer,scenario=="wrong-client"?viewer.RawData:client.RawData);
                    server.Wait();
                } catch(Exception e) {
                    a.End();
                    try { server.Wait(); } catch(AggregateException) {}
                    Check(!a.Paired && !b.Paired,scenario+" unexpectedly paired");
                    if(scenario=="send" || scenario=="receive") throw new Exception(scenario,e);
                    continue;
                }
                Check(scenario=="send" || scenario=="receive","invalid pairing accepted");
                var source=send?a:b;
                var dest=send?b:a;
                var bytes=new byte[2000003];
                new Random(42).NextBytes(bytes);
                var task=Task.Run(()=>new Exchange(source,"",delegate{}).Send(new[]{
                    new TransferItem {Name="test",Kind=1,Data=bytes,Size=bytes.Length}}));
                var exchange=new Exchange(dest,"",delegate{});
                var items=exchange.Manifest();
                exchange.Receive(items);
                dest.Ack();
                Check(task.Wait(5000) && System.Linq.Enumerable.SequenceEqual(bytes,items[0].Data),"TLS roundtrip");
                a.End(); b.End();
            }
        }
        Console.WriteLine("PASS paired transfers, wrong certificates and direction");
    }
    static int Main(string[] args) {
        if(args.Length==3 && args[0]=="--pair") { PairedTransfers(args[1],args[2]); return 0; }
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
            Test(TransferValidation);
            Test(TransferRoundTrip);
            Test(QuietClipboardSend);
            Test(FileSendClosesOnSuccess);
            Test(SignedTransfers);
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
