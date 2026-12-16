import SwiftUI
import PhotosUI
import QuickLook

struct Chat: View {
    let session: Session?
    var pane: Int? = nil
    @Environment(Workspace.self) private var workspace
    @Environment(\.scenePhase) private var phase
    @State private var current: Session?
    @State private var agent: String?
    @State private var transcript = Transcript()
    @State private var queued: [String] = []
    @State private var queueSeqs: [Int64?] = []
    @State private var children = 0
    @State private var usage: Snapshot.Usage?
    @State private var text = ""
    @State private var cwd = ""
    @State private var chosenProject: String?
    @State private var model = ""
    @State private var effort = "high"
    @State private var steer = true
    @State private var pending: Delivery?
    @State private var busy = false
    @State private var files: [FileRef] = []
    @State private var photo: PhotosPickerItem?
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
    @State private var initialized = false
    @State private var refresh = UUID()
    @State private var preview: URL?
    @FocusState private var focused: Bool

    private var bridge: SSHBridge { workspace.bridge }
    private var storage: String { "draft:\(bridge.server.address):\(bridge.server.hostKey):\(agent ?? pane.map { "pane:\($0)" } ?? "new")" }
    private var running: Bool { current?.running == true }
    private var level: ToolView { workspace.tools.level(for: agent) }
    private var active: Bool { phase == .active && initialized && workspace.path.last == (pane.map(Route.blank) ?? .chat(session)) }

    var body: some View {
        VStack(spacing: 0) {
            if let offline { Text(offline).font(.caption).foregroundStyle(.orange).padding(6) }
            if agent == nil { newSession } else { history }
            composer
        }
        .background(Color.canvas)
        .navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(busy)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 2) {
                    Text(current?.title ?? "New session").font(.headline).lineLimit(1)
                    Text(workspace.desktop?.catalog[cwd]?.name ?? current?.project ?? "Ply").font(.caption.monospaced()).foregroundStyle(.secondary)
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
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
            current = session; agent = session?.id
            let saved = pane.flatMap { workspace.desktop?.panes[$0] }
            model = session?.model ?? saved?.model ?? workspace.hello?.models.default ?? "astra"
            effort = session?.effort ?? saved?.effort ?? "high"
            cwd = session?.cwd ?? saved?.pane_cwd ?? saved?.cwd ?? workspace.projectFilter ?? workspace.hello?.cwd ?? ""
            chosenProject = workspace.projectFilter
            text = UserDefaults.standard.string(forKey: storage) ?? ""
            if let data = UserDefaults.standard.data(forKey: storage + ":pending"),
               let delivery = try? JSONDecoder().decode(Delivery.self, from: data) {
                pending = delivery; text = delivery.text; files = delivery.attachments
                cwd = delivery.cwd; model = delivery.model; effort = delivery.effort
            }
            initialized = true
        }
        .onChange(of: text) { _, value in
            if value.isEmpty { UserDefaults.standard.removeObject(forKey: storage) }
            else { UserDefaults.standard.set(value, forKey: storage) }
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
                    current = info; model = info.model ?? model; effort = info.effort ?? effort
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
                try? await Task.sleep(for: .milliseconds(offline != nil ? 4000 : running ? 600 : 2500))
            }
        }
    }

    private var newSession: some View {
        VStack(alignment: .leading, spacing: 16) {
            Label("Working directory", systemImage: "folder").foregroundStyle(.secondary)
            HStack {
                TextField("Absolute path on server", text: $cwd, axis: .vertical)
                    .autocorrectionDisabled().textInputAutocapitalization(.never).font(.body.monospaced())
                Menu("Projects and folders", systemImage: "chevron.down.circle") {
                    if let catalog = workspace.desktop?.catalog, !catalog.isEmpty {
                        Section("Projects") {
                            ForEach(catalog.keys.sorted(), id: \.self) { path in
                                Button(catalog[path]?.name ?? path) { cwd = path; chosenProject = path }
                            }
                        }
                    }
                    ForEach(workspace.directories, id: \.self) { path in Button(path) { cwd = path } }
                }.labelStyle(.iconOnly)
            }.padding().background(Color.surface, in: RoundedRectangle(cornerRadius: 14))
            Spacer()
        }.padding().disabled(busy || pending != nil)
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
                if !transcript.stream.isEmpty {
                    readingRow(0) { RichText(source: transcript.stream).equatable() }
                }
                if running {
                    HStack { ProgressView().controlSize(.small); Text(current?.activity ?? "Working") }
                        .font(.footnote).foregroundStyle(.secondary)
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

    private var composer: some View {
        VStack(alignment: .leading, spacing: 9) {
            if let error {
                Button { self.error = nil } label: { Text(error).font(.footnote).foregroundStyle(.orange) }
            }
            if pending != nil && !busy {
                HStack {
                    Text("Delivery unconfirmed").foregroundStyle(.orange)
                    Spacer()
                    Button("Discard") { clearPending() }
                    Button("Retry") { send() }
                }.font(.footnote)
            }
            ForEach(files.indices, id: \.self) { i in
                Button { files.remove(at: i) } label: { Label(files[i].label, systemImage: "xmark.circle").lineLimit(1) }
                    .font(.footnote).disabled(busy || pending != nil)
            }
            TextField("Message \(model.capitalized)…", text: $text, axis: .vertical)
                .focused($focused).lineLimit(1...7).disabled(busy || pending != nil)
                .autocorrectionDisabled().padding(.horizontal, 4)
            HStack(spacing: 15) {
                Menu {
                    PhotosPicker(selection: $photo, matching: .images) { Label("Photo", systemImage: "photo") }
                    Button("File", systemImage: "paperclip") { importing = true }
                } label: { Image(systemName: "plus.circle").font(.title2) }
                .disabled(busy || pending != nil)
                Button("\(model) · \(effort)") { editing = true }.font(.footnote.monospaced()).lineLimit(1)
                Spacer(minLength: 0)
                if running, let agent {
                    Button(steer ? "Steer" : "Queue") { steer.toggle() }.font(.footnote)
                    Button("Stop", systemImage: "stop.fill") { command("stop", [agent]) }
                        .labelStyle(.iconOnly).foregroundStyle(.red)
                }
                if busy { ProgressView() }
                else {
                    Button("Send", systemImage: "arrow.up.circle.fill") { send() }
                        .font(.title).labelStyle(.iconOnly)
                        .disabled(pending != nil || text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || cwd.isEmpty)
                }
            }
        }
        .padding(14).background(Color.canvas).overlay(alignment: .top) { Color.rule.frame(height: 1) }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.data]) { result in
            guard let url = try? result.get() else { return }
            upload {
                guard url.startAccessingSecurityScopedResource() else { throw Problem("Cannot read file.") }
                defer { url.stopAccessingSecurityScopedResource() }
                return (url.lastPathComponent, try Data(contentsOf: url, options: .mappedIfSafe))
            }
        }
        .onChange(of: photo) { _, item in
            guard let item else { return }
            photo = nil
            upload {
                guard let data = try await item.loadTransferable(type: Data.self),
                      let jpeg = UIImage(data: data)?.jpegData(compressionQuality: 0.9) else { throw Problem("Cannot read photo.") }
                return ("photo.jpg", jpeg)
            }
        }
    }

    private func upload(_ read: @escaping () async throws -> (String, Data)) {
        busy = true
        Task {
            defer { busy = false }
            do {
                let (name, data) = try await read()
                guard data.count <= 32 * 1024 * 1024 else { throw Problem("Attachments must be under 32 MB.") }
                files.append(try await bridge.upload(name: name, bytes: data))
            } catch { self.error = error.localizedDescription }
        }
    }

    private func command(_ op: String, _ args: [String]) {
        Task {
            do { try await bridge.command(op, args); refresh = UUID() }
            catch { self.error = error.localizedDescription }
        }
    }

    private func clearPending() {
        UserDefaults.standard.removeObject(forKey: storage + ":pending")
        pending = nil; error = nil
    }

    private func send() {
        let project = chosenProject == cwd
        let delivery = pending ?? Delivery(key: UUID().uuidString, agent: agent, pane: pane, project: project, text: text, cwd: cwd,
                                          model: model, effort: effort, steer: steer, attachments: files)
        pending = delivery
        busy = true
        focused = false
        Task {
            defer { busy = false }
            do {
                UserDefaults.standard.set(try JSONEncoder().encode(delivery), forKey: storage + ":pending")
                let id = try delivery.validate(await bridge.call(delivery.request))
                if delivery.agent == nil && workspace.projectFilter != nil && delivery.cwd != workspace.projectFilter {
                    workspace.projectFilter = delivery.project == true ? delivery.cwd : nil
                }
                clearPending()
                UserDefaults.standard.removeObject(forKey: storage)
                text = ""; files = []; follow = true; agent = id; refresh = UUID()
            } catch { self.error = error.localizedDescription }
        }
    }
}
