import SwiftUI
import UserNotifications

struct AlertSettings: Decodable {
    let available: Bool
    let minutes: Int?
    let automatic: Bool? // absent on hosts that predate explicit pings

    static func installation(for server: Server, defaults: UserDefaults = .standard) -> String {
        let key = "waitingAlerts:\(server.address):\(server.hostKey)"
        if let saved = defaults.string(forKey: key) { return saved }
        let id = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        defaults.set(id, forKey: key)
        return id
    }
}

@MainActor
final class NotificationDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    let alerts = WaitingAlerts()

    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data) {
        alerts.registered(token.map { String(format: "%02x", $0) }.joined())
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        alerts.registrationFailed(error.localizedDescription)
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter,
                                            willPresent notification: UNNotification) async -> UNNotificationPresentationOptions {
        let info = notification.request.content.userInfo
        guard let device = info["device"] as? String, let agent = info["agent"] as? String,
              await alerts.shouldPresent(device: device, agent: agent) else { return [] }
        return [.banner, .sound]
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                            withCompletionHandler completionHandler: @escaping () -> Void) {
        let info = response.notification.request.content.userInfo
        if let device = info["device"] as? String, let agent = info["agent"] as? String {
            Task { @MainActor in self.alerts.open(device: device, agent: agent) }
        }
        completionHandler()
    }
}

@MainActor @Observable
final class WaitingAlerts {
    #if PLY_PUSH
    let signedForPush = true
    #else
    let signedForPush = false
    #endif
    private weak var workspace: Workspace?
    private var device = ""
    private var pendingTap: (device: String, agent: String)?
    private var token: String?
    private var registering: Task<Void, Never>?
    private(set) var settings: AlertSettings?
    private(set) var busy = false
    private(set) var denied = false
    private(set) var error: String?

    func attach(_ workspace: Workspace) {
        guard workspace.hello != nil else { return }
        self.workspace = workspace
        device = AlertSettings.installation(for: workspace.bridge.server)
        registering?.cancel()
        registering = nil
        settings = nil
        token = nil
        denied = false
        busy = false
        refresh()
        if let tap = pendingTap {
            pendingTap = nil
            open(device: tap.device, agent: tap.agent)
        }
    }

    func shouldPresent(device: String, agent: String) -> Bool {
        guard device == self.device, let workspace else { return false }
        return workspace.settings || workspace.visibleChat != agent
    }

    func open(device: String, agent: String) {
        guard let workspace else { pendingTap = (device, agent); return }
        guard device == self.device else { return }
        let bridge = workspace.bridge
        Task {
            guard let page = try? await bridge.snapshot(agent, after: .max), workspace.bridge === bridge,
                  let session = page.sessions.first(where: { $0.id == agent }) else { return }
            workspace.settings = false
            workspace.path = [.chat(session)]
        }
    }

    func refresh() { request("status") }

    private func request(_ action: String, minutes: Int? = nil, automatic: Bool? = nil) {
        guard let bridge = workspace?.bridge, !busy else { return }
        busy = true
        error = nil
        var fields: [String: Any] = ["op": "ios-notifications", "device": device, "action": action,
                                     "topic": Bundle.main.bundleIdentifier ?? ""]
        if let minutes {
            fields["minutes"] = minutes
            fields["token"] = token
            fields["automatic"] = automatic ?? settings?.automatic ?? false
        }
        Task {
            do {
                let result: AlertSettings = try await bridge.call(fields)
                guard workspace?.bridge === bridge else { return }
                settings = result
                if action == "disable" { token = nil; denied = false }
                busy = false
                if action == "status", result.available, result.minutes != nil, signedForPush {
                    register(prompt: false)
                }
            } catch {
                guard workspace?.bridge === bridge else { return }
                busy = false
                self.error = error.localizedDescription
            }
        }
    }

    func setEnabled(_ enabled: Bool) {
        if enabled { register(prompt: true) }
        else { request("disable") }
    }

    func setMinutes(_ minutes: Int) {
        guard token != nil else { return }
        request("enable", minutes: minutes)
    }

    func setAutomatic(_ enabled: Bool) {
        guard token != nil, let minutes = settings?.minutes else { return }
        request("enable", minutes: minutes, automatic: enabled)
    }

    private func register(prompt: Bool) {
        guard !busy else { return }
        busy = true
        error = nil
        registering = Task {
            do {
                let center = UNUserNotificationCenter.current()
                if prompt { _ = try await center.requestAuthorization(options: [.alert, .sound]) }
                let status = await center.notificationSettings().authorizationStatus
                guard !Task.isCancelled else { return }
                denied = status != .authorized && status != .provisional
                guard !denied else { registrationFailed("Allow notifications in iOS Settings."); return }
                UIApplication.shared.registerForRemoteNotifications()
                try await Task.sleep(for: .seconds(20))
                registrationFailed("Apple didn’t return a device token. Check your connection and retry.")
            } catch {
                if !Task.isCancelled { registrationFailed(error.localizedDescription) }
            }
        }
    }

    func registrationFailed(_ message: String) {
        guard registering != nil else { return }
        registering?.cancel()
        registering = nil
        busy = false
        error = message
    }

    func registered(_ value: String) {
        guard registering != nil else { return }
        registering?.cancel()
        registering = nil
        busy = false
        token = value
        setMinutes(settings?.minutes ?? 1)
    }
}

struct WaitingAlertSettings: View {
    @Environment(WaitingAlerts.self) private var alerts
    private var enabled: Bool { alerts.settings?.minutes != nil }
    private var ready: Bool { alerts.signedForPush && alerts.settings?.available == true && alerts.settings?.automatic != nil }

    var body: some View {
        Section {
            Toggle("Agent pings", isOn: Binding(get: { enabled }, set: alerts.setEnabled))
                .disabled(alerts.busy || (!enabled && !ready))
            if let minutes = alerts.settings?.minutes {
                Toggle("Also notify for inferred waits", isOn: Binding(
                    get: { alerts.settings?.automatic == true }, set: alerts.setAutomatic))
                    .disabled(alerts.busy || !ready || alerts.error != nil)
                Picker("Notify after", selection: Binding(get: { minutes }, set: alerts.setMinutes)) {
                    ForEach(1...60, id: \.self) { n in
                        Text(n == 1 ? "1 minute" : "\(n) minutes").tag(n)
                    }
                }.disabled(alerts.busy || !ready || alerts.error != nil)
            }
            if alerts.busy { ProgressView() }
            if let message = alerts.error {
                Text(message).font(.footnote).foregroundStyle(.orange)
                if alerts.denied, let url = URL(string: UIApplication.openNotificationSettingsURLString) {
                    Link("Open iOS Settings", destination: url)
                } else { Button("Retry") { alerts.refresh() } }
            }
        } header: { Text("Notifications") } footer: {
            VStack(alignment: .leading, spacing: 6) {
                Text("Only explicit agent pings by default. Inferred waits also alert when Ply thinks you need to reply.")
                Text("Alerts wait until your Mac has been idle for a minute. Keep Ply open on your Mac to detect activity in other apps.")
                if let settings = alerts.settings, settings.automatic == nil { Text("Update the Ply host to enable agent pings.") }
                if !alerts.signedForPush { Text("This build needs push-enabled signing.") }
                if alerts.settings?.available == false { Text("Set up Apple Push Notifications on your Ply server.") }
            }
        }
    }
}
