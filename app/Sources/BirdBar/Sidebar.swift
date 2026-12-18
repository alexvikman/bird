import AppKit
import SwiftUI

/// The left side of the window: Bird's logo and whether it runs, what it
/// serves, and at the bottom Doctor and Settings.
struct Sidebar: View {
    @ObservedObject var model: BirdModel

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            brand
                .padding(.top, Metrics.header - 8)
                .padding(.horizontal, 16)
                .padding(.bottom, 20)
            links(Pane.main)
            Spacer()
            if let activity = model.activity {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(activity)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
                .padding(.horizontal, 18)
                .padding(.bottom, 10)
            }
            links(Pane.pinned).padding(.bottom, 12)
        }
        .frame(width: Metrics.sidebar, alignment: .leading)
        .background(WindowDragArea())
        .background(Color.sidebar)
    }

    private var brand: some View {
        HStack(spacing: 10) {
            // The icon has transparent margins (the macOS icon grid); crop
            // them so it lines up with the rows below.
            Image(nsImage: NSApp.applicationIconImage)
                .resizable()
                .frame(width: 44, height: 44)
                .frame(width: 36, height: 36)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text("Bird").font(.system(size: 16, weight: .bold))
                HStack(spacing: 5) {
                    Circle().fill(status.color).frame(width: 6, height: 6)
                    Text(status.text).font(.system(size: 11)).foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 0)
        }
    }

    private var status: (text: String, color: Color) {
        if model.notInstalled { return ("Not installed", .gray) }
        guard let state = model.state else { return ("Connecting…", .gray) }
        return state.running ? ("Running", .green) : ("Stopped", .red)
    }

    private func links(_ panes: [Pane]) -> some View {
        VStack(spacing: 2) {
            ForEach(panes) { pane in
                SidebarLink(
                    pane: pane,
                    selected: model.state != nil && model.pane == pane,
                    badge: badge(pane),
                    shared: sharedCount(pane),
                    attention: attention(pane)
                ) {
                    model.pane = pane
                }
            }
        }
        .padding(.horizontal, 10)
        // Nothing to switch between until Bird is installed and answers.
        .disabled(model.state == nil)
    }

    private func badge(_ pane: Pane) -> Int {
        switch pane {
        case .sites: model.state?.sites.count ?? 0
        case .proxies: model.state?.proxies.count ?? 0
        default: 0
        }
    }

    private func sharedCount(_ pane: Pane) -> Int {
        switch pane {
        case .sites: model.state?.sharedSiteCount ?? 0
        case .proxies: model.state?.sharedProxyCount ?? 0
        default: 0
        }
    }

    /// Why a pane wants to be looked at, shown as a dot.
    private func attention(_ pane: Pane) -> String? {
        switch pane {
        case .php where !model.updates.isEmpty: "PHP updates are available"
        case .doctor where model.doctorChecks?.contains { $0.outcome != .ok } == true: "Something needs attention"
        case .settings where model.updateWaiting: "An update to Bird is available"
        default: nil
        }
    }
}

private final class HoverUI: ObservableObject {
    @Published var hovering = false
}

private struct SidebarLink: View {
    let pane: Pane
    let selected: Bool
    let badge: Int
    let shared: Int
    let attention: String?
    let action: () -> Void
    @StateObject private var ui = HoverUI()
    @Environment(\.isEnabled) private var enabled

    private var helpText: String {
        if let attention { return attention }
        if shared > 0 {
            return shared == 1 ? "Sharing 1 item on the internet" : "Sharing \(shared) items on the internet"
        }
        return ""
    }

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: pane.icon)
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(selected ? Color.primary : Color.secondary)
                    .frame(width: 18)
                Text(pane.title)
                    .font(.system(size: 13, weight: selected ? .semibold : .regular))
                    .foregroundStyle(selected ? Color.primary : Color.primary.opacity(0.75))
                Spacer(minLength: 0)
                if shared > 0 {
                    Image(systemName: "globe")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(Color.accentColor)
                }
                if attention != nil {
                    Circle().fill(.orange).frame(width: 7, height: 7)
                } else if badge > 0 {
                    Text("\(badge)")
                        .font(.system(size: 11, weight: .medium).monospacedDigit())
                        .foregroundStyle(.secondary)
                }
            }
            .padding(.horizontal, 10)
            .frame(height: 32)
            .background(
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .fill(background))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .opacity(enabled ? 1 : 0.5)
        .onHover { ui.hovering = $0 }
        .help(helpText)
        .accessibilityLabel(pane.title)
        .accessibilityValue(attention ?? (shared > 0 ? "\(badge), \(shared) shared" : (badge > 0 ? "\(badge)" : "")))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var background: Color {
        if selected { return Color.primary.opacity(0.1) }
        return ui.hovering && enabled ? Color.primary.opacity(0.05) : .clear
    }
}
