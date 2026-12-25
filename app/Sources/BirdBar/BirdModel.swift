import AppKit
import SwiftUI
import Foundation
import ServiceManagement

// MARK: - `bird state` JSON

struct BirdState: Decodable {
    let birdVersion: String
    let updateChannel: String?
    let birdHome: String
    let log: String
    let serviceInstalled: Bool
    let daemon: Daemon?
    let tld: String
    let php: String?
    let opcache: Bool
    let xdebug: String
    let phpVersions: [PhpVersion]
    /// `bird php:limits`, in MB; nil leaves them to php.ini.
    let phpMemoryMb: Int?
    let phpUploadMb: Int?
    /// Only with `bird state --available`.
    let phpAvailable: [AvailablePhp]?
    let phpAvailableError: String?
    let sites: [Site]
    let proxies: [Proxy]
    /// Who gets into shared sites (`bird share:mail`); empty is anyone.
    let shareMail: [String]
    /// Own Cloudflare domain configured via `bird share:login`, if any.
    let shareDomain: String?
    /// Emails allowed by Cloudflare Access on `*.shareDomain`, if configured.
    let shareAccessMail: [String]?
    /// Parked folders.
    let paths: [String]

    var running: Bool { daemon != nil }
    var effectiveUpdateChannel: String { updateChannel ?? "stable" }

    /// Active shared tunnels, sorted by site name.
    var activeTunnels: [Tunnel] {
        (daemon?.tunnels ?? []).sorted {
            $0.site.localizedStandardCompare($1.site) == .orderedAscending
        }
    }

    /// The tunnel of a site or proxy that is shared (`bird share`).
    func tunnel(_ name: String) -> Tunnel? {
        daemon?.tunnels?.first { $0.site == name }
    }

    /// Local domain for a shared tunnel's site or proxy name.
    func domain(forTunnel siteName: String) -> String {
        if let site = sites.first(where: { $0.name == siteName }) { return site.domain }
        if let proxy = proxies.first(where: { $0.name == siteName }) { return proxy.domain }
        return "\(siteName).\(tld)"
    }

    func isProxy(_ siteName: String) -> Bool {
        proxies.contains { $0.name == siteName }
    }

    var sharedSiteCount: Int {
        activeTunnels.filter { !isProxy($0.site) }.count
    }

    var sharedProxyCount: Int {
        activeTunnels.filter { isProxy($0.site) }.count
    }

    func isOnNamedDomain(_ tunnel: Tunnel) -> Bool {
        guard let shareDomain, !shareDomain.isEmpty else { return false }
        return tunnel.url.hasSuffix(".\(shareDomain)")
    }
}

struct AvailablePhp: Decodable, Identifiable {
    var id: String { minor }
    let minor: String
    let version: String
}

struct Daemon: Decodable {
    let version: String?
    let pid: Int?
    let uptimeSecs: Int?
    let service: Bool?
    let launchd: Bool?
    let fpm: [Pool]?
    let tunnels: [Tunnel]?
    let droppedTunnels: [DroppedTunnel]?

    /// Whether this daemon is managed by launchd/systemd (true) vs started in
    /// the foreground via `bird daemon` (false).
    func isService(installed: Bool) -> Bool {
        service ?? launchd ?? installed
    }
}

struct DroppedTunnel: Decodable, Equatable {
    let id: Int
    let site: String
}

struct Tunnel: Decodable, Identifiable, Equatable {
    var id: String { site }
    let site: String
    let url: String
    /// Who gets in; empty is anyone.
    let mail: [String]
    /// False until the address works, which Cloudflare can take minutes for.
    let ready: Bool?
}

struct Pool: Decodable, Identifiable {
    var id: String { version }
    /// `8.4` or `8.4-xdebug`
    let version: String
    let pid: Int?
    let idleSecs: Int?
}

struct PhpVersion: Decodable, Identifiable {
    var id: String { minor }
    let minor: String
    let version: String
    let source: String
    let xdebug: Bool
    /// What it runs with (Bird's setting, else php.ini), in MB; -1 is no limit.
    let memoryMb: Int?
    let uploadMb: Int?
    /// Limits set for this version alone.
    let memoryMbOverride: Int?
    let uploadMbOverride: Int?
    /// Newer (or rebuilt) version on the mirror; only with `--available`.
    let update: String?
}

struct Site: Decodable, Identifiable {
    var id: String { name }
    let name: String
    let domain: String
    let url: String
    let path: String
    let kind: String
    let secure: Bool
    let php: String?
    /// isolated, php-version-file, global or none
    let phpSource: String
    let phpInstalled: Bool
    /// Whether the project folder exists on disk (computed by `bird state`,
    /// or once during decoding for older CLIs so SwiftUI never stats in body).
    let pathExists: Bool

    private enum CodingKeys: String, CodingKey {
        case name, domain, url, path, kind, secure, php, phpSource, phpInstalled, pathExists
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decode(String.self, forKey: .name)
        domain = try c.decode(String.self, forKey: .domain)
        url = try c.decode(String.self, forKey: .url)
        path = try c.decode(String.self, forKey: .path)
        kind = try c.decode(String.self, forKey: .kind)
        secure = try c.decode(Bool.self, forKey: .secure)
        php = try c.decodeIfPresent(String.self, forKey: .php)
        phpSource = try c.decode(String.self, forKey: .phpSource)
        phpInstalled = try c.decode(Bool.self, forKey: .phpInstalled)
        if let exists = try c.decodeIfPresent(Bool.self, forKey: .pathExists) {
            pathExists = exists
        } else {
            var isDir: ObjCBool = false
            pathExists = FileManager.default.fileExists(atPath: path, isDirectory: &isDir) && isDir.boolValue
        }
    }
}

struct Proxy: Decodable, Identifiable {
    var id: String { name }
    let name: String
    let domain: String
    let url: String
    let upstream: String
    let secure: Bool
}

/// Live progress of an active PHP install, update, or remove command.
struct PhpTaskProgress: Equatable {
    enum Action: Equatable {
        case updateAll
        case update(String)
        case install(String)
        case remove(String)
    }

    let action: Action
    /// Minor versions targeted by this operation (e.g. `["8.4", "8.5"]`).
    let targets: Set<String>
    /// Minor versions already finished (parsed from `✓ ...` output lines).
    var completed: Set<String> = []
    /// Minor version currently being downloaded or extracted, if known.
    var currentMinor: String?
    /// Human-readable description of the current step.
    var detail: String
    /// 0...1 download progress when total size is known; nil for indeterminate.
    var fraction: Double?

    var title: String {
        switch action {
        case .updateAll:
            if targets.count > 1 {
                let done = completed.intersection(targets).count
                return done > 0 ? "Updating PHP (\(done) of \(targets.count))…" : "Updating PHP (\(targets.count) versions)…"
            }
            return "Updating PHP…"
        case .update(let minor): return "Updating PHP \(minor)…"
        case .install(let minor): return "Installing PHP \(minor)…"
        case .remove(let minor): return "Removing PHP \(minor)…"
        }
    }

    func isUpdating(_ minor: String) -> Bool {
        switch action {
        case .updateAll, .update:
            return targets.contains(minor) && !completed.contains(minor)
        case .install, .remove:
            return false
        }
    }

    func isInstalling(_ minor: String) -> Bool {
        action == .install(minor) && !completed.contains(minor)
    }

    func isRemoving(_ minor: String) -> Bool {
        action == .remove(minor) && !completed.contains(minor)
    }

    /// Updates progress state from a single stdout/stderr line printed by `bird`.
    /// Returns true if a PHP version just finished updating or installing.
    @discardableResult
    mutating func consume(line raw: String) -> Bool {
        let line = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !line.isEmpty else { return false }

        if let minor = Self.extractMinor(from: line) {
            currentMinor = minor
        }

        if line.hasPrefix("↓ ") {
            let body = String(line.dropFirst(2)).trimmingCharacters(in: .whitespaces)
            // Live download progress: `PHP 8.4.27 cli  12.0/28.4 MB` or `PHP 8.4.27 cli  12.0 MB`
            if let parsed = Self.parseDownloadProgress(body) {
                detail = "Downloading \(parsed.label) (\(parsed.sizeText))"
                fraction = parsed.fraction
            } else {
                // Completed archive line: `PHP 8.4.27 cli (28.4 MB)`
                detail = "Downloaded \(body)"
                fraction = 1.0
            }
            return false
        }

        if line.hasPrefix("… ") {
            let body = String(line.dropFirst(2)).trimmingCharacters(in: .whitespaces)
            detail = body.hasSuffix("…") ? body : "\(body)…"
            fraction = nil
            return false
        }

        if line.hasPrefix("✓ ") {
            let body = String(line.dropFirst(2)).trimmingCharacters(in: .whitespaces)
            detail = body
            fraction = nil
            if let minor = Self.extractMinor(from: body) {
                let inserted = completed.insert(minor).inserted
                return inserted
            }
            return false
        }

        return false
    }

    /// Extracts a `major.minor` PHP version like `"8.4"` from a line containing `PHP 8.4.27` or `PHP 8.4`.
    static func extractMinor(from text: String) -> String? {
        guard let range = text.range(of: #"PHP\s+(\d+\.\d+)"#, options: .regularExpression) else {
            return nil
        }
        let match = text[range]
        guard let numRange = match.range(of: #"\d+\.\d+"#, options: .regularExpression) else {
            return nil
        }
        return String(match[numRange])
    }

    private static func parseDownloadProgress(_ body: String) -> (label: String, sizeText: String, fraction: Double?)? {
        // Match `<label>  <cur>/<total> MB`
        if let range = body.range(of: #"\s+(\d+(?:\.\d+)?)/(\d+(?:\.\d+)?)\s*MB$"#, options: .regularExpression) {
            let label = body[..<range.lowerBound].trimmingCharacters(in: .whitespaces)
            let tail = String(body[range]).trimmingCharacters(in: .whitespaces)
            let nums = tail.replacingOccurrences(of: "MB", with: "")
                .trimmingCharacters(in: .whitespaces)
                .split(separator: "/")
            if nums.count == 2, let cur = Double(nums[0]), let total = Double(nums[1]), total > 0 {
                let frac = min(1.0, max(0.0, cur / total))
                return (label, "\(nums[0]) / \(nums[1]) MB", frac)
            }
        }
        // Match `<label>  <cur> MB` (unknown total size)
        if let range = body.range(of: #"\s+(\d+(?:\.\d+)?)\s*MB$"#, options: .regularExpression) {
            let label = body[..<range.lowerBound].trimmingCharacters(in: .whitespaces)
            let tail = String(body[range]).trimmingCharacters(in: .whitespaces)
            return (label, tail, nil)
        }
        return nil
    }
}

/// `bird self-update --check --json`
struct UpdateInfo: Decodable {
    let current: String
    let latest: String?
    let available: Bool
    let channel: String?
    let url: String?
    /// Release notes (Markdown).
    let notes: String?
}

/// A terminal app that opens a window in a folder it is handed. Not all do,
/// so only those known to are offered.
struct TerminalApp: Identifiable {
    /// The app's bundle identifier.
    let id: String
    let name: String
    let url: URL

    /// Whether this terminal executes `.command` shell scripts when opened via
    /// `NSWorkspace`. Terminals that don't fall back to Terminal.app for repair.
    var runsCommandFiles: Bool {
        id != "dev.warp.Warp-Stable"
    }

    static let standard = TerminalApp(
        id: "com.apple.Terminal", name: "Terminal",
        url: URL(fileURLWithPath: "/System/Applications/Utilities/Terminal.app"))

    /// The ones on this Mac, Terminal first.
    static var installed: [TerminalApp] {
        let others = [
            ("com.googlecode.iterm2", "iTerm"),
            ("com.mitchellh.ghostty", "Ghostty"),
            ("dev.warp.Warp-Stable", "Warp"),
        ]
        return [standard] + others.compactMap { id, name in
            NSWorkspace.shared.urlForApplication(withBundleIdentifier: id)
                .map { TerminalApp(id: id, name: name, url: $0) }
        }
    }
}

// MARK: - Input validation helpers

enum Validation {
    /// Validates a new proxy's name and upstream URL before invoking `bird proxy`.
    /// Returns a human-readable error message, or nil if valid.
    static func proxy(name rawName: String, upstream rawUpstream: String) -> String? {
        let name = rawName.trimmingCharacters(in: .whitespacesAndNewlines)
        let upstream = rawUpstream.trimmingCharacters(in: .whitespacesAndNewlines)
        if name.isEmpty {
            return "Enter a name for the proxy."
        }
        let slug = slugify(name)
        if !isValidSiteName(slug) {
            return "Use letters, numbers, hyphens or dots (e.g. vite or api.app)."
        }
        if upstream.isEmpty {
            return "Enter a server URL (e.g. http://127.0.0.1:5173)."
        }
        if upstream.hasSuffix(":") {
            return "Enter a port number (e.g. \(upstream)5173)."
        }
        guard let url = URL(string: upstream),
              let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              let host = url.host, !host.isEmpty
        else {
            return "Enter a full http:// or https:// URL with a host (e.g. http://127.0.0.1:5173)."
        }
        return nil
    }

    /// Mirrors `sites::slug` in Rust so the app previews and selects the exact
    /// same proxy name that `bird proxy` creates.
    static func slugify(_ raw: String) -> String {
        var out = ""
        for scalar in raw.unicodeScalars {
            let lower: UnicodeScalar
            if scalar.value >= 0x41 && scalar.value <= 0x5A {
                lower = UnicodeScalar(scalar.value + 32)!
            } else {
                lower = scalar
            }
            let v = lower.value
            let isAsciiAlnum = (v >= 0x30 && v <= 0x39) || (v >= 0x61 && v <= 0x7A)
            if isAsciiAlnum || v == 0x2E /* '.' */ {
                out.unicodeScalars.append(lower)
            } else if !out.hasSuffix("-") {
                out.append("-")
            }
        }
        while let first = out.first, first == "-" || first == "." {
            out.removeFirst()
        }
        while let last = out.last, last == "-" || last == "." {
            out.removeLast()
        }
        return out
    }

    private static func isValidSiteName(_ name: String) -> Bool {
        guard !name.isEmpty else { return false }
        let labels = name.split(separator: ".", omittingEmptySubsequences: false)
        return labels.allSatisfy { label in
            !label.isEmpty
                && !label.hasPrefix("-")
                && !label.hasSuffix("-")
                && label.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }
        }
    }

    /// Validates a PHP limit field in MB. Empty means "use default" (nil).
    static func phpLimit(_ raw: String, allowUnlimited: Bool) -> (value: Int?, error: String?) {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return (nil, nil) }
        guard let mb = Int(trimmed) else {
            return (nil, allowUnlimited ? "Enter a whole number in MB, or -1 for no limit." : "Enter a whole number in MB.")
        }
        if allowUnlimited && mb == -1 { return (-1, nil) }
        if mb < 1 {
            return (nil, allowUnlimited ? "Use 1 MB or more, or -1 for no limit." : "Use 1 MB or more.")
        }
        return (mb, nil)
    }
}

/// Narrow observable subset for the menu bar icon so unrelated model updates
/// (download progress, selections, logs) never redraw the status item.
@MainActor
final class MenuBarStatus: ObservableObject {
    @Published var running = false
    @Published var dot = false
    @Published var sharedCount = 0
    @Published var notInstalled = false
}

// MARK: - Talking to `bird`

/// All state comes from `bird state`, and every change goes through the
/// normal `bird` commands, so the app never touches Bird's files itself.
@MainActor
final class BirdModel: ObservableObject {
    let menuStatus = MenuBarStatus()

    @Published private(set) var state: BirdState? {
        didSet { syncMenuStatus() }
    }
    /// Downloadable PHP versions, loaded on demand (network).
    @Published private(set) var available: [AvailablePhp]?
    @Published private(set) var availableError: String?
    @Published private(set) var loadingAvailable = false
    @Published private(set) var updates: [String: String] = [:]
    @Published var error: String?
    @Published private(set) var busy = false
    /// What a slow command is doing, e.g. "Installing PHP 8.2…".
    @Published private(set) var activity: String?
    /// Detailed progress while installing, updating, or removing PHP versions.
    @Published private(set) var phpProgress: PhpTaskProgress?
    /// Sites whose tunnel is opening or closing, which takes some seconds.
    @Published private(set) var opening: Set<String> = []
    @Published private(set) var closing: Set<String> = []
    /// Asking before the shell's startup file is changed.
    @Published var confirmingPath = false
    /// What `bird doctor` last said; nil until it has run.
    @Published private(set) var doctorChecks: [DoctorCheck]?
    @Published private(set) var loadingDoctor = false
    /// Pane the main window shows; the menu sets it before opening the window.
    @Published var pane: Pane = .sites
    /// What is selected in the panes' lists, kept while another pane shows.
    @Published var selectedSite: Site.ID?
    @Published var selectedProxy: Proxy.ID?
    @Published var selectedPhp = PhpUI.all
    /// Unsaved edits to `share:mail`, kept when switching away from Settings.
    @Published var mailDraft: String?

    // Updates (checked, never installed, on launch; installing is a click).
    @Published private(set) var update: UpdateInfo? {
        didSet { syncMenuStatus() }
    }
    @Published private(set) var checkingForUpdate = false
    @Published private(set) var lastUpdateCheck: Date?
    @Published private(set) var updateError: String?
    @Published private(set) var updating = false
    /// While an update installs: the version, what `bird self-update` has
    /// written so far, and how it ended if this app is still here to see it.
    @Published private(set) var updatingTo: String?
    @Published private(set) var updateLog = ""
    @Published private(set) var updateOutcome: UpdateOutcome?
    private var updateLogURL: URL?
    private var updateLogTimer: Timer?
    private var progressPanel: NSPanel?
    private var progressPanelDelegate: PanelCloseDelegate?
    /// The version being installed, kept across the restart to say it worked.
    private static let installingKey = "installingUpdateVersion"

    private static let checkOnLaunchKey = "checkForUpdatesOnLaunch"
    private static let lastCheckKey = "lastUpdateCheck"
    private static let terminalKey = "terminalApp"
    private static let skippedKey = "skippedUpdateVersion"
    /// Automatic checks: at launch, then whenever a day has passed.
    private static let checkInterval: TimeInterval = 24 * 60 * 60

    static let launchdLabel = "dev.bird.daemon"
    static let plist = "/Library/LaunchDaemons/dev.bird.daemon.plist"

    /// Timeouts for CLI calls so a wedged daemon or stalled network cannot
    /// lock refresh/check guards permanently. `stateTimeout` exceeds the
    /// daemon control socket timeout (15s) so `bird state` degrades cleanly.
    nonisolated static let stateTimeout: TimeInterval = 20
    nonisolated static let networkTimeout: TimeInterval = 30
    nonisolated static let defaultCommandTimeout: TimeInterval = 60

    /// ~/.bird, or $BIRD_HOME as `bird` itself reads it.
    static let home: URL = {
        if let custom = ProcessInfo.processInfo.environment["BIRD_HOME"], !custom.isEmpty {
            return URL(fileURLWithPath: custom)
        }
        return FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".bird")
    }()

    /// ~/.bird/bin/bird, or $BIRD_BIN for development.
    let bird: URL

    /// There is no `bird` to talk to: Bird.app is here but Bird's installer
    /// has not run (or ~/.bird was removed). The window says so.
    @Published private(set) var notInstalled = false {
        didSet { syncMenuStatus() }
    }

    private func syncMenuStatus() {
        let running = state?.running == true
        let sharedCount = state?.activeTunnels.count ?? 0
        let dot = updateWaiting || sharedCount > 0
        if menuStatus.running != running { menuStatus.running = running }
        if menuStatus.dot != dot { menuStatus.dot = dot }
        if menuStatus.sharedCount != sharedCount { menuStatus.sharedCount = sharedCount }
        if menuStatus.notInstalled != notInstalled { menuStatus.notInstalled = notInstalled }
    }

    private var openedWindowUnasked = false
    private var mainWindowOpen = false
    private var progressPanelOpen = false

    /// Whether to open the window without being asked: true once at most,
    /// when the installer started the app or Bird is not installed, and
    /// never for the snapshot modes.
    func opensWindowUnasked(notInstalled: Bool) -> Bool {
        guard !openedWindowUnasked, !Self.isSnapshot,
              notInstalled || CommandLine.arguments.contains("--open-window")
        else { return false }
        openedWindowUnasked = true
        return true
    }

    /// Switches to `.regular` before SwiftUI opens the main window so macOS
    /// brings it cleanly in front of other apps when transitioning from `.accessory`.
    func prepareToShowMainWindow() {
        mainWindowOpen = true
        updateActivationPolicy()
        activateMainWindow()
    }

    func setMainWindowOpen(_ open: Bool) {
        mainWindowOpen = open
        updateActivationPolicy()
        if open {
            activateMainWindow()
        }
    }

    private func activateMainWindow() {
        NSApp.activate(ignoringOtherApps: true)
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.mainWindowOpen else { return }
                NSApp.activate(ignoringOtherApps: true)
                if let win = NSApp.windows.first(where: {
                    $0.identifier?.rawValue == "main" || $0.title == "Bird"
                }) {
                    if win.isMiniaturized { win.deminiaturize(nil) }
                    win.makeKeyAndOrderFront(nil)
                }
            }
        }
    }

    private func updateActivationPolicy() {
        let desired: NSApplication.ActivationPolicy = (mainWindowOpen || progressPanelOpen) ? .regular : .accessory
        if NSApp.activationPolicy() != desired {
            NSApp.setActivationPolicy(desired)
        }
    }

    /// Started to render an image and exit (see `Snapshot`).
    private static let isSnapshot = CommandLine.arguments.contains { $0.hasPrefix("--snapshot") }

    private var refreshTask: Task<Void, Never>?
    private var refreshQueued = false
    private var doctorTask: Task<Void, Never>?
    private var doctorQueued = false
    private var availableTask: Task<Void, Never>?
    private var availableQueued = false
    private var updateCheckTask: Task<Void, Never>?
    private var lastStateData: Data?
    /// Tracks active shared sites to notice if `cloudflared` dies unexpectedly
    /// (for daemons that report `dropped_tunnels`, `seenDropIds` is authoritative).
    private var knownTunnels: Set<String> = []
    private var userUnshared: Set<String> = []
    private var seenDropIds: Set<Int> = []
    private var updateTimer: Timer?
    private var refreshTimer: Timer?
    private var wakeObserver: NSObjectProtocol?

    /// The error refresh itself showed (Bird missing, `bird state` failing),
    /// which a successful refresh clears. Any other error (a failed command:
    /// perform() refreshes right after setting it) stays until dismissed.
    private var refreshError: String?
    /// Error banner set by `loadAvailableOnce()`, cleared once it succeeds.
    private var availableBannerError: String?

    // Serial command queue so two mutating `bird` commands never race on
    // config.toml or clobber each other's `busy` and `activity` state.
    private struct QueuedCommand {
        let args: [String]
        let activity: String?
        let cwd: URL?
        let timeout: TimeInterval?
        let extraEnv: [String: String]
        let fromMenu: Bool
        let reportError: Bool
        let onStart: (@MainActor () -> Void)?
        let onLine: (@Sendable (String) -> Void)?
        let beforeRefresh: (@MainActor () -> Void)?
        let then: ((Result) async -> Void)?
        let onFinish: (@MainActor () -> Void)?
        let completion: ((Result) -> Void)?
    }

    private var commandQueue: [QueuedCommand] = []
    private var runningCommand = false
    private var adminBusy = false
    private var currentCommandActivity: String?

    var isBusy: Bool { busy || updating }

    private func syncBusyState() {
        busy = runningCommand || adminBusy
        activity = currentCommandActivity ?? (updating ? "Updating Bird…" : nil)
    }

    init(bird: URL? = nil, startBackground: Bool = true) {
        if let bird {
            self.bird = bird
        } else if let custom = ProcessInfo.processInfo.environment["BIRD_BIN"], !custom.isEmpty {
            self.bird = URL(fileURLWithPath: custom)
        } else {
            self.bird = Self.home.appendingPathComponent("bin/bird")
        }
        lastUpdateCheck = UserDefaults.standard.object(forKey: Self.lastCheckKey) as? Date
        guard startBackground else { return }
        Task {
            await refresh()
            confirmFinishedUpdate()
            // Not for snapshots: GitHub answers 60 questions an hour, and a
            // round of images would use them up for the installed Bird too.
            if checkOnLaunch, !Self.isSnapshot { await checkForUpdates() }
        }
        guard !Self.isSnapshot else { return }
        // A menu bar app runs for weeks: look again once a day (the timer
        // ticks hourly so a sleeping Mac catches up soon after waking).
        updateTimer = Timer.scheduledTimer(withTimeInterval: 60 * 60, repeats: true) { [weak self] _ in
            Task { await self?.checkIfDue() }
        }
        // The menu is a native menu that can't refresh when it opens. Instead
        // of polling, refresh when Bird's directories change (see
        // watchDirectories); this rare look is only a safety net.
        refreshTimer = Timer.scheduledTimer(withTimeInterval: 5 * 60, repeats: true) { [weak self] _ in
            Task { await self?.refresh() }
        }
        // Refresh state and check updates promptly after Mac wakes from sleep
        // (tunnels and daemon state often change while asleep).
        wakeObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didWakeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                await self?.refresh()
                await self?.checkIfDue()
            }
        }
    }

    deinit {
        updateTimer?.invalidate()
        refreshTimer?.invalidate()
        updateLogTimer?.invalidate()
        pendingRefresh?.cancel()
        for source in watchers.values {
            source.cancel()
        }
        if let wakeObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(wakeObserver)
        }
    }

    func refresh() async {
        if let existing = refreshTask {
            refreshQueued = true
            await existing.value
            return
        }
        // Run in a model-owned Task so caller cancellation (e.g. a SwiftUI
        // `.task` disappearing or a debounced file-watcher restart) never
        // kills `bird state` mid-flight and surfaces a spurious "Cancelled" error.
        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            defer { self.refreshTask = nil }
            repeat {
                self.refreshQueued = false
                await self.refreshOnce()
            } while self.refreshQueued
            self.watchDirectories()
        }
        refreshTask = task
        await task.value
    }

    private func refreshFailed(_ message: String) {
        error = message
        refreshError = message
    }

    private func refreshSucceeded() {
        if let own = refreshError {
            if error == own { error = nil }
            refreshError = nil
        }
    }

    private func refreshOnce() async {
        // Not an error to show in the banner: the window says what to do.
        guard FileManager.default.isExecutableFile(atPath: bird.path) else {
            state = nil
            lastStateData = nil
            knownTunnels = []
            userUnshared = []
            notInstalled = true
            refreshSucceeded()
            return
        }
        notInstalled = false
        let result = await Self.run(bird, ["state"], timeout: Self.stateTimeout)
        if result.cancelled { return }
        guard result.status == 0, let data = result.out.data(using: .utf8) else {
            let message = result.err.trimmingCharacters(in: .whitespacesAndNewlines)
            refreshFailed(message.isEmpty ? "`bird state` failed" : message)
            return
        }
        refreshSucceeded()
        // Unchanged: don't publish, which would redraw the menu and icon.
        if data == lastStateData, state != nil { return }
        do {
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            let next = try decoder.decode(BirdState.self, from: data)
            checkDroppedTunnels(in: next)
            state = next
            lastStateData = data
        } catch {
            refreshFailed("Unexpected output from `bird state`: \(error.localizedDescription)")
        }
    }

    private func checkDroppedTunnels(in next: BirdState) {
        guard next.running else {
            knownTunnels = []
            userUnshared = []
            seenDropIds = []
            return
        }
        let active = Set((next.daemon?.tunnels ?? []).map(\.site))
        if let reported = next.daemon?.droppedTunnels {
            // Daemon explicitly reports unexpected cloudflared exits with monotonic
            // IDs, so intentional `bird unshare` from the terminal never false-alerts.
            let fresh = reported.filter { !seenDropIds.contains($0.id) }
            if !fresh.isEmpty {
                seenDropIds.formUnion(fresh.map(\.id))
                let domains = Set(fresh.map(\.site)).sorted().map { next.domain(forTunnel: $0) }.joined(separator: ", ")
                error = "Sharing stopped unexpectedly for \(domains). Open the log for details."
            }
            knownTunnels = active
            userUnshared.formIntersection(active)
            return
        }
        // Fallback for older daemons that do not emit `dropped_tunnels`.
        let dropped = knownTunnels.subtracting(active).subtracting(userUnshared)
        if !dropped.isEmpty {
            let domains = dropped.sorted().map { next.domain(forTunnel: $0) }.joined(separator: ", ")
            error = "Sharing stopped unexpectedly for \(domains). Open the log for details."
        }
        knownTunnels = active
        userUnshared.formIntersection(active)
    }

    // MARK: Watching ~/.bird and parked folders

    /// Directories whose entries change when something the app shows changes:
    /// ~/.bird (config.toml is replaced on save), run/ (the daemon's socket,
    /// tunnel markers and PHP-FPM pools), php/ (installs), and parked folders.
    private var watchers: [String: DispatchSourceFileSystemObject] = [:]
    private var pendingRefresh: Task<Void, Never>?

    private func watchDirectories() {
        let home = state.map { URL(fileURLWithPath: $0.birdHome) } ?? Self.home
        var desired = Set([
            home.path,
            home.appendingPathComponent("run").path,
            home.appendingPathComponent("php").path,
        ])
        for folder in state?.paths ?? [] {
            desired.insert(folder)
        }
        // Drop watchers for forgotten parked folders.
        for path in Array(watchers.keys) where !desired.contains(path) {
            watchers[path]?.cancel()
            watchers[path] = nil
        }
        for path in desired {
            guard watchers[path] == nil else { continue }
            let fd = Darwin.open(path, O_EVTONLY)
            guard fd >= 0 else { continue }  // not there yet; tried again after the next refresh
            let source = DispatchSource.makeFileSystemObjectSource(
                fileDescriptor: fd, eventMask: [.write, .delete, .rename], queue: .main)
            // Capture source weakly to avoid a retain cycle that would keep the
            // DispatchSource alive and leak the O_EVTONLY descriptor.
            source.setEventHandler { [weak self, weak source] in
                MainActor.assumeIsolated {
                    guard let self, let source else { return }
                    if !source.data.isDisjoint(with: DispatchSource.FileSystemEvent([.delete, .rename])) {
                        // The directory itself went away; watch it again once it's back.
                        source.cancel()
                        self.watchers[path] = nil
                    }
                    self.scheduleRefresh()
                }
            }
            source.setCancelHandler { close(fd) }
            source.resume()
            watchers[path] = source
        }
    }

    /// One refresh for a burst of changes (a save writes a temp file and renames it).
    private func scheduleRefresh() {
        pendingRefresh?.cancel()
        pendingRefresh = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 300_000_000)
            guard !Task.isCancelled else { return }
            self?.pendingRefresh = nil
            await self?.refresh()
        }
    }

    // MARK: Serialized commands

    /// Runs `bird <args>` and refreshes; failures show up in the UI.
    func perform(_ args: String..., fromMenu: Bool = false) {
        perform(args, fromMenu: fromMenu)
    }

    /// `activity` labels slow commands (installs) while they run; `cwd` is
    /// for commands that act on the current directory (`bird link`).
    func perform(
        _ args: [String],
        activity: String? = nil,
        cwd: URL? = nil,
        timeout: TimeInterval? = defaultCommandTimeout,
        fromMenu: Bool = false,
        then: (() async -> Void)? = nil
    ) {
        performWithResult(args, activity: activity, cwd: cwd, timeout: timeout, fromMenu: fromMenu) { _ in
            await then?()
        }
    }

    private func performWithResult(
        _ args: [String],
        activity: String? = nil,
        cwd: URL? = nil,
        timeout: TimeInterval? = defaultCommandTimeout,
        fromMenu: Bool = false,
        then: ((Result) async -> Void)? = nil
    ) {
        enqueue(QueuedCommand(
            args: args,
            activity: activity,
            cwd: cwd,
            timeout: timeout,
            extraEnv: [:],
            fromMenu: fromMenu,
            reportError: true,
            onStart: nil,
            onLine: nil,
            beforeRefresh: nil,
            then: then,
            onFinish: nil,
            completion: nil))
    }

    /// Enqueues `bird <args>` on the serial command queue and returns its result.
    /// Useful for sheets/forms that want to show inline errors before closing.
    func performAsync(
        _ args: [String],
        activity: String? = nil,
        cwd: URL? = nil,
        timeout: TimeInterval? = defaultCommandTimeout,
        fromMenu: Bool = false,
        reportError: Bool = true,
        then: (() async -> Void)? = nil
    ) async -> Result {
        await withCheckedContinuation { continuation in
            enqueue(QueuedCommand(
                args: args,
                activity: activity,
                cwd: cwd,
                timeout: timeout,
                extraEnv: [:],
                fromMenu: fromMenu,
                reportError: reportError,
                onStart: nil,
                onLine: nil,
                beforeRefresh: nil,
                then: then.map { cb in { _ in await cb() } },
                onFinish: nil,
                completion: { continuation.resume(returning: $0) }))
        }
    }

    private func beginCommand(_ cmd: QueuedCommand) {
        currentCommandActivity = cmd.activity
        if cmd.reportError {
            error = nil
            refreshError = nil
            availableBannerError = nil
        }
        cmd.onStart?()
        syncBusyState()
    }

    private func enqueue(_ command: QueuedCommand) {
        guard !runningCommand else {
            commandQueue.append(command)
            return
        }
        runningCommand = true
        beginCommand(command)
        Task { await drainCommandQueue(startingWith: command) }
    }

    private func drainCommandQueue(startingWith first: QueuedCommand) async {
        defer {
            currentCommandActivity = nil
            runningCommand = false
            syncBusyState()
        }
        await executeCommand(first)
        while !commandQueue.isEmpty {
            let cmd = commandQueue.removeFirst()
            beginCommand(cmd)
            await executeCommand(cmd)
        }
    }

    private func executeCommand(_ cmd: QueuedCommand) async {
        let result = await Self.run(
            bird, cmd.args, cwd: cmd.cwd, timeout: cmd.timeout,
            extraEnv: cmd.extraEnv, onLine: cmd.onLine)
        if result.status != 0 {
            let message = Self.commandErrorMessage(result, args: cmd.args)
            if cmd.reportError {
                error = message
                if cmd.fromMenu && !mainWindowOpen {
                    showMenuErrorAlert(message)
                }
            }
        } else if cmd.reportError {
            error = nil
        }
        cmd.beforeRefresh?()
        await refresh()
        await cmd.then?(result)
        cmd.onFinish?()
        cmd.completion?(result)
    }

    static func commandErrorMessage(_ result: Result, args: [String]) -> String {
        let message = (result.err + (result.err.isEmpty || result.out.isEmpty ? "" : "\n") + result.out)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return message.isEmpty ? "bird \(args.joined(separator: " ")) failed" : message
    }

    func share(_ name: String) {
        guard opening.insert(name).inserted else { return }
        userUnshared.remove(name)
        perform(["share", "--no-wait", "--", name], timeout: Self.networkTimeout) {
            self.opening.remove(name)
        }
    }

    func unshare(_ name: String, fromMenu: Bool = false) {
        guard closing.insert(name).inserted else { return }
        userUnshared.insert(name)
        performWithResult(["unshare", "--", name], fromMenu: fromMenu) { result in
            if result.status != 0 {
                self.userUnshared.remove(name)
            }
            self.closing.remove(name)
        }
    }

    func unshareAll(fromMenu: Bool = false) {
        let names = (state?.activeTunnels ?? []).map(\.site)
        guard !names.isEmpty else { return }
        let added = names.filter { closing.insert($0).inserted }
        guard !added.isEmpty else { return }
        userUnshared.formUnion(added)
        performWithResult(["unshare", "--all"], fromMenu: fromMenu) { result in
            if result.status != 0 {
                self.userUnshared.subtract(added)
            }
            self.closing.subtract(added)
        }
    }

    func selectShared(_ siteName: String) {
        if state?.isProxy(siteName) == true {
            pane = .proxies
            selectedProxy = siteName
        } else {
            pane = .sites
            selectedSite = siteName
        }
    }

    func clearPhpUpdate(for minor: String) {
        updates.removeValue(forKey: minor)
    }

    func updateAllPhp() {
        let targets = Set(updates.keys)
        runPhpOperation(
            args: ["php:update"],
            action: .updateAll,
            targets: targets,
            initialDetail: "Checking available PHP builds…",
            activity: "Updating PHP…",
            timeout: nil,
            streamProgress: true)
    }

    func updatePhp(_ minor: String) {
        runPhpOperation(
            args: ["php:update", minor],
            action: .update(minor),
            targets: [minor],
            initialDetail: "Checking available builds for PHP \(minor)…",
            activity: "Updating PHP \(minor)…",
            timeout: nil,
            streamProgress: true)
    }

    func installPhp(_ minor: String) {
        runPhpOperation(
            args: ["php:install", minor],
            action: .install(minor),
            targets: [minor],
            initialDetail: "Checking available builds for PHP \(minor)…",
            activity: "Installing PHP \(minor)…",
            timeout: nil,
            streamProgress: true)
    }

    func removePhp(_ minor: String) {
        runPhpOperation(
            args: ["php:remove", minor],
            action: .remove(minor),
            targets: [minor],
            initialDetail: "Removing PHP \(minor)…",
            activity: "Removing PHP \(minor)…",
            timeout: Self.defaultCommandTimeout,
            streamProgress: false,
            afterCommand: { [weak self] in
                self?.clearPhpUpdate(for: minor)
            })
    }

    private func runPhpOperation(
        args: [String],
        action: PhpTaskProgress.Action,
        targets: Set<String>,
        initialDetail: String,
        activity: String,
        timeout: TimeInterval?,
        streamProgress: Bool,
        afterCommand: (@MainActor () -> Void)? = nil
    ) {
        let lineHandler: (@Sendable (String) -> Void)?
        if streamProgress {
            lineHandler = { [weak self] line in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        guard let self, var progress = self.phpProgress else { return }
                        let versionFinished = progress.consume(line: line)
                        self.phpProgress = progress
                        if versionFinished {
                            Task { await self.refresh() }
                        }
                    }
                }
            }
        } else {
            lineHandler = nil
        }

        enqueue(QueuedCommand(
            args: args,
            activity: activity,
            cwd: nil,
            timeout: timeout,
            extraEnv: streamProgress ? ["BIRD_PROGRESS": "1"] : [:],
            fromMenu: false,
            reportError: true,
            onStart: { [weak self] in
                self?.phpProgress = PhpTaskProgress(
                    action: action,
                    targets: targets,
                    detail: initialDetail)
            },
            onLine: lineHandler,
            beforeRefresh: { [weak self] in
                guard let self, var progress = self.phpProgress else { return }
                progress.detail = "Refreshing PHP versions…"
                progress.fraction = nil
                self.phpProgress = progress
            },
            then: { [weak self] result in
                if result.status == 0 {
                    afterCommand?()
                }
                await self?.loadAvailable()
            },
            onFinish: { [weak self] in
                self?.phpProgress = nil
            },
            completion: nil))
    }

    /// Loads the downloadable PHP versions and pending updates.
    func loadAvailable() async {
        if let existing = availableTask {
            availableQueued = true
            await existing.value
            return
        }
        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            self.loadingAvailable = true
            defer {
                self.loadingAvailable = false
                self.availableTask = nil
            }
            repeat {
                self.availableQueued = false
                await self.loadAvailableOnce()
            } while self.availableQueued
        }
        availableTask = task
        await task.value
    }

    private func loadAvailableOnce() async {
        guard !notInstalled else { return }
        let result = await Self.run(bird, ["state", "--available"], timeout: Self.networkTimeout)
        if result.cancelled { return }
        guard result.status == 0, let data = result.out.data(using: .utf8) else {
            let message = result.err.trimmingCharacters(in: .whitespacesAndNewlines)
            availableError = message.isEmpty ? "Could not load available PHP versions." : message
            return
        }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        guard let full = try? decoder.decode(BirdState.self, from: data) else {
            availableError = "Unexpected output from `bird state --available`."
            return
        }
        availableError = full.phpAvailableError
        if let err = full.phpAvailableError {
            let message = "Could not load available PHP versions: \(err)"
            error = message
            availableBannerError = message
        } else if let own = availableBannerError {
            if error == own { error = nil }
            availableBannerError = nil
        }
        available = full.phpAvailable
        updates = Dictionary(
            full.phpVersions.compactMap { v in v.update.map { (v.minor, $0) } },
            uniquingKeysWith: { _, latest in latest })
    }

    func runDoctor() async {
        guard !notInstalled else { return }
        if let existing = doctorTask {
            doctorQueued = true
            await existing.value
            return
        }
        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            self.loadingDoctor = true
            defer {
                self.loadingDoctor = false
                self.doctorTask = nil
            }
            repeat {
                self.doctorQueued = false
                await self.runDoctorOnce()
            } while self.doctorQueued
        }
        doctorTask = task
        await task.value
    }

    private func runDoctorOnce() async {
        guard !notInstalled else { return }
        let result = await Self.run(bird, ["doctor", "--json"], timeout: Self.networkTimeout)
        if result.cancelled { return }
        if result.status == 0,
           let checks = try? JSONDecoder().decode([DoctorCheck].self, from: Data(result.out.utf8))
        {
            doctorChecks = checks
        } else {
            let message = result.err.trimmingCharacters(in: .whitespacesAndNewlines)
            error = message.isEmpty ? "`bird doctor` failed" : message
        }
    }

    func addToPath() {
        perform(["add-to-path"]) { await self.runDoctor() }
    }

    /// Terminal used for `.command` repair scripts (falls back to Terminal.app
    /// when the user's chosen terminal does not execute `.command` files).
    var repairTerminal: TerminalApp {
        terminal.runsCommandFiles ? terminal : .standard
    }

    /// Runs `bird install` in the terminal, where it can ask for a password:
    /// it sets up DNS, the service and the certificate authority again. Waits
    /// at the end, as iTerm closes a window whose command is done.
    func repairInTerminal() {
        let quoted = "'" + bird.path.replacingOccurrences(of: "'", with: "'\\''") + "'"
        let script = """
            #!/bin/sh
            \(quoted) install
            printf '\\nPress Return to close. '
            read -r _

            """
        // Only this user can write to this directory.
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("repair-bird.command")
        do {
            try script.write(to: file, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: file.path)
        } catch {
            self.error = "Could not start the repair: \(error.localizedDescription)"
            return
        }
        open(file, in: repairTerminal)
    }

    // The service is a system launchd job (launchd binds ports 80/443 as
    // root; the daemon itself runs as the user), so starting and stopping it
    // goes through macOS's administrator prompt. Only the constants below
    // ever reach that root shell: never a path, site name or other input.

    /// Whether the currently running daemon is managed by launchd (true) vs
    /// started directly in a terminal via `bird daemon` (false).
    var runningAsService: Bool {
        guard let state, let daemon = state.daemon else { return state?.serviceInstalled ?? false }
        return daemon.isService(installed: state.serviceInstalled)
    }

    func startService(fromMenu: Bool = false) {
        // Re-enable in case Background Activity was toggled off in System
        // Settings, and retry up to 5 times while launchd finishes unloading.
        let label = Self.launchdLabel
        let plist = Self.plist
        let shell = """
            /bin/launchctl enable system/\(label) 2>/dev/null || true; \
            for i in 1 2 3 4 5; do \
              /bin/launchctl bootstrap system \(plist) && exit 0; \
              /bin/launchctl print system/\(label) >/dev/null 2>&1 && exit 0; \
              [ "$i" -lt 5 ] && /bin/sleep 1; \
            done; exit 1
            """
        runAsAdmin(shell, expectRunning: true, fromMenu: fromMenu)
    }

    func stopService(fromMenu: Bool = false) {
        // A foreground daemon (`bird daemon`) stops over its control socket
        // with no administrator prompt needed.
        if !runningAsService {
            perform(["stop"], fromMenu: fromMenu)
            return
        }
        runAsAdmin(
            "/bin/launchctl bootout system/\(Self.launchdLabel)",
            expectRunning: false,
            fromMenu: fromMenu)
    }

    private func runAsAdmin(_ shell: String, expectRunning: Bool, fromMenu: Bool) {
        guard !adminBusy else { return }
        adminBusy = true
        syncBusyState()
        Task {
            defer {
                adminBusy = false
                syncBusyState()
            }
            let script = "do shell script \"\(shell)\" with administrator privileges"
            let result = await Self.run(URL(fileURLWithPath: "/usr/bin/osascript"), ["-e", script], timeout: nil)
            // -128 = the user cancelled the password prompt.
            if result.status != 0 {
                if !result.err.contains("-128") {
                    let message = result.err.trimmingCharacters(in: .whitespacesAndNewlines)
                    let text = message.isEmpty ? "Could not change the Bird service." : message
                    error = text
                    if fromMenu && !mainWindowOpen {
                        showMenuErrorAlert(text)
                    }
                }
                return
            }
            error = nil
            for _ in 0..<20 {
                try? await Task.sleep(nanoseconds: 250_000_000)
                await refresh()
                if (state?.running ?? false) == expectRunning { break }
            }
        }
    }

    private func showMenuErrorAlert(_ message: String) {
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                let alert = Self.makeAlert(
                    title: "Bird couldn't finish that",
                    text: message,
                    style: .warning)
                if self.state != nil {
                    alert.addButton(withTitle: "Open Log")
                }
                NSApp.activate(ignoringOtherApps: true)
                if alert.runModal() == .alertSecondButtonReturn {
                    self.openLog()
                }
            }
        }
    }

    // MARK: Opening things

    /// Opens a site or the release page in the browser. Web links only: the
    /// update link comes from GitHub's API unsigned, and `file:` or an app's
    /// own scheme has no business here.
    func open(_ url: String) {
        guard let url = URL(string: url), let scheme = url.scheme?.lowercased(),
              scheme == "https" || scheme == "http" else { return }
        NSWorkspace.shared.open(url)
    }

    /// Shows a folder in Finder. Never "opens" it: a project folder named
    /// `Something.app` is a bundle to macOS, and opening it would run it.
    func reveal(_ path: String) {
        guard FileManager.default.fileExists(atPath: path) else {
            error = "Folder not found: \(abbreviate(path))"
            return
        }
        if !NSWorkspace.shared.selectFile(nil, inFileViewerRootedAtPath: path) {
            error = "Could not reveal \(abbreviate(path)) in Finder."
        }
    }

    func openInTerminal(_ path: String) {
        // A terminal runs a file it is handed; only ever hand it a folder.
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory),
              isDirectory.boolValue else {
            error = "Folder not found: \(abbreviate(path))"
            return
        }
        open(URL(fileURLWithPath: path), in: terminal)
    }

    private func open(_ file: URL, in terminal: TerminalApp) {
        NSWorkspace.shared.open(
            [file], withApplicationAt: terminal.url,
            configuration: NSWorkspace.OpenConfiguration()
        ) { [weak self] _, failure in
            guard let failure else { return }
            let message = failure.localizedDescription
            Task { @MainActor in self?.error = "Could not open the terminal: \(message)" }
        }
    }

    /// The terminal app sites are opened in: the chosen one, or Terminal if
    /// none is chosen or it has been removed.
    var terminal: TerminalApp {
        get {
            let chosen = UserDefaults.standard.string(forKey: Self.terminalKey)
            return TerminalApp.installed.first { $0.id == chosen } ?? .standard
        }
        set {
            UserDefaults.standard.set(newValue.id, forKey: Self.terminalKey)
            objectWillChange.send()
        }
    }

    func openLog() {
        guard let log = state?.log else { return }
        openInConsole(URL(fileURLWithPath: log))
    }

    private func openInConsole(_ file: URL) {
        guard FileManager.default.fileExists(atPath: file.path) else {
            error = "Log file does not exist yet: \(abbreviate(file.path))"
            return
        }
        let console = URL(fileURLWithPath: "/System/Applications/Utilities/Console.app")
        NSWorkspace.shared.open(
            [file], withApplicationAt: console,
            configuration: NSWorkspace.OpenConfiguration()
        ) { [weak self] _, failure in
            guard let failure else { return }
            let message = failure.localizedDescription
            Task { @MainActor in self?.error = "Could not open the log: \(message)" }
        }
    }

    func copy(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    // MARK: Updates

    /// Check for a new Bird release when the app starts (default on).
    var checkOnLaunch: Bool {
        get { UserDefaults.standard.object(forKey: Self.checkOnLaunchKey) as? Bool ?? true }
        set {
            UserDefaults.standard.set(newValue, forKey: Self.checkOnLaunchKey)
            objectWillChange.send()
        }
    }

    /// Release channel stored in `~/.bird/config.toml` (`"stable"` or `"nightly"`).
    var updateChannel: String {
        state?.effectiveUpdateChannel ?? "stable"
    }

    /// Switches update channel (`"stable"` or `"nightly"`), clears any skipped
    /// version from the previous channel, and immediately checks for updates.
    func setUpdateChannel(_ channel: String) {
        let normalized = channel == "nightly" ? "nightly" : "stable"
        performWithResult(["self-update", "--set-channel", normalized]) { result in
            guard result.status == 0 else { return }
            self.skippedVersion = nil
            self.update = nil
            self.updateError = nil
            await self.checkForUpdates()
        }
    }

    /// A newer release exists and the user hasn't chosen to skip it: shows
    /// the dot on the menu bar icon and the "Update to …" menu item.
    var updateWaiting: Bool {
        guard let update, update.available, let latest = update.latest else { return false }
        return latest != skippedVersion
    }

    var skippedVersion: String? {
        get { UserDefaults.standard.string(forKey: Self.skippedKey) }
        set {
            UserDefaults.standard.set(newValue, forKey: Self.skippedKey)
            syncMenuStatus()
            objectWillChange.send()
        }
    }

    private func checkIfDue() async {
        guard checkOnLaunch else { return }
        let due = lastUpdateCheck.map { Date().timeIntervalSince($0) >= Self.checkInterval } ?? true
        if due { await checkForUpdates() }
    }

    /// "Check for Updates…" in the menu: checks, then answers in a dialog
    /// (no window), like Sparkle-based apps do.
    func checkForUpdatesInteractively() {
        Task {
            await checkForUpdates()
            if let error = updateError {
                showAlert(title: "Couldn't check for updates", text: error, style: .warning)
            } else if update?.available == true {
                presentUpdate()
            } else {
                NSApp.activate(ignoringOtherApps: true)
                upToDateAlert().runModal()
            }
        }
    }

    /// Dialog for an available update: Install Update, Later, Skip This Version.
    func presentUpdate() {
        // From the menu this runs while the menu is still closing, and a modal
        // alert started then never shows; start it on the next turn instead.
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.runUpdateDialog() }
        }
    }

    private func runUpdateDialog() {
        guard let alert = makeUpdateAlert(), let latest = update?.latest else { return }
        NSApp.activate(ignoringOtherApps: true)
        switch alert.runModal() {
        case .alertFirstButtonReturn:
            installUpdate()
        case .alertThirdButtonReturn:
            skippedVersion = latest
        default:
            break
        }
    }

    func makeUpdateAlert() -> NSAlert? {
        guard let update, update.available, let latest = update.latest else { return nil }
        let alert = NSAlert()
        alert.messageText = "Bird \(latest) is available"
        var text = "You have Bird \(update.current). The update also updates Bird.app and restarts Bird."
        if let notes = update.notes?.trimmingCharacters(in: .whitespacesAndNewlines), !notes.isEmpty {
            text += "\n\n" + Self.plainNotes(notes)
        }
        alert.informativeText = text
        alert.addButton(withTitle: "Install Update")
        alert.addButton(withTitle: "Later")
        alert.addButton(withTitle: "Skip This Version")
        return alert
    }

    private func showAlert(title: String, text: String, style: NSAlert.Style) {
        let alert = Self.makeAlert(title: title, text: text, style: style)
        NSApp.activate(ignoringOtherApps: true)
        alert.runModal()
    }

    static func makeAlert(title: String, text: String, style: NSAlert.Style) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = text
        alert.alertStyle = style
        alert.icon = NSApp.applicationIconImage
        alert.addButton(withTitle: "OK")
        return alert
    }

    /// The answer when there is no update (also used by the snapshot).
    func upToDateAlert() -> NSAlert {
        let current = update?.current ?? state?.birdVersion ?? ""
        let channel = update?.channel ?? updateChannel
        let text = channel == "nightly"
            ? "Bird \(current) is the latest nightly build."
            : "Bird \(current) is the latest version."
        return Self.makeAlert(
            title: "You're up to date!",
            text: text,
            style: .informational)
    }

    /// Release notes are Markdown; an alert shows plain text. Everything below
    /// a `---` rule is install/verification info for the GitHub release page
    /// and is omitted here. Keeps lists, joins wrapped lines into paragraphs
    /// as Markdown does, drops formatting, and caps the length.
    nonisolated static func plainNotes(_ markdown: String) -> String {
        var lines: [String] = []
        var joinable = false  // the last line is paragraph or list text
        for raw in markdown
            .replacingOccurrences(of: "**", with: "")
            .replacingOccurrences(of: "`", with: "")
            .split(separator: "\n", omittingEmptySubsequences: false)
        {
            var l = raw.trimmingCharacters(in: .whitespaces)
            if l.count >= 3 && l.allSatisfy({ $0 == "-" }) { break }
            let heading = l.hasPrefix("#")
            while l.hasPrefix("#") { l.removeFirst() }
            l = l.trimmingCharacters(in: .whitespaces)
            let bullet = l.hasPrefix("- ") || l.hasPrefix("* ")
            if bullet { l = "• " + l.dropFirst(2) }
            if joinable, !l.isEmpty, !heading, !bullet {
                lines[lines.count - 1] += " " + l
            } else {
                lines.append(l)
            }
            joinable = !l.isEmpty && !heading
        }
        let text = lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
        return text.count > 900 ? String(text.prefix(900)) + "…" : text
    }

    func checkForUpdates() async {
        // Share an in-flight check so interactive "Check for Updates…" awaits
        // its real result instead of falsely showing "You're up to date!".
        if let existing = updateCheckTask {
            await existing.value
            return
        }
        // Nothing to ask before Bird is installed.
        guard FileManager.default.isExecutableFile(atPath: bird.path) else { return }
        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            self.checkingForUpdate = true
            defer {
                self.checkingForUpdate = false
                self.updateCheckTask = nil
            }
            let result = await Self.run(self.bird, ["self-update", "--check", "--json"], timeout: Self.networkTimeout)
            if result.cancelled { return }
            if result.status == 0, let data = result.out.data(using: .utf8),
               let info = try? JSONDecoder().decode(UpdateInfo.self, from: data)
            {
                self.update = info
                self.updateError = nil
                self.lastUpdateCheck = Date()
                UserDefaults.standard.set(self.lastUpdateCheck, forKey: Self.lastCheckKey)
            } else {
                var message = result.err.trimmingCharacters(in: .whitespacesAndNewlines)
                if message.hasPrefix("error: ") { message.removeFirst("error: ".count) }
                self.updateError = message.isEmpty ? "Could not check for updates" : message
            }
        }
        updateCheckTask = task
        await task.value
    }

    /// Runs `bird self-update` on its own: it replaces this app and starts
    /// the new one, so its output goes to a log file, not to a pipe that
    /// would break when this process exits.
    func installUpdate() {
        guard !updating else { return }
        let version = update?.latest ?? ""
        let home = state.map { URL(fileURLWithPath: $0.birdHome) } ?? Self.home
        let log = home.appendingPathComponent("log/update.log")
        try? FileManager.default.createDirectory(
            at: log.deletingLastPathComponent(), withIntermediateDirectories: true)
        FileManager.default.createFile(atPath: log.path, contents: nil)
        guard let handle = try? FileHandle(forWritingTo: log) else {
            updateError = "Could not write \(log.path)"
            return
        }
        defer { try? handle.close() }
        let process = Process()
        process.executableURL = bird
        process.arguments = ["self-update"]
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = handle
        process.standardError = handle
        var env = ProcessInfo.processInfo.environment
        env["NO_COLOR"] = "1"
        // Update this copy of the app, wherever it is.
        if Bundle.main.bundleURL.pathExtension == "app" {
            env["BIRD_APP"] = Bundle.main.bundlePath
        }
        process.environment = env
        // Only reached when this app survives the update (it failed, or this
        // copy of the app was not replaced).
        process.terminationHandler = { [weak self] finished in
            let status = finished.terminationStatus
            let output = (try? String(contentsOf: log, encoding: .utf8)) ?? ""
            Task { @MainActor in
                guard let self else { return }
                self.updating = false
                self.syncBusyState()
                self.updateLogTimer?.invalidate()
                self.updateLogTimer = nil
                self.updateLog = output
                UserDefaults.standard.removeObject(forKey: Self.installingKey)
                let lines = output.split(separator: "\n").map(String.init)
                if status != 0 {
                    let tail = lines.suffix(3).joined(separator: "\n")
                    self.updateError = "Update failed: \(tail)"
                    let errors = lines.filter { $0.hasPrefix("error:") }
                    self.updateOutcome = .failed(
                        (errors.isEmpty ? Array(lines.suffix(3)) : errors).joined(separator: "\n"))
                } else {
                    self.updateOutcome = .finished(
                        lines.filter { $0.hasPrefix("! ") }.map { String($0.dropFirst(2)) })
                }
                // Re-show the progress panel if the user closed it and an
                // error or warning needs attention.
                if !self.progressPanelOpen {
                    self.showUpdateProgress()
                }
                await self.refresh()
                await self.checkForUpdates()
            }
        }
        do {
            try process.run()
            updating = true
            syncBusyState()
            updateError = nil
            updatingTo = version
            updateLog = ""
            updateOutcome = nil
            updateLogURL = log
            UserDefaults.standard.set(version, forKey: Self.installingKey)
            // The log is a few lines; reading it a few times a second while
            // the update runs is what the progress window shows.
            updateLogTimer?.invalidate()
            updateLogTimer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self, let url = self.updateLogURL else { return }
                    let text = (try? String(contentsOf: url, encoding: .utf8)) ?? ""
                    if text != self.updateLog { self.updateLog = text }
                }
            }
            showUpdateProgress()
        } catch {
            updateError = "Could not start the update: \(error.localizedDescription)"
        }
    }

    // MARK: Update progress window

    func showUpdateProgress() {
        let panel = progressPanel ?? {
            let panel = NSPanel(
                contentRect: NSRect(x: 0, y: 0, width: 420, height: 220),
                styleMask: [.titled, .closable],
                backing: .buffered, defer: false)
            panel.title = "Software Update"
            panel.isReleasedWhenClosed = false
            let host = NSHostingController(rootView: UpdateProgressWindowContent(model: self))
            host.sizingOptions = .preferredContentSize
            panel.contentViewController = host
            let delegate = PanelCloseDelegate { [weak self] in
                MainActor.assumeIsolated {
                    guard let self else { return }
                    self.progressPanelOpen = false
                    if !self.updating { self.updateOutcome = nil }
                    self.updateActivationPolicy()
                }
            }
            self.progressPanelDelegate = delegate
            panel.delegate = delegate
            return panel
        }()
        progressPanel = panel
        progressPanelOpen = true
        updateActivationPolicy()
        panel.center()
        NSApp.activate(ignoringOtherApps: true)
        panel.makeKeyAndOrderFront(nil)
    }

    func closeUpdateProgress() {
        progressPanel?.close()
        updateOutcome = nil
    }

    func openUpdateLog() {
        guard let log = updateLogURL else { return }
        openInConsole(log)
    }

    /// After `bird self-update` restarted the app into the new version: say so,
    /// so the update doesn't just finish without a word.
    private func confirmFinishedUpdate() {
        guard let version = UserDefaults.standard.string(forKey: Self.installingKey) else { return }
        let runningBird = state?.birdVersion
        let runningApp = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
        let runningNightly: String? = (Bundle.main.object(forInfoDictionaryKey: "BirdNightlyCommit") as? String)
            .flatMap { $0.count >= 7 ? "nightly-\($0.prefix(7).lowercased())" : nil }
        let matched = runningBird == version || runningApp == version || runningNightly == version
        // Only clear once we know the installed version (or the app bundle itself matched);
        // if initial `bird state` failed transiently, keep it for the next launch/check.
        guard matched || state != nil else { return }
        UserDefaults.standard.removeObject(forKey: Self.installingKey)
        guard matched else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
            let alert = Self.makeAlert(
                title: "Bird \(version) is installed",
                text: "Bird and its menu bar app are up to date.",
                style: .informational)
            NSApp.activate(ignoringOtherApps: true)
            alert.runModal()
        }
    }

    // MARK: Launch at login

    var launchAtLogin: Bool {
        get { SMAppService.mainApp.status == .enabled }
        set {
            do {
                if newValue {
                    try SMAppService.mainApp.register()
                } else {
                    try SMAppService.mainApp.unregister()
                }
            } catch {
                self.error = "Launch at login: \(error.localizedDescription)"
            }
            objectWillChange.send()
        }
    }

    // MARK: Process

    struct Result {
        let status: Int32
        let out: String
        let err: String
        let timedOut: Bool
        let cancelled: Bool

        init(status: Int32, out: String, err: String, timedOut: Bool = false, cancelled: Bool = false) {
            self.status = status
            self.out = out
            self.err = err
            self.timedOut = timedOut
            self.cancelled = cancelled
        }
    }

    nonisolated static func run(
        _ executable: URL,
        _ args: [String],
        cwd: URL? = nil,
        timeout: TimeInterval? = nil,
        extraEnv: [String: String] = [:],
        onLine: (@Sendable (String) -> Void)? = nil
    ) async -> Result {
        final class RunState: @unchecked Sendable {
            let lock = NSLock()
            var outData = Data()
            var errData = Data()
            var timedOut = false
            var cancelled = false
            var processExited = false
            var terminationStatus: Int32 = 0
            var finished = false
            var timeoutItem: DispatchWorkItem?
            var killItem: DispatchWorkItem?
            var finishHook: (@Sendable () -> Void)?
            let process = Process()
        }

        let state = RunState()
        let process = state.process
        process.executableURL = executable
        process.arguments = args
        if let cwd { process.currentDirectoryURL = cwd }
        let outPipe = Pipe()
        let errPipe = Pipe()
        process.standardOutput = outPipe
        process.standardError = errPipe
        process.standardInput = FileHandle.nullDevice
        // NO_COLOR: plain text in error messages shown in the menu.
        var env = ProcessInfo.processInfo.environment
        env["NO_COLOR"] = "1"
        for (k, v) in extraEnv {
            env[k] = v
        }
        process.environment = env

        let terminate: @Sendable (Bool) -> Void = { isTimeout in
            state.lock.lock()
            if state.finished {
                state.lock.unlock()
                return
            }
            let exited = state.processExited
            let finishHook = state.finishHook
            let running = process.isRunning
            let pid = process.processIdentifier
            if !exited && !running {
                // Either not launched yet (record cancellation for the post-run
                // check) or just exited before terminationHandler acquired the lock
                // (let terminationHandler report the real exit status).
                if !isTimeout {
                    state.cancelled = true
                }
                state.lock.unlock()
                return
            }
            if isTimeout {
                state.timedOut = true
            } else {
                state.cancelled = true
            }
            state.lock.unlock()
            if exited {
                // Process already exited (e.g. a grandchild kept a pipe open); stop waiting.
                finishHook?()
                return
            }
            process.terminate()
            let kill = DispatchWorkItem {
                state.lock.lock()
                let done = state.finished
                state.lock.unlock()
                if !done && process.isRunning && pid > 0 {
                    Darwin.kill(pid, SIGKILL)
                }
            }
            state.lock.lock()
            state.killItem = kill
            state.lock.unlock()
            DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 1.0, execute: kill)
        }

        return await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                let outHandle = outPipe.fileHandleForReading
                let errHandle = errPipe.fileHandleForReading
                let group = DispatchGroup()

                let finish: @Sendable () -> Void = {
                    state.lock.lock()
                    if state.finished {
                        state.lock.unlock()
                        return
                    }
                    state.finished = true
                    state.finishHook = nil
                    state.timeoutItem?.cancel()
                    state.killItem?.cancel()
                    let out = String(decoding: state.outData, as: UTF8.self)
                    var err = String(decoding: state.errData, as: UTF8.self)
                    let timedOut = state.timedOut
                    let cancelled = state.cancelled
                    let status = state.terminationStatus
                    state.lock.unlock()

                    if timedOut || cancelled {
                        // Unblock reader threads immediately if a grandchild kept pipes open.
                        try? outHandle.close()
                        try? errHandle.close()
                    }

                    if timedOut {
                        let cmd = ([executable.lastPathComponent] + args).joined(separator: " ")
                        let note = "Timed out waiting for `\(cmd)`."
                        err = err.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                            ? note
                            : "\(err.trimmingCharacters(in: .whitespacesAndNewlines))\n\(note)"
                        continuation.resume(returning: Result(status: -2, out: out, err: err, timedOut: true))
                    } else if cancelled {
                        continuation.resume(returning: Result(status: -3, out: out, err: "Cancelled", cancelled: true))
                    } else {
                        continuation.resume(returning: Result(status: status, out: out, err: err))
                    }
                }

                state.lock.lock()
                state.finishHook = finish
                let alreadyCancelled = state.cancelled
                state.lock.unlock()
                if alreadyCancelled {
                    try? outHandle.close()
                    try? errHandle.close()
                    finish()
                    return
                }

                // Enter before process.run() so group.notify in terminationHandler
                // always waits for both pipe readers to reach EOF on normal exit.
                group.enter()
                group.enter()

                process.terminationHandler = { finishedProcess in
                    state.lock.lock()
                    state.processExited = true
                    state.terminationStatus = finishedProcess.terminationStatus
                    let aborted = state.timedOut || state.cancelled
                    state.lock.unlock()

                    if aborted {
                        // Skip waiting on pipes in case a grandchild kept them open.
                        finish()
                    } else {
                        group.notify(queue: DispatchQueue.global(qos: .utility)) {
                            finish()
                        }
                    }
                }

                if let timeout {
                    let item = DispatchWorkItem { terminate(true) }
                    state.lock.lock()
                    state.timeoutItem = item
                    state.lock.unlock()
                    DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + timeout, execute: item)
                }

                do {
                    try process.run()
                } catch {
                    group.leave()
                    group.leave()
                    try? outHandle.close()
                    try? errHandle.close()
                    state.lock.lock()
                    state.finished = true
                    state.finishHook = nil
                    state.timeoutItem?.cancel()
                    state.killItem?.cancel()
                    state.lock.unlock()
                    continuation.resume(returning: Result(status: -1, out: "", err: error.localizedDescription))
                    return
                }

                func startReader(_ handle: FileHandle, isError: Bool) {
                    DispatchQueue.global(qos: .utility).async {
                        defer {
                            try? handle.close()
                            group.leave()
                        }
                        var lineBuffer = Data()
                        while true {
                            // Use throwing read(upToCount:) instead of availableData,
                            // which raises an uncatchable ObjC exception on closed/bad FDs.
                            guard let chunk = try? handle.read(upToCount: 65536), !chunk.isEmpty else {
                                break
                            }
                            state.lock.lock()
                            if isError {
                                state.errData.append(chunk)
                            } else {
                                state.outData.append(chunk)
                            }
                            state.lock.unlock()
                            if let onLine {
                                lineBuffer.append(chunk)
                                while let sep = lineBuffer.firstIndex(where: { $0 == 0x0A || $0 == 0x0D }) {
                                    let slice = lineBuffer[..<sep]
                                    lineBuffer.removeSubrange(...sep)
                                    if !slice.isEmpty {
                                        onLine(String(decoding: slice, as: UTF8.self))
                                    }
                                }
                            }
                        }
                        if let onLine, !lineBuffer.isEmpty {
                            onLine(String(decoding: lineBuffer, as: UTF8.self))
                        }
                    }
                }

                startReader(outHandle, isError: false)
                startReader(errHandle, isError: true)

                // If cancellation arrived in the window between the pre-run check
                // and process.run(), terminate now.
                state.lock.lock()
                let cancelledDuringLaunch = state.cancelled
                state.lock.unlock()
                if cancelledDuringLaunch {
                    terminate(false)
                }
            }
        } onCancel: {
            terminate(false)
        }
    }
}

private final class PanelCloseDelegate: NSObject, NSWindowDelegate {
    let onClose: () -> Void
    init(onClose: @escaping () -> Void) { self.onClose = onClose }
    func windowWillClose(_ notification: Notification) { onClose() }
}
