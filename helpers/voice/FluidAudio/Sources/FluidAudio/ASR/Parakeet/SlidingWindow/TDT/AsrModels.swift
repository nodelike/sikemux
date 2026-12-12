@preconcurrency import CoreML
import Foundation

public enum AsrModelVersion: Sendable {
    case v3

    public var hasFusedEncoder: Bool { false }
    public var encoderHiddenSize: Int { 1024 }
    public var blankId: Int { 8192 }
    public var decoderLayers: Int { 2 }
}

public struct AsrModels: Sendable {
    public let encoder: MLModel?
    public let preprocessor: MLModel
    public let decoder: MLModel
    public let joint: MLModel
    public let configuration: MLModelConfiguration
    public let vocabulary: [Int: String]
    public let version: AsrModelVersion

    public init(
        encoder: MLModel?,
        preprocessor: MLModel,
        decoder: MLModel,
        joint: MLModel,
        configuration: MLModelConfiguration,
        vocabulary: [Int: String],
        version: AsrModelVersion
    ) {
        self.encoder = encoder
        self.preprocessor = preprocessor
        self.decoder = decoder
        self.joint = joint
        self.configuration = configuration
        self.vocabulary = vocabulary
        self.version = version
    }

    public var usesSplitFrontend: Bool {
        !version.hasFusedEncoder
    }

    public static func defaultConfiguration() -> MLModelConfiguration {
        MLModelConfigurationUtils.defaultConfiguration(computeUnits: .cpuAndNeuralEngine)
    }

    public static func optimizedPredictionOptions() -> MLPredictionOptions {
        let options = MLPredictionOptions()
        options.outputBackings = [:]
        return options
    }
}
