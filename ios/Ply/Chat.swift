import SwiftUI
import PhotosUI
import QuickLook

struct Chat: View {
    let session: Session?
    var pane: Int? = nil
    var split: PaneSplit? = nil
    @Environment(Workspace.self) private var workspace
    @Environment(\.scenePhase) private var phase
    @State private var current: Session?
    @State private var agent: String?
    @State private var transcript = Transcript()
    @State private var queued: [String] = []
    @State private var queueSeqs: [Int64?] = []
    @State private var children = 0
    @State private var usage: Snapshot.Usage?
    @State private var draft: ChatDraft?
    @State private var model = ""
    @State private var effort = "high"
    @State private var steer = true
    @State private var busy = false
    @State private var pickingMedia = false
    @State private var media: PhotosPickerItem?
    @State private var importing = false
    @State private var error: String?
    @State private var offline: String?
    @State private var editing = false
    @State private var follow = true
    @State private var position = ScrollPosition(idType: Int64.self)
    @State private var scrolling = false
    @State private var nearTop = false
    @State private var historyError = false
    @State private var earlier: History?
    @State private var loadingBefore: Int64?
    @State private var anchors = ReadingAnchors()
    @State private var idleStatus: String?
    @State private var initialized = false
    @State private var refresh = UUID()
    @State private var preview: URL?
    @FocusState private var focused: Bool

    private var bridge: SSHBridge { workspace.bridge }
    private var running: Bool { current?.running == true }
    private var level: ToolView { workspace.tools.level(for: agent) }
    private var route: Route { split.map(Route.split) ?? pane.map(Route.blank) ?? .chat(session) }
    private var active: Bool { phase == .active && initialized && workspace.path.last == route }
    private var tab: Desktop.Tab? {
        guard let desktop = workspace.desktop else { return nil }
        if let agent { return desktop.tabs.first { tab in tab.ids.contains { desktop.panes[$0]?.agent == agent } } }
        guard let id = split?.pane ?? pane else { return nil }
        return desktop.tabs.first { $0.ids.contains(id) }
    }

    var body: some View {
        VStack(spacing: 0) {
            if let offline { Text(offline).font(.caption).foregroundStyle(.orange).padding(6) }
            if let draft {
                if agent == nil {
                    ScrollView { newSession(draft) }
                        .scrollDismissesKeyboard(.interactively)
                } else { history }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if let draft { composer(draft) }
        }
        // Paint behind the keyboard's rounded corners, not just the safe content rect.
        .background { Color.canvas.ignoresSafeArea() }
        .navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(busy)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 2) {
                    Text(current?.title ?? (split == nil ? "New session" : "New pane")).font(.headline).lineLimit(1)
                    Text(workspace.desktop?.catalog[draft?.cwd ?? ""]?.name ?? current?.project ?? "Ply").font(.caption.monospaced()).foregroundStyle(.secondary)
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    if split == nil || agent != nil, let desktop = workspace.desktop, let tab {
                        Button("New pane in this tab", systemImage: "rectangle.split.2x1") {
                            workspace.path.append(.split(desktop.splitTarget(tab)))
                        }
                    }
                    Button("Model and effort", systemImage: "slider.horizontal.3") { editing = true }
                    if let agent {
                        Picker("Tool visibility", systemImage: "eye", selection: Binding(
                            get: { workspace.tools.chats[agent] }, set: { workspace.tools.chats[agent] = $0 })) {
                            ForEach(ToolView.allCases) { Text($0.label).tag(Optional($0)) }
                            Text("Use default (level \(workspace.tools.defaultLevel.rawValue))").tag(ToolView?.none)
                        }.pickerStyle(.menu)
                        Button("Subagents (\(children))", systemImage: "person.2") { workspace.path.append(.children(agent)) }
                        if let tokens = usage?.tokens { Text("\(tokens) context tokens") }
                        if let usd = usage?.usd { Text(usd, format: .currency(code: "USD")) }
                        Button("Copy session ID", systemImage: "doc.on.doc") { UIPasteboard.general.string = agent }
                        if current?.state == "interrupted" {
                            Button("Resume") { command("resume", [agent]) }
                        }
                    }
                } label: { Image(systemName: "ellipsis") }
            }
        }
        .sheet(isPresented: $editing) {
            ModelPicker(model: model, effort: effort) { m, e in
                if let agent { try await bridge.command("model", [agent, "-m", m, "-e", e]) }
                model = m; effort = e; refresh = UUID()
            }
        }
        .quickLookPreview($preview)
        .onChange(of: preview) { old, new in
            if let old, new == nil { try? FileManager.default.removeItem(at: old.deletingLastPathComponent()) }
        }
        .onAppear {
            guard !initialized else { return }
            current = session
            let saved = pane.flatMap { workspace.desktop?.panes[$0] }
            model = session?.model ?? saved?.model ?? workspace.hello?.models.default ?? "astra"
            effort = session?.effort ?? saved?.effort ?? "high"
            let target = split.flatMap { workspace.desktop?.panes[$0.pane] }
            let directory = target?.cwd ?? workspace.projectFilter ?? workspace.hello?.cwd ?? ""
            let cwd = session?.cwd ?? saved?.pane_cwd ?? saved?.cwd ?? directory
            openDraft(session?.id, cwd: cwd, project: target?.project == true ? target?.cwd : workspace.projectFilter)
            initialized = true
        }
        .onChange(of: active ? agent : nil, initial: true) { previous, current in
            if let current { workspace.visibleChat = current }
            else if workspace.visibleChat == previous { workspace.visibleChat = nil }
        }
        .onDisappear { if workspace.visibleChat == agent { workspace.visibleChat = nil } }
        .task(id: "\(active)-\(agent ?? "")-\(refresh)") {
            guard active, let agent else { return }
            while !Task.isCancelled {
                do {
                    let page = try await bridge.snapshot(agent, after: transcript.cursor, editHead: transcript.editHead)
                    try Task.checkCancellation()
                    guard let info = page.sessions.first else { throw Problem("Session not found.") }
                    current = info
                    idleStatus = Self.idleStatus(info, hint: page.indicators?[agent])
                    model = info.handoff ?? info.model ?? model
                    effort = info.handoff_effort ?? info.effort ?? effort
                    queued = page.queued?[agent] ?? []
                    queueSeqs = page.queue_seqs?[agent] ?? []
                    children = page.children?[agent]?.count ?? 0
                    usage = page.usage?.first ?? usage
                    let restore = !follow && !scrolling && page.edits?[agent]?.isEmpty == false ? anchors.center : nil
                    transcript.apply(page, for: agent)
                    if let restore { position.scrollTo(id: restore.key, anchor: UnitPoint(x: 0.5, y: restore.value)) }
                    if follow && !info.running { workspace.markSeen(agent, through: transcript.cursor) }
                    offline = nil
                    if page.events[agent]?.count == 200 { continue }
                } catch { if Task.isCancelled { return }; offline = "\(error.localizedDescription) Retrying…" }
                try? await Task.sleep(for: .milliseconds(offline != nil ? 4000 : running || current?.handoff != nil ? 600 : 2500))
            }
        }
    }

    private func openDraft(_ id: String?, cwd: String, project: String?) {
        let next = ChatDraft(server: bridge.server, agent: id, pane: pane, split: id == nil ? split : nil, cwd: cwd, project: project)
        if let delivery = next.pending { model = delivery.model; effort = delivery.effort }
        agent = id; draft = next; error = nil
    }

    private func choose(_ path: String, project: String?, in draft: ChatDraft) {
        if pane == nil && split == nil && project != draft.chosenProject {
            openDraft(nil, cwd: path, project: project)
        } else {
            draft.cwd = path; draft.chosenProject = project
        }
    }

    private func newSession(_ draft: ChatDraft) -> some View {
        VStack(alignment: .leading, spacing: 16) {
            if split != nil, let tab {
                Label(tab.name, systemImage: "rectangle.split.2x1").font(.headline).lineLimit(1)
            }
            Label("Working directory", systemImage: "folder").foregroundStyle(.secondary)
            HStack {
                TextField("Absolute path on server", text: Bindable(draft).cwd, axis: .vertical)
                    .lineLimit(1...4).autocorrectionDisabled().textInputAutocapitalization(.never).font(.body.monospaced())
                Menu("Projects and folders", systemImage: "chevron.down.circle") {
                    if let catalog = workspace.desktop?.catalog, !catalog.isEmpty {
                        Section("Projects") {
                            ForEach(catalog.keys.sorted(), id: \.self) { path in
                                Button(catalog[path]?.name ?? path) { choose(path, project: path, in: draft) }
                            }
                        }
                    }
                    ForEach(workspace.directories, id: \.self) { path in
                        Button(path) { choose(path, project: nil, in: draft) }
                    }
                }.labelStyle(.iconOnly)
            }.padding().background(Color.surface, in: RoundedRectangle(cornerRadius: 14))
        }.padding().disabled(busy || draft.pending != nil)
    }

    private static func idleStatus(_ item: Session, hint: Desktop.Indicator?) -> String? {
        guard item.state == "idle", item.activity != "Queued", let next = item.next_check else { return nil }
        let signal = Desktop.Signal(item, reads: nil, seen: [:], hint: hint)
        if signal.kind != .idle { return signal.label }
        guard next != 0 else { return "Idle · no scheduled follow-up" }
        let date = Date(timeIntervalSince1970: Double(next) / 1000)
        return "Idle · next check " + date.formatted(date: Calendar.current.isDateInToday(date) ? .omitted : .abbreviated, time: .shortened)
    }

    private var history: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 15) {
                ForEach(transcript.rows(level, running: running)) { row in
                    readingRow(row.id) {
                        TranscriptRow(row: row, view: level, agent: agent ?? "", bridge: bridge) { file in
                            Task {
                                do { preview = try await bridge.download(file) }
                                catch { self.error = error.localizedDescription }
                            }
                        }
                    }
                }
                ForEach(transcript.visibleStream(level, running: running)) { part in
                    readingRow(part.id) { part.richText }
                }
                if running || current?.handoff != nil {
                    HStack {
                        ProgressView().controlSize(.small)
                        Text(current?.activity ?? "Working")
                        if let session = current, session.handoff != nil { Text(session.date, style: .timer) }
                    }.font(.footnote).foregroundStyle(.secondary)
                } else if let idleStatus, queued.isEmpty, !transcript.events.isEmpty {
                    Text(idleStatus).font(.footnote).foregroundStyle(.secondary)
                }
                queuedMessages
                Color.clear.frame(height: 1)
            }
            .scrollTargetLayout()
            .padding(.horizontal, 16).padding(.top, transcript.older ? 48 : 12)
            .overlay(alignment: .top) {
                if historyError {
                    Button("Couldn’t load earlier messages. Retry") { historyError = false }
                        .font(.footnote).padding(.top, 10)
                } else if loadingBefore != nil {
                    ProgressView().controlSize(.small).padding(.top, 10)
                        .accessibilityLabel("Loading earlier messages")
                }
            }
        }
        .scrollPosition($position)
        .onScrollGeometryChange(for: Bool.self) { g in
            g.visibleRect.minY < 320 && g.visibleRect.height > 0 && g.contentSize.height > 0
                && (!follow || g.contentSize.height < g.visibleRect.height + 320)
        } action: { _, near in nearTop = near }
        .task(id: active && (nearTop || loadingBefore != nil) && !historyError && earlier == nil ? transcript.before : nil) {
            guard active, nearTop, !historyError, earlier == nil,
                  let agent, let before = transcript.before else { return }
            loadingBefore = before
            defer { if loadingBefore == before { loadingBefore = nil } }
            do {
                let page: History = try await bridge.call(["op": "transcript", "agent": agent, "before": before])
                guard !Task.isCancelled, self.agent == agent, transcript.before == before else { return }
                earlier = page
            } catch {
                if !Task.isCancelled { historyError = true }
            }
        }
        .onChange(of: active && nearTop && !scrolling && earlier != nil) { _, ready in
            guard ready, let earlier else { return }
            self.earlier = nil
            if let head = earlier.edit_head, let current = transcript.editHead, current > head { return }
            let anchor = anchors.center
            transcript.prepend(earlier)
            if follow { position.scrollTo(edge: .bottom) }
            else if let anchor {
                position.scrollTo(id: anchor.key, anchor: UnitPoint(x: 0.5, y: anchor.value))
            }
        }
        .defaultScrollAnchor(.bottomLeading, for: .initialOffset)
        .defaultScrollAnchor(.bottomLeading, for: .alignment)
        .scrollDismissesKeyboard(.interactively)
        .onScrollGeometryChange(for: Bool.self) { g in
            g.contentSize.height - g.visibleRect.maxY < 70
        } action: { _, near in if near { follow = true } }
        .onScrollPhaseChange { _, phase in
            scrolling = phase != .idle
            if phase == .interacting { follow = false }
        }
        .onChange(of: transcript.cursor) { _, _ in if follow { position.scrollTo(edge: .bottom) } }
        .onChange(of: queued) { _, _ in if follow { position.scrollTo(edge: .bottom) } }
        .onChange(of: focused) { _, value in if value && follow { position.scrollTo(edge: .bottom) } }
        .overlay(alignment: .bottomTrailing) {
            if !follow {
                Button("Latest", systemImage: "arrow.down") { follow = true; position.scrollTo(edge: .bottom) }
                    .labelStyle(.iconOnly).buttonStyle(.borderedProminent).buttonBorderShape(.circle).padding()
            }
        }
    }

    private final class ReadingAnchors {
        var visible: [Int64: CGFloat] = [:]
        var center: (key: Int64, value: CGFloat)? {
            visible.min { abs($0.value - 0.5) < abs($1.value - 0.5) }
        }
    }

    private func readingRow<Content: View>(_ id: Int64, @ViewBuilder content: () -> Content) -> some View {
        content()
            .onGeometryChange(for: CGFloat?.self) { g in
                guard let viewport = g.bounds(of: .scrollView),
                      viewport.minY < g.size.height, viewport.maxY > 0 else { return nil }
                let space = viewport.height - g.size.height
                if space == 0 { return viewport.minY == 0 ? 0 : nil }
                return -viewport.minY / space
            } action: { anchors.visible[id] = $0 }
            .onDisappear { anchors.visible[id] = nil }
            .id(id)
    }

    private var queuedMessages: some View {
        ForEach(queued.indices, id: \.self) { i in
            HStack(alignment: .top) {
                Text(verbatim: queued[i]).font(.subheadline)
                if let agent, queueSeqs.indices.contains(i), let seq = queueSeqs[i] {
                    Button("Copy message", systemImage: "doc.on.doc") {
                        Task {
                            do {
                                let text: String = try await bridge.call(["op": "transcript", "agent": agent, "message": seq])
                                UIPasteboard.general.string = text
                            } catch { self.error = error.localizedDescription }
                        }
                    }.labelStyle(.iconOnly)
                }
            }
            .foregroundStyle(.secondary)
            .padding(10).background(Color.surface, in: RoundedRectangle(cornerRadius: 12))
            .frame(maxWidth: .infinity, alignment: .trailing)
        }
    }

    private func composer(_ draft: ChatDraft) -> some View {
        VStack(alignment: .leading, spacing: 9) {
            if let error {
                Button { self.error = nil } label: { Text(error).font(.footnote).foregroundStyle(.orange) }
            }
            if let session = current, let target = session.handoff, let seq = session.handoff_seq {
                HStack {
                    Text("Switching to \(target.capitalized)…").lineLimit(1)
                    Spacer(minLength: 0)
                    Button("Switch now") { finishSwitch(session, seq, now: true) }
                    Button("Cancel") { finishSwitch(session, seq, now: false) }
                }.font(.footnote)
            }
            if let pending = draft.pending {
                HStack {
                    VStack(alignment: .leading) {
                        if !busy { Text("Delivery unconfirmed").foregroundStyle(.orange) }
                        Text(verbatim: pending.text).lineLimit(2).foregroundStyle(.secondary)
                    }
                    Spacer()
                    if !busy {
                        Button("Edit") { draft.clearPending(delivered: false); error = nil; focused = true }
                        Button("Retry") { send(draft) }
                    }
                }.font(.footnote)
            }
            ForEach(draft.files.indices, id: \.self) { i in
                Button { draft.files.remove(at: i) } label: { Label(draft.files[i].label, systemImage: "xmark.circle").lineLimit(1) }
                    .font(.footnote).disabled(busy || draft.pending != nil)
            }
            TextField("Message \(model.capitalized)…", text: Bindable(draft).input, axis: .vertical)
                .focused($focused).lineLimit(1...7).autocorrectionDisabled()
                .padding(.horizontal, 4).frame(maxWidth: .infinity, minHeight: 44)
                .contentShape(Rectangle()).onTapGesture { focused = true }
                .onAppear { if agent == nil && draft.pending == nil { focused = true } }
            HStack(spacing: 15) {
                Menu {
                    Button("Photo or Video", systemImage: "photo.on.rectangle") { pickingMedia = true }
                    Button("File", systemImage: "paperclip") { importing = true }
                } label: { Image(systemName: "plus.circle").font(.title2) }
                .disabled(busy || draft.pending != nil)
                Button("\(model) · \(effort)") { editing = true }.font(.footnote.monospaced()).lineLimit(1)
                Spacer(minLength: 0)
                if running, let agent {
                    Button(steer ? "Steer" : "Queue") { steer.toggle() }.font(.footnote)
                    Button("Stop", systemImage: "stop.fill") { command("stop", [agent]) }
                        .labelStyle(.iconOnly).foregroundStyle(.red)
                }
                if busy { ProgressView() }
                else {
                    Button("Send", systemImage: "arrow.up.circle.fill") { send(draft) }
                        .font(.title).labelStyle(.iconOnly)
                        .disabled(draft.pending != nil || draft.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || draft.cwd.isEmpty)
                }
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 8).background(Color.canvas)
        .overlay(alignment: .top) { Color.rule.frame(height: 1) }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.data]) { result in
            guard let url = try? result.get() else { return }
            upload(draft) {
                guard url.startAccessingSecurityScopedResource() else { throw Problem("Cannot read file.") }
                defer { url.stopAccessingSecurityScopedResource() }
                return try ChatUpload(file: url)
            }
        }
        .photosPicker(isPresented: $pickingMedia, selection: $media, matching: .any(of: [.images, .videos]),
                      preferredItemEncoding: .current)
        .onChange(of: media) { _, item in
            guard let item else { return }
            media = nil
            upload(draft) {
                guard let file = try await item.loadTransferable(type: ChatUpload.self) else {
                    throw Problem("Cannot read photo or video.")
                }
                return file
            }
        }
    }

    private func upload(_ draft: ChatDraft, _ read: @escaping () async throws -> ChatUpload) {
        error = nil
        busy = true
        Task { [bridge] in
            defer { busy = false }
            do {
                let file = try await read()
                draft.files.append(try await bridge.upload(name: file.name, bytes: file.bytes))
            } catch { self.error = error.localizedDescription }
        }
    }

    private func finishSwitch(_ session: Session, _ seq: Int64, now: Bool) {
        guard let target = now ? session.handoff : session.model,
              let level = now ? session.handoff_effort : session.effort else { return }
        Task {
            do {
                struct Reply: Decodable {}
                let _: Reply = try await bridge.call(["op": "model", "instant": true, "handoff_seq": seq,
                    "args": [session.id, "-m", target, "-e", level]])
                refresh = UUID()
            } catch { self.error = error.localizedDescription }
        }
    }

    private func command(_ op: String, _ args: [String]) {
        Task {
            do { try await bridge.command(op, args); refresh = UUID() }
            catch { self.error = error.localizedDescription }
        }
    }

    private func send(_ draft: ChatDraft) {
        guard !busy else { return }
        let delivery: Delivery
        do { delivery = try draft.begin(model: model, effort: effort, steer: steer) }
        catch { self.error = error.localizedDescription; return }
        busy = true
        Task { [bridge] in
            defer { busy = false }
            do {
                let id = try delivery.validate(await bridge.call(delivery.request))
                if delivery.agent == nil && delivery.split == nil && workspace.projectFilter != nil && delivery.cwd != workspace.projectFilter {
                    workspace.projectFilter = delivery.project == true ? delivery.cwd : nil
                }
                if delivery.agent == nil { openDraft(id, cwd: delivery.cwd, project: nil) }
                draft.clearPending(delivered: true, into: self.draft)
                error = nil; follow = true; refresh = UUID()
            } catch { self.error = error.localizedDescription }
        }
    }
}
