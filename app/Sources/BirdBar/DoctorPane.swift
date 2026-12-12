import SwiftUI

/// One line of `bird doctor`.
struct DoctorCheck: Identifiable {
    enum Result { case ok, warning, problem }

    let id: Int
    let result: Result
    let title: String
    /// What to do about it, after the dash.
    let advice: String?

    /// The checks in what `bird doctor` prints; its closing summary is not one.
    static func parse(_ output: String) -> [DoctorCheck] {
        output.split(separator: "\n").enumerated().compactMap { i, line in
            let result: Result
            switch line.prefix(2) {
            case "✓ ": result = .ok
            case "! ": result = .warning
            case "✗ ": result = .problem
            default: return nil
            }
            let text = String(line.dropFirst(2))
            if text == "all good" { return nil }
            let parts = text.components(separatedBy: " — ")
            // `php` at the start is a command: it keeps its small letter.
            let title = (parts[0].prefix(1).uppercased() + parts[0].dropFirst())
                .replacingOccurrences(of: "`", with: "")
            return DoctorCheck(
                id: i, result: result, title: title,
                advice: parts.count > 1 ? parts.dropFirst().joined(separator: " — ") : nil)
        }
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
                                    Button("Stop…") { model.stopService() }
                                } else if state.serviceInstalled {
                                    Button("Start…") { model.startService() }
                                }
                            }
                            .disabled(model.busy)
                        }
                        Divider()
                        SettingRow(title: "Log", caption: abbreviate(state.log)) {
                            Button("Open in Console") { model.openLog() }
                        }
                    }
                    if let checks = model.doctorChecks {
                        Card(title: "Checks") {
                            ForEach(sorted(checks)) { check in
                                if check.id != sorted(checks).first?.id { Divider() }
                                DoctorRow(check: check)
                            }
                        }
                    }
                }
                .frame(maxWidth: Metrics.content, alignment: .leading)
                .padding(Metrics.side)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .task(id: state.running) { await model.runDoctor() }
    }

    @ViewBuilder
    private var summary: some View {
        if let checks = model.doctorChecks {
            let count = checks.filter { $0.result != .ok }.count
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
        checks.filter { $0.result != .ok } + checks.filter { $0.result == .ok }
    }

    private func check() async {
        await model.refresh()
        await model.runDoctor()
    }
}

private struct DoctorRow: View {
    let check: DoctorCheck

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: icon).foregroundStyle(color).frame(width: 16)
                .accessibilityLabel(label)
            VStack(alignment: .leading, spacing: 2) {
                Text(check.title).fixedSize(horizontal: false, vertical: true)
                if let advice = check.advice {
                    Text(advice)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .textSelection(.enabled)
        }
        .cardRow()
    }

    private var icon: String {
        switch check.result {
        case .ok: "checkmark"
        case .warning: "exclamationmark.triangle.fill"
        case .problem: "xmark.circle.fill"
        }
    }

    private var color: Color {
        switch check.result {
        case .ok: .green
        case .warning: .orange
        case .problem: .red
        }
    }

    private var label: String {
        switch check.result {
        case .ok: "Works"
        case .warning: "Warning"
        case .problem: "Problem"
        }
    }
}
