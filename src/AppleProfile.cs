using System.Security.Cryptography;
using System.Text;

// No enrollment service, restrictions, VPN, remote resources or private keys.
static class AppleProfile
{
    public static byte[] Create(byte[] root)
    {
        var id=Convert.ToHexString(SHA256.HashData(root)).ToLowerInvariant();
        return Encoding.UTF8.GetBytes($"""
            <?xml version="1.0" encoding="UTF-8"?>
            <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
            <plist version="1.0">
            <dict>
              <key>PayloadType</key><string>Configuration</string>
              <key>PayloadVersion</key><integer>1</integer>
              <key>PayloadIdentifier</key><string>local.lanbridge.ca.{id}</string>
              <key>PayloadUUID</key><string>{Guid.NewGuid():D}</string>
              <key>PayloadDisplayName</key><string>LanBridge · 近传跨网络证书 {id[..8]}</string>
              <key>PayloadDescription</key><string>安装前请在更多详细信息中核对电脑显示的根证书 SHA-256 指纹。仅含一张根证书。</string>
              <key>PayloadRemovalDisallowed</key><false/>
              <key>PayloadContent</key>
              <array>
                <dict>
                  <key>PayloadType</key><string>com.apple.security.root</string>
                  <key>PayloadVersion</key><integer>1</integer>
                  <key>PayloadIdentifier</key><string>local.lanbridge.ca.{id}.root</string>
                  <key>PayloadUUID</key><string>{Guid.NewGuid():D}</string>
                  <key>PayloadDisplayName</key><string>LanBridge Root CA</string>
                  <key>PayloadCertificateFileName</key><string>LanBridge.cer</string>
                  <key>PayloadContent</key><data>{Convert.ToBase64String(root)}</data>
                </dict>
              </array>
            </dict>
            </plist>
            """);
    }

    public const string DownloadPath="/LanBridge.mobileconfig";
}
