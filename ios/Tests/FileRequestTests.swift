import XCTest
@testable import Ply

final class FileRequestTests: XCTestCase {
    func testSnapshotListsRequestsAndOlderHostsHaveNone() throws {
        let json = #"""
        {"sessions":[],"events":{},"file_requests":{"a":[
          {"id":"1","agent":"b","title":"Worker","path":"/p/.env","env":["KEY","OTHER"],"note":"Test key","replace":false,"created":1},
          {"id":"2","agent":"a","title":null,"path":"/p/data.csv","env":[],"note":"","replace":true,"created":2}]}}
        """#
        let requests = try XCTUnwrap(JSONDecoder().decode(Snapshot.self, from: Data(json.utf8)).file_requests?["a"])
        XCTAssertEqual(requests.map(\.summary), ["Worker · Needs KEY and 1 more in .env", "Needs data.csv from you"])
        let old = try JSONDecoder().decode(Snapshot.self, from: Data(#"{"sessions":[],"events":{}}"#.utf8))
        XCTAssertNil(old.file_requests)
    }

    func testAnswersKeepLineBreaksAndOnlyRequestedNames() {
        let env = FileRequest(id: "1", path: "/p/.env", env: ["KEY"], note: "", title: nil, replace: false)
        let fields = env.answer(values: ["KEY": "a\nb", "STALE": "x"], text: "ignored")
        XCTAssertEqual(fields["env"] as? [String: String], ["KEY": "a\nb"])
        XCTAssertNil(fields["text"])
        let file = FileRequest(id: "2", path: "/p/a.txt", env: [], note: "", title: nil, replace: false)
        XCTAssertEqual(file.answer(values: [:], text: "hello")["text"] as? String, "hello")
    }
}
