import AppKit
import SwiftUI

/// How an update that this app is still around to see ended. A successful
/// update usually never gets here: `bird self-update` quits this app and
/// starts the new one.
enum UpdateOutcome: Equatable {
    case failed(String)
    /// Done, but this app was not replaced (the lines are its warnings).
    case finished([String])
}

/// The steps of `bird self-update`, read from what it writes to update.log:
/// each part writes its line when it is done. It downloads and installs the
/// bird command and Bird.app one after the other, shown as one step.
struct UpdateStep: Identifiable, Equatable {
    enum Status: Equatable { case done, active, warning, failed, pending }
    let id: Int
    let title: String
    let status: Status

    /// The lines that mark progress through the update.
    private static let marks: [(String) -> Bool] = [
        { $0.hasSuffix("release signature verified") },
        { $0.hasPrefix("↓ bird ") },
        { $0.hasPrefix("✓ bird ") },
        { $0.hasPrefix("↓ Bird.app") },
        { $0.hasPrefix("✓ updated ") || $0.hasPrefix("! could not update Bird.app") || $0.hasPrefix("✓ restarting the bird daemon") },
    ]

    private static func trimmedLines(_ log: String) -> [String] {
        log.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }
    }

    static func steps(log: String, version: String, outcome: UpdateOutcome? = nil) -> [UpdateStep] {
        let lines = trimmedLines(log)
        let verified = lines.contains { $0.hasSuffix("release signature verified") }
        let birdInstalled = lines.contains { $0.hasPrefix("✓ bird ") }
        let appUpdated = lines.contains { $0.hasPrefix("✓ updated ") }
        let appWarned = lines.contains { $0.hasPrefix("! could not update Bird.app") }
        let daemonRestarted = lines.contains { $0.hasPrefix("✓ restarting the bird daemon") }
        let daemonWarned = lines.contains { $0.hasPrefix("! restart ") }

        let installDone = birdInstalled && (appUpdated || appWarned || daemonRestarted || daemonWarned || outcome.isFinished)
        let restartDone = daemonRestarted || daemonWarned || outcome.isFinished

        let titles = [
            "Checking the release signature",
            "Downloading and installing Bird \(version)",
            "Restarting Bird",
        ]
        let completed = [verified, installDone, restartDone]
        let warnings = [false, appWarned, daemonWarned]

        switch outcome {
        case nil:
            let active = completed.firstIndex(of: false)
            return titles.indices.map { i in
                let status: Status
                if completed[i] {
                    status = warnings[i] ? .warning : .done
                } else if i == active {
                    status = .active
                } else {
                    status = .pending
                }
                return UpdateStep(id: i, title: titles[i], status: status)
            }
        case .failed:
            let failedIndex = completed.firstIndex(of: false)
            return titles.indices.map { i in
                let status: Status
                if completed[i] {
                    status = warnings[i] ? .warning : .done
                } else if i == failedIndex {
                    status = .failed
                } else {
                    status = .pending
                }
                return UpdateStep(id: i, title: titles[i], status: status)
            }
        case .finished:
            return titles.indices.map { i in
                let status: Status = warnings[i] ? .warning : .done
                return UpdateStep(id: i, title: titles[i], status: status)
            }
        }
    }

    /// 0…1 over all the parts, so the bar moves through the long middle step.
    static func progress(log: String) -> Double {
        let lines = trimmedLines(log)
        let done = marks.filter { mark in lines.contains(where: mark) }.count
        return min(1, (Double(done) + 0.5) / Double(marks.count))
    }
}

private extension Optional where Wrapped == UpdateOutcome {
    var isFinished: Bool {
        if case .finished = self { return true }
        return false
    }
}

/// The update window's content, like Sparkle's: what is happening now, and
/// what went wrong if it did.
struct UpdateProgressView: View {
    let version: String
    let log: String
    let outcome: UpdateOutcome?
    var showLog: () -> Void = {}
    var close: () -> Void = {}

    var body: some View {
        let steps = UpdateStep.steps(log: log, version: version, outcome: outcome)
        HStack(alignment: .top, spacing: 16) {
            Image(nsImage: NSApp.applicationIconImage)
                .resizable()
                .frame(width: 64, height: 64)
            VStack(alignment: .leading, spacing: 12) {
                Text(title).font(.headline)
                if outcome == nil {
                    ProgressView(value: UpdateStep.progress(log: log))
                }
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(steps) { step in
                        HStack(spacing: 8) {
                            icon(step.status)
                                .frame(width: 16)
                            Text(step.title)
                                .foregroundStyle(step.status == .pending ? .secondary : .primary)
                        }
                    }
                }
                footer
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(20)
        .frame(width: 420)
    }

    private var title: String {
        switch outcome {
        case nil: "Updating Bird to \(version)…"
        case .failed: "The update didn't finish"
        case .finished: "Bird is updated to \(version)"
        }
    }

    @ViewBuilder
    private func icon(_ status: UpdateStep.Status) -> some View {
        switch status {
        case .done:
            Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
        case .warning:
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
        case .active:
            ProgressView().controlSize(.small)
        case .failed:
            Image(systemName: "xmark.circle.fill").foregroundStyle(.red)
        case .pending:
            Image(systemName: "circle").foregroundStyle(.tertiary)
        }
    }

    @ViewBuilder
    private var footer: some View {
        switch outcome {
        case nil:
            Text("Bird restarts by itself when it's done.")
                .font(.caption)
                .foregroundStyle(.secondary)
        case .failed(let message):
            outcomeMessage(message, color: .red)
            buttons
        case .finished(let warnings):
            if !warnings.isEmpty {
                outcomeMessage(warnings.joined(separator: "\n"), color: .orange)
            }
            buttons
        }
    }

    @ViewBuilder
    private func outcomeMessage(_ text: String, color: Color) -> some View {
        if text.count > 180 || text.filter({ $0 == "\n" }).count >= 4 {
            ScrollView {
                Text(text)
                    .font(.callout)
                    .foregroundStyle(color)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 140)
        } else {
            Text(text)
                .font(.callout)
                .foregroundStyle(color)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var buttons: some View {
        HStack {
            Button("Show Log", action: showLog)
            Spacer()
            Button("Close", action: close).keyboardShortcut(.defaultAction)
        }
    }
}

/// Follows the model while the update runs.
struct UpdateProgressWindowContent: View {
    @ObservedObject var model: BirdModel

    var body: some View {
        UpdateProgressView(
            version: model.updatingTo ?? "",
            log: model.updateLog,
            outcome: model.updateOutcome,
            showLog: { model.openUpdateLog() },
            close: { model.closeUpdateProgress() })
    }
}
