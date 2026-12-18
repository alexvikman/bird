import SwiftUI

final class ProxiesUI: ObservableObject {
    @Published var removeCandidate: Proxy?
    @Published var adding = false
    @Published var name = ""
    @Published var upstream = "http://127.0.0.1:"
    @Published var sheetError: String?
    @Published var submitting = false
}

struct ProxiesPane: View {
    @ObservedObject var model: BirdModel
    let state: BirdState
    @StateObject private var ui = ProxiesUI()

    private var selected: Proxy? {
        state.proxies.first { $0.id == model.selectedProxy } ?? state.proxies.first
    }

    var body: some View {
        Page(
            pane: .proxies,
            actions: [
                HeaderAction(
                    title: "Add Proxy…", icon: "plus",
                    help: "Serve a .\(state.tld) domain from another server",
                    disabled: model.isBusy,
                    run: openAddSheet),
            ],
            refresh: model.refresh
        ) {
            if state.proxies.isEmpty {
                EmptyPane(
                    icon: Pane.proxies.icon, title: "No proxies",
                    text: "Give another local server, such as Vite or a container, a .\(state.tld) domain with HTTPS and WebSockets."
                ) {
                    Button("Add Proxy…", action: openAddSheet)
                        .disabled(model.isBusy)
                }
            } else {
                ListDetail {
                    list
                } detail: {
                    if let proxy = selected { detail(proxy).id(proxy.id) }
                }
            }
        }
        .sheet(isPresented: $ui.adding) { addSheet }
        .confirmationDialog(
            "Remove \(ui.removeCandidate?.domain ?? "")?",
            isPresented: Binding(
                get: { ui.removeCandidate != nil },
                set: { if !$0 { ui.removeCandidate = nil } }),
            presenting: ui.removeCandidate
        ) { proxy in
            Button("Remove", role: .destructive) { model.perform("unproxy", "--", proxy.name) }
        } message: { proxy in
            Text("\(proxy.domain) no longer leads to \(proxy.upstream).")
        }
    }

    private func openAddSheet() {
        ui.sheetError = nil
        ui.adding = true
    }

    private var sortedProxies: [Proxy] {
        state.proxies.sorted { a, b in
            let aShared = state.tunnel(a.name) != nil
            let bShared = state.tunnel(b.name) != nil
            if aShared != bShared { return aShared }
            return a.domain.localizedStandardCompare(b.domain) == .orderedAscending
        }
    }

    private var list: some View {
        let shared = sortedProxies.filter { state.tunnel($0.name) != nil }
        let others = sortedProxies.filter { state.tunnel($0.name) == nil }

        return List(selection: Binding(get: { selected?.id }, set: { if let id = $0 { model.selectedProxy = id } })) {
            if !shared.isEmpty {
                GroupLabel(title: "Shared", count: shared.count).paneLabel(first: true)
                ForEach(shared) { proxy in
                    proxyRow(proxy)
                }
            }
            if !others.isEmpty {
                if !shared.isEmpty {
                    GroupLabel(title: "Proxies", count: others.count).paneLabel(first: false)
                }
                ForEach(others) { proxy in
                    proxyRow(proxy)
                }
            }
        }
        .paneList()
        .padding(.top, 8)
        .contextMenu(forSelectionType: Proxy.ID.self) { ids in
            if let proxy = state.proxies.first(where: { $0.id == ids.first }) {
                Button("Open in Browser") { model.open(proxy.url) }
                Button("Copy URL") { model.copy(proxy.url) }
                if let tunnel = state.tunnel(proxy.name) {
                    Divider()
                    if tunnel.ready != false {
                        Button("Open Public URL") { model.open(tunnel.url) }
                        Button("Copy Public URL") { model.copy(tunnel.url) }
                    }
                    Button("Stop Sharing") { model.unshare(proxy.name) }
                        .disabled(model.isBusy || model.closing.contains(proxy.name))
                } else if state.running {
                    Divider()
                    Button("Share on the Internet") { model.share(proxy.name) }
                        .disabled(model.isBusy || model.opening.contains(proxy.name))
                }
                Divider()
                Button("Remove…") { ui.removeCandidate = proxy }
                    .disabled(model.isBusy)
            }
        } primaryAction: { ids in
            state.proxies.filter { ids.contains($0.id) }.forEach { model.open($0.url) }
        }
    }

    private func proxyRow(_ proxy: Proxy) -> some View {
        HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text(proxy.domain).fontWeight(.medium)
                Text(proxy.upstream).font(.system(size: 11)).foregroundStyle(.secondary)
            }
            .lineLimit(1)
            .truncationMode(.middle)
            Spacer(minLength: 4)
            if let tunnel = state.tunnel(proxy.name) {
                SharedBadge(tunnel: tunnel)
            }
        }
        .paneRow()
        .tag(proxy.id)
    }

    private func detail(_ proxy: Proxy) -> some View {
        DetailPage(title: proxy.domain) {
            Text(proxy.upstream).textSelection(.enabled)
        } actions: {
            Button { model.open(proxy.url) } label: { Label("Open", systemImage: "safari") }
                .buttonStyle(.borderedProminent)
                .help("Open \(proxy.url)")
            MoreMenu {
                Button("Copy URL") { model.copy(proxy.url) }
                Divider()
                Button("Remove…") { ui.removeCandidate = proxy }
                    .disabled(model.isBusy)
            }
        } content: {
            Card {
                ToggleRow(
                    title: "Redirect to HTTPS",
                    caption: "HTTPS always works. This also sends http:// there.",
                    isOn: Binding(
                        get: { proxy.secure },
                        set: { model.perform($0 ? "secure" : "unsecure", "--", proxy.name) }))
                    .disabled(model.isBusy)
                Divider()
                ShareRows(model: model, state: state, name: proxy.name)
            }
        }
    }

    private var trimmedName: String {
        ui.name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var trimmedUpstream: String {
        ui.upstream.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var addSheet: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Add Proxy").font(.headline)
            Form {
                TextField("Name", text: $ui.name, prompt: Text("vite"))
                    .onChange(of: ui.name) { _ in ui.sheetError = nil }
                TextField("Server", text: $ui.upstream, prompt: Text("http://127.0.0.1:5173"))
                    .onChange(of: ui.upstream) { _ in ui.sheetError = nil }
            }
            .disabled(ui.submitting)
            let slug = Validation.slugify(trimmedName)
            Text(slug.isEmpty ? " " : "https://\(slug).\(state.tld) → \(trimmedUpstream)")
                .font(.caption)
                .foregroundStyle(.secondary)
            if let err = ui.sheetError {
                ErrorText(error: err)
            }
            HStack(spacing: 8) {
                if ui.submitting {
                    ProgressView().controlSize(.small)
                }
                Spacer()
                Button("Cancel") {
                    ui.sheetError = nil
                    ui.adding = false
                }
                .keyboardShortcut(.cancelAction)
                .disabled(ui.submitting)
                Button("Add", action: submitProxy)
                    .keyboardShortcut(.defaultAction)
                    .disabled(ui.submitting || trimmedName.isEmpty || trimmedUpstream.isEmpty)
            }
        }
        .padding(20)
        .frame(width: 440)
    }

    private func submitProxy() {
        if let validationError = Validation.proxy(name: ui.name, upstream: ui.upstream) {
            ui.sheetError = validationError
            return
        }
        let name = trimmedName
        let upstream = trimmedUpstream
        ui.submitting = true
        ui.sheetError = nil
        Task {
            let result = await model.performAsync(["proxy", "--", name, upstream], reportError: false)
            ui.submitting = false
            if result.status == 0 {
                model.selectedProxy = Validation.slugify(name)
                ui.name = ""
                ui.upstream = "http://127.0.0.1:"
                ui.sheetError = nil
                ui.adding = false
            } else {
                ui.sheetError = BirdModel.commandErrorMessage(result, args: ["proxy", name, upstream])
            }
        }
    }
}
