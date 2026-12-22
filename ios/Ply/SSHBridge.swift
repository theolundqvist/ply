import CryptoKit
import Foundation
import Network
import NIOCore
import NIOPosix
import NIOSSH
import Security

struct Problem: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

struct Server: Codable, Equatable {
    var host = ""
    var port = 22
    var user = ""
    var hostKey = ""

    static var preset: Server {
        guard let url = Bundle.main.url(forResource: "Server", withExtension: "json"),
              let data = try? Data(contentsOf: url),
              let server = try? JSONDecoder().decode(Self.self, from: data) else { return Server() }
        return server
    }

    var address: String { "\(user)@\(host):\(port)" }
    var valid: Bool {
        !host.isEmpty && !user.isEmpty && (1...65535).contains(port)
            && (try? NIOSSHPublicKey(openSSHPublicKey: hostKey)) != nil
    }
}

// SSH non-interactive shells need not include the user install directory in PATH.
let bridgeCommand = "~/.local/bin/ply bridge"

struct Identity {
    let publicKey: String
    var publicLine: String { "restrict,command=\"\(bridgeCommand)\" \(publicKey) ply-ios" }
    func pairingCode(local: Bool) -> String {
        SHA256.hash(data: Data(publicKey.utf8)).prefix(local ? 8 : 4).map { String(format: "%02X", $0) }.joined()
    }

    static func prepare() async throws -> Identity {
        let identity = Identity(publicKey: String(openSSHPublicKey: try load().publicKey))
        try identity.publicLine.write(to: URL.documentsDirectory.appending(path: "ply.pub"), atomically: true, encoding: .utf8)
        return identity
    }

    static func load() throws -> NIOSSHPrivateKey {
        let query: [CFString: Any] = [kSecClass: kSecClassGenericPassword,
                                     kSecAttrAccount: "device", kSecAttrService: "Ply SSH"]
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query.merging([kSecReturnData: true]) { $1 } as CFDictionary, &result)
        if status == errSecSuccess, let bytes = result as? Data {
            return try NIOSSHPrivateKey(ed25519Key: .init(rawRepresentation: bytes))
        }
        guard status == errSecItemNotFound else { throw Problem("Could not read the device key (\(status)).") }
        // Only migrate a prior device key whose public half matches this install.
        if let prior = try? String(contentsOf: URL.documentsDirectory.appending(path: "ply.pub"), encoding: .utf8) {
            var lookup = query
            lookup.removeValue(forKey: kSecAttrService)
            lookup[kSecReturnPersistentRef] = true
            lookup[kSecReturnData] = true
            lookup[kSecMatchLimit] = kSecMatchLimitAll
            let found = SecItemCopyMatching(lookup as CFDictionary, &result)
            guard found == errSecSuccess || found == errSecItemNotFound else {
                throw Problem("Could not check the existing device key (\(found)).")
            }
            for item in result as? [[CFString: Any]] ?? [] {
                guard let bytes = item[kSecValueData] as? Data,
                      let ref = item[kSecValuePersistentRef] as? Data,
                      let key = try? Curve25519.Signing.PrivateKey(rawRepresentation: bytes) else { continue }
                let identity = NIOSSHPrivateKey(ed25519Key: key)
                guard Identity(publicKey: String(openSSHPublicKey: identity.publicKey)).publicLine == prior else { continue }
                let updated = SecItemUpdate([kSecValuePersistentRef: ref] as CFDictionary,
                                            [kSecAttrService: "Ply SSH"] as CFDictionary)
                guard updated == errSecSuccess else { throw Problem("Could not migrate the device key (\(updated)).") }
                return identity
            }
        }
        let key = Curve25519.Signing.PrivateKey()
        let item = query.merging([kSecValueData: key.rawRepresentation,
                                  kSecAttrAccessible: kSecAttrAccessibleWhenUnlockedThisDeviceOnly]) { $1 }
        let saved = SecItemAdd(item as CFDictionary, nil)
        guard saved == errSecSuccess else { throw Problem("Could not save the device key (\(saved)).") }
        return NIOSSHPrivateKey(ed25519Key: key)
    }
}

final class Authentication: NIOSSHClientUserAuthenticationDelegate, NIOSSHClientServerAuthenticationDelegate {
    private let expected: NIOSSHPublicKey
    private var offer: NIOSSHUserAuthenticationOffer?
    // All delegate callbacks are on this connection's single event loop.
    private(set) var rejection: Problem?

    init(server: Server) throws {
        expected = try NIOSSHPublicKey(openSSHPublicKey: server.hostKey)
        offer = try .init(username: server.user, serviceName: "",
                          offer: .privateKey(.init(privateKey: Identity.load())))
    }

    func validateHostKey(hostKey: NIOSSHPublicKey, validationCompletePromise promise: EventLoopPromise<Void>) {
        if hostKey == expected { promise.succeed(()) }
        else {
            let error = Problem("SSH host key mismatch. Check the key on your server.")
            rejection = error
            promise.fail(error)
        }
    }

    func nextAuthenticationType(availableMethods: NIOSSHAvailableUserAuthenticationMethods,
                                nextChallengePromise promise: EventLoopPromise<NIOSSHUserAuthenticationOffer?>) {
        guard availableMethods.contains(.publicKey), let offer else {
            let error = Problem("SSH refused this device. Add its public key on the server.")
            rejection = error
            promise.fail(error)
            return
        }
        self.offer = nil
        promise.succeed(offer)
    }
}

final class CloseOnError: ChannelInboundHandler {
    typealias InboundIn = Any
    func errorCaught(context: ChannelHandlerContext, error: Error) { context.close(promise: nil) }
}

// `ply bridge` is one JSON line in, one JSON line out. Never decode partial UTF-8
// or let a late response from a timed-out operation satisfy a later request.
private final class Replies: ChannelInboundHandler {
    typealias InboundIn = SSHChannelData
    private var pending: EventLoopPromise<Data>?
    private var bytes = Data()

    func send(_ data: Data, on channel: Channel, promise: EventLoopPromise<Data>) {
        guard channel.isActive else { promise.fail(Problem("SSH disconnected.")); return }
        pending = promise
        let packet = SSHChannelData(type: .channel, data: .byteBuffer(ByteBuffer(bytes: data)))
        channel.writeAndFlush(packet).whenFailure { _ in channel.close(promise: nil) }
    }

    func channelRead(context: ChannelHandlerContext, data: NIOAny) {
        let packet = unwrapInboundIn(data)
        guard packet.type == .channel, case .byteBuffer(let part) = packet.data else { return }
        guard pending != nil, bytes.count + part.readableBytes <= 32 * 1024 * 1024 else {
            context.close(promise: nil)
            return
        }
        bytes.append(contentsOf: part.readableBytesView)
        if part.readableBytesView.contains(10) {
            let complete = pending
            pending = nil
            let line = bytes
            bytes = Data()
            complete?.succeed(line)
        }
    }

    func handlerRemoved(context: ChannelHandlerContext) {
        pending?.fail(Problem("SSH disconnected. Reconnect or scan a new QR code in Settings."))
        pending = nil
    }
}

protocol BridgeLink: AnyObject {
    var isActive: Bool { get }
    func exchange(_ line: Data, timeout: Int64) throws -> Data
    func close()
}

let sshGroup = MultiThreadedEventLoopGroup(numberOfThreads: 1)

func dialSSH(_ server: Server) throws -> (Channel, Authentication) {
    let auth = try Authentication(server: server)
    let socket = try ClientBootstrap(group: sshGroup).connectTimeout(.seconds(8))
        .channelOption(ChannelOptions.socketOption(.so_keepalive), value: 1)
        .channelInitializer { channel in
            channel.eventLoop.makeCompletedFuture {
                let config = SSHClientConfiguration(userAuthDelegate: auth, serverAuthDelegate: auth)
                let ssh = NIOSSHHandler(role: .client(config), allocator: channel.allocator,
                                       inboundChildChannelInitializer: nil)
                try channel.pipeline.syncOperations.addHandler(ssh)
                try channel.pipeline.syncOperations.addHandler(CloseOnError())
            }
        }.connect(host: server.host, port: server.port).wait()
    return (socket, auth)
}

private final class Connection: BridgeLink {
    let socket: Channel
    let session: Channel
    private let replies: Replies

    init(_ server: Server) throws {
        let (socket, auth) = try dialSSH(server)
        self.socket = socket
        let loop = socket.eventLoop
        let timeout = loop.scheduleTask(in: .seconds(12)) { socket.close(promise: nil) }
        defer { timeout.cancel() }
        let handler = Replies()
        replies = handler
        do {
            let channel: Channel = try loop.flatSubmit {
                let ssh: NIOSSHHandler
                do { ssh = try socket.pipeline.syncOperations.handler(type: NIOSSHHandler.self) }
                catch { return loop.makeFailedFuture(error) }
                let promise = loop.makePromise(of: Channel.self)
                ssh.createChannel(promise) { child, _ in
                    loop.makeCompletedFuture { try child.pipeline.syncOperations.addHandler(handler) }
                }
                return promise.futureResult
            }.wait()
            session = channel
            try channel.triggerUserOutboundEvent(
                SSHChannelRequestEvent.ExecRequest(command: bridgeCommand, wantReply: false)
            ).wait()
        } catch {
            socket.close(promise: nil)
            if let rejection = try loop.submit({ auth.rejection }).wait() { throw rejection }
            throw error
        }
    }

    deinit { close() }

    var isActive: Bool { session.isActive }

    func close() { socket.close(promise: nil) }

    func exchange(_ line: Data, timeout seconds: Int64) throws -> Data {
        let loop = session.eventLoop
        let timeout = loop.scheduleTask(in: .seconds(seconds)) { [socket] in socket.close(promise: nil) }
        defer { timeout.cancel() }
        let response = loop.makePromise(of: Data.self)
        loop.execute { [replies, session] in replies.send(line, on: session, promise: response) }
        return try response.futureResult.wait()
    }
}

// The protocol has no request IDs. Run complete exchanges one at a time on a
// dedicated queue (never the main thread or NIO loop), including connection establishment.
final class SerialLane: @unchecked Sendable {
    private let queue: DispatchQueue

    init(_ label: String) { queue = DispatchQueue(label: label) }

    func run<T>(_ work: @escaping () throws -> T) async throws -> T {
        let ticket = Ticket<T>()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                guard ticket.start(continuation) else { return }
                queue.async { if ticket.waiting { ticket.finish(Result { try work() }) } }
            }
        } onCancel: {
            ticket.finish(.failure(CancellationError()))
        }
    }
}

private final class Ticket<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<T, Error>?
    private var done = false

    var waiting: Bool { lock.withLock { !done } }

    func start(_ continuation: CheckedContinuation<T, Error>) -> Bool {
        let accepted = lock.withLock { () -> Bool in
            if !done { self.continuation = continuation }
            return !done
        }
        if !accepted { continuation.resume(throwing: CancellationError()) }
        return accepted
    }

    func finish(_ result: Result<T, Error>) {
        let waiter = lock.withLock { () -> CheckedContinuation<T, Error>? in
            defer { done = true; continuation = nil }
            return done ? nil : continuation
        }
        waiter?.resume(with: result)
    }
}

final class SSHBridge: @unchecked Sendable {
    let server: Server
    // Only keep recent uploads for this server, never in the persisted draft.
    let uploadedPhotos: NSCache<NSString, NSData> = {
        let cache = NSCache<NSString, NSData>()
        cache.totalCostLimit = 24 * 1024 * 1024
        cache.countLimit = 12
        return cache
    }()
    private let connect: (Server) throws -> BridgeLink
    private let lane = SerialLane("Ply.bridge")
    private let lock = NSLock()
    private var connection: BridgeLink?
    private var generation = 0
    private var resumed = false
    private let monitor = NWPathMonitor()
    private var route: String??

    init(server: Server, connect: ((Server) throws -> BridgeLink)? = nil) {
        self.server = server
        self.connect = connect ?? { try Connection($0) }
        monitor.pathUpdateHandler = { [weak self] path in self?.follow(path) }
        monitor.start(queue: DispatchQueue(label: "Ply.path"))
    }

    deinit { monitor.cancel() }

    private func follow(_ path: NWPath) {
        let current = path.status == .satisfied ? path.availableInterfaces.first?.name : nil
        let moved = lock.withLock { () -> Bool in
            defer { route = .some(current) }
            guard let previous = route else { return false }
            return previous != current
        }
        if moved { dropConnection() }
    }

    func dropConnection() {
        let open = lock.withLock { () -> BridgeLink? in
            defer { connection = nil }
            return connection
        }
        open?.close()
    }

    func disconnect() {
        let open = lock.withLock { () -> BridgeLink? in
            generation += 1
            defer { connection = nil }
            return connection
        }
        open?.close()
    }

    func markResumed() { lock.withLock { resumed = true } }

    func request(_ line: Data, retryStale: Bool = false, fastResume: Bool = false) async throws -> Data {
        let since = lock.withLock { generation }
        return try await lane.run { try self.exchange(line, since: since, retryStale: retryStale, fastResume: fastResume) }
    }

    private func exchange(_ line: Data, since: Int, retryStale: Bool, fastResume: Bool) throws -> Data {
        let (reused, resumed) = try lock.withLock { () throws -> (BridgeLink?, Bool) in
            guard generation == since else { throw Problem("SSH disconnected.") }
            defer { self.resumed = false }
            return (connection?.isActive == true ? connection : nil, self.resumed)
        }
        let link = try reused ?? open(since: since)
        do {
            return try link.exchange(line, timeout: fastResume && resumed && reused != nil ? 4 : 20)
        } catch {
            lock.withLock { if connection === link { connection = nil } }
            guard retryStale, reused != nil else { throw error }
            return try exchange(line, since: since, retryStale: false, fastResume: false)
        }
    }

    private func open(since: Int) throws -> BridgeLink {
        let link = try connect(server)
        try lock.withLock {
            guard generation == since else {
                link.close()
                throw Problem("SSH disconnected.")
            }
            connection = link
        }
        return link
    }
}
