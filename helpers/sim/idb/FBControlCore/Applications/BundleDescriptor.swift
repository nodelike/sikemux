/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

import Foundation

enum BundleDescriptorError: Error {
  case binaryPathUnavailable(bundlePath: String)
  case bundleLoadFailed(path: String)
  case bundleIdentifierUnavailable(name: String, path: String)
  case noApplicationInIPA(presentFiles: [String])
  case multipleApplicationsInIPA(count: Int, found: [String])
}

extension BundleDescriptorError: LocalizedError {
  public var errorDescription: String? {
    switch self {
    case let .binaryPathUnavailable(bundlePath):
      return "Could not obtain binary path for bundle \(bundlePath)"
    case let .bundleLoadFailed(path):
      return "Failed to load bundle at path \(path)"
    case let .bundleIdentifierUnavailable(name, path):
      return "Could not obtain Bundle ID for bundle '\(name)' at \(path)"
    case let .noApplicationInIPA(presentFiles):
      return "Could not find an Application in IPA, present files \(CollectionInformation.oneLineDescription(from: presentFiles))"
    case let .multipleApplicationsInIPA(count, found):
      return "Expected only one Application in IPA, found \(count): \(CollectionInformation.oneLineDescription(from: found))"
    }
  }
}

public struct BundleDescriptor: Hashable, Sendable, CustomStringConvertible {

  public let name: String
  public let identifier: String
  public let path: String
  public let binary: BinaryDescriptor?

  public init(name: String, identifier: String, path: String, binary: BinaryDescriptor?) {
    self.name = name
    self.identifier = identifier
    self.path = path
    self.binary = binary
  }

  public static func bundle(fromPath path: String) throws -> BundleDescriptor {
    return try bundleFromPath(path, fallbackIdentifier: false)
  }

  public static func bundleWithFallbackIdentifier(fromPath path: String) throws -> BundleDescriptor {
    return try bundleFromPath(path, fallbackIdentifier: true)
  }

  public var description: String {
    "Name: \(name) | ID: \(identifier)"
  }

  private static func binaryForBundle(_ bundle: Bundle) throws -> BinaryDescriptor {
    guard let binaryPath = bundle.executablePath else {
      throw BundleDescriptorError.binaryPathUnavailable(bundlePath: bundle.bundlePath)
    }
    return try BinaryDescriptor.binary(withPath: binaryPath)
  }

  private static func bundleNameForBundle(_ bundle: Bundle) -> String {
    return (bundle.infoDictionary?["CFBundleName"] as? String)
      ?? (bundle.infoDictionary?["CFBundleExecutable"] as? String)
      ?? ((bundle.bundlePath as NSString).deletingPathExtension as NSString).lastPathComponent
  }

  private static func bundleFromPath(_ path: String, fallbackIdentifier: Bool) throws -> BundleDescriptor {
    guard let bundle = Bundle(path: path) else {
      throw BundleDescriptorError.bundleLoadFailed(path: path)
    }
    let bundleName = bundleNameForBundle(bundle)
    guard let identifier = bundle.bundleIdentifier ?? (fallbackIdentifier ? bundleName : nil) else {
      throw BundleDescriptorError.bundleIdentifierUnavailable(name: (path as NSString).lastPathComponent, path: path)
    }
    let binary = try binaryForBundle(bundle)
    return BundleDescriptor(name: bundleName, identifier: identifier, path: path, binary: binary)
  }
}

extension BundleDescriptor {

  public static func findAppPath(fromDirectory directory: URL, logger: ControlCoreLogger?) throws -> BundleDescriptor {
    let directoryEnumerator = FileManager.default.enumerator(
      at: directory,
      includingPropertiesForKeys: [.isDirectoryKey],
      options: [],
      errorHandler: nil
    )
    var applicationPaths: [String] = []
    var nonApplicationPaths: [String] = []
    logger?.log("Finding Application Path from root directory \(directory)")
    if let enumerator = directoryEnumerator {
      for case let fileURL as URL in enumerator {
        let path = fileURL.path
        if BundleDescriptor.isApplication(atPath: path) {
          logger?.log("Found application at path \(path)")
          applicationPaths.append(path)
          enumerator.skipDescendants()
        } else {
          logger?.log("Non-application path at \(path)")
          nonApplicationPaths.append(path)
        }
      }
    }
    if applicationPaths.isEmpty {
      let lastComponents = nonApplicationPaths.map { ($0 as NSString).lastPathComponent }
      throw BundleDescriptorError.noApplicationInIPA(presentFiles: lastComponents)
    }
    if applicationPaths.count > 1 {
      let lastComponents = applicationPaths.map { ($0 as NSString).lastPathComponent }
      throw BundleDescriptorError.multipleApplicationsInIPA(count: applicationPaths.count, found: lastComponents)
    }
    let applicationPath = applicationPaths[0]
    logger?.log("Using Application at path \(applicationPath)")
    let bundle = try BundleDescriptor.bundle(fromPath: applicationPath)
    logger?.log("Bundle in IPA is \(bundle)")
    return bundle
  }

  public static func isApplication(atPath path: String) -> Bool {
    var isDirectory: ObjCBool = false
    return path.hasSuffix(".app")
      && FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory)
      && isDirectory.boolValue
  }
}
