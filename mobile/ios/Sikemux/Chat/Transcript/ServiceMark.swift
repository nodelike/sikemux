import Foundation

/// The marks the Mac puts before a link to these services, from its own icons.
enum ServiceMark {
    private static let services: [([String], String)] = [
        (["github.com"], "IconGithub"),
        (["bitbucket.org"], "IconBitbucket"),
        (["atlassian.net"], "IconJira"),
        (["gitlab.com"], "IconGitlab"),
        (["codeberg.org"], "IconForgejo"),
        (["gitea.com"], "IconGitea"),
        (["linear.app"], "IconLinear"),
        (["vercel.com", "vercel.app"], "IconVercel"),
        (["slack.com"], "IconSlack"),
        (["aws.amazon.com", "amazonaws.com"], "IconAws"),
        (["grok.com"], "IconGrok"),
        (["apple.com"], "IconApple"),
        (["play.google.com"], "IconGoogleplay"),
    ]

    /// The name of the mark of the service a web link leads to.
    static func of(_ url: URL) -> String? {
        guard let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https",
            let host = url.host?.lowercased()
        else { return nil }
        return services.first { service in service.0.contains { host == $0 || host.hasSuffix(".\($0)") } }?.1
    }
}
