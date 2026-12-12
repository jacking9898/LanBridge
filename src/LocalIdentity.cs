using System.Security.Cryptography.X509Certificates;

sealed record LocalIdentity(X509Certificate2 Server,byte[] Root,string Name,string Fingerprint,
    string? ValidUntil=null)
{
    public static string DirectoryPath(bool testing)
    {
        var home=testing?Path.GetTempPath():Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if(string.IsNullOrEmpty(home))throw new IOException("Missing profile");
        var dir=Path.Combine(home,"LanBridge","identity");
        Directory.CreateDirectory(dir);
        return dir;
    }
}
