import Foundation

@main
struct ArtifactLinkCheck {
    static func main() {
        let id = "7003c4fda33247dd88a1124787c5c458"
        for suffix in ["", "?ask=q1", "#plan"] {
            guard let url = ArtifactLink.url("sikemux://artifact/\(id)\(suffix)") else {
                fatalError("an artifact link with \"\(suffix)\" was dropped")
            }
            precondition(ArtifactLink.page(url) == id, "\"\(suffix)\" was read as part of the artifact's id")
        }
        for raw in [
            "sikemux://artifact/", "sikemux://artifact/7003c4fd", "sikemux://artifact/\(id)0",
            "sikemux://artifact/\(id)/x", "sikemux://why/\(id)", "https://artifact/\(id)",
        ] {
            precondition(ArtifactLink.url(raw) == nil, "\(raw) was taken for an artifact link")
        }
        let (bullet, asked) = CallLine.parsed("- Compare the [mockups](sikemux://artifact/\(id)?ask=q1) first")
        let links = asked.runs.compactMap { run in run.link.map { (String(asked[run.range].characters), $0) } }
        precondition(bullet == "\u{2022} " && String(asked.characters) == "Compare the mockups first")
        precondition(links.count == 1 && links[0].0 == "mockups", "an ask lost its artifact link")
        precondition(ArtifactLink.page(links[0].1) == id && CallLine.mark(links[0].1) == ArtifactLink.mark)
        print("ok")
    }
}
