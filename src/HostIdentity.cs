using System.Formats.Asn1;
using System.Net;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;

// One private signing key per user and host. It never leaves the host.
// Use a direct issuer so Windows TLS does not populate the OS intermediate store.
static class HostIdentity
{
    const string FileName="host-authority-v1.bin";
    static string Store(bool testing)=>Path.Combine(LocalIdentity.DirectoryPath(testing),FileName);

    static X509Extension PrivateNames(bool testing)
    {
        var w=new AsnWriter(AsnEncodingRules.DER);
        var permitted=new Asn1Tag(TagClass.ContextSpecific,0,true);
        w.PushSequence();
        w.PushSequence(permitted);
        void Network(byte[] ipAndMask) {
            w.PushSequence();
            w.WriteOctetString(ipAndMask,new Asn1Tag(TagClass.ContextSpecific,7));
            w.PopSequence();
        }
        if(testing) Network([127,0,0,0,255,0,0,0]);
        else {
            Network([10,0,0,0,255,0,0,0]);
            Network([172,16,0,0,255,240,0,0]);
            Network([192,168,0,0,255,255,0,0]);
        }
        // No public DNS names. LanBridge itself only issues IP SANs.
        w.PushSequence();
        w.WriteCharacterString(UniversalTagNumber.IA5String,"lanbridge.invalid",new Asn1Tag(TagClass.ContextSpecific,2));
        w.PopSequence();
        w.PopSequence(permitted);
        w.PopSequence();
        return new X509Extension("2.5.29.30",w.Encode(),true);
    }
    static CertificateRequest Request(string name,RSA key,int? depth)
    {
        // Only the IP SAN identifies the server; an IP in CN can be treated as a DNS name.
        var req=new CertificateRequest(depth.HasValue?"CN="+name:"O=LanBridge",key,HashAlgorithmName.SHA256,RSASignaturePadding.Pkcs1);
        req.CertificateExtensions.Add(new X509BasicConstraintsExtension(depth.HasValue,depth.HasValue,depth??0,true));
        req.CertificateExtensions.Add(new X509KeyUsageExtension(depth.HasValue
            ?X509KeyUsageFlags.KeyCertSign|X509KeyUsageFlags.CrlSign
            :X509KeyUsageFlags.DigitalSignature|X509KeyUsageFlags.KeyEncipherment,true));
        req.CertificateExtensions.Add(new X509SubjectKeyIdentifierExtension(req.PublicKey,false));
        req.CertificateExtensions.Add(new X509EnhancedKeyUsageExtension(
            new OidCollection{new Oid("1.3.6.1.5.5.7.3.1")},false));
        return req;
    }

    static byte[] Create(bool testing)
    {
        var id=Convert.ToHexString(RandomNumberGenerator.GetBytes(6));
        var os=OperatingSystem.IsMacOS()?"Mac":"Windows";
        using var rootKey=RSA.Create(3072);
        var now=DateTimeOffset.UtcNow;
        var req=Request($"LanBridge {os} {id}",rootKey,0);
        req.CertificateExtensions.Add(PrivateNames(testing));
        using var root=req.CreateSelfSigned(now.AddDays(-1),now.AddYears(5));
        var secret=rootKey.ExportPkcs8PrivateKey();
        try {
            var publicPart=Encoding.ASCII.GetBytes(root.ExportCertificatePem());
            var result=new byte[4+publicPart.Length+secret.Length];
            BitConverter.TryWriteBytes(result.AsSpan(),publicPart.Length);
            publicPart.CopyTo(result,4);
            secret.CopyTo(result,4+publicPart.Length);
            return result;
        } finally {CryptographicOperations.ZeroMemory(secret);}
    }

    static LocalIdentity Issue(byte[] data,IPAddress ip,bool testing)
    {
        int length=BitConverter.ToInt32(data);
        if(length<1||length>=data.Length-4)throw new CryptographicException();
        var certs=new X509Certificate2Collection();
        certs.ImportFromPem(Encoding.ASCII.GetString(data,4,length));
        using var root=certs[0];
        var signer=root;
        using var signerKey=RSA.Create();
        signerKey.ImportPkcs8PrivateKey(data.AsSpan(4+length),out _);
        if(!signer.Extensions["2.5.29.30"]!.RawData.AsSpan().SequenceEqual(PrivateNames(testing).RawData))
            throw new CryptographicException();
        using var key=RSA.Create(2048);
        var req=Request(ip.ToString(),key,null);
        var san=new SubjectAlternativeNameBuilder();
        san.AddIpAddress(ip);
        req.CertificateExtensions.Add(san.Build());
        req.CertificateExtensions.Add(X509AuthorityKeyIdentifierExtension.CreateFromCertificate(signer,true,false));
        var now=DateTimeOffset.UtcNow;
        var end=new DateTimeOffset(signer.NotAfter.ToUniversalTime()).AddMinutes(-1);
        if(end<=now.AddHours(1))throw new CryptographicException("Host certificate expired");
        var signing=X509SignatureGenerator.CreateForRSA(signerKey,RSASignaturePadding.Pkcs1);
        using var leaf=req.Create(signer.SubjectName,signing,now.AddMinutes(-10),
            end<now.AddDays(90)?end:now.AddDays(90),RandomNumberGenerator.GetBytes(16));
        using var withKey=leaf.CopyWithPrivateKey(key);
        using var chain=new X509Chain();
        chain.ChainPolicy.TrustMode=X509ChainTrustMode.CustomRootTrust;
        chain.ChainPolicy.CustomTrustStore.Add(root);

        chain.ChainPolicy.RevocationMode=X509RevocationMode.NoCheck;
        chain.ChainPolicy.DisableCertificateDownloads=true;
        chain.ChainPolicy.ApplicationPolicy.Add(new Oid("1.3.6.1.5.5.7.3.1"));
        if(!chain.Build(leaf)||chain.ChainElements.Count!=2)throw new CryptographicException("Invalid host chain: "+string.Join(",",chain.ChainStatus.Select(s=>s.Status)));
        // Schannel requires a Windows key handle associated with the certificate.
        byte[] pfx=withKey.Export(X509ContentType.Pkcs12);
        try {
            var server=X509CertificateLoader.LoadPkcs12(pfx,null);
            return new(server,root.RawData,root.GetNameInfo(X509NameType.SimpleName,false),
                root.GetCertHashString(HashAlgorithmName.SHA256),
                end.ToLocalTime().ToString("yyyy-MM-dd"));
        } finally {CryptographicOperations.ZeroMemory(pfx);}
    }

    // An unreadable or invalid identity must never trigger a new CA or a fallback.
    static byte[]? ReadIdentity(string path,bool testing)
    {
        byte[] sealedData;
        try { sealedData=File.ReadAllBytes(path); }
        catch(FileNotFoundException) { return null; }
        catch(DirectoryNotFoundException) { return null; }
        return Protect(sealedData,false,testing);
    }

    public static LocalIdentity Load(IPAddress ip,bool testing)
    {
        // Do not rely on a browser treating name constraints on a trust anchor as mandatory.
        bool lan=ip.GetAddressBytes() is [10, ..] or [192,168,..] or [172,>=16 and <=31,..];
        if(ip.AddressFamily!=System.Net.Sockets.AddressFamily.InterNetwork ||
            !(testing?IPAddress.IsLoopback(ip):lan))throw new CryptographicException("Unsupported address");
        var path=Store(testing);
        var bytes=ReadIdentity(path,testing);
        bool save=bytes==null;
        // Only consult the old, potentially virtualized store on first use.
        // Verify the chain below before publishing the encrypted copy. Keep the original.
        if(save && OperatingSystem.IsWindows())
            bytes=ReadIdentity(Path.Combine(LocalIdentity.LegacyWindowsDirectory(testing),FileName),testing);
        bytes??=Create(testing);
        try {
            var identity=Issue(bytes,ip,testing);
            if(save) {
                try {
                    var sealedData=Protect(bytes,true,testing);
                    var options=new FileStreamOptions {Mode=FileMode.CreateNew,Access=FileAccess.Write,Share=FileShare.None};
                    if(!OperatingSystem.IsWindows())options.UnixCreateMode=UnixFileMode.UserRead|UnixFileMode.UserWrite;
                    var temp=path+"."+Guid.NewGuid().ToString("N");
                    try {
                        using(var output=new FileStream(temp,options))output.Write(sealedData);
                        File.Move(temp,path,false);
                    } finally {if(File.Exists(temp))File.Delete(temp);}
                } catch {identity.Server.Dispose();throw;}
            }
            return identity;
        } finally {CryptographicOperations.ZeroMemory(bytes);}
    }

    static byte[] Protect(byte[] bytes,bool encrypt,bool testing)
    {
#if WINDOWS
        return encrypt?ProtectedData.Protect(bytes,null,DataProtectionScope.CurrentUser)
            :ProtectedData.Unprotect(bytes,null,DataProtectionScope.CurrentUser);
#else
        if(testing)return bytes;
        if(!OperatingSystem.IsMacOS())throw new PlatformNotSupportedException();
        var key=KeychainKey(encrypt);
        try {
            using var aes=new AesGcm(key,16);
            if(encrypt) {
                var output=new byte[28+bytes.Length];
                RandomNumberGenerator.Fill(output.AsSpan(0,12));
                aes.Encrypt(output.AsSpan(0,12),bytes,output.AsSpan(28),output.AsSpan(12,16));
                return output;
            }
            var plain=new byte[bytes.Length-28];
            aes.Decrypt(bytes.AsSpan(0,12),bytes.AsSpan(28),bytes.AsSpan(12,16),plain);
            return plain;
        } finally {CryptographicOperations.ZeroMemory(key);}
#endif
    }
#if !WINDOWS
    const string Security="/System/Library/Frameworks/Security.framework/Security";
    [DllImport(Security)] static extern int SecKeychainFindGenericPassword(nint search,uint serviceLen,byte[] service,
        uint accountLen,byte[] account,out uint size,out nint data,nint item);
    [DllImport(Security)] static extern int SecKeychainAddGenericPassword(nint keychain,uint serviceLen,byte[] service,
        uint accountLen,byte[] account,uint size,byte[] data,nint item);
    [DllImport(Security)] static extern int SecKeychainItemFreeContent(nint attrs,nint data);
    static byte[] KeychainKey(bool allowCreate)
    {
        byte[] service="local.lanbridge.desktop"u8.ToArray(), account="LAN signer protection v1"u8.ToArray();
        var status=SecKeychainFindGenericPassword(0,(uint)service.Length,service,(uint)account.Length,account,out var n,out var ptr,0);
        if(status==0) {
            try {
                if(n!=32)throw new CryptographicException();
                var key=new byte[32];
                Marshal.Copy(ptr,key,0,key.Length);
                return key;
            } finally {SecKeychainItemFreeContent(0,ptr);}
        }
        if(status==-25300 && allowCreate) {
            var key=RandomNumberGenerator.GetBytes(32);
            if(SecKeychainAddGenericPassword(0,(uint)service.Length,service,(uint)account.Length,account,32,key,0)==0)return key;
            CryptographicOperations.ZeroMemory(key);
        }
        throw new CryptographicException("Keychain unavailable");
    }
#endif
}
