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
using Microsoft.AspNetCore.Connections;
using Microsoft.AspNetCore.Server.Kestrel.Core;

internal static class Program
{
    [STAThread]
    static void Main(string[] args)
    {
        bool silent=args.Contains("--no-browser"), testing=args.Contains("--loopback");
#if WINDOWS
        if(!silent || (testing && args.Contains("--tray"))) {
            try { WindowsTray.Run(testing,silent,args is ["--iphone-setup",var ip]?ip:null); }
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
        if(OperatingSystem.IsMacOS() && !args.Contains("--console") &&
           (!silent || (testing && args.Contains("--tray")))) {
            MacMenu.Run(manager,bridge.Quit,shutdown,silent);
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
    // Only coarse connection stages are shown to the local host, never request
    // headers, query strings, pairing codes or file contents.
    record Event(string Time,string Ip,int Connection,string Stage);
    readonly ConnectionLog log=new(testing);
    int nextConnection;
    long mark;
    readonly List<Event> recent = [];
    void Observe(IPAddress? source,string stage,int id=0)
    {
        lock(gate) {
            if(address==null) return;
            var now=DateTime.Now;
            if(id!=0 && stage=="已连到主机" && mark!=0)
                stage+=$" · 距手动标记 {Elapsed(mark)}";
            recent.Insert(0,new(now.ToString("HH:mm:ss.fff"),source?.ToString()??"",id,stage));
            if(recent.Count>100) recent.RemoveAt(100);
            log.Add($"{now:yyyy-MM-dd HH:mm:ss.fff}  #{id}  {stage}");
        }
    }
    static int Number(HttpContext ctx) =>
        ctx.Features.Get<Microsoft.AspNetCore.Connections.Features.IConnectionItemsFeature>()?
            .Items["LanBridge.Number"] is int id ? id : 0;

    // Navigation timings are optional, approximate and supplied by the browser.
    // Never write raw request strings, URLs or headers to the trace.
    void BrowserReady(HttpContext ctx)
    {
        var timings=ctx.Request.Headers["X-Page-Ms"].ToString();
        string stage="配对页已加载";
        if(timings.Length<=34 && Regex.IsMatch(timings,@"\A[0-9]{1,6}(,[0-9]{1,6}){4}\z")) {
            var t=timings.Split(',');
            stage+=$" · 浏览器报告（ms）连接前 {t[0]}，TCP {t[1]}，TLS {t[2]}，等首字节 {t[3]}，接收及启动 {t[4]}";
        }
        Observe(ctx.Connection.RemoteIpAddress,stage,Number(ctx));
    }
    WebApplication? local, remote;
    record Enrollment(string Url,string Ip,string Name,string Fingerprint,string ValidUntil,DateTime Deadline) {
        public int Visits {get;set;}
        public int Downloads {get;set;}
        public string? Response {get;set;}
    }
    Enrollment? enrollment;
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
        if(testing) {
            var mask=IPAddress.Parse("255.0.0.0");
            var first=new Adapter(IPAddress.Loopback,mask,"Loopback",true);
            return OperatingSystem.IsWindows()?[first,new(IPAddress.Parse("127.0.0.2"),mask,"Loopback 2",false)]:[first];
        }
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

    public async Task<string> Start(string? setupIp=null)
    {
        local = Server(null,null);
        await local.StartAsync();
        local.Lifetime.ApplicationStopping.Register(()=>{lock(gate) Clear();});
        if(setupIp!=null)await Configure("certificate",setupIp);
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
        await log.Stop();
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
                if(tls!=null) {
                    listen.Use(next=>async connection=>{
                        var source=(connection.RemoteEndPoint as IPEndPoint)?.Address;
                        var start=Stopwatch.GetTimestamp();
                        connection.Items["LanBridge.Start"]=start;
                        int id=Interlocked.Increment(ref nextConnection);
                        connection.Items["LanBridge.Number"]=id;
                        Observe(source,"已连到主机",id);
                        try { await next(connection); }
                        finally {
                            if(!connection.Items.ContainsKey("LanBridge.Tls"))
                                Observe(source,$"HTTPS 握手未完成 · {Elapsed(start)}",id);
                            else if(!connection.Items.ContainsKey("LanBridge.Request"))
                                Observe(source,$"浏览器尚未请求页面 · 连接关闭于 {Elapsed(start)}",id);
                        }
                    });
                    listen.UseHttps(tls);
                    listen.Use(next=>connection=>{
                        connection.Items["LanBridge.Tls"]=true;
                        var start=(long)connection.Items["LanBridge.Start"]!;
                        connection.Items["LanBridge.SecureAt"]=Stopwatch.GetTimestamp();
                        Observe((connection.RemoteEndPoint as IPEndPoint)?.Address,$"已建立 HTTPS 连接 · {Elapsed(start)}",(int)connection.Items["LanBridge.Number"]!);
                        return next(connection);
                    });
                }
            });
        });
        var app=b.Build();
        string scriptPolicy="'self'";
        app.Use(async (ctx,next)=>{
            var conn=ctx.Connection;
            var target=$"{conn.LocalIpAddress}:{conn.LocalPort}";
            var req=ctx.Request;
            if(!host) {
                ctx.Features.Get<Microsoft.AspNetCore.Connections.Features.IConnectionItemsFeature>()?
                    .Items.TryAdd("LanBridge.Request",true);
            }
            if (req.Host.Value!=target || (net!=null && !SameNetwork(net,conn.RemoteIpAddress)) ||
                (req.Method=="POST" && req.Headers.Origin.ToString()!=req.Scheme+"://"+target)) {
                if(!host) Observe(conn.RemoteIpAddress,"网段或请求来源不匹配",Number(ctx));
                ctx.Response.StatusCode=403; return;
            }
            var h=ctx.Response.Headers;
            h.CacheControl="no-store";
            h["Referrer-Policy"]="same-origin";
            h["X-Content-Type-Options"]="nosniff";
            h["Content-Security-Policy"]=$"default-src 'self'; script-src {scriptPolicy}; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'; style-src 'self' 'unsafe-inline'";
            if(!host && (req.Path=="/" || req.Path=="/api/join")) {
                var start=Stopwatch.GetTimestamp();
                var id=Number(ctx);
                var ip=conn.RemoteIpAddress;
                bool page=req.Path=="/";
                if(page) {
                    var attrs=ctx.Features.Get<Microsoft.AspNetCore.Connections.Features.IConnectionItemsFeature>();
                    string wait=attrs?.Items["LanBridge.SecureAt"] is long stamp ? $" · 距握手成功 {Elapsed(stamp)}" : "";
                    Observe(ip,"浏览器已请求配对页"+wait,id);
                } else {
                    if(req.Headers.ContainsKey("X-Page-Ms")) BrowserReady(ctx);
                    Observe(ip,"已收到配对申请",id);
                }
                ctx.Response.OnCompleted(()=>{
                    var kind=page?"配对页":"申请";
                    Observe(ip,$"{kind}响应 HTTP {ctx.Response.StatusCode} · 主机处理 {Elapsed(start)}",id);
                    return Task.CompletedTask;
                });
            }
            try { await next(); }
            catch (OperationCanceledException) { ctx.Abort(); }
            catch (Exception) {
                if(ctx.Response.HasStarted) ctx.Abort();
                else {ctx.Response.StatusCode=500;await ctx.Response.WriteAsync("操作未完成，请重试");}
            }
        });
        // Deliver the guest UI in one response so mobile browsers don't need
        // several new connections to a temporary self-signed HTTPS endpoint.
        var js=Resource("app.js");
        var css=Resource("style.css");
        var icon=Resource("icon.svg");
        var html=Resource("index.html").Replace("__VERSION__",typeof(Bridge).Assembly.GetName().Version!.ToString(3));
        if(host) {
            var qr=Resource("qr.js");
            app.MapGet("/qr.js",()=>Results.Text(qr,"text/javascript"));
            app.MapGet("/app.js",()=>Results.Text(js,"text/javascript"));
            app.MapGet("/style.css",()=>Results.Text(css,"text/css"));
            app.MapGet("/icon.svg",()=>Results.Text(icon,"image/svg+xml"));
        } else {
            scriptPolicy="'sha256-"+Convert.ToBase64String(SHA256.HashData(Encoding.UTF8.GetBytes(js)))+"'";
            html=html.Replace("/icon.svg","data:image/svg+xml;base64,"+Convert.ToBase64String(Encoding.UTF8.GetBytes(icon)))
                .Replace("<link rel=\"stylesheet\" href=\"/style.css\">","<style>"+css+"</style>")
                .Replace("<script defer src=\"/qr.js\"></script>","")
                .Replace("<script defer src=\"/app.js\"></script>","")
                .Replace("</body>","<script>"+js+"</script></body>");
            app.MapPost("/ready",(HttpContext ctx)=>{
                BrowserReady(ctx);
                return Results.NoContent();
            });
        }
        app.MapGet("/",()=>Results.Text(html,"text/html; charset=utf-8"));
        app.MapPost("/api/{op}", (HttpContext c,string op)=>Handle(c,op,host));
        return app;
    }

    static string Elapsed(long start) => $"{Stopwatch.GetElapsedTime(start).TotalMilliseconds:F0} ms";

    void Clear()
    {
        enrollment=null;
        stop.Cancel();
        stop=new();
        foreach(var i in items) i.File?.Dispose();
        items.Clear();
        writing.Clear();
        generation=Secret();
        foreach(var d in guests.Values) d.Stop.Cancel();
        guests.Clear();
        mark=0;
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
        if(enrollment!=null && enrollment.Deadline<=Now) EndSession();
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
        lock(gate) {
            Observe(null,"局域网监听结束");
            Clear(); address=fingerprint=null;
        }
        if(remote!=null) {
            await remote.StopAsync(TimeSpan.FromSeconds(2));
            await remote.DisposeAsync();
            remote=null;
        }
        cert?.Dispose();cert=null;
    }
    static string Resource(string name) {
        using var stream=typeof(Bridge).Assembly.GetManifestResourceStream("LanBridge.web."+name)!;
        using var reader=new StreamReader(stream);
        return reader.ReadToEnd().ReplaceLineEndings("\n");
    }

    // Separate short-lived listener. There are no API, pairing, admin or file
    // routes here. The profile carries only the public DER root.
    const string RootPath="/LanBridge.cer";
    WebApplication CertificateServer(Adapter net,byte[] root)
    {
        var b=WebApplication.CreateSlimBuilder(new WebApplicationOptions {
            Args=[], ContentRootPath=AppContext.BaseDirectory, EnvironmentName="Production"
        });
        b.Logging.ClearProviders();
        b.WebHost.ConfigureKestrel(o=>{
            o.AddServerHeader=false;
            o.Limits.MaxRequestBodySize=0;
            o.Limits.MaxConcurrentConnections=12;
            o.Listen(net.Ip,0,l=>l.Protocols=HttpProtocols.Http1);
        });
        var app=b.Build();
        var profile=AppleProfile.Create(root);
        var script=Resource("setup.js");
        var hash=Convert.ToBase64String(SHA256.HashData(Encoding.UTF8.GetBytes(script)));
        var setup=Resource("setup.html").Replace("__SCRIPT__",script);
        app.Use(async (c,next)=>{
            if(!SameNetwork(net,c.Connection.RemoteIpAddress) ||
                c.Request.Host.Value!=$"{net.Ip}:{c.Connection.LocalPort}") {
                c.Response.StatusCode=403;return;
            }
            var start=Stopwatch.GetTimestamp();
            Enrollment current;
            var page=c.Request.Path=="/";
            var track=c.Request.Method=="GET" && !c.Request.Headers.ContainsKey("Purpose") &&
                (page || c.Request.Path==AppleProfile.DownloadPath || c.Request.Path==RootPath);
            lock(gate) {
                if(enrollment==null || enrollment.Deadline<=Now){c.Response.StatusCode=410;return;}
                current=enrollment;
                if(track) {
                    if(page)current.Visits++; else current.Downloads++;
                    current.Response=null;
                }
            }
            if(track) {
                var kind=page?"证书设置页":c.Request.Path==RootPath?"电脑根证书":"iPhone 描述文件";
                var id=Interlocked.Increment(ref nextConnection);
                void Record(string stage)=>log.Add($"{DateTime.Now:yyyy-MM-dd HH:mm:ss.fff}  #{id}  {stage}");
                Record($"已请求{kind}");
                var aborted=c.RequestAborted;
                c.Response.OnCompleted(()=>{
                    var status=aborted.IsCancellationRequested?"连接中断":$"响应 HTTP {c.Response.StatusCode}";
                    var summary=$"{kind}{status} · 主机处理 {Elapsed(start)}";
                    Record(summary);
                    lock(gate) if(ReferenceEquals(enrollment,current) && (!page || current.Downloads==0))
                        current.Response=summary;
                    return Task.CompletedTask;
                });
            }
            c.Response.Headers.CacheControl="no-store";
            c.Response.Headers["X-Content-Type-Options"]="nosniff";
            c.Response.Headers["Referrer-Policy"]="no-referrer";
            c.Response.Headers["Content-Security-Policy"]=$"default-src 'none'; script-src 'sha256-{hash}'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";
            await next();
        });
        app.MapGet("/",(HttpContext c)=>Results.Text(setup.Replace("__ADDRESS__",
            $"http://{net.Ip}:{c.Connection.LocalPort}{AppleProfile.DownloadPath}"),"text/html; charset=utf-8"));
        // The DER file and the Apple profile contain exactly the same public root.
        app.MapGet(RootPath,()=>Results.Bytes(root,"application/pkix-cert","LanBridge.cer"));
        app.MapGet(AppleProfile.DownloadPath,(HttpContext c)=>{
            c.Response.Headers.ContentDisposition="inline; filename=\"LanBridge.mobileconfig\"";
            return Results.Bytes(profile,"application/x-apple-aspen-config");
        });
        return app;
    }

    async Task<IResult> Configure(string op,string ip)
    {
        await config.WaitAsync();
        try {
            if(op=="off") { await CloseRemote(); return Results.Ok(); }
            var net=Networks().FirstOrDefault(n=>n.Ip.ToString()==ip);
            if(net==null) return Error(400,"找不到这个局域网地址，请刷新后重试");
            lock(gate) if(pin!=null || guests.Count>0) return Error(409,"已经开启，请先结束当前连接");
            bool confirmed=op=="trust";
            if(confirmed && (enrollment==null || enrollment.Ip!=ip))
                return Error(409,"请重新打开证书设置");
            if(remote!=null) await CloseRemote();
            var identity=HostIdentity.Load(net.Ip,testing);
            cert=identity.Server;
            if(op=="certificate") {
                remote=CertificateServer(net,identity.Root);
                await remote.StartAsync();
                lock(gate) {
                    enrollment=new(remote.Urls.Single()+"/",ip,identity.Name,
                        identity.Fingerprint,identity.ValidUntil!,Now.AddMinutes(8));
                }
                return Results.Ok();
            }
            remote=Server(net,cert);
            await remote.StartAsync();
            lock(gate) {
                recent.Clear();
                address=remote.Urls.Single();
                Observe(null,"开启配对 · "+typeof(Bridge).Assembly.GetName().Version!.ToString(3));
                fingerprint=cert.GetCertHashString(HashAlgorithmName.SHA256);
                OpenInvite(); attempts.Clear();
            }
            return Results.Ok();
        } catch(Exception e) {
            await CloseRemote();
            if(testing)return Error(500,e.ToString());
            return Error(500,"无法加载证书或开启监听。请检查系统时间、密钥访问权限和网络。");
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
        if(host && op is "on" or "off" or "certificate" or "host" or "trust") return await Configure(op,value);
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
            if(host && op=="mark") {
                if(pin==null || generation!=req.Headers["X-Generation"].ToString())
                    return Error(409,"请先开启配对");
                mark=Stopwatch.GetTimestamp();
                Observe(null,"手动标记扫码开始");
                return Results.Ok();
            }
            if(host && op=="renew") {
                // Keep the scanned link valid while the user checks the certificate.
                // Do not extend an active session or reset the attempt limit.
                if(guests.Count!=0 || pin==null || pin!=value || generation!=req.Headers["X-Generation"].ToString())
                    return Error(409,"配对状态已变化，请查看当前二维码");
                inviteUntil=Now.AddMinutes(5);
                return Results.Ok();
            }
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
                Observe(null,(op=="allow"?"主机允许连接":"主机拒绝连接")+
                    $" · 等待确认 {Math.Max(0,(Now-d.Deadline.AddSeconds(-60)).TotalMilliseconds):F0} ms");
                if(op=="allow") {
                    if(guests.Count>=Capacity) return Error(409,"设备已满");
                    guests.Add(d.Key,d);
                    expires=Now.AddMinutes(30);
                    if(guests.Count==Capacity) pin=null;
                } else OpenInvite();
                return Results.Ok();
            }
            if(op=="state") return Results.Json(new {
                enrollment=host?enrollment:null,
                setupSeconds=host&&enrollment!=null?Math.Max(0,(int)(enrollment.Deadline-Now).TotalSeconds):0,
                address=host?address:null, fingerprint=host?fingerprint:null,pin=host?pin:null,
                recent=host?recent.ToArray():null,
                logPath=host&&!log.Failed?log.PathName:null,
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
