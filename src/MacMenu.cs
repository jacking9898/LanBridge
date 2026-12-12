using System.Runtime.InteropServices;
using System.Runtime.Versioning;

// AppKit is only loaded by the interactive macOS host. Each objc_msgSend
// declaration uses the actual fixed argument types required by the arm64 ABI.
[SupportedOSPlatform("macos")]
static class MacMenu
{
    const string ObjC = "/usr/lib/libobjc.A.dylib";
    [DllImport(ObjC)] static extern nint objc_getClass(string name);
    [DllImport(ObjC)] static extern nint sel_registerName(string name);
    [DllImport(ObjC)] static extern nint objc_allocateClassPair(nint parent,string name,nuint extra);
    [DllImport(ObjC)] static extern void objc_registerClassPair(nint type);
    [DllImport(ObjC)] static extern byte class_addMethod(nint type,nint sel,nint impl,string types);
    [DllImport(ObjC,EntryPoint="objc_msgSend")] static extern nint Get(nint receiver,nint sel);
    [DllImport(ObjC,EntryPoint="objc_msgSend")] static extern nint With(nint receiver,nint sel,nint arg);
    [DllImport(ObjC,EntryPoint="objc_msgSend")] static extern void Set(nint receiver,nint sel,nint arg);
    [DllImport(ObjC,EntryPoint="objc_msgSend")] static extern void Invoke(nint receiver,nint sel);
    [DllImport(ObjC,EntryPoint="objc_msgSend")] static extern nint StatusItem(nint bar,nint sel,double length);
    [DllImport(ObjC,EntryPoint="objc_msgSend")] static extern nint AddItem(nint menu,nint sel,nint title,nint action,nint key);
    [DllImport(ObjC,EntryPoint="objc_msgSend")] static extern nint StringValue(nint type,nint sel,[MarshalAs(UnmanagedType.LPUTF8Str)]string text);
    [DllImport(ObjC,EntryPoint="objc_msgSend")] static extern byte OpenUrl(nint workspace,nint sel,nint url);
    [DllImport(ObjC,EntryPoint="objc_msgSend")] static extern void OnMainThread(nint app,nint sel,nint method,nint arg,byte wait);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] delegate void Click(nint self,nint selector,nint sender);
    static readonly Click Open = (_,_,_)=>ShowManager();
    static readonly Click Stop = (_,_,_)=>quit?.Invoke();
    static nint url,app;
    static Action? quit;
    static nint Sel(string name)=>sel_registerName(name);
    static nint Obj(string type,string call)=>Get(objc_getClass(type),Sel(call));
    static nint Str(string text)=>StringValue(objc_getClass("NSString"),Sel("stringWithUTF8String:"),text);

    static void ShowManager()
    {
        if(OpenUrl(Obj("NSWorkspace","sharedWorkspace"),Sel("openURL:"),url)!=0) return;
        var alert=Obj("NSAlert","new");
        Set(alert,Sel("setMessageText:"),Str("未能打开浏览器"));
        Set(alert,Sel("setInformativeText:"),Str("请设置默认浏览器，再从菜单栏点“打开管理页”。"));
        Get(alert,Sel("runModal"));
        Invoke(alert,Sel("release"));
    }

    public static void Run(string address,Action stop,Task shutdown,bool silent)
    {
        NativeLibrary.Load("/System/Library/Frameworks/AppKit.framework/AppKit");
        var pool=Obj("NSAutoreleasePool","new");
        app=Obj("NSApplication","sharedApplication");
        url=Get(With(objc_getClass("NSURL"),Sel("URLWithString:"),Str(address)),Sel("retain"));
        quit=stop;
        var type=objc_allocateClassPair(objc_getClass("NSObject"),"LanBridgeMenuTarget",0);
        if(type==0 || class_addMethod(type,Sel("openBrowser:"),Marshal.GetFunctionPointerForDelegate(Open),"v@:@")==0 ||
           class_addMethod(type,Sel("quitBridge:"),Marshal.GetFunctionPointerForDelegate(Stop),"v@:@")==0)
            throw new InvalidOperationException("无法创建菜单");
        objc_registerClassPair(type);
        var target=Get(type,Sel("new"));
        var status=StatusItem(Obj("NSStatusBar","systemStatusBar"),Sel("statusItemWithLength:"),-1.0);
        Get(status,Sel("retain"));
        Set(Get(status,Sel("button")),Sel("setTitle:"),Str("⇄ 近传"));
        var menu=Obj("NSMenu","new");
        void Add(string text,string action,string key) {
            var item=AddItem(menu,Sel("addItemWithTitle:action:keyEquivalent:"),Str(text),Sel(action),Str(key));
            Set(item,Sel("setTarget:"),target);
        }
        Add("打开管理页","openBrowser:","");
        Set(menu,Sel("addItem:"),Obj("NSMenuItem","separatorItem"));
        Add("退出近传并结束共享","quitBridge:","q");
        Set(status,Sel("setMenu:"),menu);
        if(silent) Console.WriteLine(address);
        else ShowManager();
        _=shutdown.ContinueWith(_=>{
            var threadPool=Obj("NSAutoreleasePool","new");
            OnMainThread(app,Sel("performSelectorOnMainThread:withObject:waitUntilDone:"),Sel("terminate:"),0,0);
            Invoke(threadPool,Sel("drain"));
        },TaskScheduler.Default);
        Invoke(app,Sel("run"));
        stop();
        Invoke(pool,Sel("drain"));
    }
}
