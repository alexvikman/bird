import SwiftUI

final class ProxiesUI: ObservableObject {
    @Published var selected: Proxy.ID?
    @Published var removeCandidate: Proxy?
    @Published var adding = false
    @Published var name = ""
    @Published var upstream = "http://127.0.0.1:"
}

struct ProxiesPane: View {
    @ObservedObject var model: BirdModel
    let state: BirdState
    @StateObject private var ui = ProxiesUI()

    private var selected: Proxy? {
        state.proxies.first { $0.id == ui.selected } ?? state.proxies.first
    }

    var body: some View {
        Page(
            pane: .proxies,
            actions: [
                HeaderAction(
                    title: "Add Proxy…", icon: "plus",
                    help: "Serve a .\(state.tld) domain from another server",
                    run: { ui.adding = true }),
            ],
            refresh: model.refresh
        ) {
            if state.proxies.isEmpty {
                EmptyPane(
                    icon: Pane.proxies.icon, title: "No proxies",
                    text: "Give another local server, such as Vite or a container, a .\(state.tld) domain with HTTPS and WebSockets."
                ) {
                    Button("Add Proxy…") { ui.adding = true }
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
            Button("Remove", role: .destructive) { model.perform("unproxy", proxy.name) }
        } message: { proxy in
            Text("\(proxy.domain) no longer leads to \(proxy.upstream).")
        }
    }

    private var list: some View {
        List(selection: Binding(get: { selected?.id }, set: { if let id = $0 { ui.selected = id } })) {
            ForEach(state.proxies) { proxy in
                VStack(alignment: .leading, spacing: 2) {
                    Text(proxy.domain).fontWeight(.medium)
                    Text(proxy.upstream).font(.system(size: 11)).foregroundStyle(.secondary)
                }
                .lineLimit(1)
                .truncationMode(.middle)
                .paneRow()
                .tag(proxy.id)
            }
        }
        .paneList()
        .padding(.top, 8)
        .contextMenu(forSelectionType: Proxy.ID.self) { ids in
            if let proxy = state.proxies.first(where: { $0.id == ids.first }) {
                Button("Open in Browser") { model.open(proxy.url) }
                Button("Copy URL") { model.copy(proxy.url) }
                Divider()
                Button("Remove…") { ui.removeCandidate = proxy }
            }
        } primaryAction: { ids in
            state.proxies.filter { ids.contains($0.id) }.forEach { model.open($0.url) }
        }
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
            }
        } content: {
            Card {
                ToggleRow(
                    title: "Redirect to HTTPS",
                    caption: "HTTPS always works. This also sends http:// there.",
                    isOn: Binding(
                        get: { proxy.secure },
                        set: { model.perform($0 ? "secure" : "unsecure", proxy.name) }))
                Divider()
                ShareRows(model: model, state: state, name: proxy.name)
            }
        }
    }

    private var addSheet: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Add Proxy").font(.headline)
            Form {
                TextField("Name", text: $ui.name, prompt: Text("vite"))
                TextField("Server", text: $ui.upstream, prompt: Text("http://127.0.0.1:5173"))
            }
            Text(ui.name.isEmpty ? " " : "https://\(ui.name).\(state.tld) → \(ui.upstream)")
                .font(.caption)
                .foregroundStyle(.secondary)
            HStack {
                Spacer()
                Button("Cancel") { ui.adding = false }
                    .keyboardShortcut(.cancelAction)
                Button("Add") {
                    model.perform("proxy", ui.name, ui.upstream)
                    ui.selected = ui.name
                    ui.adding = false
                    ui.name = ""
                }
                .keyboardShortcut(.defaultAction)
                .disabled(ui.name.isEmpty || ui.upstream.isEmpty)
            }
        }
        .padding(20)
        .frame(width: 420)
    }
}
