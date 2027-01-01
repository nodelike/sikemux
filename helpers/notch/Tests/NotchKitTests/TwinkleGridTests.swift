import AppKit
import XCTest
@testable import NotchKit

/// On a 1x monitor the working grid once swelled to 4px cells 1px apart with square corners.
@MainActor
final class TwinkleGridTests: XCTestCase {
    private final class ScaledWindow: NSWindow {
        var scale: CGFloat = 2
        override var backingScaleFactor: CGFloat { scale }
    }

    func testCellsKeepTheirSizeAndGapAsTheGridMovesBetweenDisplays() throws {
        let window = ScaledWindow(contentRect: CGRect(x: 0, y: 0, width: 16, height: 16), styleMask: .borderless, backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        let grid = TwinkleGridView()
        window.contentView = grid
        for (scale, radius) in [(2.0, 0.75), (1.0, 1.5), (2.0, 0.75)] {
            window.scale = scale
            grid.viewDidChangeBackingProperties()
            grid.layoutSubtreeIfNeeded()
            let cells = try XCTUnwrap(grid.layer?.sublayers)
            XCTAssertEqual(cells.count, 9)
            for cell in cells {
                XCTAssertEqual(cell.frame.size, CGSize(width: 3.5, height: 3.5), "at \(scale)x")
                XCTAssertEqual(cell.cornerRadius, radius, "at \(scale)x")
            }
            XCTAssertEqual(cells[1].frame.minX - cells[0].frame.maxX, 1.5, "at \(scale)x")
            XCTAssertEqual(cells[0].frame.minY - cells[3].frame.maxY, 1.5, "at \(scale)x")
        }
    }
}
