using System.Threading.Channels;

// Only program-defined stages and numeric timings enter the file. Keep all
// disk I/O off the request path, even if the application folder is read-only.
sealed class ConnectionLog
{
    readonly Channel<string> lines=Channel.CreateBounded<string>(
        new BoundedChannelOptions(256) { SingleReader=true, FullMode=BoundedChannelFullMode.DropOldest });
    readonly Task writer;
    public readonly string PathName;
    public volatile bool Failed;

    public ConnectionLog(bool testing)
    {
        string folder=testing ? Path.GetTempPath() : OperatingSystem.IsWindows()
            ? AppContext.BaseDirectory
            : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"LanBridge");
        PathName=Path.Combine(folder,"logs","connection.log");
        writer=Task.Run(Write);
    }
    public void Add(string line) => lines.Writer.TryWrite(line);
    public async Task Stop()
    {
        lines.Writer.TryComplete();
        await writer;
    }
    async Task Write()
    {
        try {
            await foreach(var line in lines.Reader.ReadAllAsync()) {
                var file=new FileInfo(PathName);
                if(!file.Exists) Directory.CreateDirectory(file.DirectoryName!);
                else if(file.Length>=256*1024) File.Move(PathName,PathName+".1",true);
                await File.AppendAllTextAsync(PathName,line+Environment.NewLine);
            }
        } catch(Exception ex) when(ex is IOException or UnauthorizedAccessException or NotSupportedException) {
            Failed=true;
            lines.Writer.TryComplete();
        }
    }
}
