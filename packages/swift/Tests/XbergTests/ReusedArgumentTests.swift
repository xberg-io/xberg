import Foundation
import XCTest

@testable import Xberg

final class ReusedArgumentTests: XCTestCase {
  /// The input and the config are opaque Rust handles: a bridge that takes ownership of
  /// either one breaks the second call, or runs it on the default config, which renders Markdown.
  func testOneInputAndOneConfigServeTwoExtractions() async throws {
    let input = try extractInputFromJson(
      #"{"kind":"bytes","bytes":"PHA+SGVsbG8gPHN0cm9uZz53b3JsZDwvc3Ryb25nPjwvcD4=","mime_type":"text/html"}"#
    )
    let config = try extractionConfigFromJson(#"{"output_format":"plain","use_cache":false}"#)

    let first = try await extract(input: input, config: config)
    let second = try await extract(input: input, config: config)

    for result in [first, second] {
      XCTAssertEqual(result.results.count, 1)
      XCTAssertEqual(
        result.results.first?.content.trimmingCharacters(in: .whitespacesAndNewlines),
        "Hello world")
    }
  }
}
