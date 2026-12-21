import Observation
import SwiftUI
import UIKit
import XCTest
@testable import Ply

final class AppearanceTests: XCTestCase {
    private func defaults() -> UserDefaults {
        let name = "AppearanceTests." + UUID().uuidString
        let defaults = UserDefaults(suiteName: name)!
        addTeardownBlock { defaults.removePersistentDomain(forName: name) }
        return defaults
    }

    func testGreenDefaultAndInvalidPreferenceRecovery() {
        let defaults = defaults()
        XCTAssertEqual(Appearance(defaults: defaults).accent, .green)
        defaults.set("unknown", forKey: Appearance.accentKey)
        XCTAssertEqual(Appearance(defaults: defaults).accent, .green)
    }

    func testLegacyBlueAccentReturnsToOriginalGreenButWhiteIsPreserved() {
        let defaults = defaults()
        defaults.set("blue", forKey: Appearance.accentKey)
        XCTAssertEqual(Appearance(defaults: defaults).accent, .green)
        defaults.set("white", forKey: Appearance.accentKey)
        XCTAssertEqual(Appearance(defaults: defaults).accent, .white)
        XCTAssertEqual(Appearance.Accent.allCases, [.green, .white])
        XCTAssertEqual(Appearance.Accent.green.rgb, 0x95dc99)
        XCTAssertEqual(Appearance.Accent.white.rgb, 0xffffff)
    }

    func testAccentPersistsLocallyAcrossInstances() {
        let defaults = defaults()
        let appearance = Appearance(defaults: defaults)
        appearance.accent = .white
        XCTAssertEqual(defaults.string(forKey: Appearance.accentKey), "white")
        XCTAssertEqual(Appearance(defaults: defaults).accent, .white)
        appearance.accent = .green
        XCTAssertEqual(defaults.string(forKey: Appearance.accentKey), "green")
        XCTAssertEqual(Appearance(defaults: defaults).accent, .green)
    }

    @MainActor func testExplicitBrandColorsObserveAccentChangesImmediately() {
        let previous = Appearance.shared.accent
        defer { Appearance.shared.accent = previous }
        Appearance.shared.accent = .green
        let updated = expectation(description: "Existing Color.ply readers invalidate")
        withObservationTracking {
            XCTAssertEqual(Color.ply, Appearance.Accent.green.color)
        } onChange: {
            updated.fulfill()
        }
        Appearance.shared.accent = .white
        wait(for: [updated], timeout: 1)
        XCTAssertEqual(Color.ply, Appearance.Accent.white.color)
        // Independent, content-specific colors are not derived from the accent.
        XCTAssertEqual(Color.messageLink, Color(rgb: 0x80bfff))
        XCTAssertEqual(Color.messageCode, Color(rgb: 0x83e6a3))
    }

    @MainActor func testIconUsesActualSystemIdentityNotStalePreference() {
        let defaults = defaults()
        defaults.set(AppIcon.white.alternateName, forKey: AppIconStore.iconKey)
        let driver = IconDriver()
        driver.alternateIconName = AppIcon.puffin.alternateName
        let store = AppIconStore(defaults: defaults, driver: driver)
        XCTAssertEqual(store.selected, .puffin)
        XCTAssertEqual(defaults.string(forKey: AppIconStore.iconKey), "PlyPuffin")
        driver.alternateIconName = nil
        store.refresh()
        XCTAssertEqual(store.selected, .original)
        XCTAssertEqual(defaults.string(forKey: AppIconStore.iconKey), "original")
    }

    func testIconPickerOnlyOffersOriginalPuffinAndBlade() {
        XCTAssertEqual(AppIcon.choices, [.original, .puffin, .blade])
        XCTAssertEqual(AppIcon.choices.map(\.title), ["Original", "Puffin", "Blade"])
        // Hidden old choices remain recognizable if selected before updating.
        XCTAssertEqual(AppIcon.matching("PlyTerminal"), .terminal)
        XCTAssertEqual(AppIcon.matching("PlyWhite"), .white)
    }

    @MainActor func testBundledIconIdentitiesRoundTripThroughSystemSelection() async {
        let defaults = defaults()
        let driver = IconDriver()
        let store = AppIconStore(defaults: defaults, driver: driver)
        XCTAssertEqual(AppIcon.allCases.map(\.title), [
            "Original", "Puffin", "Terminal", "Liquid Silver", "Blade", "Orbit", "Drop",
            "Webbing", "Webbing Plain", "Blue", "White"
        ])
        XCTAssertEqual(Set(AppIcon.allCases.map(\.preview)).count, AppIcon.allCases.count)
        for icon in AppIcon.allCases {
            await store.select(icon)
            XCTAssertEqual(store.selected, icon)
            XCTAssertEqual(AppIcon.matching(icon.alternateName), icon)
            XCTAssertEqual(defaults.string(forKey: AppIconStore.iconKey), icon.alternateName ?? "original")
            XCTAssertNil(store.error)
        }
        XCTAssertEqual(Appearance(defaults: defaults).accent, .green)
    }

    @MainActor func testUnknownIconIsNotMisrepresentedAsOriginal() {
        let defaults = defaults()
        let driver = IconDriver()
        driver.alternateIconName = "FutureIcon"
        let store = AppIconStore(defaults: defaults, driver: driver)
        XCTAssertNil(store.selected)
        XCTAssertEqual(defaults.string(forKey: AppIconStore.iconKey), "FutureIcon")
    }

    @MainActor func testIconChangesPersistAndOriginalPassesNil() async {
        let defaults = defaults()
        defaults.set("white", forKey: Appearance.accentKey)
        let driver = IconDriver()
        let store = AppIconStore(defaults: defaults, driver: driver)
        await store.select(.blue)
        XCTAssertEqual(driver.requests.count, 1)
        XCTAssertEqual(driver.requests[0], "PlyBlue")
        XCTAssertEqual(store.selected, .blue)
        XCTAssertEqual(defaults.string(forKey: AppIconStore.iconKey), "PlyBlue")
        XCTAssertFalse(store.isChanging)
        XCTAssertNil(store.error)
        await store.select(.original)
        XCTAssertEqual(driver.requests.count, 2)
        XCTAssertNil(driver.requests[1])
        XCTAssertEqual(store.selected, .original)
        XCTAssertEqual(defaults.string(forKey: AppIconStore.iconKey), "original")
        XCTAssertEqual(Appearance(defaults: defaults).accent, .white)
    }

    @MainActor func testFailureKeepsActualIconAndAllowsRetry() async {
        let defaults = defaults()
        let driver = IconDriver()
        driver.alternateIconName = "PlyPuffin"
        driver.failure = IconFailure.rejected
        let store = AppIconStore(defaults: defaults, driver: driver)
        await store.select(.white)
        XCTAssertEqual(store.selected, .puffin)
        XCTAssertEqual(defaults.string(forKey: AppIconStore.iconKey), "PlyPuffin")
        XCTAssertNotNil(store.error)
        XCTAssertFalse(store.isChanging)
        driver.failure = nil
        await store.select(.white)
        XCTAssertEqual(store.selected, .white)
        XCTAssertNil(store.error)
    }

    @MainActor func testUnsupportedAndAlreadySelectedDoNotRequestChanges() async {
        let driver = IconDriver()
        let store = AppIconStore(defaults: defaults(), driver: driver)
        await store.select(.original)
        XCTAssertTrue(driver.requests.isEmpty)
        driver.supportsAlternateIcons = false
        await store.select(.puffin)
        XCTAssertTrue(driver.requests.isEmpty)
        XCTAssertFalse(store.supported)
        XCTAssertNotNil(store.error)
        XCTAssertFalse(store.isChanging)
    }

    @MainActor func testSuccessfulCallbackDoesNotPersistAnUnappliedChoice() async {
        let defaults = defaults()
        let driver = IconDriver()
        driver.appliesChange = false
        let store = AppIconStore(defaults: defaults, driver: driver)
        await store.select(.white)
        XCTAssertEqual(store.selected, .original)
        XCTAssertEqual(defaults.string(forKey: AppIconStore.iconKey), "original")
        XCTAssertNotNil(store.error)
        XCTAssertFalse(store.isChanging)
    }

    @MainActor func testInFlightChangeIsNotOptimisticAndPreventsDuplicateRequests() async {
        let defaults = defaults()
        let driver = IconDriver()
        driver.delay = true
        let store = AppIconStore(defaults: defaults, driver: driver)
        let started = expectation(description: "UIKit change started")
        driver.started = { started.fulfill() }
        let task = Task { await store.select(.blue) }
        await fulfillment(of: [started], timeout: 1)
        XCTAssertTrue(store.isChanging)
        XCTAssertEqual(store.pending, .blue)
        XCTAssertEqual(store.selected, .original)
        XCTAssertEqual(defaults.string(forKey: AppIconStore.iconKey), "original")
        await store.select(.white)
        XCTAssertEqual(driver.requests.count, 1)
        driver.resume()
        await task.value
        XCTAssertEqual(store.selected, .blue)
        XCTAssertFalse(store.isChanging)
    }

    @MainActor func testCompiledPuffinPreviewHasArtworkAtTheEdges() throws {
        // Catch the former rounded Mac icon flattened onto a dark iOS canvas,
        // using the actual asset compiled into the app rather than source PNGs.
        let image = try XCTUnwrap(UIImage(named: AppIcon.puffin.preview)?.cgImage)
        let width = image.width
        let height = image.height
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        try pixels.withUnsafeMutableBytes { buffer in
            let context = try XCTUnwrap(CGContext(
                data: buffer.baseAddress, width: width, height: height,
                bitsPerComponent: 8, bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
            ))
            context.draw(image, in: CGRect(x: 0, y: 0, width: CGFloat(width), height: CGFloat(height)))
        }
        // Sampling both orientations avoids relying on Core Graphics' row origin.
        let edgeMidpoints = [(width / 2, 0), (width / 2, height - 1),
                             (0, height / 2), (width - 1, height / 2)]
        let skyTouchesEdge = edgeMidpoints.contains { x, y in
            let offset = (y * width + x) * 4
            return pixels[offset + 1] > 100 && pixels[offset + 2] > 180
        }
        XCTAssertTrue(skyTouchesEdge, "Puffin sky must reach the iOS edge, without the dark Mac padding")
    }

    @MainActor func testCompiledAlternateIconsAndPickerPreviewsExist() throws {
        // actool may thin an iPhone destination's bundle without the optional iPad override.
        // Verify the universal icon dictionary and every device-specific override it emits.
        let primary = try XCTUnwrap(Bundle.main.object(forInfoDictionaryKey: "CFBundleIcons") as? [String: Any])
        var dictionaries = [("CFBundleIcons", primary)]
        if let ipad = Bundle.main.object(forInfoDictionaryKey: "CFBundleIcons~ipad") {
            dictionaries.append(("CFBundleIcons~ipad", try XCTUnwrap(ipad as? [String: Any])))
        }
        for (key, icons) in dictionaries {
            let alternates = try XCTUnwrap(icons["CFBundleAlternateIcons"] as? [String: Any], key)
            for icon in AppIcon.allCases {
                if let name = icon.alternateName {
                    XCTAssertNotNil(alternates[name], "\(key) missing \(name)")
                }
            }
        }
        for icon in AppIcon.allCases {
            XCTAssertNotNil(UIImage(named: icon.preview), "Missing preview for \(icon.title)")
        }
    }
}

@MainActor
private final class IconDriver: AppIconDriver {
    var supportsAlternateIcons = true
    var alternateIconName: String?
    var requests: [String?] = []
    var failure: Error?
    var appliesChange = true
    var delay = false
    var started: (() -> Void)?
    private var continuation: CheckedContinuation<Void, Never>?

    func setAlternateIconName(_ name: String?) async throws {
        requests.append(name)
        if delay {
            await withCheckedContinuation { continuation in
                self.continuation = continuation
                started?()
            }
        }
        if let failure { throw failure }
        if appliesChange { alternateIconName = name }
    }

    func resume() {
        continuation?.resume()
        continuation = nil
    }
}

private enum IconFailure: LocalizedError {
    case rejected
    var errorDescription: String? { "iOS rejected the icon change." }
}
