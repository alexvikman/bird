import AppKit
import SwiftUI

/// Bird itself: how it starts, updates, where its files are, and about it.
struct SettingsPane: View {
    @ObservedObject var model: BirdModel
    let state: BirdState

    static let repository = "https://github.com/alexvikman/bird"

    var body: some View {
        Page(pane: .settings, refresh: model.refresh) {
            ScrollView {
                VStack(alignment: .leading, spacing: 24) {
                    Card(title: "General") {
                        ToggleRow(
                            title: "Open Bird at login",
                            caption: "Shows Bird in the menu bar. Your sites are served either way.",
                            isOn: Binding(get: { model.launchAtLogin }, set: { model.launchAtLogin = $0 }))
                        Divider()
                        SettingRow(title: "Terminal", caption: "Opens a site's folder.") {
                            Picker("Terminal", selection: Binding(
                                get: { model.terminal.id },
                                set: { id in
                                    if let app = TerminalApp.installed.first(where: { $0.id == id }) {
                                        model.terminal = app
                                    }
                                }
                            )) {
                                ForEach(TerminalApp.installed) { app in
                                    Text(app.name).tag(app.id)
                                }
                            }
                            .labelsHidden()
                            .fixedSize()
                        }
                        Divider()
                        SettingRow(title: "Domains", caption: "Change it with bird tld.") {
                            Text("*.\(state.tld)").foregroundStyle(.secondary)
                        }
                        Divider()
                        SettingRow(title: "Files", caption: "Bird's settings, certificates and PHP versions.") {
                            Button(abbreviate(state.birdHome)) { model.reveal(state.birdHome) }
                                .buttonStyle(.link)
                        }
                    }
                    Card(title: "Sharing", footer: sharedOtherwise) {
                        SettingRow(
                            title: "Only let in",
                            caption: "Email addresses that may use sites you share. They get a code by email. Empty lets in anyone with the address."
                        ) {
                            // Saved with Return or Save, so a half-typed address never is.
                            TextField("Only let in", text: mailBinding, prompt: Text("Anyone"))
                                .labelsHidden()
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 220)
                                .disabled(model.isBusy)
                                .onSubmit(saveMail)
                                .onExitCommand { model.mailDraft = nil }
                            if hasUnsavedMail {
                                Button("Save", action: saveMail)
                                    .disabled(model.isBusy)
                            }
                        }
                    }
                    Card(title: "Updates") {
                        UpdatesSection(model: model)
                    }
                    Card(title: "About", footer: "© 2026 Alexander Vikman. MIT License.") {
                        SettingRow(title: "Version", caption: built) {
                            Text(version).foregroundStyle(.secondary).textSelection(.enabled)
                        }
                        Divider()
                        link("GitHub", Self.repository)
                        Divider()
                        link("Release notes", "\(Self.repository)/releases")
                        Divider()
                        link("Report an issue", "\(Self.repository)/issues")
                        Divider()
                        link("License", "\(Self.repository)/blob/main/LICENSE")
                    }
                }
                .frame(maxWidth: Metrics.content, alignment: .leading)
                .padding(Metrics.side)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(NoInitialFocus())
            }
        }
    }

    private var savedMail: String { state.shareMail.joined(separator: ", ") }

    private var currentMail: String { model.mailDraft ?? savedMail }

    private var hasUnsavedMail: Bool {
        currentMail.trimmingCharacters(in: .whitespaces) != savedMail
    }

    private var mailBinding: Binding<String> {
        Binding(
            get: { currentMail },
            set: { next in
                model.mailDraft = next == savedMail ? nil : next
            })
    }

    /// Says so when open tunnels let in others than the setting: they keep
    /// what they were opened with.
    private var sharedOtherwise: String? {
        let sites = (state.daemon?.tunnels ?? [])
            .filter { Set($0.mail) != Set(state.shareMail) }
            .map { "\($0.site).\(state.tld) (\($0.mail.isEmpty ? "anyone" : $0.mail.joined(separator: ", ")))" }
        guard !sites.isEmpty else { return nil }
        return "Already shared, and still open to: \(sites.joined(separator: "; ")). Turn sharing off and on there to use this setting."
    }

    private func saveMail() {
        guard !model.isBusy else { return }
        let mail = currentMail.trimmingCharacters(in: .whitespaces)
        // "--": what is typed is an address, never an option.
        Task {
            let result = await model.performAsync(["share:mail", "--", mail.isEmpty ? "off" : mail])
            if result.status == 0 {
                model.mailDraft = nil
            }
        }
    }

    /// "0.4.6" or "nightly-abcdef1"; the app's own version too if it differs from bird's.
    private var version: String {
        if state.birdVersion.hasPrefix("nightly-") {
            if let commit = Bundle.main.object(forInfoDictionaryKey: "BirdNightlyCommit") as? String,
               commit.count >= 7
            {
                let appLabel = "nightly-\(commit.prefix(7).lowercased())"
                return appLabel == state.birdVersion ? state.birdVersion : "\(state.birdVersion) (app \(appLabel))"
            }
            return state.birdVersion
        }
        let app = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
        if let app, app != state.birdVersion {
            return "\(state.birdVersion) (app \(app))"
        }
        return state.birdVersion
    }

    /// When this copy of the app was built (its executable's date).
    private var built: String? {
        guard let path = Bundle.main.executablePath,
              let date = (try? FileManager.default.attributesOfItem(atPath: path))?[.modificationDate] as? Date
        else { return nil }
        return "Built \(date.formatted(date: .abbreviated, time: .shortened))"
    }

    private func link(_ title: String, _ url: String) -> some View {
        Button {
            model.open(url)
        } label: {
            HStack {
                Text(title)
                Spacer()
                Image(systemName: "arrow.up.right").font(.caption).foregroundStyle(.secondary)
            }
            .cardRow()
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(url)
    }
}

private struct UpdatesSection: View {
    @ObservedObject var model: BirdModel

    var body: some View {
        HStack(alignment: .center, spacing: 8) {
            status
            Spacer()
            if model.updating {
                Button("Show Progress…") { model.showUpdateProgress() }
            } else if model.update?.available == true {
                // Through the same dialog as the menu: notes, then Install / Later / Skip.
                Button("Update…") { model.presentUpdate() }
                    .buttonStyle(.borderedProminent)
            }
            Button("Check Now") { model.checkForUpdatesInteractively() }
                .disabled(model.checkingForUpdate || model.updating)
        }
        .cardRow()
        if let error = model.updateError {
            Divider()
            ErrorText(error: error).cardRow()
        }
        Divider()
        SettingRow(title: "Update channel", caption: channelCaption) {
            Picker("Update channel", selection: Binding(
                get: { model.updateChannel },
                set: { next in
                    guard next != model.updateChannel else { return }
                    model.setUpdateChannel(next)
                }
            )) {
                Text("Stable").tag("stable")
                Text("Nightly").tag("nightly")
            }
            .labelsHidden()
            .fixedSize()
            .disabled(model.isBusy || model.checkingForUpdate)
        }
        Divider()
        ToggleRow(
            title: "Check for updates automatically",
            caption: "At launch and once a day. Nothing is installed without a click.",
            isOn: Binding(get: { model.checkOnLaunch }, set: { model.checkOnLaunch = $0 }))
    }

    private var channelCaption: String {
        model.updateChannel == "nightly"
            ? "Rolling pre-releases built from main. Switch back to Stable anytime."
            : "Tagged releases only. Switch to Nightly to try upcoming changes."
    }

    @ViewBuilder
    private var status: some View {
        if model.updating {
            progress("Updating… Bird restarts when it is done.")
        } else if model.checkingForUpdate {
            progress("Checking for updates…")
        } else if let update = model.update {
            if update.available, let latest = update.latest {
                Label("Bird \(latest) is available", systemImage: "arrow.down.circle.fill")
                    .foregroundStyle(.orange)
            } else {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Bird is up to date")
                    if let checked = model.lastUpdateCheck {
                        Text("Checked \(checked.formatted(date: .omitted, time: .shortened))")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        } else {
            Text("Not checked yet").foregroundStyle(.secondary)
        }
    }

    private func progress(_ text: String) -> some View {
        HStack(spacing: 6) {
            ProgressView().controlSize(.small)
            Text(text).foregroundStyle(.secondary)
        }
    }
}
