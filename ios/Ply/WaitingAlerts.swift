import SwiftUI
import UserNotifications

struct AlertSettings: Decodable {
    let available: Bool
    let minutes: Int?
    let automatic: Bool? // absent on hosts that predate explicit pings

    func setupIssue(topic: String) -> String? {
        guard automatic != nil else { return "Update the Ply host to enable agent pings." }
        guard available else {
            return "The server has no push configuration for \(topic). If you have two Ply apps, open the other one."
        }
        return nil
    }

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
    let topic = Bundle.main.bundleIdentifier ?? ""
    private weak var attachedBridge: SSHBridge?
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
        guard workspace.hello != nil else {
            self.workspace = nil
            attachedBridge = nil
            registering?.cancel()
            return
        }
        if attachedBridge === workspace.bridge {
            if workspace.tabsLoaded { refresh() }
            return
        }
        self.workspace = workspace
        attachedBridge = workspace.bridge
        device = AlertSettings.installation(for: workspace.bridge.server)
        registering?.cancel()
        registering = nil
        settings = nil
        token = nil
        denied = false
        busy = false
        if workspace.tabsLoaded { refresh() }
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

    private func request(_ action: String, minutes: Int? = nil, automatic: Bool? = nil, enableAfterCheck: Bool = false) {
        guard !busy else { return }
        guard let bridge = attachedBridge, workspace?.bridge === bridge else {
            error = "Reconnect to the Ply server and reopen Settings."
            return
        }
        busy = true
        error = nil
        var fields: [String: Any] = ["op": "ios-notifications", "device": device, "action": action,
                                     "topic": topic]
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
                guard action == "status" else { return }
                if let issue = result.setupIssue(topic: topic) {
                    error = issue
                } else if enableAfterCheck || (result.minutes != nil && token == nil) {
                    // iOS reports the actual signing/registration result through
                    // the delegate. A compiler flag cannot verify an entitlement.
                    register(prompt: enableAfterCheck)
                }
            } catch {
                guard workspace?.bridge === bridge else { return }
                busy = false
                self.error = error.localizedDescription
            }
        }
    }

    func setEnabled(_ enabled: Bool) {
        if enabled { request("status", enableAfterCheck: true) }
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
    @Environment(Workspace.self) private var workspace
    private var enabled: Bool { alerts.settings?.minutes != nil }

    var body: some View {
        Section {
            Toggle("Agent pings", isOn: Binding(get: { enabled }, set: alerts.setEnabled))
                .disabled(alerts.busy)
                .onAppear { alerts.attach(workspace) }
            if let minutes = alerts.settings?.minutes {
                Toggle("Also notify for inferred waits", isOn: Binding(
                    get: { alerts.settings?.automatic == true }, set: alerts.setAutomatic))
                    .disabled(alerts.busy || alerts.error != nil)
                Picker("Notify after", selection: Binding(get: { minutes }, set: alerts.setMinutes)) {
                    ForEach(1...60, id: \.self) { n in
                        Text(n == 1 ? "1 minute" : "\(n) minutes").tag(n)
                    }
                }.disabled(alerts.busy || alerts.error != nil)
            }
            if alerts.busy { ProgressView("Checking notifications…") }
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
                Text("App ID: \(alerts.topic)")
            }
        }
    }
}
