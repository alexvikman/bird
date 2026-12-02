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
            button: "Download the Installer"
        ) {
            model.open("\(AboutPane.repository)/releases/latest")
        }
        .placeholderToolbar(help: "Look for Bird again") { await model.refresh() }
    }
}

/// The main window before there is anything to show: `bird state` has not
/// answered yet, or it failed (the error is in the banner below).
struct WaitingPane: View {
    @ObservedObject var model: BirdModel

    var body: some View {
        Group {
            if model.error == nil {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                Placeholder(
                    title: "Bird isn't answering",
                    text: "The bird command is installed, but asking it for its state failed.",
                    button: "Try Again"
                ) {
                    Task { await model.refresh() }
                }
            }
        }
        .placeholderToolbar(help: "Ask Bird again") { await model.refresh() }
    }
}

/// A pane's header card on its own, where the panes would be: what is wrong
/// and the one thing to do about it.
private struct Placeholder: View {
    let title: String
    let text: String
    let button: String
    let action: () -> Void

    var body: some View {
        ScrollView {
            VStack(spacing: 6) {
                PaneIcon(pane: .about, size: 64)
                    .padding(.bottom, 4)
                Text(title).font(.title2.weight(.semibold))
                Text(text)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: 460)
                Button(button, action: action)
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
                    .keyboardShortcut(.defaultAction)
                    .padding(.top, 10)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 20)
            .padding(.horizontal, 10)
            .background(CardBox())
            .padding(.horizontal, PaneMetrics.side)
            .padding(.top, PaneMetrics.top)
            .padding(.bottom, PaneMetrics.bottom)
        }
    }
}

extension View {
    /// The title and the Refresh button of a view that stands in for the
    /// panes. Like them it must have a toolbar button: with an empty toolbar
    /// macOS shrinks it to a plain title bar and the window's layout shifts.
    func placeholderToolbar(help: String, refresh: @escaping () async -> Void) -> some View {
        navigationTitle("Bird")
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    Button {
                        Task { await refresh() }
                    } label: {
                        Label("Refresh", systemImage: "arrow.clockwise")
                    }
                    .help(help)
                }
            }
    }
}
