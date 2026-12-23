import SwiftUI
import UIKit

/// Local to this device: never sent to the server or tied to a workspace.
@Observable
final class Appearance {
    enum Accent: String, CaseIterable, Identifiable {
        case green, white
        var id: String { rawValue }
        var title: String { rawValue.capitalized }
        var rgb: Int { self == .green ? 0x95dc99 : 0xffffff }
        var color: Color { Color(rgb: rgb) }
    }

    static let accentKey = "appearance.accent"
    static let shared = Appearance()
    @ObservationIgnored private let defaults: UserDefaults
    var accent: Accent {
        didSet { defaults.set(accent.rawValue, forKey: Self.accentKey) }
    }

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        // Removed blue preferences return to the original green; explicit white stays white.
        accent = defaults.string(forKey: Self.accentKey).flatMap(Accent.init(rawValue:)) ?? .green
    }
}

enum AppIcon: String, CaseIterable, Identifiable {
    // Retain bundled legacy identities so an already-selected icon survives an update.
    // Only the curated choices below appear in the picker.
    case original, puffin, terminal, liquidSilver, blade, orbit, drop, webbing, webbingPlain, blue, white
    static let choices: [AppIcon] = [.original, .puffin, .blade]
    var id: String { rawValue }
    var title: String {
        switch self {
        case .liquidSilver: "Liquid Silver"
        case .webbingPlain: "Webbing Plain"
        default: rawValue.capitalized
        }
    }
    var preview: String { "IconPreview" + title.replacingOccurrences(of: " ", with: "") }
    // These are asset catalog names, also listed in project.yml's alternate icons.
    var alternateName: String? {
        switch self {
        case .original: nil
        case .puffin: "PlyPuffin"
        case .terminal: "PlyTerminal"
        case .liquidSilver: "PlyLiquidSilver"
        case .blade: "PlyBlade"
        case .orbit: "PlyOrbit"
        case .drop: "PlyDrop"
        case .webbing: "PlyWebbing"
        case .webbingPlain: "PlyWebbingPlain"
        case .blue: "PlyBlue"
        case .white: "PlyWhite"
        }
    }
    static func matching(_ name: String?) -> AppIcon? {
        allCases.first { $0.alternateName == name }
    }
}

@MainActor
protocol AppIconDriver {
    var supportsAlternateIcons: Bool { get }
    var alternateIconName: String? { get }
    func setAlternateIconName(_ name: String?) async throws
}

@MainActor
private struct SystemAppIconDriver: AppIconDriver {
    var supportsAlternateIcons: Bool { UIApplication.shared.supportsAlternateIcons }
    // A build may ship another catalog icon as its primary, which UIKit reports as nil.
    private var primary: String {
        let icons = Bundle.main.infoDictionary?["CFBundleIcons"] as? [String: Any]
        return (icons?["CFBundlePrimaryIcon"] as? [String: Any])?["CFBundleIconName"] as? String ?? "AppIcon"
    }
    var alternateIconName: String? {
        let name = UIApplication.shared.alternateIconName ?? primary
        return name == "AppIcon" ? nil : name
    }
    func setAlternateIconName(_ name: String?) async throws {
        let name = name ?? "AppIcon"
        try await UIApplication.shared.setAlternateIconName(name == primary ? nil : name)
    }
}

/// UIKit is authoritative; persist only the icon actually reported by the OS.
@MainActor @Observable
final class AppIconStore {
    static let iconKey = "appearance.appIcon"
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private let driver: any AppIconDriver
    private(set) var actualName: String?
    private(set) var supported = false
    private(set) var pending: AppIcon?
    var error: String?
    var selected: AppIcon? { AppIcon.matching(actualName) }
    var isChanging: Bool { pending != nil }

    init(defaults: UserDefaults = .standard, driver: (any AppIconDriver)? = nil) {
        self.defaults = defaults
        self.driver = driver ?? SystemAppIconDriver()
        refresh()
    }

    func refresh() {
        supported = driver.supportsAlternateIcons
        actualName = driver.alternateIconName
        defaults.set(actualName ?? AppIcon.original.rawValue, forKey: Self.iconKey)
    }

    func select(_ icon: AppIcon) async {
        guard !isChanging else { return }
        refresh()
        guard supported else {
            error = "This device does not support alternate app icons."
            return
        }
        guard selected != icon else { return }
        error = nil
        pending = icon
        defer { pending = nil }
        do {
            try await driver.setAlternateIconName(icon.alternateName)
            refresh()
            if selected != icon { error = "The app icon did not change. Please try again." }
        } catch {
            refresh()
            self.error = error.localizedDescription
        }
    }
}

struct AppearanceSettings: View {
    @Environment(Appearance.self) private var appearance
    @Environment(AppIconStore.self) private var icons

    var body: some View {
        @Bindable var appearance = appearance
        Section {
            Picker("Accent color", selection: $appearance.accent) {
                ForEach(Appearance.Accent.allCases) { accent in
                    Text(accent.title).tag(accent)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("appearance.accent")
            NavigationLink {
                AppIconPicker()
            } label: {
                HStack {
                    Text("App icon")
                    Spacer()
                    Text(icons.selected?.title ?? "Custom").foregroundStyle(.secondary)
                    if let icon = icons.selected { IconPreview(icon: icon, size: 28) }
                }
            }
            .accessibilityIdentifier("appearance.appIcon")
        } header: {
            Text("Appearance")
        } footer: {
            Text("Accent color changes Ply on this device. The Home Screen icon is chosen separately.")
        }
    }
}

private struct IconPreview: View {
    let icon: AppIcon
    var size: CGFloat = 44
    var body: some View {
        Image(icon.preview).resizable().aspectRatio(contentMode: .fit)
            .frame(width: size, height: size)
            .clipShape(RoundedRectangle(cornerRadius: size * 0.22, style: .continuous))
            .accessibilityHidden(true)
    }
}

struct AppIconPicker: View {
    @Environment(AppIconStore.self) private var icons

    var body: some View {
        List {
            Section {
                ForEach(AppIcon.choices) { icon in
                    Button {
                        Task { await icons.select(icon) }
                    } label: {
                        HStack(spacing: 12) {
                            IconPreview(icon: icon)
                            Text(icon.title).foregroundStyle(Color.ink)
                            Spacer()
                            if icons.pending == icon {
                                ProgressView().accessibilityLabel("Changing app icon")
                            } else if icons.selected == icon {
                                Image(systemName: "checkmark").foregroundStyle(Color.ply)
                            }
                        }
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                    }
                    .disabled(icons.isChanging || !icons.supported)
                    .accessibilityIdentifier("appearance.icon." + icon.rawValue)
                    .accessibilityValue(icons.pending == icon ? "Changing" : icons.selected == icon ? "Selected" : "")
                    .accessibilityAddTraits(icons.selected == icon ? .isSelected : [])
                }
            } footer: {
                Text(icons.supported
                     ? "Changes the icon on your Home Screen without changing the app’s accent color. iOS may show a confirmation."
                     : "Alternate app icons are not available on this device.")
            }
        }
        .navigationTitle("App icon")
        .navigationBarTitleDisplayMode(.inline)
        .scrollContentBackground(.hidden).background(Color.canvas)
        .task { icons.refresh() }
        .alert("Couldn’t change app icon", isPresented: Binding(
            get: { icons.error != nil }, set: { if !$0 { icons.error = nil } }
        )) {
            Button("OK", role: .cancel) { icons.error = nil }
        } message: { Text(icons.error ?? "") }
    }
}
