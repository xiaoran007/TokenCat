import AppKit
import Combine
import XCTest
@testable import TokenCat
@testable import TokenCatKit

@MainActor
final class AppModelTests: XCTestCase {
    func testMenuStylePersistsWithoutInvalidatingUsageSettings() throws {
        let suite = "TokenCat.MenuStyleTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let settings = AppSettings(defaults: defaults)
        XCTAssertEqual(settings.menuStyle, .system)
        var changes = 0
        let observer = settings.snapshotSettingsDidChange.sink { changes += 1 }
        defer { observer.cancel() }

        settings.menuStyle = .cards

        XCTAssertEqual(AppSettings(defaults: defaults).menuStyle, .cards)
        XCTAssertEqual(changes, 0, "A visual preset must not reopen the collector or invalidate usage.")
        settings.menuStyle = .system
        XCTAssertEqual(AppSettings(defaults: defaults).menuStyle, .system)
    }

    func testHiddenRefreshKeepsSelectionAndReopeningRequestsHistory() async throws {
        let suite = "TokenCat.RefreshTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let settings = AppSettings(defaults: defaults)
        settings.home = NSTemporaryDirectory()
        let worker = PeriodLoader()
        let model = AppModel(settings: settings, worker: worker)
        model.window = .month
        await model.refresh()
        XCTAssertEqual(model.today?.summary.eventCount, 0)
        XCTAssertNil(model.dashboard)
        XCTAssertEqual(model.window, .month)
        let hiddenQueries = await worker.lastQueries
        XCTAssertEqual(hiddenQueries.count, 1)

        let loaded = expectation(description: "Opening the menu refreshes the month without a polling tick")
        let observer = model.$dashboard.compactMap { $0 }.first().sink { _ in loaded.fulfill() }
        defer { observer.cancel() }
        model.setVisible(true, for: .menu)
        await fulfillment(of: [loaded], timeout: 2)
        let visibleQueries = await worker.lastQueries
        XCTAssertEqual(visibleQueries.count, 2)
        let month = try XCTUnwrap(visibleQueries.last)
        let end = Date(timeIntervalSince1970: Double(month.untilMs) / 1000)
        XCTAssertEqual(month.sinceMs, TimeWindow.month.interval(now: end, timeZone: .current).start.milliseconds)
        XCTAssertEqual(model.dashboard?.summary.eventCount, 80)
        XCTAssertEqual(model.today?.summary.eventCount, 0)

        model.setVisible(true, for: .dashboard)
        model.setVisible(false, for: .menu)
        XCTAssertEqual(model.refreshWindow, .month)
        model.setVisible(false, for: .dashboard)
        XCTAssertEqual(model.refreshWindow, .today)
        await model.refresh()
        XCTAssertEqual(model.dashboard?.summary.eventCount, 80)
        XCTAssertEqual(model.window, .month)
    }

    func testOpeningHistoricalTaskPreservesItsWindowAndLoadedSnapshot() async throws {
        _ = NSApplication.shared
        let suite = "TokenCat.AppModelTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let settings = AppSettings(defaults: defaults)
        settings.home = NSTemporaryDirectory()
        let snapshot = MenuFixtures.dashboard()
        let model = AppModel(settings: settings, worker: FixtureUsageLoader(result: .success(snapshot)))
        model.setVisible(true, for: .dashboard)
        model.window = .month
        await model.refresh()
        XCTAssertNotNil(model.dashboard)

        model.openTask("fixture-claude", window: .month)

        XCTAssertEqual(model.window, .month)
        XCTAssertEqual(model.selectedTaskId, "fixture-claude")
        XCTAssertEqual(model.selectedTask?.id, "fixture-claude")
        XCTAssertEqual(model.dashboard?.summary.eventCount, snapshot.summary.eventCount)
    }
}

private actor PeriodLoader: UsageLoading {
    private(set) var lastQueries: [CoreQuery] = []

    func refresh(configuration: CoreConfiguration, queries: [CoreQuery]) async throws -> [Dashboard] {
        lastQueries = queries
        return queries.indices.map { MenuFixtures.dashboard(empty: $0 == 0) }
    }
}
