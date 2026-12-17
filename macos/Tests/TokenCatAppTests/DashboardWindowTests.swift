import AppKit
import SwiftUI
import XCTest
@testable import TokenCat
@testable import TokenCatKit

@MainActor
final class DashboardWindowTests: XCTestCase {
    func testDashboardReusesItsWindowAndTracksAppearance() async throws {
        _ = NSApplication.shared
        let suite = "TokenCat.DashboardWindowTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let settings = AppSettings(defaults: defaults)
        let model = AppModel(settings: settings, worker: FixtureUsageLoader(result: .success(MenuFixtures.dashboard())))
        let settingsWindow = SettingsWindowController(settings: settings, model: model)
        let controller = DashboardWindowController(settings: settings, model: model, settingsWindow: settingsWindow)
        defer { controller.close() }
        XCTAssertNil(controller.window)

        model.window = .week
        controller.open()
        XCTAssertEqual(model.refreshWindow, .week)
        let window = try XCTUnwrap(controller.window)
        XCTAssertTrue(window.isVisible)
        XCTAssertTrue(window.styleMask.contains(.resizable))
        XCTAssertTrue(window.styleMask.contains(.miniaturizable))
        XCTAssertFalse(window.isReleasedWhenClosed)
        XCTAssertEqual(window.contentMinSize, NSSize(width: 800, height: 560))
        let host = try XCTUnwrap(window.contentViewController as? NSHostingController<DashboardWindowContent>)
        XCTAssertTrue(host.rootView.settings === settings)
        XCTAssertTrue(host.rootView.model === model)
        XCTAssertTrue(host.rootView.settingsWindow === settingsWindow)
        host.view.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertNotNil(window.toolbar, "The hosted dashboard must retain its SwiftUI toolbar.")

        let minimized = expectation(forNotification: NSWindow.didMiniaturizeNotification, object: window)
        window.miniaturize(nil)
        await fulfillment(of: [minimized], timeout: 3)
        XCTAssertTrue(window.isMiniaturized)
        XCTAssertEqual(model.refreshWindow, .today)
        let restored = expectation(forNotification: NSWindow.didDeminiaturizeNotification, object: window)
        window.deminiaturize(nil)
        await fulfillment(of: [restored], timeout: 3)
        XCTAssertFalse(window.isMiniaturized)
        XCTAssertEqual(model.refreshWindow, .week)

        window.performClose(nil)
        XCTAssertFalse(window.isVisible)
        XCTAssertEqual(model.refreshWindow, .today)
        settings.appearance = "dark"
        controller.open()
        XCTAssertTrue(controller.window === window)
        XCTAssertEqual(model.refreshWindow, .week)
        XCTAssertTrue(window.isVisible)
        XCTAssertEqual(window.appearance?.name, .darkAqua)
        settings.appearance = "light"
        XCTAssertEqual(window.appearance?.name, .aqua)
        settings.appearance = "system"
        XCTAssertNil(window.appearance)
    }
}
