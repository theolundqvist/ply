import Network
import SwiftUI
import Vision
import VisionKit

struct Pairing {
    let server: Server
    let local: LocalPairing?

    init?(qrCode: String) {
        struct Payload: Decodable {
            struct Local: Decodable {
                let host: String
                let port: UInt16
                let id: String
            }
            let v: Int
            let server: Server
            let local: Local?
        }
        guard qrCode.utf8.count <= 2953,
              let qr = try? JSONDecoder().decode(Payload.self, from: Data(qrCode.utf8)),
              qr.v == 2, Self.validServer(qr.server) else { return nil }
        server = qr.server
        if let target = qr.local {
            guard target.host.wholeMatch(of: #/[0-9]{1,3}(\.[0-9]{1,3}){3}/#) != nil, let ip = IPv4Address(target.host),
                  target.port >= 1024, let port = NWEndpoint.Port(rawValue: target.port),
                  target.id.wholeMatch(of: #/[0-9a-f]{32}/#) != nil else { return nil }
            let bytes = ip.rawValue
            guard bytes[0] == 10 || (bytes[0] == 172 && (16...31).contains(bytes[1]))
                || (bytes[0] == 192 && bytes[1] == 168) else { return nil }
            local = LocalPairing(endpoint: .hostPort(host: .ipv4(ip), port: port), id: target.id)
        } else { local = nil }
    }

    private static func validServer(_ server: Server) -> Bool {
        let host = server.host
        let name = host.wholeMatch(of: #/[A-Za-z0-9_][A-Za-z0-9._-]{0,252}/#) != nil
        let ipv6 = host.wholeMatch(of: #/[0-9a-fA-F:.]{2,45}/#) != nil && IPv6Address(host) != nil
        return (name || ipv6) && server.user.wholeMatch(of: #/[A-Za-z0-9_][A-Za-z0-9_.$-]{0,127}/#) != nil
            && server.hostKey.wholeMatch(of: #/ssh-ed25519 [A-Za-z0-9+/]{68}( [ -~]*)?/#) != nil && server.valid
    }
}

struct LocalPairing {
    let endpoint: NWEndpoint
    let id: String

    @MainActor func approved(publicKey: String) async -> Bool {
        guard !Task.isCancelled else { return false }
        let connection = NWConnection(to: endpoint, using: .udp)
        let request = Data("ply-phone:\(id):\(publicKey)".utf8)
        let reply = Data("ply-approved:\(id)".utf8)
        let (approvals, result) = AsyncStream<Void>.makeStream()
        @Sendable func receive() {
            connection.receiveMessage { data, _, complete, error in
                guard error == nil, let data else { result.finish(); return }
                if complete && data == reply { result.yield(()) }
                else { receive() }
            }
        }
        connection.start(queue: .main)
        receive()
        let sender = Task {
            let deadline = ContinuousClock().now + .seconds(90)
            for _ in 0..<6 {
                try Task.checkCancellation()
                connection.send(content: request, completion: .contentProcessed { error in
                    if error != nil { result.finish() }
                })
                try await Task.sleep(for: .seconds(1))
            }
            try await Task.sleep(until: deadline, clock: .continuous)
            result.finish()
        }
        defer { sender.cancel(); connection.cancel() }
        for await _ in approvals { return true }
        return false
    }
}

struct PairingScanner: UIViewControllerRepresentable {
    static var available: Bool { DataScannerViewController.isSupported && DataScannerViewController.isAvailable }
    static let unavailable = Problem("Scanning isn’t available. Check camera access in Settings or use Advanced setup.")
    let completion: (Result<Pairing, Problem>) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(completion) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])],
                                                recognizesMultipleItems: false, isHighFrameRateTrackingEnabled: false)
        let coordinator = context.coordinator
        scanner.delegate = coordinator
        Task { @MainActor in
            guard scanner.delegate != nil else { return }
            do { try scanner.startScanning() }
            catch { coordinator.finish(scanner, .failure(Self.unavailable)) }
        }
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {}

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        scanner.delegate = nil
        scanner.stopScanning()
    }

    final class Coordinator: DataScannerViewControllerDelegate {
        private let completion: (Result<Pairing, Problem>) -> Void
        init(_ completion: @escaping (Result<Pairing, Problem>) -> Void) { self.completion = completion }

        func finish(_ scanner: DataScannerViewController, _ result: Result<Pairing, Problem>) {
            guard scanner.delegate != nil else { return }
            scanner.delegate = nil
            scanner.stopScanning()
            completion(result)
        }

        func dataScanner(_ scanner: DataScannerViewController, didAdd items: [RecognizedItem], allItems: [RecognizedItem]) {
            guard case .barcode(let barcode)? = items.first,
                  let text = barcode.payloadStringValue, let pairing = Pairing(qrCode: text) else {
                finish(scanner, .failure(Problem("Not a valid Ply code. Scan the QR code from /connect-phone on your Mac.")))
                return
            }
            finish(scanner, .success(pairing))
        }

        func dataScanner(_ scanner: DataScannerViewController, becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
            finish(scanner, .failure(PairingScanner.unavailable))
        }
    }
}
