import Network
import SwiftUI
import Vision
import VisionKit

struct Pairing {
    let server: Server

    init?(qrCode: String) {
        struct Payload: Decodable {
            let v: Int
            let server: Server
        }
        guard qrCode.utf8.count <= 2953,
              let qr = try? JSONDecoder().decode(Payload.self, from: Data(qrCode.utf8)),
              qr.v == 2, Self.validServer(qr.server) else { return nil }
        server = qr.server
    }

    private static func validServer(_ server: Server) -> Bool {
        let host = server.host
        let name = host.wholeMatch(of: #/[A-Za-z0-9_][A-Za-z0-9._-]{0,252}/#) != nil
        let ipv6 = host.wholeMatch(of: #/[0-9a-fA-F:.]{2,45}/#) != nil && IPv6Address(host) != nil
        return (name || ipv6) && server.user.wholeMatch(of: #/[A-Za-z0-9_][A-Za-z0-9_.$-]{0,127}/#) != nil
            && server.hostKey.wholeMatch(of: #/ssh-ed25519 [A-Za-z0-9+/]{68}( [ -~]*)?/#) != nil && server.valid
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
