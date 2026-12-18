import SwiftUI

/// A PHP version, installed or available to install.
struct PhpRow: Identifiable {
    var id: String { minor }
    let minor: String
    let installed: PhpVersion?
    let latest: String?
}

final class PhpUI: ObservableObject {
    @Published var removeCandidate: String?

    /// Selected in the list instead of a minor version: what they all share.
    static let all = "all"
}

struct PhpPane: View {
    @ObservedObject var model: BirdModel
    let state: BirdState
    @StateObject private var ui = PhpUI()

    private var rows: [PhpRow] {
        var minors = Set(state.phpVersions.map(\.minor))
        for a in model.available ?? [] { minors.insert(a.minor) }
        return minors
            .sorted { $0.compare($1, options: .numeric) == .orderedDescending }
            .map { minor in
                PhpRow(
                    minor: minor,
                    installed: state.phpVersions.first { $0.minor == minor },
                    latest: model.available?.first { $0.minor == minor }?.version)
            }
    }

    private var actions: [HeaderAction] {
        let updatingAll = model.phpProgress?.action == .updateAll
        guard updatingAll || !model.updates.isEmpty else { return [] }
        return [
            HeaderAction(
                title: updatingAll ? "Updating…" : "Update All",
                icon: "arrow.down.circle",
                help: "Install every PHP update",
                prominent: true,
                disabled: model.isBusy
            ) {
                model.updateAllPhp()
            },
        ]
    }

    var body: some View {
        Page(pane: .php, actions: actions, refresh: {
            await model.refresh()
            await model.loadAvailable()
        }) {
            VStack(spacing: 0) {
                if let progress = model.phpProgress {
                    PhpProgressBanner(progress: progress)
                    Divider()
                }
                ListDetail {
                    list
                } detail: {
                    if let row = rows.first(where: { $0.id == model.selectedPhp }) {
                        if let installed = row.installed {
                            PhpDetail(
                                model: model, state: state, php: installed, update: model.updates[row.minor]
                            ) { ui.removeCandidate = row.minor }
                                .id(row.id)
                        } else {
                            missing(row)
                        }
                    } else {
                        PhpShared(model: model, state: state)
                    }
                }
            }
        }
        .task { await model.loadAvailable() }
        .confirmationDialog(
            "Remove PHP \(ui.removeCandidate ?? "")?",
            isPresented: Binding(
                get: { ui.removeCandidate != nil },
                set: { if !$0 { ui.removeCandidate = nil } }),
            presenting: ui.removeCandidate
        ) { minor in
            Button("Remove", role: .destructive) {
                model.removePhp(minor)
            }
        } message: { minor in
            let users = state.sites.filter { $0.php == minor }.map(\.domain)
            Text(users.isEmpty
                ? "Its php.ini and conf.d are deleted too."
                : "Used by \(users.joined(separator: ", ")). Its php.ini and conf.d are deleted too.")
        }
    }

    private var list: some View {
        List(selection: Binding(get: { model.selectedPhp }, set: { if let id = $0 { model.selectedPhp = id } })) {
            VStack(alignment: .leading, spacing: 2) {
                Text("All versions").fontWeight(.medium)
                Text("Global version, Opcache, Xdebug and limits")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
            }
            .paneRow()
            .tag(PhpUI.all)
            GroupLabel(title: "Installed").paneLabel()
            let installed = rows.filter { $0.installed != nil }
            if installed.isEmpty {
                Text("None installed")
                    .font(.callout)
                    .foregroundStyle(.tertiary)
                    .paneRow()
                    .notSelectable()
            } else {
                ForEach(installed) { row in
                    if let php = row.installed {
                        PhpInstalledRow(
                            php: php, isGlobal: state.php == php.minor, inUse: state.usesPool(php.minor),
                            update: model.updates[php.minor],
                            progress: model.phpProgress
                        )
                        .paneRow()
                        .tag(row.id)
                    }
                }
            }
            let others = rows.filter { $0.installed == nil }
            if !others.isEmpty {
                GroupLabel(title: "Not installed").paneLabel()
                ForEach(others) { row in
                    let installing = model.phpProgress?.isInstalling(row.minor) == true
                    HStack(spacing: 8) {
                        Text("PHP \(row.minor)")
                            .foregroundStyle(installing ? .primary : .secondary)
                        Spacer(minLength: 4)
                        if installing {
                            ProgressView().controlSize(.mini)
                            Text("Installing…")
                                .font(.system(size: 11, weight: .medium))
                                .foregroundStyle(Color.accentColor)
                        }
                    }
                    .paneRow()
                    .tag(row.id)
                }
            } else if model.loadingAvailable && model.available == nil {
                GroupLabel(title: "Not installed").paneLabel()
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Loading…").font(.callout).foregroundStyle(.secondary)
                }
                .paneRow()
                .notSelectable()
            } else if let err = model.availableError, model.available == nil {
                GroupLabel(title: "Not installed").paneLabel()
                VStack(alignment: .leading, spacing: 6) {
                    Text(err)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(3)
                    Button("Try Again") { Task { await model.loadAvailable() } }
                        .buttonStyle(.link)
                        .font(.caption)
                }
                .paneRow()
                .notSelectable()
            }
        }
        .paneList()
        .padding(.top, 8)
    }

    private func missing(_ row: PhpRow) -> some View {
        let installing = model.phpProgress?.isInstalling(row.minor) == true
        return EmptyPane(
            icon: Pane.php.icon, title: "PHP \(row.minor) is not installed",
            text: "Sites can use it as soon as it is installed. The global version stays as it is."
        ) {
            Button(installing ? "Installing…" : (row.latest.map { "Install \($0)" } ?? "Install")) {
                model.installPhp(row.minor)
            }
            .buttonStyle(.borderedProminent)
            .disabled(model.isBusy)
        }
    }
}

private struct PhpProgressBanner: View {
    let progress: PhpTaskProgress

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(progress.title)
                    .font(.callout.weight(.semibold))
                Spacer(minLength: 12)
                Text(progress.detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            if let fraction = progress.fraction {
                ProgressView(value: fraction)
                    .progressViewStyle(.linear)
            } else {
                ProgressView()
                    .progressViewStyle(.linear)
            }
        }
        .padding(.vertical, 10)
        .padding(.horizontal, 16)
        .background(Color.accentColor.opacity(0.08))
    }
}

extension BirdState {
    /// Whether web requests have started PHP `minor`.
    func usesPool(_ minor: String) -> Bool {
        (daemon?.fpm ?? []).contains { $0.version == minor || $0.version == "\(minor)-xdebug" }
    }
}

private struct PhpInstalledRow: View {
    let php: PhpVersion
    let isGlobal: Bool
    let inUse: Bool
    let update: String?
    let progress: PhpTaskProgress?

    var body: some View {
        HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text("PHP \(php.minor)").fontWeight(.medium)
                    if isGlobal { Tag(text: "Global") }
                }
                Text(inUse ? "\(php.version) · in use" : php.version)
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
            }
            Spacer(minLength: 4)
            if progress?.isUpdating(php.minor) == true {
                HStack(spacing: 5) {
                    ProgressView().controlSize(.mini)
                    Text("Updating…")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(Color.accentColor)
                }
            } else if progress?.isRemoving(php.minor) == true {
                HStack(spacing: 5) {
                    ProgressView().controlSize(.mini)
                    Text("Removing…")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(.secondary)
                }
            } else if progress?.completed.contains(php.minor) == true {
                HStack(spacing: 4) {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(.green)
                    Text("Updated")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(.green)
                }
            } else if let update {
                // The same version again is a new build of it (other
                // extensions or fixes in Bird's build).
                Text(update == php.version ? "New build" : "↑ \(update)")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(.orange)
            }
        }
    }
}

// MARK: - One version

private struct PhpDetail: View {
    @ObservedObject var model: BirdModel
    let state: BirdState
    let php: PhpVersion
    let update: String?
    let remove: () -> Void

    private var isGlobal: Bool { state.php == php.minor }
    private var users: [Site] { state.sites.filter { $0.php == php.minor } }
    private var isUpdating: Bool { model.phpProgress?.isUpdating(php.minor) == true }
    private var isRemoving: Bool { model.phpProgress?.isRemoving(php.minor) == true }

    var body: some View {
        DetailPage(title: "PHP \(php.minor)", tag: isGlobal ? "Global" : nil) {
            Text(status)
        } actions: {
            if isUpdating {
                Button("Updating…") {}
                    .buttonStyle(.borderedProminent)
                    .disabled(true)
            } else if let update {
                Button(update == php.version ? "Update Build" : "Update to \(update)") {
                    model.updatePhp(php.minor)
                }
                .buttonStyle(.borderedProminent)
                .disabled(model.isBusy)
                .help(update == php.version
                    ? "Bird has rebuilt PHP \(php.version), e.g. with fixes or other extensions"
                    : "Install PHP \(update)")
            }
            if !isGlobal {
                Button("Make Global") { model.perform("use", php.minor) }
                    .disabled(model.isBusy)
                    .help("Use it for the php command and every site that does not pin another version")
            }
            MoreMenu {
                Button("Copy Version") { model.copy(php.version) }
                Divider()
                Button("Remove…", action: remove).disabled(model.isBusy)
            }
        } content: {
            Card(title: "Limits", footer: "An empty field uses the value shown in it, set for all versions or in php.ini. Press Return or Save to apply.") {
                LimitRow(
                    title: "Memory limit", caption: "For PHP \(php.minor) only, in MB; -1 for no limit.",
                    value: php.memoryMbOverride, placeholder: state.phpMemoryMb ?? php.memoryMb,
                    allowUnlimited: true, disabled: model.isBusy
                ) { await model.setLimitAsync("--memory", $0, php: php.minor) }
                Divider()
                LimitRow(
                    title: "Largest upload", caption: "For PHP \(php.minor) only, in MB.",
                    value: php.uploadMbOverride, placeholder: state.phpUploadMb ?? php.uploadMb,
                    allowUnlimited: false, disabled: model.isBusy
                ) { await model.setLimitAsync("--upload", $0, php: php.minor) }
            }
            if !users.isEmpty {
                Card(title: "Used by \(counted(users.count, "site", "sites"))") {
                    ForEach(users) { site in
                        if site.id != users.first?.id { Divider() }
                        HStack {
                            Text(site.domain)
                            Spacer()
                            if site.phpSource != "global" {
                                Text(site.phpSource == "isolated" ? "Pinned" : ".php-version")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .cardRow()
                    }
                }
            }
        }
    }

    private var status: String {
        var parts = [php.version]
        if php.source != "bird" { parts.append("installed from \(php.source)") }
        if state.usesPool(php.minor) { parts.append("in use") }
        if isUpdating {
            parts.append("updating…")
        } else if isRemoving {
            parts.append("removing…")
        } else if let update {
            parts.append(update == php.version ? "new build available" : "\(update) available")
        } else if model.available != nil {
            parts.append("up to date")
        }
        return parts.joined(separator: " · ")
    }
}

// MARK: - All versions

/// What every PHP version shares: which one is global, Opcache, Xdebug and
/// the limits (`bird php:limits`).
private struct PhpShared: View {
    @ObservedObject var model: BirdModel
    let state: BirdState

    /// The global version, whose own limits show when Bird sets none.
    private var global: PhpVersion? {
        state.phpVersions.first { $0.minor == state.php } ?? state.phpVersions.last
    }

    var body: some View {
        DetailPage(title: "All versions") {
            Text("What every PHP version starts from.")
        } content: {
            Card {
                SettingRow(
                    title: "Global version",
                    caption: "For the php command, and sites that don't pin another."
                ) {
                    if state.phpVersions.isEmpty {
                        Text("None installed").foregroundStyle(.secondary)
                    } else {
                        Picker("Global version", selection: Binding(
                            get: { state.php ?? "" },
                            set: { if !$0.isEmpty { model.perform("use", $0) } }
                        )) {
                            ForEach(state.phpVersions.reversed()) { v in
                                Text("PHP \(v.minor)").tag(v.minor)
                            }
                        }
                        .labelsHidden()
                        .fixedSize()
                        .disabled(model.isBusy)
                    }
                }
                Divider()
                ToggleRow(
                    title: "Opcache",
                    caption: "Keeps compiled PHP in memory. Changed files are still noticed on every request.",
                    isOn: Binding(
                        get: { state.opcache },
                        set: { model.perform("opcache", $0 ? "on" : "off") }))
                    .disabled(model.isBusy)
                Divider()
                SettingRow(title: "Xdebug", caption: xdebugCaption) {
                    Picker("Xdebug", selection: Binding(
                        get: { state.xdebug },
                        set: { model.perform("xdebug", $0) }
                    )) {
                        Text("Off").tag("off")
                        Text("On trigger").tag("auto")
                        Text("Always").tag("on")
                    }
                    .labelsHidden()
                    .fixedSize()
                    .disabled(model.isBusy)
                }
            }
            Card(title: "Limits", footer: "An empty field uses the value in each version's php.ini. Press Return or Save to apply.") {
                LimitRow(
                    title: "Memory limit", caption: "The most a script may use, in MB; -1 for no limit.",
                    value: state.phpMemoryMb, placeholder: global?.memoryMb,
                    allowUnlimited: true, disabled: model.isBusy
                ) { await model.setLimitAsync("--memory", $0) }
                Divider()
                LimitRow(
                    title: "Largest upload", caption: "In MB. Form posts may be as large.",
                    value: state.phpUploadMb, placeholder: global?.uploadMb,
                    allowUnlimited: false, disabled: model.isBusy
                ) { await model.setLimitAsync("--upload", $0) }
            }
        }
    }

    private var xdebugCaption: String {
        switch state.xdebug {
        case "auto": "For requests from the Xdebug browser extension, or with ?XDEBUG_SESSION=1."
        case "on": "For every request. Pages load slower."
        default: "Not loaded for any request."
        }
    }
}

extension BirdModel {
    /// A limit in MB for all versions, or for one; nil removes it.
    func setLimitAsync(_ flag: String, _ mb: Int?, php: String? = nil) async -> Bool {
        var args = ["php:limits", flag, mb.map(String.init) ?? "default"]
        if let php { args += ["--php", php] }
        let result = await performAsync(args)
        return result.status == 0
    }
}

private final class LimitFieldUI: ObservableObject {
    @Published var text = ""
    @Published var validationError: String?
    var initialized = false
}

/// A title and caption on the left, a validated number field in MB on the right.
/// An empty field means "not set"; the placeholder shows what applies then.
private struct LimitRow: View {
    let title: String
    let caption: String
    let value: Int?
    let placeholder: Int?
    let allowUnlimited: Bool
    let disabled: Bool
    let set: (Int?) async -> Bool
    @StateObject private var ui = LimitFieldUI()

    private var savedText: String { value.map(String.init) ?? "" }

    private var hasChanges: Bool {
        ui.text.trimmingCharacters(in: .whitespacesAndNewlines) != savedText
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            SettingRow(title: title, caption: caption) {
                HStack(spacing: 6) {
                    TextField(
                        title,
                        text: $ui.text,
                        prompt: Text(placeholder.map { String($0) } ?? ""))
                        .labelsHidden()
                        .textFieldStyle(.roundedBorder)
                        .multilineTextAlignment(.trailing)
                        .frame(width: 80)
                        .disabled(disabled)
                        .onChange(of: ui.text) { _ in ui.validationError = nil }
                        .onSubmit(save)
                        .onExitCommand(perform: revert)
                    if hasChanges {
                        Button("Save", action: save)
                            .disabled(disabled)
                    }
                }
            }
            if let err = ui.validationError {
                ErrorText(error: err)
                    .padding(.horizontal, 14)
                    .padding(.bottom, 8)
            }
        }
        .onAppear {
            if !ui.initialized {
                ui.text = savedText
                ui.initialized = true
            }
        }
        .onChange(of: value) { next in
            ui.text = next.map(String.init) ?? ""
            ui.validationError = nil
        }
    }

    private func revert() {
        ui.text = savedText
        ui.validationError = nil
    }

    private func save() {
        guard !disabled else { return }
        let parsed = Validation.phpLimit(ui.text, allowUnlimited: allowUnlimited)
        if let err = parsed.error {
            ui.validationError = err
            return
        }
        guard parsed.value != value else {
            ui.text = savedText
            ui.validationError = nil
            return
        }
        Task {
            let ok = await set(parsed.value)
            if ok {
                ui.text = parsed.value.map(String.init) ?? ""
                ui.validationError = nil
            }
        }
    }
}
