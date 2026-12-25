import SwiftUI

/// One check of `bird doctor --json`.
struct DoctorCheck: Decodable {
    enum Outcome: String, Decodable, Equatable {
        case ok, warning, problem

        init(from decoder: Decoder) throws {
            let raw = try decoder.singleValueContainer().decode(String.self)
            // Fall back to warning if a newer `bird` CLI adds an outcome.
            self = Outcome(rawValue: raw) ?? .warning
        }
    }

    /// What Bird can do about it here.
    enum Fix: String, Decodable, Equatable {
        case addToPath = "add-to-path", php, start, restart, install
    }

    let outcome: Outcome
    private let title: String
    private let advice: String?
    let fix: Fix?

    private enum CodingKeys: String, CodingKey {
        case outcome, title, advice, fix
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        outcome = try c.decode(Outcome.self, forKey: .outcome)
        title = try c.decode(String.self, forKey: .title)
        advice = try c.decodeIfPresent(String.self, forKey: .advice)
        // Ignore unknown fix actions from a newer `bird` CLI instead of
        // failing to decode the entire check list.
        if let rawFix = try c.decodeIfPresent(String.self, forKey: .fix) {
            fix = Fix(rawValue: rawFix)
        } else {
            fix = nil
        }
    }

    /// `php` at the start is a command: it keeps its small letter.
    var heading: String {
        (title.prefix(1).uppercased() + title.dropFirst()).replacingOccurrences(of: "`", with: "")
    }

    var explanation: String? {
        advice.map { ($0.prefix(1).uppercased() + $0.dropFirst()).replacingOccurrences(of: "`", with: "") }
    }
}

/// Whether Bird runs, and what `bird doctor` says about the rest.
struct DoctorPane: View {
    @ObservedObject var model: BirdModel
    let state: BirdState

    var body: some View {
        Page(pane: .doctor, refresh: check) {
            ScrollView {
                VStack(alignment: .leading, spacing: 24) {
                    summary
                    Card(title: "Service") {
                        SettingRow(title: state.running ? "Bird is running" : "Bird is stopped", caption: pools) {
                            HStack(spacing: 8) {
                                if state.running {
                                    Button("Restart") { model.perform("restart", "--daemon") }
                                    Button(model.runningAsService ? "Stop…" : "Stop") { model.stopService() }
                                } else if state.serviceInstalled {
                                    Button("Start…") { model.startService() }
                                }
                            }
                            .disabled(model.isBusy)
                        }
                        Divider()
                        SettingRow(title: "Log", caption: abbreviate(state.log)) {
                            Button("Open in Console") { model.openLog() }
                        }
                    }
                    if let checks = model.doctorChecks {
                        Card(title: "Checks") {
                            let sorted = sorted(checks)
                            ForEach(sorted.indices, id: \.self) { i in
                                if i > 0 { Divider() }
                                DoctorRow(model: model, check: sorted[i])
                            }
                        }
                    } else if model.loadingDoctor {
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small)
                            Text("Running checks…")
                                .foregroundStyle(.secondary)
                        }
                    }
                }
                .frame(maxWidth: Metrics.content, alignment: .leading)
                .padding(Metrics.side)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .task(id: state.running) { await model.runDoctor() }
        .confirmationDialog(
            "Put Bird first in PATH?", isPresented: $model.confirmingPath
        ) {
            Button("Add to PATH") { model.addToPath() }
        } message: {
            Text("This adds a line at the end of your shell's startup file. Terminals already open keep their PATH.")
        }
    }

    @ViewBuilder
    private var summary: some View {
        if let checks = model.doctorChecks {
            let count = checks.filter { $0.outcome != .ok }.count
            HStack(spacing: 12) {
                Image(systemName: count == 0 ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                    .font(.system(size: 26))
                    .foregroundStyle(count == 0 ? .green : .orange)
                VStack(alignment: .leading, spacing: 2) {
                    Text(count == 0 ? "Everything works" : "\(counted(count, "thing needs", "things need")) attention")
                        .font(.title3.weight(.semibold))
                    Text("PATH, DNS, ports, the certificate authority and PHP.")
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    /// "PHP 8.5, 8.5 Xdebug in use", from the pools that have started.
    private var pools: String? {
        guard let daemon = state.daemon else { return nil }
        let pools = (daemon.fpm ?? []).map { $0.version.replacingOccurrences(of: "-xdebug", with: " Xdebug") }
        return pools.isEmpty ? "PHP starts with the first request." : "PHP \(pools.joined(separator: ", ")) in use."
    }

    /// What needs attention first, otherwise in doctor's own order.
    private func sorted(_ checks: [DoctorCheck]) -> [DoctorCheck] {
        checks.filter { $0.outcome != .ok } + checks.filter { $0.outcome == .ok }
    }

    private func check() async {
        await model.refresh()
        await model.runDoctor()
    }
}

private struct DoctorRow: View {
    @ObservedObject var model: BirdModel
    let check: DoctorCheck

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: icon).foregroundStyle(color).frame(width: 16)
                .accessibilityLabel(label)
            VStack(alignment: .leading, spacing: 2) {
                Text(check.heading).fixedSize(horizontal: false, vertical: true)
                if let advice = check.explanation {
                    Text(advice)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .textSelection(.enabled)
            if let fix = check.fix {
                Spacer(minLength: 12)
                button(fix).disabled(model.isBusy)
            }
        }
        .cardRow()
    }

    @ViewBuilder
    private func button(_ fix: DoctorCheck.Fix) -> some View {
        switch fix {
        case .addToPath:
            Button("Fix…") { model.confirmingPath = true }
        case .php:
            Button("Choose PHP") { model.pane = .php }
        case .start:
            Button("Start…") { model.startService() }
        case .restart:
            Button("Restart Bird") {
                model.perform(["restart", "--daemon"]) { await model.runDoctor() }
            }
        case .install:
            Button("Repair in \(model.repairTerminal.name)") { model.repairInTerminal() }
                .help("Runs bird install, which asks for your password")
        }
    }

    private var icon: String {
        switch check.outcome {
        case .ok: "checkmark"
        case .warning: "exclamationmark.triangle.fill"
        case .problem: "xmark.circle.fill"
        }
    }

    private var color: Color {
        switch check.outcome {
        case .ok: .green
        case .warning: .orange
        case .problem: .red
        }
    }

    private var label: String {
        switch check.outcome {
        case .ok: "Works"
        case .warning: "Warning"
        case .problem: "Problem"
        }
    }
}
