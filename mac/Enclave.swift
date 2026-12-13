// The application and vault are Rust. CryptoKit exposes this API only to Swift.
import CryptoKit
import Foundation
import LocalAuthentication
import Security

private typealias ProtectedKey = SecureEnclave.P256.KeyAgreement.PrivateKey
private typealias Peer = P256.KeyAgreement

// Handle format: 65-byte public point followed by Apple's device-bound opaque key.
// Returning only a derived wrapping key keeps the enclave private key non-exportable.
@_cdecl("lanbridge_derive_key")
public func deriveKey(_ handle: UnsafeMutablePointer<UInt8>, _ length: UnsafeMutablePointer<Int32>,
                      _ capacity: Int32, _ output: UnsafeMutablePointer<UInt8>,
                      _ interactive: Int32) -> Int32 {
    autoreleasepool {
        guard SecureEnclave.isAvailable else { return 1 }
        let context = LAContext()
        defer { context.invalidate() }
        context.interactionNotAllowed = interactive == 0
        context.localizedReason = "解锁近传的本机证书以开启局域网配对"
        do {
            let blob: Data
            if length.pointee == 0 {
                guard let policy = SecAccessControlCreateWithFlags(
                    nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                    [.privateKeyUsage, .userPresence], nil
                ) else { return 2 }
                let key = try ProtectedKey(accessControl: policy, authenticationContext: context)
                let peer = Peer.PrivateKey().publicKey
                blob = peer.x963Representation + key.dataRepresentation
                guard blob.count <= Int(capacity) else { return 2 }
                blob.copyBytes(to: handle, count: blob.count)
                length.pointee = Int32(blob.count)
            } else {
                guard length.pointee > 65, length.pointee <= capacity else { return 2 }
                blob = Data(bytes: handle, count: Int(length.pointee))
            }
            // Always reconstitute the handle before first use, also during migration.
            let key = try ProtectedKey(dataRepresentation: Data(blob.dropFirst(65)), authenticationContext: context)
            let peer = try Peer.PublicKey(x963Representation: blob.prefix(65))
            let shared = try key.sharedSecretFromKeyAgreement(with: peer)
            let wrapping = shared.hkdfDerivedSymmetricKey(
                using: SHA256.self, salt: Data("local.lanbridge.desktop/host-unlock/v1".utf8),
                sharedInfo: peer.x963Representation, outputByteCount: 32
            )
            wrapping.withUnsafeBytes { bytes in
                UnsafeMutableRawPointer(output).copyMemory(from: bytes.baseAddress!, byteCount: 32)
            }
            return 0
        } catch {
            // Never return system error dictionaries or key material to diagnostics.
            return 3
        }
    }
}
