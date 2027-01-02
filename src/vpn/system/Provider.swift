import Foundation
import NetworkExtension

private struct Route6: Decodable {
    let address: String
    let prefix: Int

    init(from decoder: Decoder) throws {
        var route = try decoder.unkeyedContainer()
        address = try route.decode(String.self)
        prefix = try route.decode(Int.self)
    }

    var route: NEIPv6Route {
        NEIPv6Route(destinationAddress: address, networkPrefixLength: NSNumber(value: prefix))
    }
}

private struct Settings: Decodable {
    let remote: String
    let mtu: Int
    let v4, mask, v6: String?
    let prefix: Int?
    let routes4, excludes4: [[String]]
    let routes6, excludes6: [Route6]
    let dns, domains, split: [String]
    let block4, block6: Bool

    func network() -> NEPacketTunnelNetworkSettings {
        let config = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: remote)
        config.mtu = NSNumber(value: mtu)
        if let ip = v4, let mask = mask {
            let ipv4 = NEIPv4Settings(addresses: [ip], subnetMasks: [mask])
            let route = { (pair: [String]) in NEIPv4Route(destinationAddress: pair[0], subnetMask: pair[1]) }
            ipv4.includedRoutes = routes4.map(route)
            ipv4.excludedRoutes = excludes4.map(route)
            config.ipv4Settings = ipv4
        }
        if let ip = v6, let prefix = prefix {
            let ipv6 = NEIPv6Settings(addresses: [ip], networkPrefixLengths: [NSNumber(value: prefix)])
            ipv6.includedRoutes = routes6.map(\.route)
            ipv6.excludedRoutes = excludes6.map(\.route)
            config.ipv6Settings = ipv6
        }
        if !dns.isEmpty {
            let resolver = NEDNSSettings(servers: dns)
            resolver.searchDomains = domains
            resolver.matchDomains = split.isEmpty ? [""] : split
            config.dnsSettings = resolver
        }
        return config
    }
}

private let queue = DispatchQueue(label: "app.termian.desktop.vpn.flow")
private var tunnels: [UInt64: TermianTunnel] = [:]
private let flowLock = NSLock()
private var flows: [UInt64: NEPacketTunnelFlow] = [:]
private let failure = NSError(domain: "app.termian.desktop.vpn", code: 1)

@objc(TermianTunnel)
final class TermianTunnel: NEPacketTunnelProvider {
    private var id: UInt64 = 0
    private var core: UnsafeRawPointer?
    private var block4 = false
    private var block6 = false
    private var started: ((Error?) -> Void)?

    override func startTunnel(options: [String: NSObject]?, completionHandler: @escaping (Error?) -> Void) {
        guard let data = options?["TermianProfile"] as? Data, !data.isEmpty else {
            completionHandler(failure)
            return
        }
        queue.async {
            guard self.core == nil else { completionHandler(failure); return }
            self.id = UInt64.random(in: 1...UInt64.max)
            tunnels[self.id] = self
            self.started = completionHandler
            self.core = data.withUnsafeBytes { termian_core_start(self.id, $0.baseAddress, $0.count) }
            if self.core == nil { self.finish(failure) }
        }
    }

    func apply(_ data: Data) {
        guard let settings = try? JSONDecoder().decode(Settings.self, from: data) else {
            finish(failure)
            return
        }
        let current = id
        setTunnelNetworkSettings(settings.network()) { error in
            queue.async {
                guard tunnels[current] === self else { return }
                if let error = error { self.finish(error); return }
                self.block4 = settings.block4
                self.block6 = settings.block6
                guard let done = self.started else { return }
                self.started = nil
                flowLock.lock()
                flows[current] = self.packetFlow
                flowLock.unlock()
                self.read(current)
                done(nil)
            }
        }
    }

    private func read(_ current: UInt64) {
        packetFlow.readPackets { packets, protocols in
            queue.async {
                guard tunnels[current] === self, let core = self.core else { return }
                for (packet, family) in zip(packets, protocols) where !packet.isEmpty {
                    if family.int32Value == AF_INET && self.block4 { continue }
                    if family.int32Value == AF_INET6 && self.block6 { continue }
                    packet.withUnsafeBytes { termian_core_send(core, $0.baseAddress, $0.count) }
                }
                self.read(current)
            }
        }
    }

    func finish(_ error: Error?) {
        tunnels.removeValue(forKey: id)
        flowLock.lock()
        flows.removeValue(forKey: id)
        flowLock.unlock()
        if let core = core { termian_core_stop(core) }
        core = nil
        if let done = started {
            started = nil
            done(error ?? failure)
        } else if let error = error {
            cancelTunnelWithError(error)
        }
    }

    override func stopTunnel(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        queue.async {
            self.finish(nil)
            completionHandler()
        }
    }
}

@_cdecl("termian_provider_main")
func runProvider() {
    NEProvider.startSystemExtensionMode()
    dispatchMain()
}

@_cdecl("termian_provider_settings")
func configure(_ id: UInt64, _ bytes: UnsafeRawPointer, _ count: Int) {
    let settings = Data(bytes: bytes, count: count)
    queue.async { tunnels[id]?.apply(settings) }
}

@_cdecl("termian_provider_packet")
func deliver(_ id: UInt64, _ bytes: UnsafeRawPointer, _ count: Int) -> Bool {
    guard count > 0 else { return false }
    let family: Int32
    switch bytes.load(as: UInt8.self) >> 4 {
    case 4: family = AF_INET
    case 6: family = AF_INET6
    default: return false
    }
    flowLock.lock()
    let flow = flows[id]
    flowLock.unlock()
    guard let flow = flow else { return false }
    let packet = Data(bytes: bytes, count: count)
    return flow.writePackets([packet], withProtocols: [NSNumber(value: family)])
}

@_cdecl("termian_provider_ended")
func ended(_ id: UInt64) {
    queue.async { tunnels[id]?.finish(failure) }
}
