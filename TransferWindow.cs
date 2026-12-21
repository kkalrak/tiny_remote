using System;
using System.Collections.Specialized;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Threading;
using System.Windows.Forms;

sealed class TransferWindow : Form {
    readonly TransferChannel wire;
    readonly bool sending, client;
    readonly string[] files;
    readonly Label title=new Label(), detail=new Label();
    readonly ProgressBar bar=new ProgressBar();
    readonly Button allow=new Button(), cancel=new Button();
    readonly System.Windows.Forms.Timer timer=new System.Windows.Forms.Timer { Interval=150 };
    readonly Stopwatch clock=Stopwatch.StartNew();
    readonly object gate=new object();
    string label="연결 중";
    long done,total,baseline,started;
    bool finished, asking;
    Action accepted;
    TransferItem[] items;
    readonly Exchange exchange;
    readonly string folder=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"TinyRemote","Received");

    public TransferWindow(TransferChannel channel,bool send,bool remote,string peer,string[] paths) {
        wire=channel; sending=send; client=remote; files=paths;
        exchange=new Exchange(wire,folder,Report);
        Text="Tiny Remote   ·   "+peer+"   ·   "+(send?"보내기":"받기");
        Font=new Font("Malgun Gothic",10);
        ClientSize=new Size(490,205);
        FormBorderStyle=FormBorderStyle.FixedDialog;
        MaximizeBox=false;
        StartPosition=FormStartPosition.CenterScreen;
        title.SetBounds(16,12,458,30); title.AutoEllipsis=true;
        detail.SetBounds(16,46,458,66); detail.AutoEllipsis=true;
        bar.SetBounds(16,118,458,12); bar.Maximum=1000;
        allow.SetBounds(222,150,120,36); allow.Visible=false;
        cancel.SetBounds(354,150,120,36); cancel.Text="취소";
        Controls.AddRange(new Control[]{title,detail,bar,allow,cancel});
        CancelButton=cancel;
        cancel.Click+=delegate { Close(); };
        allow.Click+=delegate {
            if(!asking || wire.Closed) return;
            asking=false; allow.Visible=false; TopMost=false;
            try { accepted(); } catch(Exception e) { Finish(e.Message,false); }
        };
        timer.Tick+=delegate {
            if(finished) { if(clock.ElapsedMilliseconds-started>4500) Close(); return; }
            if(wire.Closed) { Finish("전송이 취소되었거나 연결이 끊겼습니다.",false); return; }
            if(asking) return;
            lock(gate) {
                title.Text=label;
                bar.Value=total==0?0:(int)(done*1000.0/total);
                detail.Text=total==0?"상대방의 확인을 기다리고 있습니다.":String.Format("{0:P1}    {1:N2} / {2:N2} MiB    {3:N2} MiB/s",
                    (double)done/total,done/1048576.0,total/1048576.0,
                    (done-baseline)/1048576.0*1000/Math.Max(1,clock.ElapsedMilliseconds-started));
            }
        };
        Shown+=delegate {
            timer.Start();
            if(sending) {
                if(client) Ask("메인 PC에서 클립보드를 요청했습니다.","현재 복사한 텍스트, 이미지 또는 파일을 이 PC에서 보냅니다.\n내용과 상대방을 확인하세요.","보내기",StartSend);
                else StartSend();
            } else Work(delegate {
                items=exchange.Manifest();
                Post(delegate {
                    var first=items[0];
                    var names=String.Join(", ",items.Select(i=>i.Name));
                    var info=String.Format("{0}개 · {1:N0} 바이트\n{2}",items.Length,items.Sum(i=>i.Size),names);
                    Ask(first.Kind==0?"파일을 저장하고 클립보드에 복사할까요?":"클립보드를 교체할까요?",info,"받기",StartReceive);
                });
            });
        };
        FormClosed+=delegate { timer.Dispose(); wire.Stop(); };
    }
    void Ask(string heading,string message,string button,Action next) {
        asking=true; title.Text=heading; detail.Text=message; accepted=next;
        allow.Text=button; allow.Visible=true; TopMost=true; cancel.Focus();
    }
    void Report(string name,long position,long length) {
        lock(gate) {
            if(label!=name || position<done) { baseline=position; started=clock.ElapsedMilliseconds; }
            label=name; done=position; total=length;
        }
    }
    void Post(Action action) {
        try { BeginInvoke((Action)delegate {
            if(finished || IsDisposed) return;
            try { action(); } catch(Exception e) { Finish(e.Message,false); }
        }); } catch(InvalidOperationException) {}
    }
    void Work(Action action) {
        ThreadPool.QueueUserWorkItem(delegate {
            try { action(); }
            catch(Exception e) { Post(delegate { Finish(e is OperationCanceledException?"상대방이 취소했거나 연결이 끊겼습니다.":e.Message,false); }); }
        });
    }
    void StartSend() {
        try {
            items=TransferItem.Snapshot(files);
            Work(delegate {
                exchange.Send(items);
                Post(delegate { Finish("상대방 클립보드에 복사했습니다. 대상 창에서 Ctrl+V를 누르세요.",true); });
            });
        } catch(Exception e) { Finish(e.Message,false); }
    }
    void StartReceive() {
        Work(delegate {
            StringCollection paths=exchange.Receive(items);
            Post(delegate {
                wire.Check();
                var first=items[0];
                if(first.Kind==0) Clipboard.SetFileDropList(paths);
                else if(first.Kind==1) Clipboard.SetText(TransferItem.Utf8.GetString(first.Data));
                else using(var image=first.ToBitmap()) Clipboard.SetImage(image);
                wire.Ack();
                Finish("대상 창에서 Ctrl+V를 누르세요."+(paths.Count>0?"\n"+Path.GetDirectoryName(paths[0]):""),true);
            });
        });
    }
    void Finish(string text,bool ok) {
        if(finished) return;
        finished=true; TopMost=false; allow.Visible=false;
        title.Text=ok?"전송 완료":"전송 중단";
        detail.Text=text; cancel.Text="닫기"; bar.Value=ok?1000:0;
        started=clock.ElapsedMilliseconds;
        wire.Stop();
    }
    public static void Run(TransferChannel wire,bool send,bool client,string peer,string[] files) {
        try { using(var form=new TransferWindow(wire,send,client,peer,files)) Application.Run(form); }
        finally { wire.End(); }
    }
}

#if TRANSFER_HOST
static class TransferHost {
    [STAThread]
    static void Main(string[] args) {
        if(args.Length<2) return;
        Application.EnableVisualStyles();
        using(var output=new BinaryWriter(Console.OpenStandardOutput())) {
            var channel=new TransferChannel(0,delegate(byte[] data) {
                lock(output) { output.Write((ushort)data.Length); output.Write(data); output.Flush(); }
            });
            ThreadPool.QueueUserWorkItem(delegate {
                try {
                    using(var input=new BinaryReader(Console.OpenStandardInput())) {
                        while(!channel.Closed) {
                            int n=input.ReadUInt16();
                            if(n==0 || n>TransferChannel.Chunk) break;
                            var data=input.ReadBytes(n);
                            if(data.Length!=n) break;
                            channel.Push(data);
                        }
                    }
                } catch(IOException) {} finally { channel.Stop(); }
            });
            TransferWindow.Run(channel,args[0]=="send",false,args[1],args.Skip(2).ToArray());
        }
    }
}
#endif
