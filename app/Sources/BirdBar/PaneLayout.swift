import AppKit
import SwiftUI

// The building blocks of the main window: the panes and their names, the
// header every pane starts with, the list and detail layout, and the cards
// settings are grouped in. Panes are put together from these, so they cannot
// drift apart.

enum Pane: String, CaseIterable, Identifiable {
    case sites, proxies, php, doctor, settings
    var id: String { rawValue }

    /// At the top of the sidebar: what Bird serves, and with what.
    static let main: [Pane] = [.sites, .proxies, .php]
    /// At the bottom of the sidebar: Bird itself.
    static let pinned: [Pane] = [.doctor, .settings]

    var title: String {
        switch self {
        case .sites: "Sites"
        case .proxies: "Proxies"
        case .php: "PHP"
        case .doctor: "Doctor"
        case .settings: "Settings"
        }
    }

    /// The hover text of the pane's Refresh button.
    var refreshHelp: String {
        switch self {
        case .sites: "Reload the list of sites"
        case .proxies: "Reload the list of proxies"
        case .php: "Check for new PHP versions and builds"
        case .doctor: "Run every check again"
        case .settings: "Reload Bird's settings"
        }
    }

    var icon: String {
        switch self {
        case .sites: "globe"
        case .proxies: "arrow.left.arrow.right"
        case .php: "chevron.left.forwardslash.chevron.right"
        case .doctor: "stethoscope"
        case .settings: "gearshape"
        }
    }
}

enum Metrics {
    /// The height of a pane's header; the sidebar's logo starts below the
    /// window buttons, which sit in the same strip.
    static let header: CGFloat = 52
    static let sidebar: CGFloat = 210
    static let list: CGFloat = 300
    /// The margin around a pane's content.
    static let side: CGFloat = 28
    static let corner: CGFloat = 10
    /// Cards stop growing here, so a row's title and control stay together.
    static let content: CGFloat = 680
}

extension Color {
    /// The window behind the content.
    static let content = Color(nsColor: .textBackgroundColor)
    /// The sidebar: a shade off the content in light and dark mode.
    static let sidebar = Color(nsColor: NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            ? NSColor(white: 0.085, alpha: 1)
            : NSColor(white: 0.965, alpha: 1)
    })
    static let line = Color(nsColor: .separatorColor)
}

// MARK: - Header

/// A button in a pane's header. Every one has a hover text.
struct HeaderAction: Identifiable {
    var id: String { title }
    let title: String
    let icon: String
    let help: String
    /// The one thing to do in this pane, if there is one.
    var prominent = false
    var disabled = false
    let run: () -> Void
}

/// A pane: its header, and the content below it.
struct Page<Content: View>: View {
    let pane: Pane
    var actions: [HeaderAction] = []
    /// What the Refresh button reloads.
    let refresh: () async -> Void
    @ViewBuilder let content: Content

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Text(pane.title).font(.system(size: 15, weight: .semibold))
                Spacer()
                Button {
                    Task { await refresh() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)
                .keyboardShortcut("r")
                .help(pane.refreshHelp)
                .accessibilityLabel("Refresh")
                ForEach(actions) { action in
                    HeaderButton(action: action)
                }
            }
            .padding(.leading, Metrics.side)
            .padding(.trailing, 16)
            .frame(height: Metrics.header)
            .background(WindowDragArea())
            Divider()
            content.frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

private struct HeaderButton: View {
    let action: HeaderAction

    var body: some View {
        Group {
            if action.prominent {
                button.buttonStyle(.borderedProminent)
            } else {
                button.buttonStyle(.bordered)
            }
        }
        .help(action.help)
        .disabled(action.disabled)
    }

    private var button: some View {
        Button(action: action.run) {
            Label(action.title, systemImage: action.icon).labelStyle(.titleAndIcon)
        }
    }
}

/// Moves the window when dragged, and zooms it when double-clicked (or what
/// the user chose for that in System Settings), like a title bar.
struct WindowDragArea: NSViewRepresentable {
    final class DragView: NSView {
        override func mouseDown(with event: NSEvent) {
            guard event.clickCount == 2 else {
                window?.performDrag(with: event)
                return
            }
            switch UserDefaults.standard.string(forKey: "AppleActionOnDoubleClick") {
            case "None": break
            case "Minimize": window?.performMiniaturize(nil)
            default: window?.performZoom(nil)
            }
        }
    }

    func makeNSView(context: Context) -> DragView { DragView() }
    func updateNSView(_ view: DragView, context: Context) {}
}

/// Holds initial window focus so a pane's first text field (such as Settings'
/// "Only let in") is not focused automatically when the window opens or the
/// pane appears. Clicking the field or pressing Tab still focuses it normally.
struct NoInitialFocus: NSViewRepresentable {
    final class FocusSinkView: NSView {
        private var observers: [NSObjectProtocol] = []
        private var claimOnBecomeKey = true

        override var acceptsFirstResponder: Bool { true }
        override var focusRingType: NSFocusRingType {
            get { .none }
            set {}
        }

        deinit {
            for observer in observers {
                NotificationCenter.default.removeObserver(observer)
            }
        }

        override func viewWillMove(toWindow newWindow: NSWindow?) {
            if newWindow == nil, let window {
                if window.initialFirstResponder === self {
                    window.initialFirstResponder = nil
                }
                removeObservers()
            }
            super.viewWillMove(toWindow: newWindow)
        }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            removeObservers()
            guard let window else { return }

            claimOnBecomeKey = true
            window.initialFirstResponder = self

            let center = NotificationCenter.default
            observers.append(center.addObserver(
                forName: NSWindow.didBecomeKeyNotification,
                object: window,
                queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated { self?.handleWindowDidBecomeKey() }
            })
            observers.append(center.addObserver(
                forName: NSWindow.willCloseNotification,
                object: window,
                queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated { self?.handleWindowWillClose() }
            })

            if window.isKeyWindow {
                claimOnBecomeKey = false
                claimFocus(in: window)
            }
        }

        private func handleWindowDidBecomeKey() {
            guard let window else { return }
            if claimOnBecomeKey || window.firstResponder === window {
                claimOnBecomeKey = false
                claimFocus(in: window)
            }
        }

        private func handleWindowWillClose() {
            claimOnBecomeKey = true
            guard let window else { return }
            window.initialFirstResponder = self
            window.makeFirstResponder(nil)
        }

        private func claimFocus(in window: NSWindow) {
            window.initialFirstResponder = self
            window.makeFirstResponder(self)
            // SwiftUI can move focus to a newly mounted TextField on the next
            // run-loop turn after viewDidMoveToWindow or becomeKey.
            DispatchQueue.main.async { [weak self, weak window] in
                guard let self, let window, self.window === window else { return }
                if window.firstResponder !== self {
                    window.makeFirstResponder(self)
                }
            }
        }

        private func removeObservers() {
            let center = NotificationCenter.default
            for observer in observers {
                center.removeObserver(observer)
            }
            observers.removeAll()
        }
    }

    func makeNSView(context: Context) -> FocusSinkView { FocusSinkView() }
    func updateNSView(_ view: FocusSinkView, context: Context) {}
}

// MARK: - List and detail

/// A list on the left, and what is selected in it on the right.
struct ListDetail<Sidebar: View, Detail: View>: View {
    @ViewBuilder let list: Sidebar
    @ViewBuilder let detail: Detail

    var body: some View {
        HStack(spacing: 0) {
            list.frame(width: Metrics.list)
            Divider()
            detail.frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

extension View {
    /// The look of the list in a `ListDetail`.
    func paneList() -> some View {
        listStyle(.inset)
            .scrollContentBackground(.hidden)
            .background(Color.content)
    }

    /// A row of that list.
    func paneRow() -> some View {
        padding(.vertical, 5)
            .padding(.horizontal, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
            .listRowSeparator(.hidden)
    }

    /// The name of the rows below it. A row of its own, not a `Section`
    /// header: those stick to the top of the list with a line under them.
    func paneLabel(first: Bool = false) -> some View {
        paneRow().padding(.top, first ? 0 : 8).notSelectable()
    }

    /// A row the arrow keys pass by (macOS 14 and later).
    @ViewBuilder
    func notSelectable() -> some View {
        if #available(macOS 14.0, *) {
            selectionDisabled()
        } else {
            self
        }
    }
}

/// The name of a group of rows in a list.
struct GroupLabel: View {
    let title: String
    var count: Int?

    var body: some View {
        HStack(spacing: 6) {
            Text(title)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
            if let count {
                Text("\(count)").font(.system(size: 11)).foregroundStyle(.tertiary)
            }
        }
    }
}

/// What is selected in a list: its name, what can be done with it, and cards.
struct DetailPage<Subtitle: View, Actions: View, Content: View>: View {
    let title: String
    var tag: String?
    @ViewBuilder let subtitle: Subtitle
    @ViewBuilder let actions: Actions
    @ViewBuilder let content: Content

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                VStack(alignment: .leading, spacing: 16) {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 10) {
                            Text(title)
                                .font(.system(size: 20, weight: .semibold))
                                .lineLimit(1)
                                .truncationMode(.middle)
                                .textSelection(.enabled)
                            if let tag { Tag(text: tag) }
                        }
                        subtitle
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                    if Actions.self != EmptyView.self {
                        HStack(spacing: 8) { actions }
                    }
                }
                content
            }
            .frame(maxWidth: Metrics.content, alignment: .leading)
            .padding(Metrics.side)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

extension DetailPage where Actions == EmptyView {
    init(
        title: String, tag: String? = nil,
        @ViewBuilder subtitle: () -> Subtitle, @ViewBuilder content: () -> Content
    ) {
        self.init(title: title, tag: tag, subtitle: subtitle, actions: { EmptyView() }, content: content)
    }
}

/// A small label next to a name, e.g. "Global".
struct Tag: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.caption.weight(.medium))
            .padding(.horizontal, 6)
            .padding(.vertical, 1)
            .background(RoundedRectangle(cornerRadius: 4).fill(Color.accentColor.opacity(0.14)))
            .foregroundStyle(Color.accentColor)
    }
}

/// The "…" button with the things done less often.
struct MoreMenu<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        Menu {
            content
        } label: {
            Image(systemName: "ellipsis")
        }
        .menuIndicator(.hidden)
        .fixedSize()
        .help("More")
        .accessibilityLabel("More")
    }
}

/// A pane with nothing in it: what it is for, and how to start.
struct EmptyPane<Action: View>: View {
    let icon: String
    let title: String
    let text: String
    @ViewBuilder let action: Action

    var body: some View {
        VStack(spacing: 8) {
            Image(systemName: icon)
                .font(.system(size: 30, weight: .light))
                .foregroundStyle(.tertiary)
                .padding(.bottom, 4)
            Text(title).font(.title3.weight(.semibold))
            Text(text)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: 400)
            HStack(spacing: 8) { action }.padding(.top, 8)
        }
        .padding(Metrics.side)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

// MARK: - Cards

/// Rows in an outlined box, with an optional title above it and a footnote
/// below. Separate rows with `Divider()`; lay a row out with `.cardRow()` or
/// `SettingRow`.
struct Card<Content: View>: View {
    var title: String?
    var footer: String?
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title {
                Text(title)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .padding(.leading, 2)
            }
            VStack(alignment: .leading, spacing: 0) {
                content
            }
            .overlay(
                RoundedRectangle(cornerRadius: Metrics.corner, style: .continuous)
                    .strokeBorder(Color.line))
            if let footer {
                Text(footer)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 2)
            }
        }
    }
}

extension View {
    /// The insets of a row in a `Card`.
    func cardRow() -> some View {
        frame(maxWidth: .infinity, minHeight: 24, alignment: .leading)
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
    }
}

/// A card row: a title (and caption) on the left, a control on the right.
struct SettingRow<Control: View>: View {
    let title: String
    var caption: String?
    var help: String?
    @ViewBuilder let control: Control

    var body: some View {
        HStack(alignment: .center) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                if let caption {
                    Text(caption)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 16)
            control
        }
        .cardRow()
        .help(help ?? "")
    }
}

/// A switch as a card row.
struct ToggleRow: View {
    let title: String
    var caption: String?
    var help: String?
    let isOn: Binding<Bool>

    var body: some View {
        SettingRow(title: title, caption: caption, help: help) {
            Toggle(title, isOn: isOn)
                .labelsHidden()
                .toggleStyle(.switch)
                .controlSize(.small)
        }
    }
}

struct ErrorText: View {
    let error: String

    var body: some View {
        Text(error)
            .font(.caption)
            .foregroundStyle(.red)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
    }
}

// MARK: - Words

func abbreviate(_ path: String) -> String {
    let home = FileManager.default.homeDirectoryForCurrentUser.path
    return path == home || path.hasPrefix(home + "/") ? "~" + path.dropFirst(home.count) : path
}

/// "1 site", "8 sites".
func counted(_ count: Int, _ one: String, _ many: String) -> String {
    "\(count) \(count == 1 ? one : many)"
}
