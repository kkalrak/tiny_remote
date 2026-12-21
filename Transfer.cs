using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Collections.Specialized;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Net.Security;
using System.Security.Authentication;
using System.Security.Cryptography.X509Certificates;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Windows.Forms;

// One bounded, half-duplex exchange per active desktop. No clipboard watcher.
sealed partial class TransferChannel {
    public const int Chunk = 32768;
    readonly BlockingCollection<byte[]> inbox = new BlockingCollection<byte[]>(64);
    readonly Action<byte[]> write;
    public readonly uint Id;
    public TransferChannel(uint id, Action<byte[]> output) { Id = id; write = output; }
    public bool Closed { get { return inbox.IsAddingCompleted; } }
    public void Stop() { inbox.CompleteAdding(); }
    public void Push(byte[] data) {
        try { if (data.Length == 0 || !inbox.TryAdd(data)) Stop(); }
        catch (InvalidOperationException) {}
    }
    public void Check() { if (Closed) throw new OperationCanceledException(); }
    SslStream tls;
    public bool Paired { get; private set; }
    internal void Authenticate(bool client, bool sending, X509Certificate2 local, byte[] expected) {
        var transport = new ChannelStream(this);
        RemoteCertificateValidationCallback validate = delegate(object sender, X509Certificate cert,
                X509Chain chain, SslPolicyErrors errors) {
            return Matches(cert, expected);
        };
        var secure = new SslStream(transport, true, validate,
            delegate(object sender,string host,X509CertificateCollection candidates,
                     X509Certificate remote,string[] issuers) { return local; });
        try {
            if(client) secure.AuthenticateAsServer(local,true,SslProtocols.Tls12,false);
            else secure.AuthenticateAsClient("tinyremote-" + local.Thumbprint,
                new X509CertificateCollection {local},SslProtocols.Tls12,false);
            if(!secure.IsMutuallyAuthenticated || !secure.IsEncrypted ||
                !Matches(secure.RemoteCertificate, expected)) throw new AuthenticationException();
            // Bind the direction to the authenticated exchange before any clipboard access.
            if(!client) secure.WriteByte((byte)(sending ? 1 : 2));
            else if(secure.ReadByte() != (sending ? 2 : 1)) throw new AuthenticationException();
            if(client) secure.WriteByte(3);
            else if(secure.ReadByte()!=3) throw new AuthenticationException();
            Check();
            transport.TimeoutMs=300000;
            tls=secure;
            Paired=true;
        } catch { secure.Dispose(); throw; }
    }
    static bool Matches(X509Certificate cert, byte[] expected) {
        if(cert==null || !cert.GetRawCertData().SequenceEqual(expected)) return false;
        using(var parsed=new X509Certificate2(cert))
            return parsed.NotBefore<=DateTime.Now && DateTime.Now<=parsed.NotAfter;
    }
    public void PairIfConfigured(string peer,bool client,bool sending,Func<bool> approve) {
        System.Net.IPAddress ip;
        if(!System.Net.IPAddress.TryParse(peer,out ip)) return;
        string key=@"Software\TinyRemote\Pairing\"+(client?"Client":"Viewer");
        using(var settings=Microsoft.Win32.Registry.CurrentUser.OpenSubKey(key)) {
            object pin=settings==null?null:settings.GetValue(ip.ToString());
            if(pin==null) { TrySigned(ip.ToString(),client,sending,approve); return; }
            using(var store=new X509Store(StoreName.My,StoreLocation.CurrentUser)) {
                store.Open(OpenFlags.ReadOnly);
                var found=store.Certificates.Find(X509FindType.FindByThumbprint,
                    (string)settings.GetValue("Identity"),false);
                if(found.Count!=1 || !found[0].HasPrivateKey) throw new AuthenticationException();
                Authenticate(client,sending,found[0],(byte[])pin);
            }
        }
    }
    // TLS records and the existing fixed-size transport packets have independent boundaries.
    sealed class ChannelStream : Stream {
        readonly TransferChannel owner;
        byte[] pending=new byte[0];
        int offset;
        public int TimeoutMs=15000;
        public ChannelStream(TransferChannel channel) { owner=channel; }
        public override int Read(byte[] buffer,int start,int count) {
            if(count==0) return 0;
            if(offset==pending.Length) { pending=owner.RawRead(TimeoutMs); offset=0; }
            int n=Math.Min(count,pending.Length-offset);
            Buffer.BlockCopy(pending,offset,buffer,start,n);
            offset+=n;
            return n;
        }
        public override void Write(byte[] buffer,int start,int count) {
            while(count>0) {
                owner.Check();
                int n=Math.Min(Chunk,count);
                var packet=new byte[n];
                Buffer.BlockCopy(buffer,start,packet,0,n);
                owner.write(packet);
                start+=n; count-=n;
            }
        }
        public override bool CanRead { get { return true; } }
        public override bool CanWrite { get { return true; } }
        public override bool CanSeek { get { return false; } }
        public override long Length { get { throw new NotSupportedException(); } }
        public override long Position { get { throw new NotSupportedException(); } set { throw new NotSupportedException(); } }
        public override void Flush() {}
        public override long Seek(long value,SeekOrigin origin) { throw new NotSupportedException(); }
        public override void SetLength(long length) { throw new NotSupportedException(); }
    }
    public void Send(byte[] data) {
        Check();
        if (data.Length < 1 || data.Length > Chunk) throw new InvalidDataException();
        if(signer!=null) {
            if(!Paired) throw new AuthenticationException();
            write(Sign(data));
            write(data);
            return;
        }
        if(tls==null) { write(data); return; }
        var packet=new byte[data.Length+2];
        BitConverter.GetBytes((ushort)data.Length).CopyTo(packet,0);
        data.CopyTo(packet,2);
        tls.Write(packet,0,packet.Length);
    }
    public byte[] Read() {
        if(signer!=null) {
            if(!Paired) throw new AuthenticationException();
            var signature=Expected(64,300000);
            var data=RawRead(15000);
            Verify(signature,data);
            return data;
        }
        if(tls==null) return RawRead(300000);
        int length=BitConverter.ToUInt16(ReadExact(2),0);
        if(length<1 || length>Chunk) throw new InvalidDataException();
        return ReadExact(length);
    }
    byte[] ReadExact(int length) {
        var bytes=new byte[length];
        for(int pos=0;pos<length;) {
            int n=tls.Read(bytes,pos,length-pos);
            if(n==0) throw new EndOfStreamException();
            pos+=n;
        }
        return bytes;
    }
    byte[] RawRead(int timeout) {
        byte[] bytes;
        if (!inbox.TryTake(out bytes, timeout)) {
            if (Closed) throw new OperationCanceledException();
            throw new IOException("응답 시간 초과");
        }
        return bytes;
    }
    public void End() {
        Stop();
        if(tls!=null) tls.Dispose();
        if(signer!=null) signer.Dispose();
        if(verifier!=null) verifier.Dispose();
        try { write(new byte[0]); }
        catch (IOException) {} catch (ObjectDisposedException) {}
    }
    public void Ack() { Send(new byte[]{1}); }
    public void WaitAck() {
        var data = Read();
        if (data.Length != 1 || data[0] != 1) throw new InvalidDataException();
    }
}

sealed class TransferItem {
    public string Name, Source;
    public byte[] Data, Digest;
    public long Size;
    public int Width, Height;
    public byte Kind; // 0 file, 1 UTF-8, 2 BGRA
    public static readonly Encoding Utf8 = new UTF8Encoding(false, true);
    public const int Limit = 64 * 1024 * 1024;

    public static void ValidateName(string name) {
        if (String.IsNullOrWhiteSpace(name) || name.Length > 160 ||
            name.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0 ||
            name.EndsWith(".") || name.Trim() != name ||
            name.Any(c => Char.GetUnicodeCategory(c) == System.Globalization.UnicodeCategory.Format) ||
            System.Text.RegularExpressions.Regex.IsMatch(name.Split('.')[0].TrimEnd(),
                @"^(CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|COM[0-9¹²³]|LPT[0-9¹²³])$", System.Text.RegularExpressions.RegexOptions.IgnoreCase))
            throw new InvalidDataException("사용할 수 없는 파일 이름입니다.");
    }
    public void Validate() {
        ValidateName(Name);
        if (Size < 0 || Kind > 2 || (Kind != 0 && (Size == 0 || Size > Limit)) ||
            (Kind == 2 && (Width < 1 || Height < 1 || Width > 16384 || Height > 16384 || Size != (long)Width * Height * 4)))
            throw new InvalidDataException("클립보드 크기 또는 형식을 확인하세요.");
    }
    public static TransferItem FileItem(string path) {
        if (path.Length < 3 || path[1] != ':' || path[2] != '\\' || path.IndexOf(':',2) >= 0 ||
            new DriveInfo(path.Substring(0,3)).DriveType == DriveType.Network ||
            (File.GetAttributes(path) & (FileAttributes.Directory | FileAttributes.ReparsePoint)) != 0)
            throw new IOException("로컬 일반 파일만 지원합니다. 폴더는 압축 후 보내세요.");
        var item = new TransferItem { Name=Path.GetFileName(path), Source=path, Size=new FileInfo(path).Length };
        item.Validate();
        return item;
    }
    public static TransferItem BitmapItem(Image image) {
        var item = new TransferItem { Name="이미지", Kind=2, Width=image.Width, Height=image.Height, Size=(long)image.Width*image.Height*4 };
        item.Validate();
        using (var bmp = new Bitmap(image.Width,image.Height,PixelFormat.Format32bppArgb)) {
            using (var g=Graphics.FromImage(bmp)) g.DrawImageUnscaled(image,0,0);
            var bits=bmp.LockBits(new Rectangle(0,0,bmp.Width,bmp.Height),ImageLockMode.ReadOnly,PixelFormat.Format32bppArgb);
            try {
                item.Data=new byte[item.Size];
                Marshal.Copy(bits.Scan0,item.Data,0,item.Data.Length);
            } finally { bmp.UnlockBits(bits); }
        }
        return item;
    }
    public Bitmap ToBitmap() {
        Validate();
        var bmp = new Bitmap(Width,Height,PixelFormat.Format32bppArgb);
        var bits=bmp.LockBits(new Rectangle(0,0,Width,Height),ImageLockMode.WriteOnly,PixelFormat.Format32bppArgb);
        try { Marshal.Copy(Data,0,bits.Scan0,Data.Length); }
        finally { bmp.UnlockBits(bits); }
        return bmp;
    }
    public static TransferItem[] Snapshot(string[] files) {
        if (files.Length == 0 && Clipboard.ContainsFileDropList()) files=Clipboard.GetFileDropList().Cast<string>().ToArray();
        if (files.Length > 64) throw new IOException("파일은 최대 64개까지 가능합니다.");
        if (files.Length > 0) return files.Select(FileItem).ToArray();
        if (Clipboard.ContainsImage()) {
            using (var image=Clipboard.GetImage()) return new[]{BitmapItem(image)};
        }
        var bytes=Utf8.GetBytes(Clipboard.GetText());
        if (bytes.Length==0) throw new IOException("텍스트, 이미지 또는 파일을 먼저 복사하세요.");
        var text=new TransferItem { Kind=1, Name="텍스트", Size=bytes.Length, Data=bytes };
        text.Validate();
        return new[]{text};
    }
    public Stream Open() {
        if (Source == null) return new MemoryStream(Data,false);
        return new FileStream(Source,FileMode.Open,FileAccess.Read,FileShare.Read);
    }
}

sealed class Exchange {
    readonly TransferChannel wire;
    readonly Action<string,long,long> report;
    readonly string root;
    public Exchange(TransferChannel channel,string folder,Action<string,long,long> progress) {
        wire=channel; root=folder; report=progress;
    }
    byte[] Hash(Stream stream,string label) {
        stream.Position=0;
        using (var hash=SHA256.Create()) {
            var buffer=new byte[262144];
            int n;
            while ((n=stream.Read(buffer,0,buffer.Length))>0) {
                wire.Check();
                hash.TransformBlock(buffer,0,n,null,0);
                report(label,stream.Position,stream.Length);
            }
            hash.TransformFinalBlock(buffer,0,0);
            return hash.Hash;
        }
    }
    public void Send(TransferItem[] items) {
        using (var ms=new MemoryStream())
        using (var w=new BinaryWriter(ms,TransferItem.Utf8)) {
            w.Write((byte)items.Length);
            foreach(var item in items) {
                item.Validate();
                using(var src=item.Open()) item.Digest=Hash(src,"준비 · "+item.Name);
                w.Write(item.Kind); w.Write(item.Size); w.Write(item.Width); w.Write(item.Height);
                w.Write(item.Name); w.Write(item.Digest);
            }
            report("상대방 승인 대기",0,0);
            wire.Send(ms.ToArray());
        }
        foreach(var item in items) {
            var request=wire.Read();
            if(request.Length!=8) throw new InvalidDataException();
            long pos=BitConverter.ToInt64(request,0);
            if(pos<0 || pos>item.Size || (item.Kind!=0 && pos!=0)) throw new InvalidDataException();
            using(var src=item.Open()) {
                src.Position=pos;
                int window=0;
                while(pos<item.Size) {
                    int n=(int)Math.Min(TransferChannel.Chunk,item.Size-pos);
                    byte[] data=new byte[n];
                    int got=0;
                    while(got<n) {
                        int read=src.Read(data,got,n-got);
                        if(read==0) throw new EndOfStreamException();
                        got+=read;
                    }
                    wire.Send(data);
                    pos+=n;
                    report("보내기 · "+item.Name,pos,item.Size);
                    if(++window%16==0) wire.WaitAck();
                }
            }
            wire.WaitAck();
        }
        wire.WaitAck();
    }
    public TransferItem[] Manifest() {
        using(var r=new BinaryReader(new MemoryStream(wire.Read()),TransferItem.Utf8)) {
            int count=r.ReadByte();
            if(count<1 || count>64) throw new InvalidDataException();
            var items=new TransferItem[count];
            for(int i=0;i<count;i++) {
                var item=new TransferItem { Kind=r.ReadByte(), Size=r.ReadInt64(), Width=r.ReadInt32(), Height=r.ReadInt32(),
                    Name=r.ReadString(), Digest=r.ReadBytes(32) };
                item.Validate();
                if(item.Digest.Length!=32 || (count>1 && item.Kind!=0)) throw new InvalidDataException();
                items[i]=item;
            }
            if(r.BaseStream.Position!=r.BaseStream.Length) throw new InvalidDataException();
            return items;
        }
    }
    static void RejectLink(string path) {
        if((File.GetAttributes(path)&FileAttributes.ReparsePoint)!=0) throw new IOException("링크 경로에는 저장할 수 없습니다.");
    }
    void ReceiveData(TransferItem item,Stream dst) {
        if(dst.Length>item.Size) dst.SetLength(0);
        dst.Position=dst.Length;
        wire.Send(BitConverter.GetBytes(dst.Position));
        int window=0;
        while(dst.Position<item.Size) {
            var block=wire.Read();
            if(block.Length!=Math.Min(TransferChannel.Chunk,item.Size-dst.Position)) throw new InvalidDataException();
            dst.Write(block,0,block.Length);
            report("받기 · "+item.Name,dst.Position,item.Size);
            if(++window%16==0) wire.Ack();
        }
        if(!Hash(dst,"검증 · "+item.Name).SequenceEqual(item.Digest)) {
            dst.SetLength(0);
            throw new InvalidDataException("내용이 일치하지 않습니다. 다시 보내세요.");
        }
    }
    public StringCollection Receive(TransferItem[] items) {
        var paths=new StringCollection();
        string folder=null;
        foreach(var item in items) {
            if(item.Kind==0) {
                if(folder==null) {
                    Directory.CreateDirectory(root);
                    RejectLink(root);
                    folder=Path.Combine(root,Guid.NewGuid().ToString("N").Substring(0,12));
                    Directory.CreateDirectory(folder);
                    RejectLink(folder);
                }
                var partial=Path.Combine(root,BitConverter.ToString(item.Digest).Replace("-","")+".part");
                if(File.Exists(partial)) RejectLink(partial);
                using(var dst=new FileStream(partial,FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None))
                    ReceiveData(item,dst);
                var path=Path.Combine(folder,item.Name);
                for(int n=2;File.Exists(path);n++) path=Path.Combine(folder,n+"-"+item.Name);
                // Preserve Windows' downloaded-file warning on NTFS.
                MarkDownload(partial);
                File.Move(partial,path);
                paths.Add(path);
            } else {
                using(var dst=new MemoryStream()) {
                    ReceiveData(item,dst);
                    item.Data=dst.ToArray();
                }
            }
            wire.Ack();
        }
        return paths;
    }
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    static extern Microsoft.Win32.SafeHandles.SafeFileHandle CreateFile(string path,uint access,uint share,IntPtr security,uint creation,uint flags,IntPtr template);
    static void MarkDownload(string file) {
        using(var handle=CreateFile(file+":Zone.Identifier",0x40000000,0,IntPtr.Zero,2,0,IntPtr.Zero)) {
            if(handle.IsInvalid) throw new IOException("다운로드 보안 표시를 기록하지 못했습니다.");
            using(var stream=new FileStream(handle,FileAccess.Write)) {
                var zone=Encoding.ASCII.GetBytes("[ZoneTransfer]\r\nZoneId=3\r\n");
                stream.Write(zone,0,zone.Length);
            }
        }
    }
}
