/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

import Foundation

public enum AccessibilityProfile: Sendable, Equatable, Encodable {
  case translator(AccessibilityProfilingData)

  public var translatorProfile: AccessibilityProfilingData? {
    guard case let .translator(profile) = self else {
      return nil
    }
    return profile
  }

  public func encode(to encoder: Encoder) throws {
    var container = encoder.singleValueContainer()
    switch self {
    case let .translator(profile):
      try container.encode(profile)
    }
  }
}

public struct AccessibilityAutomationState: Sendable, Equatable, Encodable {
  public let enabled: Bool
  public let asserted: Bool

  public init(enabled: Bool, asserted: Bool) {
    self.enabled = enabled
    self.asserted = asserted
  }

  enum CodingKeys: String, CodingKey {
    case enabled
    case asserted
  }
}
