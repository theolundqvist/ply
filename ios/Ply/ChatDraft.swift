import Foundation
import Observation
import SwiftUI

@Observable final class ChatDraft {
    private struct Details: Codable {
        let cwd: String
        let project: String?
        let files: [FileRef]
        let markerStarts: [String: Int]?
    }

    private let store: UserDefaults
    private let key: String
    private let followUpKey: String
    private let agent: String?
    private let pane: Int?
    private let split: PaneSplit?
    private let clear: String?
    private(set) var pending: Delivery?
    var selection: TextSelection?
    private var markerStarts: [String: Int] = [:]
    @ObservationIgnored private var insertion: NSRange?
    // Keep the text field editable without changing the saved request on retry.
    private var followUp = ""
    var input: String {
        get { pending == nil ? text : followUp }
        set {
            guard pending != nil else {
                guard newValue != text else { return }
                insertion = nil // Never overwrite typing while a transfer was in flight.
                guard !markerStarts.isEmpty else { text = newValue; return }
                var edit = attachmentText
                edit.edit(newValue)
                apply(edit)
                return
            }
            followUp = newValue
            store.set(newValue, forKey: followUpKey)
        }
    }

    var cwd: String { didSet { saveDetails() } }
    var chosenProject: String? { didSet { saveDetails() } }
    var files: [FileRef] { didSet { saveDetails() } }
    var text: String {
        didSet {
            saveText()
            if agent == nil && files.isEmpty && oldValue.isEmpty != text.isEmpty { saveDetails() }
        }
    }

    init(server: Server, agent: String?, pane: Int?, split: PaneSplit? = nil, clear: String? = nil,
         cwd: String, project: String?, store: UserDefaults = .standard) {
        let root = "draft:\(server.address):\(server.hostKey):"
        let slot: String
        if let agent { slot = agent }
        else if let split { slot = split.draftSlot }
        else if let clear { slot = "clear:\(clear)" }
        else if let pane { slot = "pane:\(pane)" }
        else if let project { slot = "new:project:\(Data(project.utf8).base64EncodedString())" }
        else { slot = "new" }
        let key = root + slot
        self.store = store
        self.key = key
        followUpKey = key + ":followUp"
        self.agent = agent
        self.pane = pane
        self.split = split
        self.clear = clear

        // An older unscoped spawn can be attributed to a project only by its pending request.
        if agent == nil, pane == nil, split == nil, clear == nil, let project, let data = store.data(forKey: root + "new:pending"),
           let old = try? JSONDecoder().decode(Delivery.self, from: data), old.project == true, old.cwd == project,
           store.object(forKey: key) == nil, store.object(forKey: key + ":details") == nil, store.object(forKey: key + ":pending") == nil {
            store.set(data, forKey: key + ":pending")
            store.set(store.string(forKey: root + "new:followUp"), forKey: followUpKey)
            store.removeObject(forKey: root + "new:followUp")
            store.removeObject(forKey: root + "new")
            store.removeObject(forKey: root + "new:details")
            store.removeObject(forKey: root + "new:pending")
        }

        let details = store.data(forKey: key + ":details").flatMap { try? JSONDecoder().decode(Details.self, from: $0) }
        if let data = store.data(forKey: key + ":pending"), let delivery = try? JSONDecoder().decode(Delivery.self, from: data) {
            text = delivery.text
            // An escaped slash is stripped before sending. Rebase the saved
            // offsets when reopening the pending delivery for editing.
            let shift = store.string(forKey: key) == "/" + delivery.text ? 1 : 0
            markerStarts = details?.markerStarts?.mapValues { $0 - shift } ?? [:]
            files = delivery.attachments
            self.cwd = delivery.cwd
            chosenProject = delivery.project == true ? delivery.cwd : nil
            pending = delivery
            followUp = store.string(forKey: followUpKey) ?? ""
        } else {
            text = store.string(forKey: key) ?? ""
            files = details?.files ?? []
            markerStarts = details?.markerStarts ?? [:]
            self.cwd = agent == nil ? details?.cwd ?? cwd : cwd
            chosenProject = details == nil ? project : details?.project
        }
    }

    private var attachmentText: AttachmentText {
        AttachmentText(text: text, files: files, starts: markerStarts)
    }

    private func apply(_ edit: AttachmentText) {
        let moved = markerStarts != edit.starts
        markerStarts = edit.starts
        text = edit.text
        if files != edit.files { files = edit.files }
        else if moved { saveDetails() }
    }

    func prepareAttachment() {
        insertion = nil
        if case .selection(let range) = selection?.indices,
           range.lowerBound.samePosition(in: text) != nil, range.upperBound.samePosition(in: text) != nil {
            insertion = NSRange(range, in: text)
        }
    }

    func attach(_ file: FileRef) {
        guard pending == nil else { return }
        let range = insertion ?? NSRange(location: text.utf16.count, length: 0)
        insertion = nil
        var edit = attachmentText
        let caret = edit.replace(range, with: "", adding: file)
        apply(edit)
        selection = TextSelection(insertionPoint: String.Index(utf16Offset: caret, in: text))
    }

    func remove(_ file: FileRef) {
        guard pending == nil else { return }
        insertion = nil
        var edit = attachmentText
        edit.remove(file)
        apply(edit)
        selection = nil
    }

    private func saveText() {
        if text.isEmpty { store.removeObject(forKey: key) }
        else { store.set(text, forKey: key) }
    }

    private func saveDetails() {
        if files.isEmpty && (agent != nil || text.isEmpty) {
            store.removeObject(forKey: key + ":details")
        } else if let data = try? JSONEncoder().encode(Details(cwd: cwd, project: chosenProject, files: files, markerStarts: markerStarts)) {
            store.set(data, forKey: key + ":details")
        }
    }

    func begin(model: String, effort: String, steer: Bool, text override: String? = nil) throws -> Delivery {
        if let pending { return pending }
        let delivery = Delivery(key: UUID().uuidString, agent: agent, pane: pane, split: split, clear: clear, project: chosenProject == cwd,
                                text: override ?? text, cwd: cwd, model: model, effort: effort, steer: steer, attachments: files)
        store.set(try JSONEncoder().encode(delivery), forKey: key + ":pending")
        selection = nil
        insertion = nil
        pending = delivery
        return delivery
    }

    func clearPending(delivered: Bool, into session: ChatDraft? = nil) {
        guard pending != nil else { return }
        selection = nil
        if delivered {
            markerStarts = [:]
            text = ""
            files = []
        }
        pending = nil
        if !followUp.isEmpty {
            let target = session ?? self
            target.input = target.input.isEmpty ? followUp : target.input + "\n" + followUp
            followUp = ""
        }
        if !delivered { saveText(); saveDetails() }
        store.removeObject(forKey: key + ":pending")
        store.removeObject(forKey: followUpKey)
    }
}
