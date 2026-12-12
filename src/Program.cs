using System.Buffers;
using System.Diagnostics;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.AspNetCore.Server.Kestrel.Core;

internal static class Program
{
    [STAThread]
    static void Main(string[] args)
    {
        bool silent=args.Contains("--no-browser"), testing=args.Contains("--loopback");
#if WINDOWS
        if(!silent || (testing && args.Contains("--tray"))) {
            try { WindowsTray.Run(testing,silent); }
            catch(Exception ex) {
                if(silent) throw;
                MessageBox.Show("无法启动近传。请检查网络和系统权限。\n"+ex.Message,
                    "近传",MessageBoxButtons.OK,MessageBoxIcon.Error);
                Environment.ExitCode=1;
            }
            return;
        }
#endif
        var bridge=new Bridge(testing);
        // AppKit must stay on the process's original main thread.
        var manager=bridge.Start().GetAwaiter().GetResult();
        var shutdown=bridge.WaitForExit();
        if(OperatingSystem.IsMacOS() && !silent && !args.Contains("--console")) {
            MacMenu.Run(manager,bridge.Quit,shutdown);
        } else {
            Console.WriteLine("近传  LanBridge   |   关闭此窗口会结束共享\n");
            Console.WriteLine("本机管理地址（请勿转发）\n"+manager);
            if(!silent) try { Process.Start(new ProcessStartInfo(manager){UseShellExecute=true}); }
            catch { Console.WriteLine("请复制上方地址到本机浏览器。"); }
        }
        shutdown.GetAwaiter().GetResult();
    }
}

sealed class Bridge(bool testing)
{
    record Adapter(IPAddress Ip, IPAddress Mask, string Name, bool Gateway);
    record Device(string Key, string Id, string Ip, string Name, string Code, DateTime Deadline)
    {
        public CancellationTokenSource Stop { get; } = new();
        public string Label { get; set; } = Name;
    }
    record Item(string Id, string Name, long Size, string? Text, string Owner, FileStream? File);
    const int Capacity = 3; // additional browser sessions, excluding the host
    const long Limit = 4L << 30;
    readonly Lock gate = new();
    readonly SemaphoreSlim config = new(1, 1);
    readonly string admin = Secret();
    readonly List<Item> items = [];
    readonly Queue<DateTime> attempts = new();
    readonly Dictionary<(string Session,string Owner),long> writing = [];
    readonly Dictionary<string,Device> guests = [];
    readonly List<Device> pending = [];
    WebApplication? local, remote;
    X509Certificate2? cert;
    string? address, fingerprint, pin;
    string generation = Secret();
    int serial;
    DateTime expires, inviteUntil;
    CancellationTokenSource stop = new();
    static DateTime Now => DateTime.UtcNow;
    static string Secret() => Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
    static string Code() => RandomNumberGenerator.GetInt32(1000000).ToString("D6");
    static IResult Error(int status, string msg) => Results.Text(msg, statusCode:status);
    static IResult Deny() => Error(403,"配对已失效，请重新连接");
    static bool Private(IPAddress ip) => ip.AddressFamily == AddressFamily.InterNetwork &&
        ip.GetAddressBytes() is [10, ..] or [192,168,..] or [172, >=16 and <=31,..];

    Adapter[] Networks()
    {
        if (testing) return [new(IPAddress.Loopback,IPAddress.Parse("255.0.0.0"),"Loopback",true)];
        return NetworkInterface.GetAllNetworkInterfaces()
            .Where(n => n.OperationalStatus == OperationalStatus.Up &&
                (n.NetworkInterfaceType is NetworkInterfaceType.Wireless80211 or NetworkInterfaceType.Ethernet or NetworkInterfaceType.GigabitEthernet
                 || (OperatingSystem.IsMacOS() && n.Name.StartsWith("en",StringComparison.Ordinal))))
            .SelectMany(n => {
                var info = n.GetIPProperties();
                bool preferred = OperatingSystem.IsMacOS() ? n.Name.StartsWith("en",StringComparison.Ordinal)
                    : info.GatewayAddresses.Any(g=>Private(g.Address));
                return info.UnicastAddresses.Where(u => Private(u.Address))
                    .Select(u => new Adapter(u.Address,u.IPv4Mask,n.Name,preferred));
            }).OrderByDescending(n=>n.Gateway).ToArray();
    }

    static bool SameNetwork(Adapter net, IPAddress? ip)
    {
        if (ip == null || (!Private(ip) && !IPAddress.IsLoopback(ip))) return false;
        var mask = net.Mask.GetAddressBytes();
        var a = net.Ip.GetAddressBytes();
        var b = ip.GetAddressBytes();
        return b.Length == 4 && mask[0] != 0 && Enumerable.Range(0,4).All(i=>(a[i]&mask[i])==(b[i]&mask[i]));
    }

    public async Task<string> Start()
    {
        local = Server(null,null);
        await local.StartAsync();
        local.Lifetime.ApplicationStopping.Register(()=>{lock(gate) Clear();});
        return local.Urls.Single() + "/#" + admin;
    }
    public void Quit() => local!.Lifetime.StopApplication();

    public async Task WaitForExit()
    {
        using var timer = new System.Threading.Timer(_=>{lock(gate) Expire();},null,1000,1000);
        await local!.WaitForShutdownAsync();
        await config.WaitAsync();
        try { await CloseRemote(); } finally { config.Release(); }
        await local!.DisposeAsync();
    }

    WebApplication Server(Adapter? net, X509Certificate2? tls)
    {
        bool host = net == null;
        var b = WebApplication.CreateSlimBuilder(new WebApplicationOptions {
            Args=[], ContentRootPath=AppContext.BaseDirectory, EnvironmentName="Production"
        });
        b.Logging.ClearProviders();
        b.WebHost.ConfigureKestrel(o=>{
            o.AddServerHeader=false;
            o.Limits.MaxRequestBodySize=Limit;
            o.Limits.MaxConcurrentConnections=48;
            o.Listen(net?.Ip ?? IPAddress.Loopback,0,listen=>{
                listen.Protocols=HttpProtocols.Http1;
                if(tls!=null) listen.UseHttps(tls);
            });
        });
        var app=b.Build();
        app.Use(async (ctx,next)=>{
            var conn=ctx.Connection;
            var target=$"{conn.LocalIpAddress}:{conn.LocalPort}";
            var req=ctx.Request;
            if (req.Host.Value!=target || (net!=null && !SameNetwork(net,conn.RemoteIpAddress)) ||
                (req.Method=="POST" && req.Headers.Origin.ToString()!=req.Scheme+"://"+target)) {
                ctx.Response.StatusCode=403; return;
            }
            var h=ctx.Response.Headers;
            h.CacheControl="no-store";
            h["Referrer-Policy"]="same-origin";
            h["X-Content-Type-Options"]="nosniff";
            h["Content-Security-Policy"]="default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'; style-src 'self' 'unsafe-inline'";
            try { await next(); }
            catch (OperationCanceledException) { ctx.Abort(); }
            catch (Exception) {
                if(ctx.Response.HasStarted) ctx.Abort();
                else {ctx.Response.StatusCode=500;await ctx.Response.WriteAsync("操作未完成，请重试");}
            }
        });
        foreach(var (file,mime) in new[]{("index.html","text/html; charset=utf-8"),("app.js","text/javascript"),("qr.js","text/javascript"),("style.css","text/css"),("icon.svg","image/svg+xml")}) {
            using var stream=typeof(Bridge).Assembly.GetManifestResourceStream("LanBridge.web."+file)!;
            using var ms=new MemoryStream();
            stream.CopyTo(ms);
            byte[] bytes=ms.ToArray();
            app.MapGet(file=="index.html"?"/":"/"+file,()=> Results.Bytes(bytes,mime));
        }
        app.MapPost("/api/{op}", (HttpContext c,string op)=>Handle(c,op,host));
        return app;
    }

    void Clear()
    {
        stop.Cancel();
        stop=new();
        foreach(var i in items) i.File?.Dispose();
        items.Clear();
        writing.Clear();
        generation=Secret();
        foreach(var d in guests.Values) d.Stop.Cancel();
        guests.Clear();
        pending.Clear();
        serial=0;
        pin=null;
    }
    void OpenInvite()
    {
        var previous=pin;
        do { pin=Code(); } while(pin==previous);
        inviteUntil=Now.AddMinutes(5);
    }
    void Disconnect(Device d)
    {
        guests.Remove(d.Key);
        d.Stop.Cancel();
        foreach(var i in items.Where(i=>i.Owner==d.Id)) i.File?.Dispose();
        items.RemoveAll(i=>i.Owner==d.Id);
        if(guests.Count==0) EndSession();
        else if(guests.Count==Capacity-1) OpenInvite();
    }
    void Expire()
    {
        pending.RemoveAll(d=>d.Deadline<=Now);
        if(pin!=null && inviteUntil<=Now) {
            if(guests.Count==0) EndSession();
            else OpenInvite();
        }
        if(guests.Count>0 && expires<=Now) EndSession();
    }
    void EndSession()
    {
        Clear();
        // Let the final response leave the guest socket before retiring the listener.
        var oldGeneration=generation;
        _=Task.Run(async ()=>{
            await Task.Delay(500);
            await config.WaitAsync();
            try {
                lock(gate) if(generation!=oldGeneration) return;
                await CloseRemote();
            } finally { config.Release(); }
        });
    }
    async Task CloseRemote()
    {
        lock(gate) { Clear(); address=fingerprint=null; }
        if(remote!=null) {
            await remote.StopAsync(TimeSpan.FromSeconds(2));
            await remote.DisposeAsync();
            remote=null;
        }
        cert?.Dispose();cert=null;
    }
    async Task<IResult> Configure(string op,string ip)
    {
        await config.WaitAsync();
        try {
            if(op=="off") { await CloseRemote(); return Results.Ok(); }
            var net=Networks().FirstOrDefault(n=>n.Ip.ToString()==ip);
            if(net==null) return Error(400,"找不到这个局域网地址，请刷新后重试");
            lock(gate) if(pin!=null || guests.Count>0) return Error(409,"已经开启，请先结束当前连接");
            if(remote!=null) await CloseRemote();
            using var key=RSA.Create(2048);
            var req=new CertificateRequest("CN=LanBridge",key,HashAlgorithmName.SHA256,RSASignaturePadding.Pkcs1);
            var san=new SubjectAlternativeNameBuilder();
            san.AddIpAddress(net.Ip);
            req.CertificateExtensions.Add(san.Build());
            req.CertificateExtensions.Add(new X509EnhancedKeyUsageExtension(new OidCollection {new Oid("1.3.6.1.5.5.7.3.1")},false));
            using var generated=req.CreateSelfSigned(Now.AddMinutes(-5),Now.AddDays(1));
            cert=X509CertificateLoader.LoadPkcs12(generated.Export(X509ContentType.Pfx),null);
            remote=Server(net,cert);
            await remote.StartAsync();
            lock(gate) {
                address=remote.Urls.Single();
                fingerprint=cert.GetCertHashString(HashAlgorithmName.SHA256);
                OpenInvite(); attempts.Clear();
            }
            return Results.Ok();
        } catch(Exception) {
            await CloseRemote();
            return Error(500,"无法开启 HTTPS，请确认网卡可用后重试");
        } finally { config.Release(); }
    }

    bool Valid(string token,string ip,bool host) => host ? token==admin :
        guests.TryGetValue(token,out var device) && device.Ip==ip;
    async Task<IResult> Handle(HttpContext c,string op,bool host)
    {
        var req=c.Request;
        var ip=c.Connection.RemoteIpAddress!.ToString();
        var token=req.Headers["X-Session"].ToString();
        var value=req.Headers["X-Value"].ToString();
        if(op=="download") {
            if(req.ContentLength is not (>=1 and <512) || !req.HasFormContentType) return Deny();
            var form=await req.ReadFormAsync();
            token=form["session"].ToString(); value=form["id"].ToString();
        }
        if(host && token!=admin) return Deny();
        if(host && op is "on" or "off") return await Configure(op,value);
        if(host && op=="quit") {
            _=Task.Run(async ()=>{await Task.Delay(350); local!.Lifetime.StopApplication();});
            return Results.Ok();
        }
        if(host && op=="networks")
            return Results.Json(Networks().Select(n=>new {ip=n.Ip.ToString(),name=n.Name}));
        string gen,owner;
        CancellationToken end;
        lock(gate) {
            Expire();
            if(!host && op=="join") {
                if(guests.Count+pending.Count>=Capacity) return Error(409,"3 个接入名额已满，请在主机上管理设备");
                if(pin==null) return Error(409,"请在主机上开启配对");
                while(attempts.TryPeek(out var t)&&t<Now.AddMinutes(-1)) attempts.Dequeue();
                if(attempts.Count>=8) return Error(429,"尝试过多，请稍后再试");
                attempts.Enqueue(Now);
                if(pin!=value) return Error(400,"配对码不正确或已更换");
                var kind=req.Headers["X-Device"].ToString() switch {
                    "iPad"=>"iPad", "iPhone"=>"iPhone", "Mac"=>"Mac", "Windows"=>"Windows",
                    "Android"=>"安卓手机","AndroidTablet"=>"安卓平板","Linux"=>"Linux", _=>"设备"
                };
                string code;
                do { code=Code(); } while(pending.Any(p=>p.Code==code));
                var request=new Device(Secret(),Secret(),ip,$"{kind} {++serial:D2}",code,Now.AddSeconds(60));
                pending.Add(request);
                return Results.Json(new {token=request.Key,code=request.Code});
            }
            if(!host && op=="state" && pending.Find(p=>p.Key==token && p.Ip==ip) is Device waiting)
                return Results.Json(new {waiting=true,code=waiting.Code,name=waiting.Name});
            if(!Valid(token,ip,host)) return Deny();
            var me=host?null:guests[token];
            owner=me?.Id??"host";
            end=(me?.Stop??stop).Token;
            if(op=="rename") {
                var device=host?guests.Values.FirstOrDefault(d=>d.Id==value):me;
                if(device==null) return Error(409,"该设备已断开");
                var label=Uri.UnescapeDataString(req.Headers["X-Name"].ToString()).Trim();
                if(label.Length is <1 or >24 || label.Any(ch=>char.IsControl(ch)||
                    char.GetUnicodeCategory(ch)==System.Globalization.UnicodeCategory.Format))
                    return Error(400,"请使用 1 至 24 个普通字符");
                if(label is "主机" or "我" || guests.Values.Any(d=>d.Id!=device.Id&&d.Label.Equals(label,StringComparison.OrdinalIgnoreCase)))
                    return Error(409,"名称已占用，请换一个");
                device.Label=label;
                return Results.Ok();
            }
            if(host && op is "invite" or "pause") {
                if(guests.Count==0 || guests.Count>=Capacity) return Error(409,"请检查已连接的设备数量");
                if(op=="pause") { pin=null; pending.Clear(); }
                else if(pin==null) OpenInvite();
                return Results.Ok();
            }
            if(host && op=="kick") {
                var d=guests.Values.FirstOrDefault(p=>p.Id==value);
                if(d==null) return Error(409,"该设备已断开");
                Disconnect(d);
                return Results.Ok();
            }
            if(host && op is "allow" or "reject") {
                var d=pending.Find(p=>p.Id==value);
                if(d==null || pin==null) return Error(409,"申请已失效");
                pending.Remove(d);
                if(op=="allow") {
                    if(guests.Count>=Capacity) return Error(409,"设备已满");
                    guests.Add(d.Key,d);
                    expires=Now.AddMinutes(30);
                    if(guests.Count==Capacity) pin=null;
                } else OpenInvite();
                return Results.Ok();
            }
            if(op=="state") return Results.Json(new {
                address=host?address:null, fingerprint=host?fingerprint:null,pin=host?pin:null,
                requests=host?pending.Select(d=>new {id=d.Id,ip=d.Ip,code=d.Code,name=d.Name}).ToArray():null,
                connected=guests.Count>0, capacity=Capacity, self=me?.Label??"主机",
                devices=guests.Values.Select(p=>new {id=host?p.Id:null,ip=host||p.Id==owner?p.Ip:null,name=p.Label,mine=p.Id==owner}).ToArray(),
                inviteSeconds=Math.Max(0,(int)(inviteUntil-Now).TotalSeconds),
                seconds=Math.Max(0,(int)(expires-Now).TotalSeconds),generation,
                items=items.Select(i=>new {id=i.Id,name=i.Name,size=i.Size,text=i.Text,mine=i.Owner==owner,
                    sender=guests.Values.FirstOrDefault(d=>d.Id==i.Owner)?.Label??"主机"}).ToArray()
            });
            if(op=="leave"&&me!=null) { Disconnect(me); return Results.Ok(); }
            if(op=="download" || op=="remove") {
                var i=items.FirstOrDefault(i=>i.Id==value);
                if(i==null) return Error(404,"内容已移除");
                if(op=="remove") {
                    if(!host && i.Owner!=owner) return Deny();
                    items.Remove(i);i.File?.Dispose();return Results.Ok();
                }
                if(i.File==null) return Error(404,"没有文件");
                var reg=end.Register(c.Abort);
                c.Response.RegisterForDispose(reg);
                if(guests.Count>0) expires=Now.AddMinutes(30);
                var handle=i.File.SafeFileHandle;
                c.Response.ContentLength=i.Size;
                return Results.Stream(async output=>{
                    var buffer=ArrayPool<byte>.Shared.Rent(131072);
                    try {
                        long offset=0;
                        while(offset<i.Size) {
                            int n=await RandomAccess.ReadAsync(handle,buffer,offset,c.RequestAborted);
                            if(n==0) throw new EndOfStreamException();
                            await output.WriteAsync(buffer.AsMemory(0,n),c.RequestAborted);
                            offset+=n;
                        }
                    } finally { ArrayPool<byte>.Shared.Return(buffer,clearArray:true); }
                },"application/octet-stream",i.Name);
            }
            if(op!="send" && op!="text") return Error(404,"请求无效");
            if(pin==null&&guests.Count==0) return Error(409,"请先开启配对");
            gen=generation;
            if(req.Headers["X-Generation"]!=gen) return Error(409,"连接已更换");
            if(req.ContentLength is not long length || length<0 || length>Limit || (op=="text"&&length>16384))
                return Error(413,"文件或文字过大");
            if(items.Count+writing.Count>=100 || items.Sum(x=>x.Size)+writing.Values.Sum()+length>2*Limit)
                return Error(409,"共享区已满，请移除部分内容");
            if(writing.ContainsKey((gen,owner))) return Error(409,"这台设备正在上传，请稍后重试");
            if(op=="send") {
                var volume=OperatingSystem.IsWindows()?Path.GetPathRoot(Path.GetTempPath())!:Path.GetTempPath();
                if(new DriveInfo(volume).AvailableFreeSpace < length+writing.Values.Sum()+268435456)
                    return Error(507,"电脑临时磁盘空间不足");
            }
            writing.Add((gen,owner),length);
            if(guests.Count>0) expires=Now.AddMinutes(30);
        }
        FileStream? file=null;
        try {
            using var cancel=CancellationTokenSource.CreateLinkedTokenSource(end,c.RequestAborted);
            string? message=null;
            var name="文字";
            if(op=="text") {
                using var input=new StreamReader(req.Body,Encoding.UTF8);
                message=await input.ReadToEndAsync(cancel.Token);
                if(string.IsNullOrWhiteSpace(message)) return Error(400,"请输入文字");
            } else {
                name=Uri.UnescapeDataString(value);
                if(name.Length is 0 or >240 || name.IndexOfAny(Path.GetInvalidFileNameChars())>=0 ||
                    name.IndexOfAny(['\\',':','*','?','"','<','>','|'])>=0 ||
                    name.Any(ch=>char.IsControl(ch)||char.GetUnicodeCategory(ch)==System.Globalization.UnicodeCategory.Format) ||
                    name.EndsWith('.') || name.EndsWith(' ') || Regex.IsMatch(name,@"^(con|prn|aux|nul|com[0-9]|lpt[0-9])(\.|$)",RegexOptions.IgnoreCase))
                    return Error(400,"请修改文件名后重试");
                var path=Path.Combine(Path.GetTempPath(),"LanBridge-"+Secret()+".tmp");
                var options=new FileStreamOptions {
                    Mode=FileMode.CreateNew,Access=FileAccess.ReadWrite,Share=FileShare.Read|FileShare.Delete,
                    BufferSize=131072,Options=FileOptions.Asynchronous
                };
                if(OperatingSystem.IsWindows()) options.Options|=FileOptions.DeleteOnClose;
                else options.UnixCreateMode=UnixFileMode.UserRead|UnixFileMode.UserWrite;
                file=new FileStream(path,options);
                // Unlink now on macOS. Closing the last descriptor reclaims the data.
                if(!OperatingSystem.IsWindows()) File.Delete(path);
                await req.Body.CopyToAsync(file,cancel.Token);
                await file.FlushAsync(cancel.Token);
                if(file.Length!=req.ContentLength) return Error(400,"文件未传完整");
            }
            lock(gate) {
                Expire();
                if(gen!=generation || !Valid(token,ip,host)) return Deny();
                items.Insert(0,new(Secret(),name,req.ContentLength!.Value,message,owner,file));
                file=null;
                if(guests.Count>0) expires=Now.AddMinutes(30);
            }
            return Results.Ok();
        } catch(IOException) { return Error(500,"写入失败，请检查磁盘空间或网络"); }
        finally { file?.Dispose(); lock(gate) writing.Remove((gen,owner)); }
    }
}
