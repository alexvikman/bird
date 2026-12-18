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
                if let state = model.state, !state.activeTunnels.isEmpty {
                    Divider()
                    SharedBanner(model: model, state: state, tunnels: state.activeTunnels)
                }
                if let error = model.error {
                    Divider()
                    ErrorBanner(
                        error: error,
                        copy: { model.copy(error) },
                        openLog: model.state != nil ? { model.openLog() } : nil,
                        dismiss: { model.error = nil })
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
        // Back from the terminal, Finder, or the installer: pick up any changes.
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            Task {
                await model.refresh()
                if model.pane == .doctor {
                    await model.runDoctor()
                }
            }
        }
        .onAppear {
            model.setMainWindowOpen(true)
        }
        .onDisappear {
            model.setMainWindowOpen(false)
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

/// Temporary notice shown while one or more sites/proxies are shared on the
/// internet, with direct controls to copy, open or stop sharing.
private struct SharedBanner: View {
    @ObservedObject var model: BirdModel
    let state: BirdState
    let tunnels: [Tunnel]

    private var anyStarting: Bool {
        tunnels.contains { $0.ready == false }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if tunnels.count > 1 {
                HStack(spacing: 8) {
                    Label("Sharing \(tunnels.count) sites on the internet", systemImage: "globe")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(anyStarting ? Color.orange : Color.accentColor)
                    Spacer()
                    Button("Stop All") { model.unshareAll() }
                        .controlSize(.small)
                        .disabled(model.isBusy)
                }
            }
            ForEach(tunnels) { tunnel in
                row(tunnel)
            }
        }
        .padding(.vertical, 9)
        .padding(.horizontal, 16)
        .background((anyStarting ? Color.orange : Color.accentColor).opacity(0.08))
    }

    private func row(_ tunnel: Tunnel) -> some View {
        let domain = state.domain(forTunnel: tunnel.site)
        let starting = tunnel.ready == false
        let closing = model.closing.contains(tunnel.site)

        return HStack(spacing: 8) {
            if starting || closing {
                ProgressView().controlSize(.mini)
            } else {
                Circle()
                    .fill(Color.green)
                    .frame(width: 7, height: 7)
            }
            Button(domain) { model.selectShared(tunnel.site) }
                .buttonStyle(.plain)
                .font(.callout.weight(.semibold))
                .lineLimit(1)
                .help("Show \(domain)")
            if starting {
                Text("Waiting for Cloudflare…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            } else {
                Text(tunnel.url)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
            }
            Spacer(minLength: 8)
            if !starting {
                Button("Copy") { model.copy(tunnel.url) }
                    .controlSize(.small)
                Button("Open") { model.open(tunnel.url) }
                    .controlSize(.small)
            }
            Button("Stop") { model.unshare(tunnel.site) }
                .controlSize(.small)
                .disabled(closing || model.isBusy)
                .help("Stop sharing \(domain)")
        }
    }
}

private final class ErrorBannerUI: ObservableObject {
    @Published var expanded = false
}

/// The last command's error, until it is dismissed.
private struct ErrorBanner: View {
    let error: String
    let copy: () -> Void
    let openLog: (() -> Void)?
    let dismiss: () -> Void
    @StateObject private var ui = ErrorBannerUI()

    private var isLong: Bool {
        error.count > 220 || error.filter { $0 == "\n" }.count >= 4
    }

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 6) {
                if ui.expanded {
                    ScrollView {
                        Text(error)
                            .font(.caption)
                            .foregroundStyle(.red)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .frame(maxHeight: 180)
                } else {
                    // Not ErrorText: its fixed height is measured at the narrowest
                    // width too, where the text wraps word by word, and that height
                    // became the least the window's content could be: taller than the
                    // window, which pushed the sidebar and the pane out of place.
                    Text(error)
                        .font(.caption)
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                        .lineLimit(4)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                HStack(spacing: 12) {
                    if isLong {
                        Button(ui.expanded ? "Show Less" : "Show Full Error") {
                            ui.expanded.toggle()
                        }
                        .buttonStyle(.link)
                        .font(.caption)
                    }
                    Button("Copy Error", action: copy)
                        .buttonStyle(.link)
                        .font(.caption)
                    if let openLog {
                        Button("Open Log", action: openLog)
                            .buttonStyle(.link)
                            .font(.caption)
                    }
                }
            }
            Button(action: dismiss) {
                Image(systemName: "xmark.circle.fill")
            }
            .buttonStyle(.borderless)
            .help("Dismiss")
        }
        .padding(.vertical, 10)
        .padding(.horizontal, 16)
        .background(Color.red.opacity(0.08))
        .onChange(of: error) { _ in ui.expanded = false }
    }
}
