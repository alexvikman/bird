import AppKit
import SwiftUI

/// What the main window shows when there is no `bird` to talk to: Bird.app is
/// here, but Bird's installer has not run on this Mac (or ~/.bird was
/// removed). The installer package sets everything up; the app does not.
struct NotInstalledPane: View {
    @ObservedObject var model: BirdModel

    var body: some View {
        Placeholder(
            title: "Bird isn't installed",
            text: "Bird.app is the menu bar app. Bird itself is set up by its installer: download Bird.pkg and open it.",
            button: "Download the Installer",
            refresh: model.refresh
        ) {
            model.open("\(SettingsPane.repository)/releases/latest")
        }
    }
}

/// The main window before there is anything to show: `bird state` has not
/// answered yet, or it failed (the error is in the banner below).
struct WaitingPane: View {
    @ObservedObject var model: BirdModel

    var body: some View {
        if model.error == nil {
            ProgressView()
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(WindowDragArea())
        } else {
            Placeholder(
                title: "Bird isn't answering",
                text: "The bird command is installed, but asking it for its state failed.",
                button: "Try Again",
                refresh: model.refresh
            ) {
                Task { await model.refresh() }
            }
        }
    }
}

/// Bird's icon, what is wrong, and the one thing to do about it.
private struct Placeholder: View {
    let title: String
    let text: String
    let button: String
    let refresh: () async -> Void
    let action: () -> Void

    var body: some View {
        VStack(spacing: 8) {
            Image(nsImage: NSApp.applicationIconImage)
                .resizable()
                .frame(width: 84, height: 84)
                .accessibilityHidden(true)
            Text(title).font(.title2.weight(.semibold))
            Text(text)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: 400)
            Button(button, action: action)
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .keyboardShortcut(.defaultAction)
                .padding(.top, 10)
            Button("Look Again") { Task { await refresh() } }
                .buttonStyle(.link)
                .keyboardShortcut("r")
        }
        .padding(Metrics.side)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(WindowDragArea())
    }
}
