import Foundation
import SikemuxCore
import UIKit

struct BrowserStreamTier: Equatable, Sendable {
    let maxWidth: Int
    let quality: Double
    let maxFps: Int
    let waitMs: Int

    static let cardPreview = BrowserStreamTier(maxWidth: 640, quality: 0.58, maxFps: 2, waitMs: 1600)
    static let interactive = BrowserStreamTier(maxWidth: 1080, quality: 0.72, maxFps: 10, waitMs: 1200)
}

struct BrowserFrameData: Sendable {
    let streamId: String
    let tabId: String
    let agentId: String
    let seq: Int
    let changed: Bool
    let viewportWidth: Int
    let viewportHeight: Int
    var url: String
    var title: String
    var loading: Bool
    var canGoBack: Bool
    var canGoForward: Bool
    let image: UIImage?
}

enum BrowserStreamState {
    case idle
    case connecting
    case live(frame: BrowserFrameData, inputPending: Bool)
    case unavailable(reason: String, olderCore: Bool)
}

protocol BrowserFrameTransport: Sendable {
    func start(tabId: String?, agentId: String?, tier: BrowserStreamTier) async throws -> BrowserFrameData
    func nextFrame(streamId: String, afterSeq: Int, tier: BrowserStreamTier) async throws -> BrowserFrameData
    func sendInput(streamId: String, event: BrowserStreamInput) async throws -> BrowserStreamInputResult
    func stop(streamId: String) async
}

final class Phase1JpegStreamTransport: BrowserFrameTransport, @unchecked Sendable {
    private let connection: Connection

    init(connection: Connection) {
        self.connection = connection
    }

    func start(tabId: String?, agentId: String?, tier: BrowserStreamTier) async throws -> BrowserFrameData {
        let frame = try await connection.call(
            PhoneCall.BrowserStreamStart.self,
            BrowserStreamStartParams(
                tabId: tabId,
                agentId: agentId,
                maxWidth: tier.maxWidth,
                quality: tier.quality,
                maxFps: tier.maxFps
            )
        )
        return await Self.decode(frame)
    }

    func nextFrame(streamId: String, afterSeq: Int, tier: BrowserStreamTier) async throws -> BrowserFrameData {
        let frame = try await connection.call(
            PhoneCall.BrowserStreamNext.self,
            BrowserStreamNextParams(
                streamId: streamId,
                afterSeq: afterSeq,
                waitMs: tier.waitMs,
                maxWidth: tier.maxWidth,
                quality: tier.quality
            )
        )
        return await Self.decode(frame)
    }

    func sendInput(streamId: String, event: BrowserStreamInput) async throws -> BrowserStreamInputResult {
        try await connection.call(
            PhoneCall.BrowserStreamInput.self,
            BrowserStreamInputParams(streamId: streamId, event: event)
        )
    }

    func stop(streamId: String) async {
        _ = try? await connection.call(
            PhoneCall.BrowserStreamStop.self,
            BrowserStreamStopParams(streamId: streamId)
        )
    }

    private static func decode(_ frame: BrowserStreamFrame) async -> BrowserFrameData {
        let encoded = frame.data
        let image: UIImage? = await Task.detached(priority: .userInitiated) {
            guard let encoded, !encoded.isEmpty, let data = Data(base64Encoded: encoded) else { return nil }
            return UIImage(data: data)
        }.value
        return BrowserFrameData(
            streamId: frame.streamId,
            tabId: frame.tabId,
            agentId: frame.agentId,
            seq: frame.seq,
            changed: frame.changed,
            viewportWidth: max(1, frame.width),
            viewportHeight: max(1, frame.height),
            url: frame.url,
            title: frame.title,
            loading: frame.loading,
            canGoBack: frame.canGoBack,
            canGoForward: frame.canGoForward,
            image: image
        )
    }
}
