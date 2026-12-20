import XCTest
@testable import Ply

final class CommandsTests: XCTestCase {
    private func session(_ state: String = "idle", parent: String? = nil) throws -> Session {
        var fields: [String: Any] = ["id": "abc12345", "title": "Work", "cwd": "/repo", "state": state, "updated": 0]
        fields["parent"] = parent
        return try JSONDecoder().decode(Session.self, from: JSONSerialization.data(withJSONObject: fields))
    }

    private func hello() throws -> Hello {
        try JSONDecoder().decode(Hello.self, from: Data(#"""
        {"protocol":1,"cwd":"/","plugins":["pr-cockpit"],
         "models":{"enabled":["astra","opus"],"default":"astra","models":{"opus":"Opus 5.5"}}}
        """#.utf8))
    }

    private func names(_ context: SlashCommand.Context) -> Set<String> {
        Set(SlashCommand.all.filter { context.allows($0.action) }.map(\.name))
    }

    func testSlashInputRunsCommandsWithAliasesAndArgumentsButNeverSendsTyposOrPathsAsCommands() throws {
        let context = SlashCommand.Context(session: try session(), hello: try hello())
        func run(_ text: String) -> (SlashCommand.Action, String)? {
            guard case .run(let command, let argument)? = SlashCommand.resolve(text, in: context) else { return nil }
            return (command.action, argument)
        }
        XCTAssertEqual(run("/clear")?.0, .clear)
        XCTAssertEqual(run("/CLEAR \n")?.0, .clear)
        XCTAssertEqual(run("/compact")?.0, .compact)
        XCTAssertEqual(run("/compact Soft")?.0, .compactSoft)
        XCTAssertEqual(run("/title  Fix the build ")?.1, "Fix the build")
        XCTAssertEqual(run("/model OPUS 5.5")?.1, "opus")
        XCTAssertEqual(run("/model astra")?.1, "astra")
        XCTAssertEqual(run("/effort XHigh")?.1, "xhigh")
        XCTAssertEqual(run("/find needle in code")?.1, "needle in code")
        XCTAssertEqual(run("/help")?.0, .help)
        XCTAssertEqual(run("/analytics")?.0, .analytics)
        for literal in ["//clear", "/tmp/log is empty", "please /clear", "/über"] {
            XCTAssertNil(SlashCommand.resolve(literal, in: context), literal)
        }
        let errors = [
            "/clera": "Unknown command /clera. Tap / to browse commands, or start with // to send text.",
            "/": "Type a command name after /.",
            "/fork now": "/fork doesn’t take arguments.",
            "/stop": "/stop isn’t available here.",
            "/model gpt-1": "Unknown model gpt-1.",
            "/effort max": "Effort must be one of auto, low, medium, high, xhigh.",
        ]
        for (text, message) in errors {
            XCTAssertEqual(SlashCommand.resolve(text, in: context), .error(message), text)
        }
        let child = SlashCommand.Context(session: try session(parent: "parent01"))
        guard case .run(let command, _)? = SlashCommand.resolve("/detach", in: child) else { return XCTFail("alias") }
        XCTAssertEqual(command.name, "promote")
    }

    func testCommandsFollowSessionStateLikeTheDesktop() throws {
        let blank = SlashCommand.Context(hello: try hello())
        XCTAssertEqual(names(blank), ["new", "sessions", "prs", "plugins", "collapse", "prompts", "model", "effort", "usage", "analytics", "settings", "help"])
        XCTAssertFalse(names(SlashCommand.Context()).contains("prs"))
        XCTAssertFalse(names(SlashCommand.Context()).contains("plugins"))

        let idle = names(SlashCommand.Context(session: try session()))
        XCTAssertTrue(idle.isSuperset(of: ["clear", "compact", "compact soft", "fork", "kill", "title", "find", "model", "subagents", "session-usage", "analytics"]))
        XCTAssertTrue(idle.isDisjoint(with: ["stop", "resume", "promote", "copy", "split"]))

        let running = names(SlashCommand.Context(session: try session("running"), reply: true, split: true))
        XCTAssertTrue(running.isSuperset(of: ["stop", "kill", "model", "effort", "copy", "split"]))
        XCTAssertFalse(running.contains("resume"))

        let killed = names(SlashCommand.Context(session: try session("killed")))
        XCTAssertTrue(killed.contains("resume"))
        XCTAssertTrue(killed.isDisjoint(with: ["kill", "compact", "stop"]))
        XCTAssertTrue(names(SlashCommand.Context(session: try session("interrupted"))).contains("resume"))
        XCTAssertTrue(names(SlashCommand.Context(session: try session(parent: "parent01"))).contains("promote"))

        let pending = names(SlashCommand.Context(session: try session(), busy: true))
        XCTAssertTrue(pending.isDisjoint(with: ["clear", "compact", "compact soft", "model", "effort"]))
    }

    func testSuggestionsListAvailableCommandsByNameThenLabel() throws {
        let context = SlashCommand.Context(session: try session("running"))
        XCTAssertEqual(SlashCommand.suggestions("/comp", in: context)?.map(\.name), ["compact", "compact soft"])
        XCTAssertEqual(SlashCommand.suggestions("/KIL", in: context)?.map(\.name), ["kill"])
        XCTAssertEqual(SlashCommand.suggestions("/turn", in: context)?.map(\.name), ["compact soft", "stop"])
        XCTAssertEqual(SlashCommand.suggestions("/resu", in: context)?.map(\.name), [])
        XCTAssertEqual(SlashCommand.suggestions("/", in: context)?.count, names(context).count)
        for text in ["", "hello", "//", "/title "] { XCTAssertNil(SlashCommand.suggestions(text, in: context), text) }
        XCTAssertTrue(SlashCommand.all.filter(\.takesText).map(\.name) == ["find", "title"])
        XCTAssertEqual(SlashCommand.suggestions("/analy", in: SlashCommand.Context())?.map(\.name), ["analytics"])
    }

    func testSessionCommandsSendTheDesktopRequests() {
        func request(_ name: String, _ argument: String = "") -> NSDictionary? {
            SlashCommand.all.first { $0.name == name }?.request(agent: "abc12345", argument: argument, key: "K").map { $0 as NSDictionary }
        }
        XCTAssertEqual(request("compact"), ["op": "compact", "key": "K", "args": ["abc12345", "manual"]] as NSDictionary)
        XCTAssertEqual(request("compact soft"), ["op": "compact", "key": "K", "args": ["abc12345", "soft"]] as NSDictionary)
        XCTAssertEqual(request("fork"), ["op": "fork", "key": "K", "args": ["abc12345"]] as NSDictionary)
        XCTAssertEqual(request("kill"), ["op": "kill", "key": "K", "args": ["abc12345"]] as NSDictionary)
        XCTAssertEqual(request("promote"), ["op": "promote", "args": ["abc12345"]] as NSDictionary)
        XCTAssertEqual(request("title", "--root"), ["op": "title", "args": ["--agent", "abc12345", "--", "--root"]] as NSDictionary)
        XCTAssertNil(request("copy"))
    }

    func testClearOpensASeparateDraftThatTakesOverTheClearedPane() throws {
        let suite = UUID().uuidString
        let store = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { store.removePersistentDomain(forName: suite) }
        let target = ClearedChat(agent: "abc12345", cwd: "/repo", model: "opus", effort: "low", catalog: ["/repo": Desktop.Project(name: "Repo")])
        XCTAssertEqual(target.project, "/repo")
        XCTAssertNil(ClearedChat(agent: "abc12345", cwd: "/repo", model: "opus", effort: "low", catalog: nil).project)
        func draft(_ agent: String? = nil, clear: String? = nil) -> ChatDraft {
            ChatDraft(server: Server(), agent: agent, pane: nil, clear: clear, cwd: target.cwd, project: target.project, store: store)
        }
        draft("abc12345").input = "old session draft"
        let fresh = draft(clear: target.agent)
        XCTAssertEqual(fresh.input, "")
        XCTAssertEqual(fresh.chosenProject, "/repo")
        fresh.input = "Start over"
        let delivery = try fresh.begin(model: target.model, effort: target.effort, steer: true)
        XCTAssertEqual(delivery.request["mobile_tab"] as? [String: String], ["clear": "abc12345"])
        XCTAssertEqual(delivery.request["mobile_project"] as? Bool, true)
        XCTAssertEqual(delivery.request["args"] as? [String], ["-m", "opus", "-e", "low", "--", "Start over"])
        XCTAssertEqual(draft(clear: target.agent).pending?.key, delivery.key)
        XCTAssertNil(draft().pending)
        XCTAssertEqual(draft("abc12345").input, "old session draft")
    }
}
