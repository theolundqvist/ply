import Foundation
import Observation

@Observable final class ChatDraft {
    private struct Details: Codable {
        let cwd: String
        let project: String?
        let files: [FileRef]
    }

    private let store: UserDefaults
    private let key: String
    private let agent: String?
    private let pane: Int?
    private(set) var pending: Delivery?
    var cwd: String { didSet { saveDetails() } }
    var chosenProject: String? { didSet { saveDetails() } }
    var files: [FileRef] { didSet { saveDetails() } }
    var text: String {
        didSet {
            saveText()
            if agent == nil && files.isEmpty && oldValue.isEmpty != text.isEmpty { saveDetails() }
        }
    }

    init(server: Server, agent: String?, pane: Int?, cwd: String, project: String?, store: UserDefaults = .standard) {
        let root = "draft:\(server.address):\(server.hostKey):"
        let slot: String
        if let agent { slot = agent }
        else if let pane { slot = "pane:\(pane)" }
        else if let project { slot = "new:project:\(Data(project.utf8).base64EncodedString())" }
        else { slot = "new" }
        let key = root + slot
        self.store = store
        self.key = key
        self.agent = agent
        self.pane = pane

        // An older unscoped spawn can be attributed to a project only by its pending request.
        if agent == nil, pane == nil, let project, let data = store.data(forKey: root + "new:pending"),
           let old = try? JSONDecoder().decode(Delivery.self, from: data), old.project == true, old.cwd == project,
           store.object(forKey: key) == nil, store.object(forKey: key + ":details") == nil, store.object(forKey: key + ":pending") == nil {
            store.set(data, forKey: key + ":pending")
            store.removeObject(forKey: root + "new")
            store.removeObject(forKey: root + "new:details")
            store.removeObject(forKey: root + "new:pending")
        }

        if let data = store.data(forKey: key + ":pending"), let delivery = try? JSONDecoder().decode(Delivery.self, from: data) {
            text = delivery.text
            files = delivery.attachments
            self.cwd = delivery.cwd
            chosenProject = delivery.project == true ? delivery.cwd : nil
            pending = delivery
        } else {
            let details = store.data(forKey: key + ":details").flatMap { try? JSONDecoder().decode(Details.self, from: $0) }
            text = store.string(forKey: key) ?? ""
            files = details?.files ?? []
            self.cwd = agent == nil ? details?.cwd ?? cwd : cwd
            chosenProject = details == nil ? project : details?.project
        }
    }

    private func saveText() {
        if text.isEmpty { store.removeObject(forKey: key) }
        else { store.set(text, forKey: key) }
    }

    private func saveDetails() {
        if files.isEmpty && (agent != nil || text.isEmpty) {
            store.removeObject(forKey: key + ":details")
        } else if let data = try? JSONEncoder().encode(Details(cwd: cwd, project: chosenProject, files: files)) {
            store.set(data, forKey: key + ":details")
        }
    }

    func begin(model: String, effort: String, steer: Bool) throws -> Delivery {
        if let pending { return pending }
        let delivery = Delivery(key: UUID().uuidString, agent: agent, pane: pane, project: chosenProject == cwd,
                                text: text, cwd: cwd, model: model, effort: effort, steer: steer, attachments: files)
        store.set(try JSONEncoder().encode(delivery), forKey: key + ":pending")
        pending = delivery
        return delivery
    }

    func clearPending(delivered: Bool) {
        if delivered {
            text = ""
            files = []
        } else {
            saveText()
            saveDetails()
        }
        store.removeObject(forKey: key + ":pending")
        pending = nil
    }
}
