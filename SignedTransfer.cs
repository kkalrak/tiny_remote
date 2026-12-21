using System;
using System.IO;
using System.Linq;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Text;
using Microsoft.Win32;

// The dedicated client package contains only the viewer's public key.
// A fresh signed transcript binds both keys, both nonces and the requested direction.
sealed partial class TransferChannel {
    const string QuickRoot = @"Software\TinyRemote\SignedTransfers";
    const string KeyPrefix = "TinyRemote-Transfers-v1-";
    ECDsaCng signer, verifier;
    byte[] transcript;
    long outgoing, incoming;
    bool remoteSide;

    static byte[] PublicKey(ECDsaCng key) {
        return key.Key.Export(CngKeyBlobFormat.EccPublicBlob);
    }
    static byte[] Nonce() {
        var data=new byte[32];
        using(var rng=RandomNumberGenerator.Create()) rng.GetBytes(data);
        return data;
    }
    byte[] Expected(int length,int timeout=15000) {
        var data=RawRead(timeout);
        if(data.Length!=length) throw new AuthenticationException();
        return data;
    }
    byte[] SignedBytes(bool fromClient,long number,byte[] body) {
        using(var data=new MemoryStream())
        using(var w=new BinaryWriter(data)) {
            w.Write(transcript);
            w.Write(fromClient);
            w.Write(number);
            w.Write(body);
            return data.ToArray();
        }
    }
    void Verify(byte[] signature,byte[] body) {
        if(!verifier.VerifyData(SignedBytes(!remoteSide,incoming++,body),signature))
            throw new AuthenticationException("Invalid transfer signature");
    }
    byte[] Sign(byte[] body) {
        return signer.SignData(SignedBytes(remoteSide,outgoing++,body));
    }
    internal void SignedHandshake(bool client,bool sending,ECDsaCng identity,byte[] pin,
                                  Func<byte[],bool> register) {
        remoteSide=client;
        signer=identity;
        byte[] local=PublicKey(identity), remote, first, second;
        var magic=Encoding.ASCII.GetBytes("TinyRemote-Signed-v1");
        if(client) {
            if(pin==null) throw new AuthenticationException();
            first=Expected(magic.Length+32);
            if(!first.Take(magic.Length).SequenceEqual(magic)) throw new AuthenticationException();
            remote=pin;
            second=Nonce().Concat(local).ToArray();
            write(second);
        } else {
            first=magic.Concat(Nonce()).ToArray();
            write(first);
            second=Expected(32+72);
            remote=second.Skip(32).ToArray();
            if(pin!=null && !pin.SequenceEqual(remote)) throw new AuthenticationException("Client identity changed");
        }
        if(remote.Length!=72 || local.SequenceEqual(remote)) throw new AuthenticationException();
        using(var pub=CngKey.Import(remote,CngKeyBlobFormat.EccPublicBlob)) {
            if(pub.Algorithm!=CngAlgorithm.ECDsaP256) throw new AuthenticationException();
            verifier=new ECDsaCng(pub);
        }
        transcript=first.Concat(second).Concat(client?remote:local)
            .Concat(new byte[]{(byte)(client==sending?1:2)}).ToArray();
        var empty=new byte[0];
        if(client) {
            write(Sign(empty));
            Verify(Expected(64,300000),empty);
            write(Sign(empty));
        } else {
            Verify(Expected(64),empty);
            Check();
            if(pin==null && (register==null || !register(remote))) throw new OperationCanceledException();
            Check();
            write(Sign(empty));
            Verify(Expected(64),empty);
        }
        Check();
        Paired=true;
    }
    bool TrySigned(string peer,bool client,bool sending,Func<bool> approve) {
        string file=Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"viewer-"+peer+".pub");
        string path=QuickRoot+@"\Viewer\"+peer;
        using(var settings=client?null:Registry.CurrentUser.OpenSubKey(path,true)) {
            byte[] pin;
            if(client) {
                if(!File.Exists(file)) return false;
                pin=File.ReadAllBytes(file);
            } else {
                if(settings==null) return false;
                pin=(byte[])settings.GetValue("ClientKey");
            }
            string name=KeyPrefix+(client?"Client":"Viewer");
            using(var key=client && !CngKey.Exists(name)
                ? CngKey.Create(CngAlgorithm.ECDsaP256,name) : CngKey.Open(name)) {
                var identity=new ECDsaCng(key);
                SignedHandshake(client,sending,identity,pin,delegate(byte[] remote) {
                    if(!approve()) return false;
                    Check();
                    settings.SetValue("ClientKey",remote,RegistryValueKind.Binary);
                    return true;
                });
            }
            return true;
        }
    }
}
