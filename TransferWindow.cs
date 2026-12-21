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
    readonly string agentMode, payload;
    readonly Action<byte,byte,uint> notify;
    byte phase;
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

    public TransferWindow(TransferChannel channel,bool send,bool remote,string peer,string[] paths,
        string mode=null,string value=null,Action<byte,byte,uint> progress=null) {
        wire=channel; sending=send; client=remote; files=paths;
        agentMode=mode; payload=value; notify=progress;
        exchange=new Exchange(wire,folder,Report);
        Text="Tiny Remote   ·   "+peer+"   ·   "+(send?"보내기":"받기")+(mode==null?"":" · MCP");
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
            if(wire.Closed) { Finish("전송이 취소되었거나 연결이 끊겼습니다.",false,6); return; }
            if(asking) return;
            lock(gate) {
                title.Text=label;
                bar.Value=total==0?0:(int)(done*1000.0/total);
                if(notify!=null && phase!=0) notify(phase,(byte)(bar.Value/10),
                    (uint)Math.Min(UInt32.MaxValue,(done-baseline)*1000.0/Math.Max(1,clock.ElapsedMilliseconds-started)));
                detail.Text=total==0?"상대방의 확인을 기다리고 있습니다.":String.Format("{0:P1}    {1:N2} / {2:N2} MiB    {3:N2} MiB/s",
                    (double)done/total,done/1048576.0,total/1048576.0,
                    (done-baseline)/1048576.0*1000/Math.Max(1,clock.ElapsedMilliseconds-started));
            }
        };
        Shown+=delegate {
            timer.Start();
            Work(delegate {
                try { wire.PairIfConfigured(peer,client,sending,delegate {
                    using(var consent=new ManualResetEvent(false)) {
                        Post(delegate {
                            Ask("이 PC의 전송을 계속 허용할까요?",
                                peer+" · 클립보드와 파일을 양방향으로 전송합니다.\n에이전트 요청도 포함하며 내용은 암호화되지 않습니다.",
                                "허용",delegate { consent.Set(); });
                        });
                        while(!consent.WaitOne(100)) if(wire.Closed) return false;
                        return !wire.Closed;
                    }
                }); }
                catch(Exception e) {
                    throw new IOException("전송 인증 실패 · 상대 PC의 등록 정보를 확인하세요. " + e.Message,e);
                }
                Post(delegate {
                    wire.Check();
                    if(wire.Paired) Text+=" · 인증됨";
                    BeginTransfer(mode,value);
                });
            });
        };
        FormClosed+=delegate { timer.Dispose(); wire.Stop(); if(!finished && notify!=null) notify(6,0,0); };
    }
    void BeginTransfer(string mode,string value) {
            if(sending) {
                if(wire.Paired) StartSend();
                else if(client) Ask("메인 PC에서 클립보드를 요청했습니다.","현재 복사한 텍스트, 이미지 또는 파일을 이 PC에서 보냅니다.\n내용과 상대방을 확인하세요.","보내기",StartSend);
                else if(mode!=null) {
                    var file=mode=="mcp-file-send";
                    var info=value.Length>0?value:(file?"탐색기에서 복사한 파일":"현재 클립보드의 텍스트 또는 이미지");
                    var preview=new TextBox { ReadOnly=true, Multiline=true, ScrollBars=ScrollBars.Vertical,
                        Bounds=detail.Bounds, Text=info };
                    Controls.Add(preview);
                    detail.Hide();
                    Ask(file?"에이전트가 파일 전송을 요청했습니다.":"에이전트가 클립보드 전송을 요청했습니다.",info,"보내기",delegate {
                        preview.Dispose(); detail.Show(); StartSend();
                    });
                }
                else StartSend();
            } else Work(delegate {
                items=exchange.Manifest();
                if(mode!=null && (mode=="mcp-file-receive")!=(items[0].Kind==0))
                    throw new InvalidDataException("요청한 클립보드 형식과 다릅니다.");
                Post(delegate {
                    if(wire.Paired) { StartReceive(); return; }
                    var first=items[0];
                    var names=String.Join(", ",items.Select(i=>i.Name));
                    var info=String.Format("{0}개 · {1:N0} 바이트\n{2}",items.Length,items.Sum(i=>i.Size),names);
                    Ask(first.Kind==0?"파일을 저장하고 클립보드에 복사할까요?":"클립보드를 교체할까요?",info,"받기",StartReceive);
                });
            });
    }
    void Ask(string heading,string message,string button,Action next) {
        if(notify!=null) notify(1,0,0);
        asking=true; title.Text=heading; detail.Text=message; accepted=next;
        allow.Text=button; allow.Visible=true; TopMost=true; cancel.Focus();
    }
    void Report(string name,long position,long length) {
        lock(gate) {
            phase=(byte)(name.StartsWith("준비")?2:name.StartsWith("검증")?4:length==0?1:3);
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
            if(agentMode=="mcp-clipboard-send" && payload.Length>0) {
                var bytes=TransferItem.Utf8.GetBytes(payload);
                items=new[]{new TransferItem {Name="텍스트", Kind=1, Data=bytes, Size=bytes.Length}};
            } else if(agentMode=="mcp-file-send" && payload.Length>0) {
                items=new[]{TransferItem.FileItem(payload)};
            } else {
                if(agentMode!=null && (agentMode=="mcp-file-send")!=Clipboard.ContainsFileDropList())
                    throw new InvalidDataException("요청한 클립보드 형식과 다릅니다.");
                items=TransferItem.Snapshot(files);
                if(agentMode!=null && (agentMode=="mcp-file-send")!=(items[0].Kind==0))
                    throw new InvalidDataException("클립보드 형식이 변경됐습니다.");
            }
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
    void Finish(string text,bool ok,byte failure=7) {
        if(finished) return;
        finished=true; TopMost=false; allow.Visible=false;
        if(notify!=null) notify(ok?(byte)5:failure,ok?(byte)100:(byte)0,0);
        title.Text=ok?"전송 완료":"전송 중단";
        detail.Text=text; cancel.Text="닫기"; bar.Value=ok?1000:0;
        started=clock.ElapsedMilliseconds;
        wire.Stop();
    }
    public static void Run(TransferChannel wire,bool send,bool client,string peer,string[] files,
        string mode=null,string value=null,Action<byte,byte,uint> progress=null) {
        try { using(var form=new TransferWindow(wire,send,client,peer,files,mode,value,progress)) Application.Run(form); }
        finally { wire.End(); }
    }
}

#if TRANSFER_HOST
static class TransferHost {
    [STAThread]
    static void Main(string[] args) {
        if(args.Length<2) return;
        Application.EnableVisualStyles();
        using(var output=new BinaryWriter(Console.OpenStandardOutput()))
        using(var input=new BinaryReader(Console.OpenStandardInput())) {
            string mode=null,value=null;
            Action<byte,byte,uint> progress=null;
            if(args[0].StartsWith("mcp-")) {
                mode=args[0];
                try {
                    int length=input.ReadInt32();
                    if(length<0 || length>1048576) return;
                    var data=input.ReadBytes(length);
                    if(data.Length!=length) return;
                    value=TransferItem.Utf8.GetString(data);
                } catch(IOException) {return;}
                progress=delegate(byte state,byte percent,uint speed) {
                    try {
                        lock(output) {
                            output.Write(UInt16.MaxValue);
                            output.Write(state); output.Write(percent); output.Write(speed);
                            output.Flush();
                        }
                    } catch(IOException) { }
                };
            }
            var channel=new TransferChannel(0,delegate(byte[] data) {
                lock(output) { output.Write((ushort)data.Length); output.Write(data); output.Flush(); }
            });
            ThreadPool.QueueUserWorkItem(delegate {
                try {
                    while(!channel.Closed) {
                            int n=input.ReadUInt16();
                            if(n==0 || n>TransferChannel.Chunk) break;
                            var data=input.ReadBytes(n);
                            if(data.Length!=n) break;
                            channel.Push(data);
                    }
                } catch(IOException) {} catch(ObjectDisposedException) {} finally { channel.Stop(); }
            });
            TransferWindow.Run(channel,args[0]=="send" || args[0].EndsWith("-send"),false,args[1],
                args.Skip(2).ToArray(),mode,value,progress);
        }
    }
}
#endif
