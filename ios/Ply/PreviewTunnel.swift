import Foundation
import NIOCore
import NIOPosix
import NIOSSH

// Carries each browser connection over its own `ply bridge` channel, on an SSH
// connection separate from chat. The listener only accepts from this device.
final class PreviewTunnel: @unchecked Sendable {
    // OpenSSH allows ten sessions per connection by default.
    private static let limit = 9
    private static let lane = SerialLane("Ply.preview")
    private let port: Int
    private let socket: Channel
    private var listener: Channel?
    private var active = 0
    private var waiting: [Pipe] = []

    static func open(_ server: Server, port: Int) async throws -> PreviewTunnel {
        try await lane.run { try PreviewTunnel(server, port: port) }
    }

    private init(_ server: Server, port: Int) throws {
        let (socket, auth) = try dialSSH(server)
        self.socket = socket
        self.port = port
        let timeout = socket.eventLoop.scheduleTask(in: .seconds(12)) { socket.close(promise: nil) }
        defer { timeout.cancel() }
        do {
            try socket.eventLoop.flatSubmit { self.dial(nil) }.wait().close(promise: nil)
            listener = try ServerBootstrap(group: sshGroup)
                .serverChannelOption(ChannelOptions.socketOption(.so_reuseaddr), value: 1)
                .childChannelInitializer { [weak self] channel in
                    channel.eventLoop.makeCompletedFuture {
                        guard let self else { throw ChannelError.ioOnClosedChannel }
                        let pipe = Pipe()
                        try channel.pipeline.syncOperations.addHandler(pipe)
                        self.accept(pipe)
                    }
                }
                .bind(host: "127.0.0.1", port: port).wait()
        } catch {
            socket.close(promise: nil)
            if let rejection = try socket.eventLoop.submit({ auth.rejection }).wait() { throw rejection }
            if (error as? IOError)?.errnoCode == EADDRINUSE { throw Problem("Port \(port) is already in use on this device.") }
            throw error
        }
    }

    deinit { close() }

    func close() {
        listener?.close(promise: nil)
        socket.close(promise: nil)
    }

    private func accept(_ pipe: Pipe) {
        guard active < Self.limit else {
            waiting.append(pipe)
            socket.closeFuture.whenComplete { _ in pipe.close() }
            return
        }
        active += 1
        dial(pipe).whenComplete { [weak self] result in
            switch result {
            case .success(let channel): channel.closeFuture.whenComplete { _ in self?.release() }
            case .failure:
                pipe.close()
                self?.release()
            }
        }
    }

    private func release() {
        active -= 1
        if !waiting.isEmpty { accept(waiting.removeFirst()) }
    }

    private func dial(_ local: Pipe?) -> EventLoopFuture<Channel> {
        let loop = socket.eventLoop
        let ready = loop.makePromise(of: Void.self)
        let remote = Pipe(ready: ready)
        let opened = loop.makePromise(of: Channel.self)
        do {
            let ssh = try socket.pipeline.syncOperations.handler(type: NIOSSHHandler.self)
            ssh.createChannel(opened) { child, _ in
                child.eventLoop.makeCompletedFuture {
                    try child.pipeline.syncOperations.addHandlers([SSHBytes(), remote])
                }
            }
        } catch { opened.fail(error) }
        opened.futureResult.whenFailure { ready.fail($0) }
        return opened.futureResult.flatMap { [port] channel in
            if let local { Pipe.join(local, remote) }
            channel.triggerUserOutboundEvent(
                SSHChannelRequestEvent.ExecRequest(command: bridgeCommand, wantReply: false), promise: nil
            )
            channel.writeAndFlush(ByteBuffer(string: "{\"op\":\"tunnel\",\"port\":\(port)}\n"), promise: nil)
            return ready.futureResult.map {
                local?.resume()
                return channel
            }.flatMapErrorThrowing { error in
                channel.close(promise: nil)
                throw error
            }
        }
    }
}

private final class SSHBytes: ChannelDuplexHandler {
    typealias InboundIn = SSHChannelData
    typealias InboundOut = ByteBuffer
    typealias OutboundIn = ByteBuffer
    typealias OutboundOut = SSHChannelData

    func channelRead(context: ChannelHandlerContext, data: NIOAny) {
        let packet = unwrapInboundIn(data)
        guard packet.type == .channel, case .byteBuffer(let bytes) = packet.data else { return }
        context.fireChannelRead(wrapInboundOut(bytes))
    }

    func write(context: ChannelHandlerContext, data: NIOAny, promise: EventLoopPromise<Void>?) {
        let bytes = unwrapOutboundIn(data)
        context.write(wrapOutboundOut(.init(type: .channel, data: .byteBuffer(bytes))), promise: promise)
    }
}

// Both ends share one event loop. An end only reads while the other can write.
private final class Pipe: ChannelDuplexHandler {
    typealias InboundIn = ByteBuffer
    typealias InboundOut = ByteBuffer
    typealias OutboundIn = ByteBuffer
    typealias OutboundOut = ByteBuffer

    private struct Reply: Decodable { let error: String? }
    private var context: ChannelHandlerContext?
    private var partner: Pipe?
    private var ready: EventLoopPromise<Void>?
    private var reply = ByteBuffer()
    private var held = false
    private var paused: Bool

    init(ready: EventLoopPromise<Void>? = nil) {
        self.ready = ready
        paused = ready == nil
    }

    static func join(_ a: Pipe, _ b: Pipe) {
        a.partner = b
        b.partner = a
    }

    func resume() {
        // The browser may have gone away while the server was connecting.
        guard context != nil else { partner?.finish(); return }
        paused = false
        pull()
    }

    func close() { context?.close(promise: nil) }

    private var blocked: Bool {
        paused || (ready == nil && partner?.context?.channel.isWritable == false)
    }

    private func pull() {
        guard held, !blocked else { return }
        held = false
        context?.read()
    }

    private func finish() {
        guard let context else { return }
        // An empty write completes after everything queued before it.
        context.writeAndFlush(wrapOutboundOut(ByteBuffer())).whenComplete { _ in
            context.close(promise: nil)
        }
    }

    func handlerAdded(context: ChannelHandlerContext) { self.context = context }

    func handlerRemoved(context: ChannelHandlerContext) {
        self.context = nil
        partner = nil
        ready?.fail(Problem("SSH disconnected."))
        ready = nil
    }

    func read(context: ChannelHandlerContext) {
        if blocked { held = true } else { context.read() }
    }

    func channelRead(context: ChannelHandlerContext, data: NIOAny) {
        var bytes = unwrapInboundIn(data)
        if let ready {
            reply.writeBuffer(&bytes)
            guard let end = reply.readableBytesView.firstIndex(of: 10) else { return }
            let line = reply.readData(upTo: end)
            bytes = reply
            self.ready = nil
            guard let answer = try? JSONDecoder().decode(Reply.self, from: line) else {
                return ready.fail(Problem("Invalid response from Ply."))
            }
            if let error = answer.error {
                let old = error.hasPrefix("unknown operation")
                return ready.fail(Problem(old ? "Update Ply on the server to open localhost links." : error))
            }
            ready.succeed(())
        }
        if bytes.readableBytes > 0, let peer = partner?.context {
            peer.writeAndFlush(wrapOutboundOut(bytes), promise: nil)
        }
    }

    func channelWritabilityChanged(context: ChannelHandlerContext) {
        if context.channel.isWritable { partner?.pull() }
        context.fireChannelWritabilityChanged()
    }

    func channelInactive(context: ChannelHandlerContext) {
        partner?.finish()
        context.fireChannelInactive()
    }

    func errorCaught(context: ChannelHandlerContext, error: Error) { context.close(promise: nil) }
}

private extension ByteBuffer {
    mutating func readData(upTo end: Int) -> Data {
        let line = Data(readableBytesView[..<end])
        moveReaderIndex(to: end + 1)
        return line
    }
}
