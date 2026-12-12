#if WINDOWS
using System.Diagnostics;
using System.Security.Principal;
using System.Windows.Forms;

internal static class WindowsTray
{
    public static void Run(bool testing, bool silent,string? setupIp)
    {
        // Reopening the EXE asks the current session to launch its management
        // page. The named event never contains a management address or token.
        var name=testing ? null : @"Local\LanBridge.Open." + WindowsIdentity.GetCurrent().User!.Value;
        using var reopen=new EventWaitHandle(false,EventResetMode.AutoReset,name,out bool first);
        if(!first) {
            reopen.Set();
            return;
        }

        var bridge=new Bridge(testing);
        string url=bridge.Start(setupIp).GetAwaiter().GetResult();
        var shutdown=bridge.WaitForExit();
        try {
            // Start the host before Windows Forms installs its UI synchronization context.
            ApplicationConfiguration.Initialize();
            using var icon=Icon.ExtractAssociatedIcon(Environment.ProcessPath!) ?? (Icon)SystemIcons.Application.Clone();
            using var menu=new ContextMenuStrip();
            using var tray=new NotifyIcon {Icon=icon,Text="近传 · LanBridge",ContextMenuStrip=menu};
            using var loop=new ApplicationContext();
            using var timer=new System.Windows.Forms.Timer { Interval=350 };
            void OpenManager() {
                if(shutdown.IsCompleted) return;
                try { Process.Start(new ProcessStartInfo(url){UseShellExecute=true}); }
                catch {
                    MessageBox.Show("请设置默认浏览器，再右键点击托盘中的近传图标，选择“打开管理页”。",
                        "近传",MessageBoxButtons.OK,MessageBoxIcon.Warning);
                }
            }
            menu.Items.Add("打开管理页",null,(_,_)=>OpenManager());
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add("退出近传并结束共享",null,(_,_)=>{
                menu.Enabled=false;
                bridge.Quit();
            });
            tray.MouseDoubleClick+=(_,e)=>{if(e.Button==MouseButtons.Left) OpenManager();};
            timer.Tick+=(_,_)=>{
                if(shutdown.IsCompleted) loop.ExitThread();
                else if(reopen.WaitOne(0)) OpenManager();
            };
            tray.Visible=true;
            timer.Start();
            if(silent) Console.WriteLine(url);
            else OpenManager();
            Application.Run(loop);
            tray.Visible=false;
        } finally {
            if(!shutdown.IsCompleted) bridge.Quit();
            shutdown.GetAwaiter().GetResult();
        }
    }
}
#endif
