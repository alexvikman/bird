import AppKit
import SwiftUI

/// The main window: manage sites, proxies and PHP versions, check that
/// everything works, and change settings. While it is open Bird behaves like
/// a regular app (Dock icon, ⌘Tab); closing it returns to menu bar only.
struct MainWindow: View {
    @ObservedObject var model: BirdModel

    var body: some View {
        HStack(spacing: 0) {
            Sidebar(model: model)
            Divider()
            VStack(spacing: 0) {
                content.frame(maxWidth: .infinity, maxHeight: .infinity)
                if let error = model.error {
                    Divider()
                    ErrorBanner(error: error) { model.error = nil }
                }
            }
        }
        .background(Color.content)
        // The sidebar and the header run to the top of the window; the window
        // buttons sit on the sidebar.
        .ignoresSafeArea(edges: .top)
        .frame(minWidth: 900, minHeight: 520)
        .task {
            await model.refresh()
            await model.runDoctor()
        }
        .onAppear {
            NSApp.setActivationPolicy(.regular)
            NSApp.activate(ignoringOtherApps: true)
        }
        .onDisappear {
            NSApp.setActivationPolicy(.accessory)
        }
    }

    @ViewBuilder
    private var content: some View {
        if model.notInstalled {
            NotInstalledPane(model: model)
        } else if let state = model.state {
            switch model.pane {
            case .sites: SitesPane(model: model, state: state)
            case .proxies: ProxiesPane(model: model, state: state)
            case .php: PhpPane(model: model, state: state)
            case .doctor: DoctorPane(model: model, state: state)
            case .settings: SettingsPane(model: model, state: state)
            }
        } else {
            WaitingPane(model: model)
        }
    }
}

/// The last command's error, until it is dismissed.
private struct ErrorBanner: View {
    let error: String
    let dismiss: () -> Void

    var body: some View {
        HStack(alignment: .top) {
            // Not ErrorText: its fixed height is measured at the narrowest
            // width too, where the text wraps word by word, and that height
            // became the least the window's content could be: taller than the
            // window, which pushed the sidebar and the pane out of place.
            Text(error)
                .font(.caption)
                .foregroundStyle(.red)
                .textSelection(.enabled)
                .lineLimit(6)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button(action: dismiss) {
                Image(systemName: "xmark.circle.fill")
            }
            .buttonStyle(.borderless)
            .help("Dismiss")
        }
        .padding(.vertical, 10)
        .padding(.horizontal, 16)
        .background(Color.red.opacity(0.08))
    }
}
