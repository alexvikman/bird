import AppKit
import SwiftUI

final class SitesUI: ObservableObject {
    @Published var query = ""
    @Published var unlinkCandidate: Site?
    @Published var forgetCandidate: String?
}

/// The sites of one parked folder, or the linked ones.
private struct SiteGroup: Identifiable {
    var id: String { folder ?? title }
    let title: String
    /// The parked folder the sites are in; nil for linked sites.
    let folder: String?
    let sites: [Site]
}

struct SitesPane: View {
    @ObservedObject var model: BirdModel
    let state: BirdState
    @StateObject private var ui = SitesUI()

    var body: some View {
        Page(
            pane: .sites,
            actions: [
                HeaderAction(
                    title: "Park Folder…", icon: "folder.badge.plus",
                    help: "Serve every project in a folder as <project>.\(state.tld)",
                    disabled: model.isBusy,
                    run: parkFolder),
                HeaderAction(
                    title: "Link Site…", icon: "plus",
                    help: "Serve one project folder as <folder>.\(state.tld)",
                    disabled: model.isBusy,
                    run: linkFolder),
            ],
            refresh: model.refresh
        ) {
            if state.sites.isEmpty && state.paths.isEmpty {
                EmptyPane(
                    icon: Pane.sites.icon, title: "No sites yet",
                    text: "Link a project to serve it as <folder>.\(state.tld), or park a folder to serve every project in it. Nothing in them is changed."
                ) {
                    Button("Park Folder…", action: parkFolder)
                        .disabled(model.isBusy)
                    Button("Link Site…", action: linkFolder)
                        .buttonStyle(.borderedProminent)
                        .disabled(model.isBusy)
                }
            } else {
                ListDetail {
                    list
                } detail: {
                    if let site = selected {
                        SiteDetail(model: model, state: state, site: site) { ui.unlinkCandidate = site }
                            .id(site.id)
                    } else {
                        Text(state.sites.isEmpty ? "No projects in your parked folders yet" : "No site matches")
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .confirmationDialog(
            "Unlink \(ui.unlinkCandidate?.domain ?? "")?",
            isPresented: Binding(
                get: { ui.unlinkCandidate != nil },
                set: { if !$0 { ui.unlinkCandidate = nil } }),
            presenting: ui.unlinkCandidate
        ) { site in
            Button("Unlink", role: .destructive) { model.perform("unlink", "--", site.name) }
        } message: { site in
            Text("Bird stops serving \(site.domain). The folder \(abbreviate(site.path)) is not touched.")
        }
        .confirmationDialog(
            "Stop serving \(abbreviate(ui.forgetCandidate ?? ""))?",
            isPresented: Binding(
                get: { ui.forgetCandidate != nil },
                set: { if !$0 { ui.forgetCandidate = nil } }),
            presenting: ui.forgetCandidate
        ) { folder in
            Button("Stop Serving", role: .destructive) { model.perform("forget", "--", folder) }
        } message: { _ in
            Text("The projects in it are no longer sites. Nothing is deleted.")
        }
    }

    // MARK: List

    private var list: some View {
        VStack(spacing: 0) {
            FilterField(prompt: "Filter sites", text: $ui.query)
                .padding(.horizontal, 16)
                .padding(.top, 14)
                .padding(.bottom, 6)
            List(selection: Binding(get: { selected?.id }, set: { if let id = $0 { model.selectedSite = id } })) {
                ForEach(groups) { group in
                    header(group).paneLabel(first: group.id == groups.first?.id)
                    ForEach(group.sites) { site in
                        SiteRow(site: site, tunnel: state.tunnel(site.name)).paneRow().tag(site.id)
                    }
                    if group.sites.isEmpty {
                        Text("No projects in this folder")
                            .font(.callout)
                            .foregroundStyle(.tertiary)
                            .paneRow()
                            .notSelectable()
                    }
                }
            }
            .paneList()
            .contextMenu(forSelectionType: Site.ID.self) { ids in
                if let site = site(ids.first) {
                    let exists = site.pathExists
                    Button("Open in Browser") { model.open(site.url) }
                    Button("Show in Finder") { model.reveal(site.path) }
                        .disabled(!exists)
                    Button("Open in \(model.terminal.name)") { model.openInTerminal(site.path) }
                        .disabled(!exists)
                    Button("Copy URL") { model.copy(site.url) }
                    if let tunnel = state.tunnel(site.name) {
                        Divider()
                        if tunnel.ready != false {
                            Button("Open Public URL") { model.open(tunnel.url) }
                            Button("Copy Public URL") { model.copy(tunnel.url) }
                        }
                        Button("Stop Sharing") { model.unshare(site.name) }
                            .disabled(model.isBusy || model.closing.contains(site.name))
                    } else if state.running {
                        Divider()
                        Button("Share on the Internet") { model.share(site.name) }
                            .disabled(model.isBusy || model.opening.contains(site.name))
                    }
                    if site.kind == "linked" {
                        Divider()
                        Button("Unlink…") { ui.unlinkCandidate = site }
                            .disabled(model.isBusy)
                    }
                }
            } primaryAction: { ids in
                ids.compactMap { site($0) }.forEach { model.open($0.url) }
            }
        }
    }

    private func header(_ group: SiteGroup) -> some View {
        HStack {
            GroupLabel(title: group.title, count: group.sites.count)
            Spacer()
            if let folder = group.folder {
                Menu {
                    Button("Show in Finder") { model.reveal(folder) }
                    Divider()
                    Button("Stop Serving Folder…") { ui.forgetCandidate = folder }
                        .disabled(model.isBusy)
                } label: {
                    Image(systemName: "ellipsis")
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .help("The parked folder \(abbreviate(folder))")
                .accessibilityLabel("Parked folder")
            }
        }
    }

    private var matching: [Site] {
        let q = ui.query.trimmingCharacters(in: .whitespaces).lowercased()
        let sites = q.isEmpty
            ? state.sites
            : state.sites.filter { $0.domain.lowercased().contains(q) || $0.path.lowercased().contains(q) }
        return sites.sorted { $0.domain.localizedStandardCompare($1.domain) == .orderedAscending }
    }

    private var groups: [SiteGroup] {
        let sites = matching
        let filtering = !ui.query.trimmingCharacters(in: .whitespaces).isEmpty
        func parent(_ site: Site) -> String { (site.path as NSString).deletingLastPathComponent }

        let shared = sites.filter { state.tunnel($0.name) != nil }
        let sharedNames = Set(shared.map(\.name))
        let rest = sites.filter { !sharedNames.contains($0.name) }

        var groups: [SiteGroup] = []
        if !shared.isEmpty {
            groups.append(SiteGroup(title: "Shared", folder: nil, sites: shared))
        }
        groups += [
            SiteGroup(title: "Linked", folder: nil, sites: rest.filter { $0.kind == "linked" }),
        ].filter { !$0.sites.isEmpty }
        // A parked folder is listed without projects too: it is still served.
        groups += state.paths.map { folder in
            SiteGroup(
                title: abbreviate(folder), folder: folder,
                sites: rest.filter { $0.kind == "parked" && parent($0) == folder })
        }.filter { !filtering || !$0.sites.isEmpty }
        let other = rest.filter { $0.kind == "parked" && !state.paths.contains(parent($0)) }
        if !other.isEmpty {
            groups.append(SiteGroup(title: "Parked", folder: nil, sites: other))
        }
        return groups
    }

    /// The chosen site, or the first one in the list.
    private var selected: Site? {
        let sites = groups.flatMap(\.sites)
        return sites.first { $0.id == model.selectedSite } ?? sites.first
    }

    private func site(_ id: Site.ID?) -> Site? {
        state.sites.first { $0.id == id }
    }

    // MARK: Adding

    private func linkFolder() {
        choose(prompt: "Link", message: "Choose a project folder. It is served as <folder name>.\(state.tld).") {
            model.perform(["link"], cwd: $0)
        }
    }

    private func parkFolder() {
        choose(
            prompt: "Park",
            message: "Choose a folder of projects. Each project in it is served as <project>.\(state.tld)."
        ) {
            model.perform("park", "--", $0.path)
        }
    }

    private func choose(prompt: String, message: String, then: (URL) -> Void) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.prompt = prompt
        panel.message = message
        if panel.runModal() == .OK, let url = panel.url { then(url) }
    }
}

/// A search field for a list (⌘F).
struct FilterField: View {
    let prompt: String
    @Binding var text: String
    @FocusState private var focused: Bool

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
            TextField(prompt, text: $text)
                .textFieldStyle(.plain)
                .focused($focused)
                .onExitCommand { text = "" }
            if !text.isEmpty {
                Button { text = "" } label: { Image(systemName: "xmark.circle.fill") }
                    .buttonStyle(.plain)
                    .foregroundStyle(.secondary)
                    .help("Clear")
            }
        }
        .padding(.horizontal, 8)
        .frame(height: 28)
        .background(RoundedRectangle(cornerRadius: 7, style: .continuous).fill(Color.primary.opacity(0.05)))
        .background {
            Button("") { focused = true }
                .keyboardShortcut("f")
                .opacity(0)
                .accessibilityHidden(true)
        }
    }
}

private struct SiteRow: View {
    let site: Site
    let tunnel: Tunnel?

    var body: some View {
        HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text(site.domain)
                    .fontWeight(.medium)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(abbreviate(site.path))
                    .font(.system(size: 11))
                    .foregroundStyle(site.pathExists ? Color.secondary : Color.orange)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 4)
            if !site.pathExists {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(.orange)
                    .help("Folder not found on disk")
            }
            if let tunnel {
                SharedBadge(tunnel: tunnel)
            }
            if site.secure {
                Image(systemName: "lock.fill")
                    .font(.system(size: 10))
                    .foregroundStyle(.secondary)
                    .help("HTTP redirects to HTTPS")
            }
            // Only what differs from the global version stands out.
            Text(site.php ?? "–")
                .font(.system(size: 12, weight: special ? .semibold : .regular).monospacedDigit())
                .foregroundStyle(site.phpInstalled ? (special ? .primary : .secondary) : Color.red)
                .help(phpHelp)
        }
    }

    private var special: Bool { site.phpSource == "isolated" || site.phpSource == "php-version-file" }

    private var phpHelp: String {
        guard site.phpInstalled else { return "PHP \(site.php ?? "") is not installed" }
        switch site.phpSource {
        case "isolated": return "Pinned for this site"
        case "php-version-file": return "From the project's .php-version file"
        default: return "The global PHP version"
        }
    }
}

// MARK: - Sharing

/// Compact pill shown on site and proxy rows while shared over a tunnel.
struct SharedBadge: View {
    let tunnel: Tunnel

    private var starting: Bool { tunnel.ready == false }

    var body: some View {
        HStack(spacing: 4) {
            Circle()
                .fill(starting ? Color.orange : Color.accentColor)
                .frame(width: 6, height: 6)
            Text(starting ? "Starting" : "Shared")
                .font(.system(size: 10, weight: .semibold))
        }
        .foregroundStyle(starting ? Color.orange : Color.accentColor)
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(
            Capsule()
                .fill((starting ? Color.orange : Color.accentColor).opacity(0.14)))
        .help(starting
            ? "Waiting for Cloudflare tunnel address…"
            : "Shared at \(tunnel.url)")
    }
}

/// Card rows that put a site or proxy on the internet (`bird share`), and
/// show its address while it is there.
struct ShareRows: View {
    @ObservedObject var model: BirdModel
    let state: BirdState
    let name: String

    var body: some View {
        let tunnel = state.tunnel(name)
        let opening = model.opening.contains(name)
        let closing = model.closing.contains(name)
        let toggling = opening || closing

        SettingRow(
            title: "Share on the internet",
            caption: caption(tunnel)
        ) {
            if toggling { ProgressView().controlSize(.small) }
            Toggle("Share on the internet", isOn: Binding(
                get: { (tunnel != nil || opening) && !closing },
                set: { if $0 { model.share(name) } else { model.unshare(name) } }))
                .labelsHidden()
                .toggleStyle(.switch)
                .controlSize(.small)
                .disabled(toggling || !state.running || model.isBusy)
        }
        if tunnel?.ready == false && !closing {
            // Opened too early, the address stays unknown to this computer
            // for a while; so it isn't shown before it works.
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Waiting for Cloudflare… This can take some minutes.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                Spacer(minLength: 8)
            }
            .cardRow()
            .padding(.top, -8)
        } else if let url = tunnel?.url, !closing {
            HStack(spacing: 8) {
                Text(url)
                    .font(.callout)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
                Spacer(minLength: 8)
                Button("Copy") { model.copy(url) }
                Button("Open") { model.open(url) }
            }
            .controlSize(.small)
            .cardRow()
            .padding(.top, -8)
        }
    }

    private func caption(_ tunnel: Tunnel?) -> String {
        if !state.running {
            return "Start Bird to share this site on the internet."
        }
        guard let tunnel else {
            if let shareDomain = state.shareDomain, !shareDomain.isEmpty {
                return "At https://<site>.\(shareDomain), through your Cloudflare tunnel."
            }
            return "At a random address, through a Cloudflare tunnel."
        }
        let accessMail = state.shareAccessMail ?? []
        let who: String
        if !tunnel.mail.isEmpty {
            who = "Only \(tunnel.mail.joined(separator: ", ")) can use the site."
        } else if state.isOnNamedDomain(tunnel), !accessMail.isEmpty {
            who = "Only \(accessMail.joined(separator: ", ")) can use the site (Cloudflare Access)."
        } else {
            who = "Anyone with the address can use the site."
        }
        guard tunnel.ready == false else { return who }
        return who + " The address shows here when it works."
    }
}

// MARK: - Detail

private struct SiteDetail: View {
    @ObservedObject var model: BirdModel
    let state: BirdState
    let site: Site
    let unlink: () -> Void

    private var exists: Bool { site.pathExists }

    var body: some View {
        DetailPage(title: site.domain) {
            HStack(spacing: 8) {
                Text(abbreviate(site.path))
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
                if !exists {
                    Label("Folder not found", systemImage: "exclamationmark.triangle.fill")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.orange)
                }
            }
        } actions: {
            Button { model.open(site.url) } label: { Label("Open", systemImage: "safari") }
                .buttonStyle(.borderedProminent)
                .help("Open \(site.url)")
            Button { model.openInTerminal(site.path) } label: { Label("Terminal", systemImage: "terminal") }
                .disabled(!exists)
                .help(exists ? "Open the folder in \(model.terminal.name)" : "Folder not found")
            Button { model.reveal(site.path) } label: { Label("Finder", systemImage: "folder") }
                .disabled(!exists)
                .help(exists ? "Show the folder in Finder" : "Folder not found")
            MoreMenu {
                Button("Copy URL") { model.copy(site.url) }
                Button("Copy Path") { model.copy(site.path) }
                if site.kind == "linked" {
                    Divider()
                    Button("Unlink…", action: unlink)
                        .disabled(model.isBusy)
                }
            }
        } content: {
            Card {
                SettingRow(title: "PHP version", caption: phpCaption) {
                    Picker("PHP version", selection: php) {
                        Text(defaultLabel).tag("")
                        Divider()
                        ForEach(state.phpVersions.reversed()) { v in
                            Text(v.minor).tag(v.minor)
                        }
                        // A pin to a version that has since been removed.
                        if pinned, !site.phpInstalled, let missing = site.php {
                            Text("\(missing) (not installed)").tag(missing)
                        }
                    }
                    .labelsHidden()
                    .fixedSize()
                    .disabled(model.isBusy)
                }
                Divider()
                ToggleRow(
                    title: "Redirect to HTTPS",
                    caption: "HTTPS always works. This also sends http:// there.",
                    isOn: Binding(
                        get: { site.secure },
                        set: { model.perform($0 ? "secure" : "unsecure", "--", site.name) }))
                    .disabled(model.isBusy)
                Divider()
                ShareRows(model: model, state: state, name: site.name)
                Divider()
                SettingRow(title: "Source", caption: sourceCaption) {
                    Text(site.kind == "linked" ? "Linked" : "Parked").foregroundStyle(.secondary)
                }
            }
        }
    }

    private var pinned: Bool { site.phpSource == "isolated" }

    /// The pinned version, or "" for the default.
    private var php: Binding<String> {
        Binding(
            get: { pinned ? site.php ?? "" : "" },
            set: { version in
                if version.isEmpty {
                    model.perform("unisolate", "--site", site.name)
                } else {
                    model.perform("isolate", version, "--site", site.name)
                }
            })
    }

    private var defaultLabel: String {
        pinned ? "Default" : "Default (\(site.php ?? "–"))"
    }

    private var phpCaption: String {
        if let php = site.php, !site.phpInstalled { return "PHP \(php) is not installed." }
        switch site.phpSource {
        case "isolated": return "Pinned for this site."
        case "php-version-file": return "From the project's .php-version file."
        case "none": return "No PHP version is installed."
        default: return "Follows the global version."
        }
    }

    private var sourceCaption: String {
        site.kind == "linked"
            ? "This folder is served on its own."
            : "Served because it is in \(abbreviate((site.path as NSString).deletingLastPathComponent))."
    }
}
