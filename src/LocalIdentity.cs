using System.Security.Cryptography.X509Certificates;

sealed record LocalIdentity(X509Certificate2 Server,byte[] Root,string Name,string Fingerprint,
    string? ValidUntil=null)
{
    public static string DirectoryPath(bool testing)
    {
        // Packaged launchers can redirect AppData into their own LocalCache.
        // Use the same profile-relative location from Explorer and packaged parents.
        var windows=OperatingSystem.IsWindows();
        var home=testing?Path.GetTempPath():Environment.GetFolderPath(windows
            ?Environment.SpecialFolder.UserProfile:Environment.SpecialFolder.LocalApplicationData);
        if(string.IsNullOrEmpty(home))throw new IOException("Missing profile");
        var dir=Path.Combine(home,windows?".lanbridge":"LanBridge","identity");
        Directory.CreateDirectory(dir);
        return dir;
    }

    public static string LegacyWindowsDirectory(bool testing)
    {
        var home=testing?Path.GetTempPath():Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if(string.IsNullOrEmpty(home))throw new IOException("Missing AppData");
        return Path.Combine(home,"LanBridge","identity");
    }
}
