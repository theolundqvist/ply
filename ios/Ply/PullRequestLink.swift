import Foundation

enum PullRequestLink {
    // Explicit Cockpit links work independently of the optional inbox plugin.
    static func key(from url: URL, allowGitHub: Bool = false) -> String? {
        // Cockpit also accepts a complete GitHub URL behind its own scheme.
        let wrapped = "prcockpit://https://github.com/"
        if url.absoluteString.prefix(wrapped.count).lowercased() == wrapped,
           let github = URL(string: String(url.absoluteString.dropFirst("prcockpit://".count))) {
            return key(from: github, allowGitHub: true)
        }
        guard url.user == nil, url.password == nil, url.port == nil,
              let scheme = url.scheme?.lowercased(), let host = url.host() else { return nil }
        let path = url.path(percentEncoded: true)
        let target: String
        switch (scheme, host.lowercased()) {
        case ("prcockpit", "pr"): target = path
        case ("pr", _): target = "/\(host)\(path)"
        case ("prcockpit", "github.com"), ("https", "github.com"), ("http", "github.com"):
            guard scheme == "prcockpit" || allowGitHub else { return nil }
            let parts = path.split(separator: "/", omittingEmptySubsequences: false)
            guard parts.count >= 5, parts[0].isEmpty, parts[3] == "pull" else { return nil }
            target = "/\(parts[1])/\(parts[2])/\(parts[4])"
        default: return nil
        }
        let pattern = #/^\/([a-zA-Z0-9_-]{1,39})\/([a-zA-Z0-9_.-]{1,100})\/([1-9][0-9]{0,9})\/?$/#
        guard let match = target.wholeMatch(of: pattern), match.2 != ".", match.2 != ".." else { return nil }
        return "\(match.1)/\(match.2)#\(match.3)"
    }

    // Keep original targets in cached Markdown. The connected host can change before a tap.
    private static let candidate = try! NSRegularExpression(
        pattern: #"(?i)(?<![\w+./-])(?:prcockpit://|pr://|https?://github\.com/|https?://(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])(?![\w.-]))[^\s<>"'`|\[\](){}\\]*"#
    )

    static func bare(in text: String) -> [(Range<String.Index>, URL)] {
        guard text.contains("://") else { return [] }
        return candidate.matches(in: text, range: NSRange(text.startIndex..., in: text)).compactMap { match in
            guard let range = Range(match.range, in: text) else { return nil }
            var token = text[range]
            while let last = token.last, ".,:;!?*".contains(last) { token.removeLast() }
            guard let url = URL(string: String(token)), key(from: url, allowGitHub: true) != nil || PreviewLink.target(url) != nil else { return nil }
            return (token.startIndex..<token.endIndex, url)
        }
    }
}
