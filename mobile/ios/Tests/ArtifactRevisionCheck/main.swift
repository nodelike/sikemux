import Foundation

// An artifact overwritten in place keeps its id and its images' names. Only `shownAt` moves.

@main
enum ArtifactRevisionCheck {
    static func main() async throws {
        let first = try listed(title: "First", shownAt: 100, versions: 1)
        let second = try listed(title: "Second", shownAt: 200, versions: 2)
        let kept = CachedArtifactHtml(html: "<p>one</p>", page: first, lazyAssets: true, desk: nil)
        expect(kept.isCurrent(first), "an unchanged artifact was read again")
        expect(!kept.isCurrent(second), "an overwritten artifact kept its old HTML")
        expect(!kept.isCurrent(nil), "HTML counted as current without the host's word")

        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let cache = ArtifactAssetCache(directory: folder)
        let meta = ArtifactAssetMeta(totalSize: 2, contentType: "image/png", etag: "v1")
        await cache.putMeta(host: "core", pageId: "a", shownAt: 100, asset: "0-shot.png", meta: meta)
        let same = await cache.meta(host: "core", pageId: "a", shownAt: 100, asset: "0-shot.png")
        let moved = await cache.meta(host: "core", pageId: "a", shownAt: 200, asset: "0-shot.png")
        expect(same?.etag == "v1", "an unchanged image was asked for again")
        expect(moved == nil, "an overwritten artifact kept its old image")
        print("ok")
    }

    static func listed(title: String, shownAt: Int, versions: Int) throws -> ArtifactItem {
        let json = """
            {"id":"a","title":"\(title)","shownAt":\(shownAt),"versions":\(versions),"life":"withCall"}
            """
        return try JSONDecoder().decode(ArtifactItem.self, from: Data(json.utf8))
    }

    static func expect(_ held: Bool, _ problem: String) {
        guard !held else { return }
        fputs("\(problem)\n", stderr)
        exit(1)
    }
}
