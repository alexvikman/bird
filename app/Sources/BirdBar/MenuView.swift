import SwiftUI

// View-local state lives in small ObservableObjects instead of @State: with
// only the command line tools (no Xcode), SwiftUI's @State macro plugin is
// not available.

/// The menu bar menu: a native macOS menu (closes on every choice) for the
/// things you do often. Sites are managed in the main window.
struct MenuContent: View {
    @ObservedObject var model: BirdModel
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        let state = model.state

        Text(model.notInstalled ? "Bird is not installed" : statusLine(state))
        if let activity = model.activity {
            Text(activity)
        }
        if model.error != nil {
            Button("⚠︎ Show Last Error…") { show(model.pane) }
        }

        Divider()

        Button("Open Bird…") { show(.sites) }
            .keyboardShortcut("o")
        if let state, !state.sites.isEmpty || !state.proxies.isEmpty {
            Menu("Sites") {
                ForEach(state.sites) { site in
                    Button(site.domain) { model.open(site.url) }
                }
                if !state.proxies.isEmpty {
                    Divider()
                    ForEach(state.proxies) { proxy in
                        Button(proxy.domain) { model.open(proxy.url) }
                    }
                }
            }
        }

        Divider()

        if state?.running == true {
            Button("Restart Bird") { model.perform("restart", "--daemon", fromMenu: true) }
                .keyboardShortcut("r")
                .disabled(model.isBusy)
            Button("Restart PHP") { model.perform("restart", fromMenu: true) }
                .disabled(model.isBusy)
            Button("Stop Bird…") { model.stopService(fromMenu: true) }
                .disabled(model.isBusy)
        } else if state?.serviceInstalled == true {
            Button("Start Bird…") { model.startService(fromMenu: true) }
                .keyboardShortcut("r")
                .disabled(model.isBusy)
        } else if state != nil {
            Text("Run `bird install` to set Bird up")
        }

        if let state, !state.phpVersions.isEmpty {
            Divider()
            // Newest first, ⌘1 … ⌘9 like Herd.
            let versions = Array(state.phpVersions.reversed())
            ForEach(Array(versions.enumerated()), id: \.element.id) { index, v in
                let toggle = Toggle("Use PHP \(v.minor)", isOn: Binding(
                    get: { state.php == v.minor },
                    set: { if $0 { model.perform("use", v.minor, fromMenu: true) } }
                ))
                .disabled(model.isBusy)
                if index < 9 {
                    toggle.keyboardShortcut(KeyEquivalent(Character(String(index + 1))))
                } else {
                    toggle
                }
            }

            Divider()

            Toggle("Opcache", isOn: Binding(
                get: { state.opcache },
                set: { model.perform("opcache", $0 ? "on" : "off", fromMenu: true) }
            ))
            .disabled(model.isBusy)
            Picker("Xdebug", selection: Binding(
                get: { state.xdebug },
                set: { model.perform("xdebug", $0, fromMenu: true) }
            )) {
                Text("Off").tag("off")
                Text("On Trigger").tag("auto")
                Text("Always").tag("on")
            }
            .pickerStyle(.menu)
            .disabled(model.isBusy)
        }

        Divider()

        Button("Settings…") { show(.settings) }
            .keyboardShortcut(",")
        // A waiting update takes the place of the check.
        if model.updating {
            Button("Show Update Progress…") { model.showUpdateProgress() }
        } else if model.updateWaiting, let latest = model.update?.latest {
            Button("Update to Bird \(latest)…") { model.presentUpdate() }
                .keyboardShortcut("u")
        } else {
            Button("Check for Updates…") { model.checkForUpdatesInteractively() }
                .keyboardShortcut("u")
                .disabled(model.notInstalled || model.checkingForUpdate)
        }
        Button("About Bird…") { show(.settings) }
        Button("Open Log") { model.openLog() }
            .disabled(state == nil)

        Divider()

        Button("Quit") { NSApplication.shared.terminate(nil) }
            .keyboardShortcut("q")
    }

    private func show(_ pane: Pane) {
        model.pane = pane
        openWindow(id: "main")
        NSApp.activate(ignoringOtherApps: true)
    }
}

/// "Running · PHP 8.5 · .test · FPM 8.5, 8.5 Xdebug"
func statusLine(_ state: BirdState?) -> String {
    guard let state else { return "Bird" }
    guard let daemon = state.daemon else { return "Bird is stopped" }
    var parts = ["Bird is running"]
    if let php = state.php { parts.append("PHP \(php)") }
    parts.append(".\(state.tld)")
    let pools = (daemon.fpm ?? []).map { pool in
        pool.version.hasSuffix("-xdebug")
            ? pool.version.replacingOccurrences(of: "-xdebug", with: " Xdebug")
            : pool.version
    }
    if !pools.isEmpty {
        parts.append("FPM " + pools.joined(separator: ", "))
    }
    return parts.joined(separator: " · ")
}
