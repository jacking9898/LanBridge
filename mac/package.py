"""Package the self-contained Apple Silicon publish output, preserving Unix modes."""
import hashlib
import os
import plistlib
import shutil
import stat
import struct
import subprocess
import sys
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
VERSION = ET.parse(ROOT / "src/LanBridge.csproj").findtext(".//Version")
APP = "LanBridge.app"
BINARY = APP + "/Contents/MacOS/LanBridge"
BUNDLE_ID = "local.lanbridge.desktop"
OUT = ROOT / "LanBridge-macOS-arm64.zip"


def check_binary(data, info, resources):
    # Single-architecture Mach-O, CPU_TYPE_ARM64, MH_EXECUTE.
    assert struct.unpack_from("<4I", data) == (0xfeedfacf, 0x100000c, 0, 2)
    pos, signature = 32, None
    for _ in range(struct.unpack_from("<I", data, 16)[0]):
        cmd, size = struct.unpack_from("<2I", data, pos)
        if cmd == 0x1d:  # LC_CODE_SIGNATURE
            signature, length = struct.unpack_from("<2I", data, pos + 8)
            assert signature + length <= len(data)
        pos += size
    assert signature and signature > 10_000_000
    magic, size, count = struct.unpack_from(">III", data, signature)
    assert magic == 0xfade0cc0 and size <= length
    slots = dict(struct.iter_unpack(">II", data[signature+12:signature+12+count*8]))
    cd = signature + slots[0]
    magic, size, _, flags, hashes, ident, special, pages, limit = struct.unpack_from(">9I", data, cd)
    assert magic == 0xfade0c02 and flags & 2 and limit == signature
    assert data[cd+ident:].split(b"\0", 1)[0].decode() == BUNDLE_ID
    width, kind, _, exponent = struct.unpack_from(">4B", data, cd+36)
    assert width == 32 and kind == 2 and special >= 3
    def match(slot, blob):
        start = cd + hashes + slot * width
        assert data[start:start+width] == hashlib.sha256(blob).digest(), f"signature slot {slot}"
    match(-1, info)
    match(-3, resources)
    step = 1 << exponent
    assert (limit + step - 1) // step == pages
    for page in range(pages):
        match(page, data[page*step:min(limit, (page+1)*step)])
    print(f"OK Mach-O arm64, ad hoc signature, {pages} SHA-256 pages, plist and resource seal")


def verify(path):
    with zipfile.ZipFile(path) as z:
        assert z.testzip() is None
        assert z.getinfo(BINARY).external_attr >> 16 == stat.S_IFREG | 0o755
        info = z.read(APP + "/Contents/Info.plist")
        metadata = plistlib.loads(info)
        assert metadata["CFBundleExecutable"] == "LanBridge"
        assert metadata["LSEnvironment"]["DOTNET_EnableHWIntrinsic"] == "0"
        resources = z.read(APP + "/Contents/_CodeSignature/CodeResources")
        for entry, value in plistlib.loads(resources)["files2"].items():
            assert "\\" not in entry
            assert value["hash2"] == hashlib.sha256(z.read(APP + "/Contents/" + entry)).digest()
        assert "Resources/LanBridge.icns" in plistlib.loads(resources)["files2"]
        check_binary(z.read(BINARY), info, resources)
        print("OK ZIP integrity, Unix execute bit and sealed resources")
    print(hashlib.sha256(path.read_bytes()).hexdigest(), path.name)


def package(binary):
    with TemporaryDirectory(dir=ROOT) as tmp:
        app = Path(tmp) / APP
        contents = app / "Contents"
        resources = contents / "Resources"
        resources.mkdir(parents=True)
        (contents / "MacOS").mkdir()
        exe = contents / "MacOS/LanBridge"
        shutil.copyfile(binary, exe)
        exe.chmod(0o755)
        shutil.copyfile(ROOT / "mac/LanBridge.icns", resources / "LanBridge.icns")
        info = {
            "CFBundleIdentifier": BUNDLE_ID, "CFBundleName": "LanBridge",
            "CFBundleDisplayName": "近传", "CFBundleExecutable": "LanBridge",
            "CFBundleIconFile": "LanBridge.icns", "CFBundlePackageType": "APPL",
            "CFBundleVersion": VERSION, "CFBundleShortVersionString": VERSION,
            "CFBundleInfoDictionaryVersion": "6.0", "CFBundleDevelopmentRegion": "zh_CN",
            "LSUIElement": True, "NSHighResolutionCapable": True,
            # Set this before CoreCLR starts. With AppKit active on macOS
            # 27, Kestrel can crash on the first browser connection.
            "LSEnvironment": {"DOTNET_EnableHWIntrinsic": "0"},
            "NSLocalNetworkUsageDescription": "近传需要在选定的本地网络上接收您授权的设备连接，以便互传文件和文字。",
        }
        (contents / "Info.plist").write_bytes(plistlib.dumps(info))
        if sys.platform == "darwin":
            subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", "--timestamp=none", app], check=True)
            subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--verbose=2", app], check=True)
        else:
            signer = os.environ.get("RCODESIGN", "rcodesign")
            subprocess.run([signer, "sign", "--timestamp-url", "none", app], check=True)
        files = [(f, f.relative_to(tmp).as_posix()) for f in app.rglob("*") if f.is_file()]
        files += [(ROOT / "mac/使用说明.txt", "使用说明.txt"), (ROOT / "LICENSE.txt", "LICENSE.txt")]
        files += [(f, "notices/" + f.name) for f in (ROOT / "notices").glob("*.txt")]
        zip_path = Path(tmp) / OUT.name
        with zipfile.ZipFile(zip_path, "w") as z:
            for path, name in sorted(files, key=lambda pair: pair[1]):
                zi = zipfile.ZipInfo.from_file(path, name)
                zi.create_system = 3
                zi.external_attr = (stat.S_IFREG | (0o755 if name == BINARY else 0o644)) << 16
                z.writestr(zi, path.read_bytes(), compress_type=zipfile.ZIP_DEFLATED, compresslevel=4)
        verify(zip_path)
        zip_path.replace(OUT)


if __name__ == "__main__":
    if len(sys.argv) == 2 and sys.argv[1] == "--verify":
        verify(OUT)
    elif len(sys.argv) == 2:
        package(Path(sys.argv[1]))
    else:
        sys.exit("Usage: python mac/package.py <osx-arm64 publish dir>/LanBridge | --verify")
