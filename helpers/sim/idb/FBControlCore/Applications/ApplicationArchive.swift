/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

import Foundation

/// Where an application to install comes from.
public enum InstallSource {
  case localPath(String)
  case processInput(FBProcessInput<AnyObject>)
}

/// How to get from a source to an installable bundle.
public struct InstallOptions: Sendable {

  /// Discard the modification times recorded in the archive.
  public var overrideModificationTime: Bool

  /// The compression the producer applied, where the container does not say.
  public var compression: FBCompressionFormat

  public init(overrideModificationTime: Bool = false, compression: FBCompressionFormat = .GZIP) {
    self.overrideModificationTime = overrideModificationTime
    self.compression = compression
  }

  fileprivate var extractOptions: ArchiveExtractOptions {
    ArchiveExtractOptions(overrideModificationTime: overrideModificationTime, compression: compression)
  }
}

/// Gets from "somewhere an application lives" to "an application bundle on
/// disk", reporting what it is doing as it goes.
///
/// This deliberately stops short of installing. Installing means different things
/// to different callers -- some persist the bundle alongside the target, some
/// codesign it first -- and all of them need the bundle rather than the installed
/// application.
public enum ApplicationArchive {

  /// Resolves `source` to a bundle and calls `perform` with it.
  ///
  /// The bundle is only valid for the duration of `perform`: anything unpacked is
  /// removed afterwards.
  ///
  /// `onProgress` reports stages that start and stages that finish. A stage that
  /// fails reports no terminal event; the failure is the thrown error.
  public static func withResolvedBundle<T>(
    from source: InstallSource,
    options: InstallOptions = InstallOptions(),
    totalStart: Date = Date(),
    downloadConfiguration: URLSessionConfiguration = .default,
    temporaryDirectory: TemporaryDirectory,
    logger: any ControlCoreLogger,
    onProgress: @escaping @Sendable (InstallProgressEvent) -> Void = { _ in },
    perform: (BundleDescriptor) async throws -> T
  ) async throws -> T {
    if case .localPath(let path) = source, !unpacks(source) {
      return try await perform(try BundleDescriptor.bundle(fromPath: path))
    }
    return try await temporaryDirectory.withTemporaryDirectory { extractDirectory in
      try await extract(
        source, to: extractDirectory.path, options: options, totalStart: totalStart,
        downloadConfiguration: downloadConfiguration, temporaryDirectory: temporaryDirectory,
        logger: logger, onProgress: onProgress)
      let bundle: BundleDescriptor
      do {
        bundle = try BundleDescriptor.findAppPath(fromDirectory: extractDirectory, logger: logger)
      } catch {
        throw InstallError.noInstallableBundle(inDirectory: extractDirectory.path, underlying: error)
      }
      return try await perform(bundle)
    }
  }

  /// Whether resolving `source` unpacks it. An unpacked bundle belongs to
  /// `withResolvedBundle`, which removes it afterwards, so `perform` may move it
  /// away; any other bundle is the caller's own, and must be left where it is.
  public static func unpacks(_ source: InstallSource) -> Bool {
    guard case .localPath(let path) = source else {
      return true
    }
    return !BundleDescriptor.isApplication(atPath: path)
  }

  // MARK: - Stages

  private static func extract(
    _ source: InstallSource,
    to extractPath: String,
    options: InstallOptions,
    totalStart: Date,
    downloadConfiguration: URLSessionConfiguration,
    temporaryDirectory: TemporaryDirectory,
    logger: any ControlCoreLogger,
    onProgress: @escaping @Sendable (InstallProgressEvent) -> Void
  ) async throws {
    switch source {
    case .localPath(let path):
      try await runExtractStage(to: extractPath, totalStart: totalStart, onProgress: onProgress) {
        try await ArchiveExtractors.default.extract(
          .filePath(path), to: extractPath, options: options.extractOptions, logger: logger)
      }
    case .processInput(let input):
      try await runExtractStage(to: extractPath, totalStart: totalStart, onProgress: onProgress) {
        try await ArchiveExtractors.bsdTar.extract(
          .stream(input), to: extractPath, options: options.extractOptions, logger: logger)
      }
    }
  }

  private static func runExtractStage(
    to extractPath: String,
    totalStart: Date,
    onProgress: @escaping @Sendable (InstallProgressEvent) -> Void,
    operation: () async throws -> Void
  ) async throws {
    let stageStart = Date()
    onProgress(.extractStarted(timing: .measure(stageStart: stageStart, totalStart: totalStart), destinationPath: extractPath))
    do {
      try await operation()
    } catch let error as InstallError {
      // Already classified: the transfer is awaited inside this stage, and a
      // dropped connection is not a corrupt archive.
      throw error
    } catch {
      // The extractor is shared with callers that are not installing anything, so
      // it reports failures unclassified; this is the boundary that knows better.
      throw InstallError.extractionFailed(underlying: error)
    }
    onProgress(.extractCompleted(timing: .measure(stageStart: stageStart, totalStart: totalStart), destinationPath: extractPath))
  }
}
