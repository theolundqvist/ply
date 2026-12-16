import Network
import SwiftUI
import Vision
import VisionKit

struct Pairing {
    let server: Server
    private let desktop: NWEndpoint
    private let nonce: String

    init?(qrCode: String) {
        struct Payload: Decodable {
            let v: Int
            let server: Server
            let address, nonce: String
            let port: UInt16
        }
        guard qrCode.utf8.count <= 2953,
              let qr = try? JSONDecoder().decode(Payload.self, from: Data(qrCode.utf8)), qr.v == 1,
              qr.nonce.wholeMatch(of: #/[0-9a-f]{32}/#) != nil,
              qr.port != 0, let port = NWEndpoint.Port(rawValue: qr.port),
              let ip = IPv4Address(qr.address), ip.rawValue.map(String.init).joined(separator: ".") == qr.address,
              Self.isPrivate(ip), Self.validServer(qr.server) else { return nil }
        server = qr.server
        desktop = .hostPort(host: .ipv4(ip), port: port)
        nonce = qr.nonce
    }

    private static func isPrivate(_ ip: IPv4Address) -> Bool {
        let bytes = ip.rawValue
        return bytes[0] == 10 || (bytes[0] == 172 && (16...31).contains(bytes[1]))
            || (bytes[0] == 192 && bytes[1] == 168)
    }

    private static func validServer(_ server: Server) -> Bool {
        let host = server.host
        let name = host.wholeMatch(of: #/[A-Za-z0-9_][A-Za-z0-9._-]{0,252}/#) != nil
        let ipv6 = host.wholeMatch(of: #/[0-9a-fA-F:.]{2,45}/#) != nil && IPv6Address(host) != nil
        return (name || ipv6) && server.user.wholeMatch(of: #/[A-Za-z0-9_][A-Za-z0-9_.$-]{0,127}/#) != nil
            && server.hostKey.wholeMatch(of: #/ssh-ed25519 [A-Za-z0-9+/]{68}( [ -~]*)?/#) != nil && server.valid
    }

    func requestApproval(for identity: Identity) async throws {
        struct Reply: Decodable { let approved: Bool }
        var request = try JSONEncoder().encode(["nonce": nonce, "key": identity.publicKey])
        request.append(10)
        let data: Data
        do { data = try await exchange(request) }
        catch is NWError {
            throw Problem("Couldn’t reach your Mac or pairing expired. Check Wi-Fi and Local Network access, then scan a new code.")
        }
        guard data.last == 10, !data.dropLast().contains(10),
              let reply = try? JSONDecoder().decode(Reply.self, from: data) else {
            throw Problem("Invalid pairing reply. Scan a new code on your Mac.")
        }
        guard reply.approved else { throw Problem("Your Mac didn’t approve pairing. Scan a new code to try again.") }
    }

    private func exchange(_ request: Data) async throws -> Data {
        try Task.checkCancellation()
        let parameters = NWParameters.tcp
        parameters.requiredInterfaceType = .wifi
        let connection = NWConnection(to: desktop, using: parameters)
        let queue = DispatchQueue(label: "Ply.pairing")
        let timeout = DispatchSource.makeTimerSource(queue: queue)
        timeout.setEventHandler { connection.forceCancel() }
        timeout.schedule(deadline: .now() + 15)
        timeout.activate()
        connection.start(queue: queue)
        defer { timeout.cancel(); connection.cancel() }
        return try await withTaskCancellationHandler {
            try Task.checkCancellation()
            try await withCheckedThrowingContinuation { (sent: CheckedContinuation<Void, Error>) in
                connection.send(content: request, completion: .contentProcessed { error in
                    if let error { sent.resume(throwing: error) } else { sent.resume() }
                })
            }
            timeout.schedule(deadline: .now() + 120)
            var reply = Data()
            while reply.count < 256 {
                try Task.checkCancellation()
                let part: Data = try await withCheckedThrowingContinuation { received in
                    connection.receive(minimumIncompleteLength: 1, maximumLength: 256 - reply.count) { bytes, _, _, error in
                        if let error { received.resume(throwing: error) }
                        else { received.resume(returning: bytes ?? Data()) }
                    }
                }
                reply.append(part)
                if part.isEmpty || part.contains(10) { break }
            }
            return reply
        } onCancel: { connection.forceCancel() }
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
