import AppKit
import SwiftUI

/// Handles macOS reopen events (clicking the Dock icon or launching Bird again
/// from Spotlight/Finder while it is already running in the menu bar).
@MainActor
final class BirdAppDelegate: NSObject, NSApplicationDelegate {
    static var onReopen: (() -> Void)?

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            Self.onReopen?()
        } else {
            NSApp.activate(ignoringOtherApps: true)
            for window in NSApp.windows where window.canBecomeMain {
                if window.isMiniaturized { window.deminiaturize(nil) }
                window.makeKeyAndOrderFront(nil)
            }
        }
        return true
    }
}

@main
struct BirdBarApp: App {
    @NSApplicationDelegateAdaptor(BirdAppDelegate.self) private var appDelegate
    @StateObject private var model = BirdModel()

    init() {
        // `Bird --snapshot-window sites window.png [--dark]`: render a pane of
        // the main window to an image and exit (for checking layouts without
        // clicking).
        let args = CommandLine.arguments
        if let i = args.firstIndex(of: "--snapshot-icon"), i + 1 < args.count {
            // Both icons side by side, on light and dark (to check the dot).
            let out = URL(fileURLWithPath: args[i + 1])
            Snapshot.icons(to: out)
            exit(0)
        }
        if let i = args.firstIndex(of: "--snapshot-update-alert"), i + 1 < args.count {
            let out = URL(fileURLWithPath: args[i + 1])
            Task { @MainActor in
                await Snapshot.updateAlert(to: out)
                exit(0)
            }
        }
        if let i = args.firstIndex(of: "--snapshot-update-progress"), i + 1 < args.count {
            // The update window while running, after a failure, and done
            // with a warning, one above the other.
            let out = URL(fileURLWithPath: args[i + 1])
            Task { @MainActor in
                await Snapshot.updateProgress(to: out)
                exit(0)
            }
        }
        if let i = args.firstIndex(of: "--snapshot-window"), i + 2 < args.count {
            let pane = Pane(rawValue: args[i + 1]) ?? .sites
            let out = URL(fileURLWithPath: args[i + 2])
            Task { @MainActor in
                await Snapshot.render(to: out, pane: pane, dark: args.contains("--dark"))
                exit(0)
            }
        }
    }

    var body: some Scene {
        MenuBarExtra {
            MenuContent(model: model)
        } label: {
            MenuBarLabel(model: model, status: model.menuStatus)
        }
        .menuBarExtraStyle(.menu)

        Window("Bird", id: "main") {
            MainWindow(model: model)
        }
        .defaultSize(width: 1040, height: 680)
        // No title bar of its own: the sidebar and the panes' headers run to
        // the top of the window.
        .windowStyle(.hiddenTitleBar)
    }
}

/// The menu bar icon: filled while Bird runs, outlined when it is stopped; a
/// dot when a site is shared or an update is waiting. Observes only the narrow
/// `MenuBarStatus` so unrelated model changes never redraw the status item.
struct MenuBarLabel: View {
    let model: BirdModel
    @ObservedObject var status: MenuBarStatus
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Image(nsImage: MenuBarIcon.image(
            running: status.running,
            dot: status.dot,
            sharedCount: status.sharedCount))
            .onAppear { [weak model] in
                BirdAppDelegate.onReopen = {
                    model?.prepareToShowMainWindow()
                    openWindow(id: "main")
                }
            }
            // A menu bar app shows nothing but its icon when it is opened.
            // The window opens by itself, once, right after the installer
            // (which starts the app with --open-window) and when Bird is not
            // installed, to say so.
            .onReceive(status.$notInstalled) { missing in
                guard model.opensWindowUnasked(notInstalled: missing) else { return }
                model.prepareToShowMainWindow()
                openWindow(id: "main")
            }
    }
}

@MainActor
enum MenuBarIcon {
    private struct CacheKey: Hashable {
        let running: Bool
        let dot: Bool
        let sharedCount: Int
    }

    private static var cache: [CacheKey: NSImage] = [:]

    /// Bird's swift (as in the app icon): filled while Bird runs, outlined
    /// when it is stopped, with a small dot in the top right corner when a
    /// site is shared or an update is waiting. A template image, so it follows
    /// the menu bar's light/dark appearance.
    static func image(running: Bool, dot: Bool, sharedCount: Int = 0) -> NSImage {
        let key = CacheKey(running: running, dot: dot, sharedCount: sharedCount)
        if let cached = cache[key] { return cached }
        let bird = NSRect(x: 0, y: 0, width: 20, height: 17)
        let size = NSSize(width: bird.width + (dot ? 8 : 0), height: bird.height)
        let image = NSImage(size: size, flipped: false) { rect in
            // An outline is inset so its stroke isn't clipped at the edges.
            let path = swift(in: running ? bird : bird.insetBy(dx: 0.6, dy: 0.6))
            NSColor.black.set()
            if running {
                path.fill()
            } else {
                path.lineWidth = 1.1
                path.lineJoinStyle = .round
                path.stroke()
            }
            if dot {
                let d: CGFloat = 5.5
                NSBezierPath(ovalIn: NSRect(x: rect.width - d, y: rect.height - d, width: d, height: d)).fill()
            }
            return true
        }
        image.isTemplate = true
        if sharedCount > 0 {
            image.accessibilityDescription = sharedCount == 1
                ? "Bird, sharing 1 site"
                : "Bird, sharing \(sharedCount) sites"
        } else {
            image.accessibilityDescription = dot ? "Bird, update available" : "Bird"
        }
        cache[key] = image
        return image
    }

    /// Bird's soaring swift silhouette (matching the app icon), drawn in a
    /// 100×99 box and fitted into `rect`.
    static func swift(in rect: NSRect) -> NSBezierPath {
        let p = NSBezierPath()
        func pt(_ x: CGFloat, _ y: CGFloat) -> NSPoint { NSPoint(x: x, y: y) }
        p.move(to: pt(100, 77.5))                                                       // beak tip
        p.curve(to: pt(85, 82), controlPoint1: pt(95, 79.5), controlPoint2: pt(91, 82.5))   // head crown
        p.curve(to: pt(70, 73), controlPoint1: pt(78, 81.5), controlPoint2: pt(73, 76.5))   // nape
        p.curve(to: pt(20, 99), controlPoint1: pt(57, 89), controlPoint2: pt(40, 96.5))     // rear wing tip
        p.curve(to: pt(42, 74.5), controlPoint1: pt(31, 91), controlPoint2: pt(39, 83))     // wing notch
        p.curve(to: pt(0, 69), controlPoint1: pt(28, 76.5), controlPoint2: pt(12, 74.5))    // front wing tip
        p.curve(to: pt(47, 50.5), controlPoint1: pt(16, 67.5), controlPoint2: pt(34, 62.5)) // wing under-edge
        p.curve(to: pt(1.5, 20.5), controlPoint1: pt(34, 39), controlPoint2: pt(18, 28))    // upper tail tip
        p.curve(to: pt(27, 25), controlPoint1: pt(11, 22), controlPoint2: pt(22, 27.5))     // tail fork
        p.curve(to: pt(16, 0), controlPoint1: pt(24, 18), controlPoint2: pt(19.5, 8))       // lower tail tip
        p.curve(to: pt(58, 30.5), controlPoint1: pt(26, 13), controlPoint2: pt(40, 26))     // belly
        p.curve(to: pt(85, 53.5), controlPoint1: pt(73, 34), controlPoint2: pt(81, 43))     // chest
        p.curve(to: pt(100, 77.5), controlPoint1: pt(89, 64), controlPoint2: pt(92, 74))    // throat
        p.close()
        let box = NSRect(x: 0, y: 0, width: 100, height: 99)
        let scale = min(rect.width / box.width, rect.height / box.height)
        var t = AffineTransform()
        t.translate(x: rect.midX - box.midX * scale, y: rect.midY - box.midY * scale)
        t.scale(scale)
        p.transform(using: t)
        return p
    }
}

@MainActor
enum Snapshot {
    /// The menu bar icons (running, running with an update, stopped) at 4×,
    /// on a light and a dark menu bar.
    static func icons(to url: URL) {
        let icons = [
            MenuBarIcon.image(running: true, dot: false),
            MenuBarIcon.image(running: true, dot: true),
            MenuBarIcon.image(running: false, dot: false),
        ]
        let zoom: CGFloat = 4
        let image = NSImage(size: NSSize(width: 480, height: 200), flipped: false) { _ in
            for (row, (bg, fg)) in [(NSColor.white, NSColor.black), (NSColor.black, NSColor.white)].enumerated() {
                bg.setFill()
                NSRect(x: 0, y: CGFloat(row) * 100, width: 480, height: 100).fill()
                for (col, icon) in icons.enumerated() {
                    let size = NSSize(width: icon.size.width * zoom, height: icon.size.height * zoom)
                    let tinted = NSImage(size: size, flipped: false) { r in
                        icon.draw(in: r)
                        fg.set()
                        r.fill(using: .sourceAtop)
                        return true
                    }
                    tinted.draw(at: NSPoint(x: 20 + CGFloat(col) * 150, y: CGFloat(row) * 100 + 16),
                                from: .zero, operation: .sourceOver, fraction: 1)
                }
            }
            return true
        }
        if let tiff = image.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff) {
            try? rep.representation(using: .png, properties: [:])?.write(to: url)
        }
    }

    static func updateAlert(to url: URL) async {
        let model = BirdModel()
        await model.checkForUpdates()
        let alert = model.makeUpdateAlert() ?? model.upToDateAlert()
        alert.layout()
        guard let view = alert.window.contentView,
              let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
        view.cacheDisplay(in: view.bounds, to: rep)
        try? rep.representation(using: .png, properties: [:])?.write(to: url)
    }

    static func updateProgress(to url: URL) async {
        let running = "✓ release signature verified\n  ↓ bird 0.4.11 (3.5 MB)\n"
        let failed = running + "error: could not download Bird.app: connection reset\n"
        let done = running + "✓ bird 0.4.10 → 0.4.11\n  ↓ Bird.app (1.6 MB)\n"
            + "! could not update Bird.app: permission denied\n"
        let view = VStack(spacing: 0) {
            UpdateProgressView(version: "0.4.11", log: running, outcome: nil)
            Divider()
            UpdateProgressView(
                version: "0.4.11", log: failed,
                outcome: .failed("error: could not download Bird.app: connection reset"))
            Divider()
            UpdateProgressView(
                version: "0.4.11", log: done,
                outcome: .finished(["could not update Bird.app: permission denied"]))
        }
        .background(Color(nsColor: .windowBackgroundColor))
        let host = NSHostingView(rootView: view)
        host.frame.size = host.fittingSize
        let window = NSWindow(
            contentRect: host.frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        try? await Task.sleep(nanoseconds: 600_000_000)
        guard let rep = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { return }
        host.cacheDisplay(in: host.bounds, to: rep)
        try? rep.representation(using: .png, properties: [:])?.write(to: url)
    }

    static func render(to url: URL, pane: Pane, dark: Bool) async {
        let model = BirdModel()
        await model.refresh()
        model.pane = pane
        if pane == .php { await model.loadAvailable() }
        await model.runDoctor()
        let size = NSSize(width: 1040, height: 680)
        let host = NSHostingView(rootView: MainWindow(model: model).frame(width: size.width, height: size.height))
        host.frame.size = size
        // AppKit-backed controls (tables, menus, toggles) only draw inside a
        // window; it never appears on screen.
        let window = NSWindow(
            contentRect: host.frame, styleMask: [.titled, .fullSizeContentView], backing: .buffered, defer: false)
        window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        try? await Task.sleep(nanoseconds: 600_000_000)
        guard let rep = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { return }
        host.cacheDisplay(in: host.bounds, to: rep)
        try? rep.representation(using: .png, properties: [:])?.write(to: url)
    }
}
