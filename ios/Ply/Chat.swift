import SwiftUI
import PhotosUI
import QuickLook

struct Chat: View {
    let session: Session?
    var pane: Int? = nil
    var split: PaneSplit? = nil
    var cleared: ClearedChat? = nil
    @Environment(Workspace.self) private var workspace
    @Environment(\.scenePhase) private var phase
    @State private var current: Session?
    @State private var agent: String?
    @State private var transcript = Transcript()
    @State private var rows = Transcript.Rows()
    @State private var queued: [String] = []
    @State private var queueSeqs: [Int64?] = []
    @State private var children = Snapshot.Children.empty
    @State private var childIndicators: [String: Desktop.Indicator] = [:]
    @State private var liveActivity: LiveActivity?
    @State private var fileRequests: [FileRequest] = []
    @State private var draft: ChatDraft?
    @State private var model = ""
    @State private var effort = "high"
    @State private var steer = true
    @State private var busy = false
    @State private var upload = ComposerUpload()
    @State private var customFolder = ""
    @State private var choosingFolder = false
    @State private var pickingMedia = false
    @State private var media: PhotosPickerItem?
    @State private var importing = false
    @State private var error: String?
    @State private var offline: String?
    @State private var editing = false
    @State private var follow = true
    @State private var position = ScrollPosition(idType: Int64.self)
    @State private var scrolling = false
    @State private var nearBottom = true
    @State private var bottomInset: CGFloat = 0
    @State private var nearTop = false
    @State private var historyError = false
    @State private var earlier: History?
    @State private var loadingBefore: Int64?
    @State private var anchors = ReadingAnchors()
    @State private var idleStatus: String?
    @State private var initialized = false
    @State private var refresh = UUID()
    @State private var preview: URL?
    @State private var commands = ChatCommands()
    @FocusState private var focused: Bool

    private var bridge: SSHBridge { workspace.bridge }
    private var running: Bool { current?.running == true }
    private var workingChild: Bool { Desktop.workingChild(children, indicators: childIndicators) }
    private var level: ToolView { workspace.tools.level(for: agent) }
    private var route: Route { split.map(Route.split) ?? pane.map(Route.blank) ?? cleared.map(Route.cleared) ?? .chat(session) }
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
                    newSession(draft)
                } else { history }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // Reserve the composer's live height at the end of the transcript without
        // clipping rows at its upper edge while the user scrolls.
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if let draft {
                VStack(spacing: 0) {
                    if agent != nil, let liveActivity, !liveActivity.isEmpty {
                        LiveActivityPanel(activity: liveActivity, open: openSubagent)
                    }
                    if agent != nil, !fileRequests.isEmpty {
                        FileRequestPanel(requests: fileRequests, bridge: bridge, done: answered)
                    }
                    composer(draft)
                }
                .padding(.bottom, -Self.composerDrop(bottomInset: bottomInset))
                // Reach the screen edge, also behind the keyboard's rounded corners.
                .background { Color.canvas.padding(.bottom, -bottomInset) }
                .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { top in
                    anchors.composerTop = top
                    updateLatest()
                }
                .overlay(alignment: .top) {
                    if agent != nil && !follow && !nearBottom {
                        latestButton.offset(y: -Self.latestDiameter - 8)
                    }
                }
            }
        }
        // Paint behind the keyboard's rounded corners, not just the safe content rect.
        .background { Color.canvas.ignoresSafeArea() }
        .onGeometryChange(for: CGFloat.self) { $0.safeAreaInsets.bottom } action: { bottomInset = $0 }
        .navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(busy || upload.active)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 2) {
                    Text(current?.title ?? (split == nil ? "New session" : "New pane")).font(.headline).lineLimit(1)
                    if let current {
                        HStack(spacing: 5) {
                            Text(workspace.desktop?.catalog[current.cwd]?.name ?? current.project)
                                .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                            if let agent, children.count > 0 {
                                Text("·").font(.caption).foregroundStyle(.secondary)
                                Button { workspace.path.append(.children(agent)) } label: {
                                    SubagentBadge(count: children.count, working: workingChild)
                                }.buttonStyle(.plain)
                            }
                        }
                    } else if split != nil, let tab {
                        Text(tab.name).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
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
                    Button("Account usage", systemImage: "gauge.with.dots.needle.33percent") { commands.sheet = .usage }
                    if let agent {
                        Picker("Tool visibility", systemImage: "eye", selection: Binding(
                            get: { workspace.tools.chats[agent] }, set: { workspace.tools.chats[agent] = $0 })) {
                            ForEach(ToolView.allCases) { Text($0.label).tag(Optional($0)) }
                            Text("Use default (level \(workspace.tools.defaultLevel.rawValue))").tag(ToolView?.none)
                        }.pickerStyle(.menu)
                        Button("Subagents (\(children.count))", systemImage: "person.2") { workspace.path.append(.children(agent)) }
                        Button("Session usage", systemImage: "chart.bar") { commands.sheet = .sessionUsage(agent) }
                        Button("Session analytics", systemImage: "chart.xyaxis.line") { workspace.path.append(.analytics(.session(agent))) }
                        Button("Copy session ID", systemImage: "doc.on.doc") { UIPasteboard.general.string = agent }
                        if tab != nil {
                            Button("Close session", systemImage: "xmark", role: .destructive) {
                                workspace.changeChat(.init(agent: agent), leaving: route)
                            }.disabled(busy || upload.active || workspace.changingChat)
                        }
                        if current?.state == "interrupted" {
                            Button("Resume") { command("resume", [agent]) }
                        }
                    }
                } label: { Image(systemName: "ellipsis") }
            }
        }
        .sheet(isPresented: $editing) { ModelPicker(model: model, effort: effort, save: switchModel) }
        .chatCommands(commands, agent: agent, context: commandContext, draft: draft, run: slash, jump: jump, done: finish)
        .quickLookPreview($preview)
        .onChange(of: preview) { old, new in
            if let old, new == nil { try? FileManager.default.removeItem(at: old.deletingLastPathComponent()) }
        }
        .onAppear {
            guard !initialized else { return }
            current = session
            let saved = pane.flatMap { workspace.desktop?.panes[$0] }
            model = session?.model ?? cleared?.model ?? saved?.model ?? workspace.hello?.models.default ?? "astra"
            effort = session?.effort ?? cleared?.effort ?? saved?.effort ?? "high"
            let target = split.flatMap { workspace.desktop?.panes[$0.pane] }
            let directory = target?.cwd ?? workspace.projectFilter ?? workspace.hello?.cwd ?? ""
            let cwd = session?.cwd ?? cleared?.cwd ?? saved?.pane_cwd ?? saved?.cwd ?? directory
            openDraft(session?.id, cwd: cwd, project: cleared.map(\.project) ?? (target?.project == true ? target?.cwd : workspace.projectFilter))
            if let id = session?.id {
                if let cached = workspace.transcripts.cached(id) { transcript = cached }
                if let group = workspace.desktop?.childrenGroup(for: id) {
                    children = group
                    for childID in group.running {
                        if let hint = workspace.desktop?.indicator(for: childID) { childIndicators[childID] = hint }
                    }
                }
            }
            initialized = true
        }
        .onChange(of: active ? agent : nil, initial: true) { previous, current in
            if let current { workspace.visibleChat = current }
            else if workspace.visibleChat == previous { workspace.visibleChat = nil }
        }
        .onDisappear { if workspace.visibleChat == agent { workspace.visibleChat = nil } }
        .task(id: "\(active)-\(agent ?? "")-\(refresh)") {
            guard active, let agent else { return }
            if transcript.cursor == 0, let disk = workspace.transcripts.disk {
                let saved = await Task.detached(priority: .userInitiated) { TranscriptCache.read(agent, from: disk) }.value
                if !Task.isCancelled, transcript.cursor == 0, let saved {
                    transcript = saved
                    workspace.transcripts.remember(saved, for: agent)
                }
            }
            var resumed = transcript.cursor > 0
            while !Task.isCancelled {
                do {
                    let page = try await bridge.snapshot(agent, after: transcript.cursor, editHead: transcript.editHead)
                    try Task.checkCancellation()
                    if resumed && page.events[agent]?.count == Transcript.pageSize { transcript = Transcript(); resumed = false; continue }
                    resumed = false
                    guard let info = page.sessions.first else { throw Problem("Session not found.") }
                    current = info
                    idleStatus = Self.idleStatus(info, hint: page.indicators?[agent])
                    model = info.handoff ?? info.model ?? model
                    effort = info.handoff_effort ?? info.effort ?? effort
                    queued = page.queued?[agent] ?? []
                    queueSeqs = page.queue_seqs?[agent] ?? []
                    children = page.children?[agent] ?? .empty
                    childIndicators = page.indicators ?? [:]
                    liveActivity = page.live_activity?[agent]
                    fileRequests = page.file_requests?[agent] ?? []
                    let restore = !follow && !scrolling && page.edits?[agent]?.isEmpty == false ? anchors.center : nil
                    transcript.apply(page, for: agent)
                    workspace.transcripts[agent] = transcript
                    if let restore { position.scrollTo(id: restore.key, anchor: UnitPoint(x: 0.5, y: restore.value)) }
                    if follow && !info.running { workspace.markSeen(agent, through: transcript.cursor) }
                    offline = nil
                    if page.events[agent]?.count == Transcript.pageSize { continue }
                } catch { if Task.isCancelled { return }; offline = "\(error.localizedDescription) Retrying…" }
                try? await Task.sleep(for: .milliseconds(offline != nil ? 4000 : running || !queued.isEmpty || current?.handoff != nil ? 600 : 2500))
            }
        }
    }

    private func openDraft(_ id: String?, cwd: String, project: String?) {
        let next = ChatDraft(server: bridge.server, agent: id, pane: pane, split: id == nil ? split : nil,
                             clear: id == nil ? cleared?.agent : nil, cwd: cwd, project: project)
        if let delivery = next.pending { model = delivery.model; effort = delivery.effort }
        agent = id; draft = next; error = nil
    }

    private func choose(_ path: String, project: String?, in draft: ChatDraft) {
        if pane == nil && split == nil && cleared == nil && project != draft.chosenProject {
            openDraft(nil, cwd: path, project: project)
            if self.draft?.pending == nil { self.draft?.cwd = path }
        } else {
            draft.cwd = path; draft.chosenProject = project
        }
    }

    private func newSession(_ draft: ChatDraft) -> some View {
        let catalog = workspace.desktop?.catalog ?? [:]
        let project = catalog[draft.cwd]
        return VStack(spacing: 16) {
            Text("What should we work on?").font(.title2.weight(.semibold)).multilineTextAlignment(.center)
            Menu {
                if !catalog.isEmpty {
                    Section("Projects") {
                        ForEach(catalog.keys.sorted(), id: \.self) { path in
                            Button(catalog[path]?.name ?? path) { choose(path, project: path, in: draft) }
                        }
                    }
                }
                Section("Folders") {
                    ForEach(workspace.directories, id: \.self) { path in
                        Button(path) { choose(path, project: nil, in: draft) }
                    }
                    Button("Enter path…", systemImage: "folder") {
                        customFolder = draft.cwd
                        choosingFolder = true
                    }
                }
            } label: {
                HStack(spacing: 8) {
                    if let project { ProjectTile(path: draft.cwd, project: project) }
                    else { Image(systemName: "folder") }
                    Text(project?.name ?? (draft.cwd.isEmpty ? "Choose project" : (draft.cwd as NSString).lastPathComponent))
                        .lineLimit(1).truncationMode(.middle)
                    Image(systemName: "chevron.down").font(.caption.weight(.medium)).foregroundStyle(.secondary)
                }.font(.subheadline.weight(.medium)).foregroundStyle(Color.ink)
                    .padding(.horizontal, 16).frame(minHeight: 44).background(Color.surface, in: Capsule())
            }
            .accessibilityLabel("Project and folder")
            .accessibilityValue(project?.name ?? draft.cwd)
            .disabled(busy || upload.active || draft.pending != nil)
            .alert("Server folder", isPresented: $choosingFolder) {
                TextField("Absolute path", text: $customFolder).autocorrectionDisabled().textInputAutocapitalization(.never)
                Button("Cancel", role: .cancel) {}
                Button("Use folder") { choose(customFolder, project: nil, in: draft) }.disabled(!customFolder.hasPrefix("/"))
            }
        }
        .padding(.horizontal, 24).frame(maxWidth: .infinity, maxHeight: .infinity)
        .background { Color.clear.contentShape(Rectangle()).onTapGesture { focused = false } }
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
        let note = transcript.liveProgress(level, session: current)
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 15) {
                ForEach(rows(transcript, level, live: note?.seq)) { row in
                    readingRow(row.id) {
                        TranscriptRow(row: row, view: level, agent: agent ?? "", bridge: bridge, open: openAttachment)
                    }
                }
                ForEach(transcript.visibleStream(level)) { part in
                    readingRow(part.id) { part.richText }
                }
                if let note { note.richText }
                if running || current?.handoff != nil {
                    HStack {
                        ProgressView().controlSize(.small)
                        let waiting = current?.handoff == nil ? liveActivity?.waitingText : nil
                        Text(waiting ?? current?.activity ?? "Working")
                        if let session = current, session.handoff != nil { Text(session.date, style: .timer) }
                    }.font(.footnote).foregroundStyle(.secondary)
                } else if let idleStatus, queued.isEmpty, !transcript.events.isEmpty {
                    Text(idleStatus).font(.footnote).foregroundStyle(.secondary)
                }
                queuedMessages
                Color.clear.frame(height: 1).id(Int64.max)
            }
            .scrollTargetLayout()
            .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).maxY } action: { bottom in
                anchors.transcriptBottom = bottom
                updateLatest()
            }
            .padding(.top, transcript.older ? 48 : 12)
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
        .contentMargins(.horizontal, 18, for: .scrollContent)
        .scrollPosition($position)
        .onScrollGeometryChange(for: Bool.self) { g in
            let buffer = g.visibleRect.height * 10
            return buffer > 0 && g.contentSize.height > 0 && g.visibleRect.minY < buffer
                && (!follow || g.contentSize.height < g.visibleRect.height + buffer)
        } action: { _, near in nearTop = near }
        .task(id: active && (nearTop || loadingBefore != nil) && !historyError && earlier == nil ? transcript.before : nil) {
            guard active, nearTop, !historyError, earlier == nil,
                  let agent, let before = transcript.before else { return }
            loadingBefore = before
            defer { if loadingBefore == before { loadingBefore = nil } }
            do {
                let page: History = try await bridge.call(["op": "transcript", "agent": agent, "before": before, "tool_previews": true, "dense": true], retryStale: true)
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
            if follow { scrollToLatest() }
            else if let anchor {
                position.scrollTo(id: anchor.key, anchor: UnitPoint(x: 0.5, y: anchor.value))
            }
        }
        // A keyboard/composer resize is not a new message. Keep the bottom
        // anchored through the resize instead of seeking an estimated lazy-stack
        // height on focus (before the keyboard has changed the viewport).
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.bottom, for: .alignment)
        .defaultScrollAnchor(follow ? .bottom : nil, for: .sizeChanges)
        .scrollDismissesKeyboard(.interactively)
        .onScrollPhaseChange { _, phase in
            scrolling = phase == .interacting || phase == .decelerating
            if scrolling || phase == .idle { follow = nearBottom }
        }
        .onChange(of: transcript.cursor) { _, _ in if follow && !scrolling { scrollToLatest() } }
        .onChange(of: queued) { _, _ in if follow && !scrolling { scrollToLatest() } }
    }

    // Compare the rendered edges in one coordinate space. The keyboard and
    // composer can both contribute insets that are already reflected in layout.
    private func updateLatest() {
        guard let top = anchors.composerTop, let bottom = anchors.transcriptBottom else { return }
        let near = Self.isNearLatest(transcriptBottom: bottom, composerTop: top)
        guard near != nearBottom else { return }
        nearBottom = near
        if scrolling || near { follow = near }
    }

    nonisolated static func isNearLatest(transcriptBottom: CGFloat, composerTop: CGFloat) -> Bool {
        transcriptBottom - composerTop <= 52
    }

    // The home indicator needs only part of its safe area; a keyboard inset is far taller.
    nonisolated static func composerDrop(bottomInset: CGFloat) -> CGFloat {
        bottomInset < 60 ? max(0, bottomInset - 14) : 0
    }

    private static let latestDiameter: CGFloat = 38
    private var latestButton: some View {
        Button { follow = true; scrollToLatest() } label: {
            Image(systemName: "arrow.down").font(.body.weight(.medium))
                .frame(width: Self.latestDiameter, height: Self.latestDiameter).background(.regularMaterial, in: Circle())
                .overlay(Circle().strokeBorder(.white.opacity(0.15)))
        }.buttonStyle(.plain).accessibilityLabel("Latest message")
    }

    private func scrollToLatest() {
        position.scrollTo(id: Int64.max, anchor: .bottom)
    }

    private final class ReadingAnchors {
        var composerTop: CGFloat?
        var transcriptBottom: CGFloat?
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
                return min(1, max(0, -viewport.minY / space))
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

    private func answered(_ request: FileRequest) {
        fileRequests.removeAll { $0.id == request.id }
        refresh = UUID()
    }

    private func openSubagent(_ item: LiveActivity.Item) {
        guard let id = item.id else { return }
        let title = item.summary.isEmpty ? item.name : item.summary
        let cwd = current?.cwd ?? draft?.cwd ?? ""
        workspace.path.append(.chat(.livePlaceholder(id: id, title: title, cwd: cwd, started: item.started, parent: agent)))
    }

    private func openAttachment(_ file: FileRef) {
        Task {
            do { preview = try await bridge.download(file) }
            catch { self.error = error.localizedDescription }
        }
    }

    private func composer(_ draft: ChatDraft) -> some View {
        VStack(alignment: .leading, spacing: 9) {
            if let error = upload.error ?? self.error {
                Button { self.error = nil; upload.error = nil } label: { Text(error).font(.footnote).foregroundStyle(.orange) }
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
            ComposerAttachments(draft: draft, upload: upload, bridge: bridge, open: openAttachment)
            CommandSuggestions(draft: draft, context: commandContext, run: slash)
            TextField("Message \(model.capitalized)…", text: Bindable(draft).input, selection: Bindable(draft).selection, axis: .vertical)
                .focused($focused).lineLimit(1...5).autocorrectionDisabled(false)
                .padding(.horizontal, 8).frame(maxWidth: .infinity, minHeight: 36)
                .contentShape(Rectangle()).onTapGesture { focused = true }
                .onAppear { if agent == nil && draft.pending == nil { focused = true } }
            composerControls(draft)
        }
        .padding(.horizontal, 10).padding(.top, 9).padding(.bottom, 5)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 26, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 26, style: .continuous).strokeBorder(.white.opacity(0.10)))
        .padding(.horizontal, 12).padding(.vertical, 6)
        .fileImporter(isPresented: $importing, allowedContentTypes: [.data]) { result in
            error = nil
            do { upload.select(try result.get(), draft: draft, bridge: bridge) }
            catch { self.error = error.localizedDescription }
        }
        .photosPicker(isPresented: $pickingMedia, selection: $media, matching: .any(of: [.images, .videos]),
                      preferredItemEncoding: .current)
        .onChange(of: media) { _, item in
            guard let item else { return }
            media = nil
            error = nil
            upload.select(item, draft: draft, bridge: bridge)
        }
    }

    private func composerControls(_ draft: ChatDraft) -> some View {
        HStack(spacing: 6) {
            Menu {
                Button("Photo or Video", systemImage: "photo.on.rectangle") { draft.prepareAttachment(); pickingMedia = true }
                Button("File", systemImage: "paperclip") { draft.prepareAttachment(); importing = true }
            } label: {
                Image(systemName: "plus").font(.title3).foregroundStyle(Color.ink)
                    .frame(width: 44, height: 44).contentShape(Rectangle())
            }.accessibilityLabel("Add attachment").disabled(busy || upload.active || draft.pending != nil)
            CommandButton { commands.sheet = .help }
            Button { editing = true } label: {
                HStack(spacing: 5) {
                    Text(model.capitalized).fontWeight(.medium)
                    Text(effort.capitalized).foregroundStyle(.secondary)
                    Image(systemName: "chevron.down").font(.caption2.weight(.semibold))
                }.font(.subheadline).lineLimit(1).minimumScaleFactor(0.8).frame(minHeight: 44)
            }.buttonStyle(.plain).accessibilityHint("Choose model and effort")
            Spacer(minLength: 0)
            if running, let agent {
                Button(steer ? "Steer" : "Queue") { steer.toggle() }.font(.footnote).frame(minHeight: 44)
                Button("Stop", systemImage: "stop.fill") { command("stop", [agent]) }
                    .labelStyle(.iconOnly).foregroundStyle(.red).frame(width: 36, height: 44)
            }
            if busy { ProgressView().frame(width: 44, height: 44) }
            else { SendButton(draft: draft, upload: upload) { send(draft) } }
        }
    }

    private struct SendButton: View {
        let draft: ChatDraft
        let upload: ComposerUpload
        let send: () -> Void

        var body: some View {
            let canSend = draft.pending == nil && !upload.active && !draft.cwd.isEmpty
                && !draft.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            Button(action: send) {
                Image(systemName: "arrow.up").font(.body.bold()).foregroundStyle(Color.canvas)
                    .frame(width: 34, height: 34).background(canSend ? Color.white : Color.dim.opacity(0.4), in: Circle())
                    .frame(width: 44, height: 44).contentShape(Rectangle())
            }.buttonStyle(.plain).accessibilityLabel("Send").disabled(!canSend)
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

    private var commandContext: SlashCommand.Context {
        SlashCommand.Context(session: current, busy: busy || upload.active || draft?.pending != nil, reply: transcript.lastReply != nil,
                             split: (split == nil || agent != nil) && tab != nil, hello: workspace.hello)
    }

    private func slash(_ text: String) {
        switch SlashCommand.resolve(text, in: commandContext) {
        case nil: return
        case .error(let message): error = message
        case .run(let command, let argument):
            if draft?.input == text { draft?.input = "" }
            error = nil
            switch command.action {
            case .clear: clear()
            case .model, .effort:
                guard !argument.isEmpty else { editing = true; return }
                let next = command.action == .model ? (argument, effort) : (model, argument)
                Task {
                    do { try await switchModel(next.0, next.1) }
                    catch { self.error = error.localizedDescription }
                }
            case .copy: UIPasteboard.general.string = transcript.lastReply
            case .bottom: follow = true; scrollToLatest()
            case .split: if let desktop = workspace.desktop, let tab { workspace.path.append(.split(desktop.splitTarget(tab))) }
            default: commands.run(command, argument, agent: agent, title: current?.title, workspace: workspace, done: finish)
            }
        }
    }

    private func finish(_ problem: String?) {
        if let problem { error = problem } else { refresh = UUID() }
    }

    private func switchModel(_ model: String, _ effort: String) async throws {
        if let agent { try await bridge.command("model", [agent, "-m", model, "-e", effort]) }
        self.model = model; self.effort = effort; refresh = UUID()
    }

    private func clear() {
        guard let agent, let draft else { return }
        let target = ClearedChat(agent: agent, cwd: current?.cwd ?? draft.cwd, model: model, effort: effort, catalog: workspace.desktop?.catalog)
        Task {
            do {
                try await bridge.send(["op": "clear", "key": UUID().uuidString, "args": [agent]], retryStale: true, fastResume: true)
                guard let index = workspace.path.lastIndex(of: route) else { return }
                var transaction = Transaction()
                transaction.disablesAnimations = true
                withTransaction(transaction) { workspace.path[index] = .cleared(target) }
            } catch { self.error = error.localizedDescription }
        }
    }

    private func jump(to seq: Int64) {
        guard let agent else { return }
        Task {
            do {
                let pages = try await bridge.history(agent, before: transcript.before, through: seq)
                guard self.agent == agent else { return }
                pages.forEach { transcript.prepend($0) }
                follow = false
                let note = transcript.liveProgress(level, session: current)
                if let row = rows(transcript, level, live: note?.seq).last(where: { $0.id <= seq }) {
                    position.scrollTo(id: row.id, anchor: .center)
                }
            } catch { self.error = error.localizedDescription }
        }
    }

    private func send(_ draft: ChatDraft) {
        guard !busy, !upload.active else { return }
        if draft.pending == nil && !draft.input.hasPrefix("//") && SlashCommand.resolve(draft.input, in: commandContext) != nil {
            return slash(draft.input)
        }
        let body = draft.pending == nil && draft.input.hasPrefix("//") ? String(draft.input.dropFirst()) : nil
        let delivery: Delivery
        do { delivery = try draft.begin(model: model, effort: effort, steer: steer, text: body) }
        catch { self.error = error.localizedDescription; return }
        busy = true
        Task { [bridge] in
            defer { busy = false }
            do {
                let id = try delivery.validate(await bridge.call(delivery.request, retryStale: true, fastResume: true))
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
