import Foundation
import Security
import NetworkExtension
import SystemExtensions

@_cdecl("termian_vpn_client_hash")
func vpnClientHash(_ output: UnsafeMutableRawPointer) -> Bool {
    var code: SecCode?
    var executable: SecStaticCode?
    var info: CFDictionary?
    guard SecCodeCopySelf([], &code) == errSecSuccess, let code = code,
          SecCodeCopyStaticCode(code, [], &executable) == errSecSuccess, let executable = executable,
          SecCodeCopySigningInformation(executable, [], &info) == errSecSuccess,
          let hash = (info as? [String: Any])?[kSecCodeInfoUnique as String] as? Data,
          hash.count == 20 else { return false }
    hash.copyBytes(to: output.assumingMemoryBound(to: UInt8.self), count: hash.count)
    return true
}

private let providerID = "app.termian.desktop.vpn"

private final class Activation: NSObject, OSSystemExtensionRequestDelegate {
    private let done = DispatchSemaphore(value: 0)
    private var result: Int32 = 1

    func activate() -> Int32 {
        let request = OSSystemExtensionRequest.activationRequest(forExtensionWithIdentifier: providerID, queue: .main)
        request.delegate = self
        OSSystemExtensionManager.shared.submitRequest(request)
        guard done.wait(timeout: .now() + 120) == .success else {
            return 2
        }
        return result
    }

    func requestNeedsUserApproval(_ request: OSSystemExtensionRequest) {}

    func request(_ request: OSSystemExtensionRequest, actionForReplacingExtension existing: OSSystemExtensionProperties,
                 withExtension incoming: OSSystemExtensionProperties) -> OSSystemExtensionRequest.ReplacementAction {
        return .replace
    }

    func request(_ request: OSSystemExtensionRequest, didFinishWithResult value: OSSystemExtensionRequest.Result) {
        result = value == .completed ? 0 : 2
        done.signal()
    }

    func request(_ request: OSSystemExtensionRequest, didFailWithError error: Error) {
        result = 2
        done.signal()
    }
}

private let control = NSLock()
private var active: NETunnelProviderManager?
private var closing = false

private func configureManager() -> NETunnelProviderManager? {
    let ready = DispatchSemaphore(value: 0)
    var selected: NETunnelProviderManager?
    NETunnelProviderManager.loadAllFromPreferences { managers, error in
        guard error == nil else { ready.signal(); return }
        let manager = managers?.first {
            ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == providerID
        } ?? NETunnelProviderManager()
        if manager.isEnabled {
            selected = manager
            ready.signal()
            return
        }
        let configuration = NETunnelProviderProtocol()
        configuration.providerBundleIdentifier = providerID
        configuration.serverAddress = "Termian"
        manager.protocolConfiguration = configuration
        manager.localizedDescription = "Termian VPN"
        manager.isEnabled = true
        manager.saveToPreferences { error in
            guard error == nil else { ready.signal(); return }
            manager.loadFromPreferences { error in
                if error == nil { selected = manager }
                ready.signal()
            }
        }
    }
    return ready.wait(timeout: .now() + 120) == .success ? selected : nil
}

@_cdecl("termian_vpn_start")
func startVPN(_ bytes: UnsafeRawPointer, _ count: Int) -> Int32 {
    let path = Bundle.main.bundleURL.appendingPathComponent("Contents/Library/SystemExtensions/\(providerID).systemextension")
    guard FileManager.default.fileExists(atPath: path.path) else { return 1 }
    let activation = withExtendedLifetime(Activation()) { $0.activate() }
    guard activation == 0 else { return activation }
    guard let manager = configureManager(), let session = manager.connection as? NETunnelProviderSession else { return 2 }
    control.lock()
    defer { control.unlock() }
    guard !closing else { return 4 }
    guard session.status == .disconnected else { return 3 }
    do {
        try session.startTunnel(options: ["TermianProfile": NSData(bytes: bytes, length: count)])
        active = manager
        return 0
    } catch {
        return 4
    }
}

@_cdecl("termian_vpn_status")
func vpnStatus() -> Int32 {
    control.lock()
    defer { control.unlock() }
    guard let manager = active else { return 0 }
    switch manager.connection.status {
    case .connected: return 2
    case .connecting, .reasserting: return 1
    default: return 0
    }
}

@_cdecl("termian_vpn_stop")
func stopVPN(_ shutdown: Bool) {
    control.lock()
    defer { control.unlock() }
    if shutdown { closing = true }
    active?.connection.stopVPNTunnel()
    active = nil
}
