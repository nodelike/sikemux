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
        print("ok")
    }
}
