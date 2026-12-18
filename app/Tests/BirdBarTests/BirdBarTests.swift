import Foundation
import Testing
@testable import BirdBar

@Suite("DoctorCheck decoding")
struct DoctorCheckTests {
    @Test("Decodes standard checks and known fixes")
    func standardChecks() throws {
        let json = """
        [
          {"outcome": "ok", "title": "global PHP 8.4", "advice": null, "fix": null},
          {"outcome": "problem", "title": "`php` is not on PATH", "advice": "run `bird add-to-path`", "fix": "add-to-path"}
        ]
        """
        let checks = try JSONDecoder().decode([DoctorCheck].self, from: Data(json.utf8))
        #expect(checks.count == 2)
        #expect(checks[0].outcome == .ok)
        #expect(checks[0].fix == nil)
        #expect(checks[1].outcome == .problem)
        #expect(checks[1].fix == .addToPath)
        #expect(checks[1].heading == "php is not on PATH")
    }

    @Test("Ignores unknown fix and falls back on unknown outcome from newer CLI")
    func unknownValuesFromNewerCli() throws {
        let json = """
        [
          {"outcome": "notice", "title": "something new", "advice": "check docs", "fix": "future-fix-command"}
        ]
        """
        let checks = try JSONDecoder().decode([DoctorCheck].self, from: Data(json.utf8))
        #expect(checks.count == 1)
        #expect(checks[0].outcome == .warning)
        #expect(checks[0].fix == nil)
    }
}

@Suite("Input validation")
struct ValidationTests {
    @Test("Validates proxy names and upstream URLs")
    func proxyValidation() {
        #expect(Validation.proxy(name: "vite", upstream: "http://127.0.0.1:5173") == nil)
        #expect(Validation.proxy(name: "api.app", upstream: "https://localhost:8443") == nil)
        #expect(Validation.proxy(name: "  ", upstream: "http://127.0.0.1:5173") != nil)
        #expect(Validation.proxy(name: "---", upstream: "http://127.0.0.1:5173") != nil)
        #expect(Validation.proxy(name: "vite", upstream: "http://127.0.0.1:") != nil)
        #expect(Validation.proxy(name: "vite", upstream: "file:///etc/passwd") != nil)
        #expect(Validation.proxy(name: "vite", upstream: "not-a-url") != nil)
    }

    @Test("Slugifies proxy names like Rust sites::slug")
    func slugify() {
        #expect(Validation.slugify("My App") == "my-app")
        #expect(Validation.slugify("  API_v2  ") == "api-v2")
        #expect(Validation.slugify("api.app") == "api.app")
    }

    @Test("Validates PHP memory and upload limits")
    func phpLimits() {
        let reset = Validation.phpLimit("  ", allowUnlimited: true)
        #expect(reset.value == nil && reset.error == nil)

        let unlimited = Validation.phpLimit("-1", allowUnlimited: true)
        #expect(unlimited.value == -1 && unlimited.error == nil)

        let badUploadUnlimited = Validation.phpLimit("-1", allowUnlimited: false)
        #expect(badUploadUnlimited.error != nil)

        let zero = Validation.phpLimit("0", allowUnlimited: true)
        #expect(zero.error != nil)

        let ok = Validation.phpLimit("512", allowUnlimited: false)
        #expect(ok.value == 512 && ok.error == nil)

        let garbage = Validation.phpLimit("512M", allowUnlimited: true)
        #expect(garbage.error != nil)
    }
}

@Suite("Update progress and release notes")
struct UpdateProgressTests {
    @Test("Keeps install step active while Bird.app is downloading")
    func downloadingAppNotDoneYet() {
        let log = """
        ✓ release signature verified
          ↓ bird 0.4.24 (3.5 MB)
        ✓ bird 0.4.23 → 0.4.24
          ↓ Bird.app (1.6 MB)
        """
        let steps = UpdateStep.steps(log: log, version: "0.4.24", outcome: nil)
        #expect(steps.map(\.status) == [.done, .active, .pending])
        #expect(UpdateStep.progress(log: log) > 0.7)
        #expect(UpdateStep.progress(log: log) < 1.0)
    }

    @Test("Marks active step failed on error")
    func failedUpdate() {
        let log = """
        ✓ release signature verified
          ↓ bird 0.4.24 (3.5 MB)
        error: connection reset
        """
        let steps = UpdateStep.steps(log: log, version: "0.4.24", outcome: .failed("connection reset"))
        #expect(steps.map(\.status) == [.done, .failed, .pending])
    }

    @Test("Shows warning instead of red failure when finished with Bird.app warning")
    func finishedWithWarning() {
        let log = """
        ✓ release signature verified
          ↓ bird 0.4.24 (3.5 MB)
        ✓ bird 0.4.23 → 0.4.24
          ↓ Bird.app (1.6 MB)
        ! could not update Bird.app: permission denied
        """
        let steps = UpdateStep.steps(
            log: log, version: "0.4.24",
            outcome: .finished(["could not update Bird.app: permission denied"]))
        #expect(steps.map(\.status) == [.done, .warning, .done])
    }

    @Test("Formats markdown release notes into plain text")
    func plainNotesFormatting() {
        let md = """
        ## Changes

        - Fix **bold** and `code`
          wrapped onto next line
        * Second item
        """
        let plain = BirdModel.plainNotes(md)
        #expect(plain == "Changes\n\n• Fix bold and code wrapped onto next line\n• Second item")
    }
}

@Suite("Process runner and command queue")
struct ProcessAndQueueTests {
    @Test("Captures stdout, stderr and exit status")
    func runBasic() async {
        let res = await BirdModel.run(
            URL(fileURLWithPath: "/bin/sh"),
            ["-c", "printf 'hello'; printf 'oops' >&2; exit 7"],
            timeout: 5)
        #expect(res.status == 7)
        #expect(res.out == "hello")
        #expect(res.err == "oops")
        #expect(!res.timedOut)
    }

    @Test("Terminates hung processes on timeout")
    func runTimeout() async {
        let start = Date()
        let res = await BirdModel.run(
            URL(fileURLWithPath: "/bin/sleep"),
            ["10"],
            timeout: 0.25)
        let elapsed = Date().timeIntervalSince(start)
        #expect(res.timedOut)
        #expect(res.status == -2)
        #expect(elapsed < 3.0)
    }

    @Test("Serializes overlapping commands through the queue")
    @MainActor
    func serializedCommandQueue() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-test-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let traceFile = dir.appendingPathComponent("trace.log")
        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        if [ "$1" = "state" ]; then
          cat <<'JSON'
        {"bird_version":"0.4.23","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":null,"tld":"test","php":null,"opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[],"proxies":[],"share_mail":[],"paths":[]}
        JSON
          exit 0
        fi
        printf 'start:%s\\n' "$1" >> "\(traceFile.path)"
        sleep 0.15
        printf 'end:%s\\n' "$1" >> "\(traceFile.path)"
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let model = BirdModel(bird: fakeBird, startBackground: false)
        async let first = model.performAsync(["cmd1"])
        async let second = model.performAsync(["cmd2"])
        let (r1, r2) = await (first, second)
        #expect(r1.status == 0)
        #expect(r2.status == 0)
        #expect(!model.busy)

        let trace = try String(contentsOf: traceFile, encoding: .utf8)
            .split(separator: "\n")
            .map(String.init)
        #expect(trace == ["start:cmd1", "end:cmd1", "start:cmd2", "end:cmd2"])
    }

    @Test("Reports an error if a shared tunnel disappears unexpectedly")
    @MainActor
    func detectsUnexpectedTunnelDrop() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-tunnel-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let stateFile = dir.appendingPathComponent("state.json")
        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        if [ "$1" = "state" ]; then
          cat "\(stateFile.path)"
          exit 0
        fi
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        func stateJson(tunnels: String) -> String {
            """
            {"bird_version":"0.4.23","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":{"version":"0.4.23","pid":123,"uptime_secs":null,"fpm":[],"tunnels":\(tunnels)},"tld":"test","php":null,"opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[],"proxies":[],"share_mail":[],"paths":[]}
            """
        }

        let model = BirdModel(bird: fakeBird, startBackground: false)
        try stateJson(tunnels: #"[{"site":"demo","url":"https://x.trycloudflare.com","mail":[],"ready":true}]"#)
            .write(to: stateFile, atomically: true, encoding: .utf8)
        await model.refresh()
        #expect(model.error == nil)

        // Tunnel vanishes while daemon stays running without user clicking unshare.
        try stateJson(tunnels: "[]").write(to: stateFile, atomically: true, encoding: .utf8)
        await model.refresh()
        #expect(model.error?.contains("demo.test") == true)
    }

    @Test("Computes shared site/proxy helpers and unshares all without drop error")
    @MainActor
    func sharedHelpersAndUnshareAll() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-share-all-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let stateFile = dir.appendingPathComponent("state.json")
        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        if [ "$1" = "state" ]; then
          cat "\(stateFile.path)"
          exit 0
        fi
        if [ "$1" = "unshare" ] && [ "$2" = "--all" ]; then
          cat <<'JSON' > "\(stateFile.path)"
        {"bird_version":"0.4.24","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":{"version":"0.4.24","pid":123,"uptime_secs":null,"fpm":[],"tunnels":[]},"tld":"test","php":"8.5","opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[{"name":"alpha","domain":"alpha.test","url":"https://alpha.test","path":"\(dir.path)","kind":"linked","secure":true,"php":"8.5","php_source":"global","php_installed":true}],"proxies":[{"name":"vite","domain":"vite.test","url":"https://vite.test","upstream":"http://127.0.0.1:5173","secure":false}],"share_mail":[],"share_domain":"example.com","share_access_mail":["me@example.com"],"paths":[]}
        JSON
          exit 0
        fi
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let initialJson = """
        {"bird_version":"0.4.24","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":{"version":"0.4.24","pid":123,"uptime_secs":null,"fpm":[],"tunnels":[{"site":"vite","url":"https://vite.example.com","mail":[],"ready":true},{"site":"alpha","url":"https://alpha.example.com","mail":[],"ready":false}]},"tld":"test","php":"8.5","opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[{"name":"alpha","domain":"alpha.test","url":"https://alpha.test","path":"\(dir.path)","kind":"linked","secure":true,"php":"8.5","php_source":"global","php_installed":true}],"proxies":[{"name":"vite","domain":"vite.test","url":"https://vite.test","upstream":"http://127.0.0.1:5173","secure":false}],"share_mail":[],"share_domain":"example.com","share_access_mail":["me@example.com"],"paths":[]}
        """
        try initialJson.write(to: stateFile, atomically: true, encoding: .utf8)

        let model = BirdModel(bird: fakeBird, startBackground: false)
        await model.refresh()

        let state = try #require(model.state)
        #expect(state.activeTunnels.map(\.site) == ["alpha", "vite"])
        #expect(state.sharedSiteCount == 1)
        #expect(state.sharedProxyCount == 1)
        #expect(state.domain(forTunnel: "alpha") == "alpha.test")
        #expect(state.domain(forTunnel: "vite") == "vite.test")
        #expect(state.isOnNamedDomain(state.activeTunnels[0]))

        model.selectShared("vite")
        #expect(model.pane == .proxies)
        #expect(model.selectedProxy == "vite")

        model.selectShared("alpha")
        #expect(model.pane == .sites)
        #expect(model.selectedSite == "alpha")

        model.unshareAll(fromMenu: true)
        // Wait for queued command to finish.
        for _ in 0..<40 where model.state?.activeTunnels.isEmpty != true {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        #expect(model.state?.activeTunnels.isEmpty == true)
        #expect(model.error == nil)
    }
}
