import XCTest

/// The app as people start it (工单 #232 P2, AGENTS.md: end to end): the Go core starts in the app's process on the
/// simulator, the page reaches it on 127.0.0.1 and follows Watch, and a phone that is not logged in shows the login
/// page, whose button waits for the server, account and password.
final class LaunchTests: XCTestCase {
    func testFirstStartShowsLogin() {
        let app = XCUIApplication()
        app.launchArguments += ["-AppleLanguages", "(en)"]
        app.launch()
        XCTAssertTrue(app.navigationBars["Log in to Aide"].waitForExistence(timeout: 60), "the core started and said this phone is not logged in")
        let logIn = app.buttons["Log In"]
        XCTAssertTrue(logIn.exists)
        XCTAssertFalse(logIn.isEnabled, "nothing typed yet")
        let server = app.textFields.element(boundBy: 0)
        server.tap()
        server.typeText("https://aide.example.com")
        let account = app.textFields.element(boundBy: 1)
        account.tap()
        account.typeText("owner")
        let password = app.secureTextFields.element(boundBy: 0)
        password.tap()
        password.typeText("not-a-real-password")
        XCTAssertTrue(logIn.isEnabled)
    }
}
