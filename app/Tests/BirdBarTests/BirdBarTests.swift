import AppKit
import Combine
import Foundation
import SwiftUI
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
        #expect(Validation.slugify(".api.app.") == "api.app")
        #expect(Validation.slugify("foo/bar+baz") == "foo-bar-baz")
        #expect(Validation.slugify("räksmörgås") == "r-ksm-rg-s")
        #expect(Validation.slugify("foo---bar") == "foo-bar")
    }

    @Test("Site decodes path_exists from JSON without requiring live disk presence")
    func siteDecodesPathExists() throws {
        let json = """
        {
          "name": "ghost",
          "domain": "ghost.test",
          "url": "https://ghost.test",
          "path": "/nonexistent/path/for/test",
          "path_exists": true,
          "kind": "linked",
          "secure": false,
          "php": "8.4",
          "php_source": "global",
          "php_installed": true
        }
        """
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let site = try decoder.decode(Site.self, from: Data(json.utf8))
        #expect(site.pathExists == true)
    }

    @Test("Warp falls back to Terminal.app for .command repair scripts")
    func terminalCommandFileSupport() {
        let warp = TerminalApp(id: "dev.warp.Warp-Stable", name: "Warp", url: URL(fileURLWithPath: "/Applications/Warp.app"))
        let ghostty = TerminalApp(id: "com.mitchellh.ghostty", name: "Ghostty", url: URL(fileURLWithPath: "/Applications/Ghostty.app"))
        #expect(!warp.runsCommandFiles)
        #expect(ghostty.runsCommandFiles)
        #expect(TerminalApp.standard.runsCommandFiles)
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

@Suite("Update progress and release notes", .serialized)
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

    @Test("Formats markdown release notes into plain text and stops at --- divider")
    func plainNotesFormatting() {
        let md = """
        Summary of the release.

        ## Changes

        - Fix **bold** and `code`
          wrapped onto next line
        * Second item

        ---

        ## Install

        Download Bird-0.4.26.pkg and run shasum.
        """
        let plain = BirdModel.plainNotes(md)
        #expect(plain == "Summary of the release.\n\nChanges\n\n• Fix bold and code wrapped onto next line\n• Second item")
    }

    @Test("Switching update channels persists selection, clears skipped version, and re-checks both ways")
    @MainActor
    func switchesUpdateChannelBothWays() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-channel-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let channelFile = dir.appendingPathComponent("channel.txt")
        let versionFile = dir.appendingPathComponent("version.txt")
        try "stable".write(to: channelFile, atomically: true, encoding: .utf8)
        try "0.4.25".write(to: versionFile, atomically: true, encoding: .utf8)

        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        CH=$(cat "\(channelFile.path)")
        VER=$(cat "\(versionFile.path)")
        if [ "$1" = "state" ]; then
          cat <<JSON
        {"bird_version":"$VER","update_channel":"$CH","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":null,"tld":"test","php":null,"opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[],"proxies":[],"share_mail":[],"paths":[]}
        JSON
          exit 0
        fi
        if [ "$1" = "self-update" ] && [ "$2" = "--set-channel" ]; then
          printf '%s' "$3" > "\(channelFile.path)"
          exit 0
        fi
        if [ "$1" = "self-update" ] && [ "$2" = "--check" ] && [ "$3" = "--json" ]; then
          if [ "$CH" = "nightly" ]; then
            echo '{"current":"'"$VER"'","latest":"nightly-8878c15","available":true,"channel":"nightly","notes":null,"url":"https://github.com/alexvikman/bird/releases/tag/nightly"}'
          else
            echo '{"current":"'"$VER"'","latest":"0.4.25","available":true,"channel":"stable","notes":null,"url":"https://github.com/alexvikman/bird/releases/tag/v0.4.25"}'
          fi
          exit 0
        fi
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let model = BirdModel(bird: fakeBird, startBackground: false)
        await model.refresh()
        #expect(model.updateChannel == "stable")

        // Stable -> Nightly clears any skipped version and immediately offers nightly.
        model.skippedVersion = "nightly-8878c15"
        model.setUpdateChannel("nightly")
        for _ in 0..<240 where model.update?.channel != "nightly" {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        #expect(model.updateChannel == "nightly")
        #expect(model.skippedVersion == nil)
        #expect(model.update?.latest == "nightly-8878c15")
        #expect(model.update?.available == true)
        #expect(model.updateWaiting)

        // Simulate running a nightly build and switching Nightly -> Stable.
        try "nightly-8878c15".write(to: versionFile, atomically: true, encoding: .utf8)
        model.setUpdateChannel("stable")
        for _ in 0..<240 where model.update?.channel != "stable" {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        #expect(model.updateChannel == "stable")
        #expect(model.update?.latest == "0.4.25")
        #expect(model.update?.available == true)
        #expect(model.updateWaiting)
    }

    @Test("Concurrent checkForUpdates callers await the in-flight check instead of returning early")
    @MainActor
    func coalescesConcurrentUpdateChecks() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-upd-coalesce-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        if [ "$1" = "self-update" ] && [ "$2" = "--check" ]; then
          sleep 0.2
          echo '{"current":"0.4.25","latest":"0.4.26","available":true,"channel":"stable","notes":null,"url":"https://github.com/alexvikman/bird/releases/tag/v0.4.26"}'
          exit 0
        fi
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let model = BirdModel(bird: fakeBird, startBackground: false)
        let first = Task { await model.checkForUpdates() }
        try? await Task.sleep(nanoseconds: 50_000_000)
        // Second caller arrives while first is still running and must wait for its result.
        await model.checkForUpdates()
        #expect(model.update?.available == true)
        #expect(model.update?.latest == "0.4.26")
        await first.value
    }

    @Test("Failed setUpdateChannel preserves existing update and skippedVersion")
    @MainActor
    func failedSetUpdateChannelDoesNotClearState() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-ch-fail-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        if [ "$1" = "state" ]; then
          cat <<JSON
        {"bird_version":"0.4.25","update_channel":"stable","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":null,"tld":"test","php":null,"opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[],"proxies":[],"share_mail":[],"paths":[]}
        JSON
          exit 0
        fi
        if [ "$1" = "self-update" ] && [ "$2" = "--set-channel" ]; then
          echo "permission denied" >&2
          exit 1
        fi
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let model = BirdModel(bird: fakeBird, startBackground: false)
        let savedSkipped = model.skippedVersion
        defer { model.skippedVersion = savedSkipped }

        await model.refresh()
        model.skippedVersion = "0.4.99"
        model.setUpdateChannel("nightly")
        for _ in 0..<100 where model.busy {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        #expect(model.skippedVersion == "0.4.99")
        #expect(model.error?.contains("permission denied") == true)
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

    @Test("CLI unshare does not false-alert when daemon reports dropped_tunnels, while real drops alert once")
    @MainActor
    func droppedTunnelsDistinguishesCliUnshareFromCrash() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-dropped-tunnels-\(UUID().uuidString)")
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

        func stateJson(tunnels: String, dropped: String) -> String {
            """
            {"bird_version":"0.4.28","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":{"version":"0.4.28","pid":123,"service":true,"fpm":[],"tunnels":\(tunnels),"dropped_tunnels":\(dropped)},"tld":"test","php":null,"opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[],"proxies":[],"share_mail":[],"paths":[]}
            """
        }

        let model = BirdModel(bird: fakeBird, startBackground: false)
        try stateJson(
            tunnels: #"[{"site":"demo","url":"https://x.trycloudflare.com","mail":[],"ready":true}]"#,
            dropped: "[]"
        ).write(to: stateFile, atomically: true, encoding: .utf8)
        await model.refresh()
        #expect(model.error == nil)

        // Tunnel disappears cleanly via CLI `bird unshare` (dropped_tunnels stays empty).
        try stateJson(tunnels: "[]", dropped: "[]").write(to: stateFile, atomically: true, encoding: .utf8)
        await model.refresh()
        #expect(model.error == nil)

        // Daemon reports an unexpected cloudflared crash with drop ID 1.
        try stateJson(tunnels: "[]", dropped: #"[{"id":1,"site":"demo"}]"#)
            .write(to: stateFile, atomically: true, encoding: .utf8)
        await model.refresh()
        #expect(model.error?.contains("demo.test") == true)

        // Dismissing the error should not re-alert for the same drop ID 1.
        model.error = nil
        await model.refresh()
        #expect(model.error == nil)
    }

    @Test("stopService stops a foreground daemon via `bird stop` without osascript")
    @MainActor
    func stopsForegroundDaemonDirectly() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-fg-stop-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let stoppedFlag = dir.appendingPathComponent("stopped")
        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        if [ "$1" = "state" ]; then
          if [ -f "\(stoppedFlag.path)" ]; then
            DAEMON='null'
          else
            DAEMON='{"version":"0.4.28","pid":123,"service":false,"fpm":[],"tunnels":[],"dropped_tunnels":[]}'
          fi
          cat <<JSON
        {"bird_version":"0.4.28","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":$DAEMON,"tld":"test","php":null,"opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[],"proxies":[],"share_mail":[],"paths":[]}
        JSON
          exit 0
        fi
        if [ "$1" = "stop" ]; then
          touch "\(stoppedFlag.path)"
          exit 0
        fi
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let model = BirdModel(bird: fakeBird, startBackground: false)
        await model.refresh()
        #expect(model.state?.running == true)
        #expect(!model.runningAsService)

        model.stopService()
        for _ in 0..<100 where model.state?.running == true || model.busy {
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        #expect(model.state?.running == false)
        #expect(FileManager.default.fileExists(atPath: stoppedFlag.path))
    }

    @Test("MenuBarIcon caches images for identical states")
    @MainActor
    func cachesMenuBarIcon() {
        let first = MenuBarIcon.image(running: true, dot: false, sharedCount: 0)
        let second = MenuBarIcon.image(running: true, dot: false, sharedCount: 0)
        let different = MenuBarIcon.image(running: true, dot: true, sharedCount: 1)
        #expect(first === second)
        #expect(first !== different)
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

    @Test("Directory watcher burst during refresh does not show Cancelled error")
    @MainActor
    func watcherBurstDuringRefreshDoesNotReportCancelled() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-watch-\(UUID().uuidString)")
        let phpDir = dir.appendingPathComponent("php")
        try FileManager.default.createDirectory(at: phpDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let delayFlag = dir.appendingPathComponent("slow")
        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        if [ "$1" = "state" ]; then
          if [ -f "\(delayFlag.path)" ]; then
            sleep 0.25
          fi
          cat <<'JSON'
        {"bird_version":"0.4.25","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":null,"tld":"test","php":null,"opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[],"proxies":[],"share_mail":[],"paths":[]}
        JSON
          exit 0
        fi
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let model = BirdModel(bird: fakeBird, startBackground: false)
        // Initial refresh registers watchers on dir/php.
        await model.refresh()
        #expect(model.error == nil)

        // Make subsequent `bird state` calls slow enough to be in-flight when a second change arrives.
        try "1".write(to: delayFlag, atomically: true, encoding: .utf8)

        var observedErrors: [String] = []
        let observer = Task { @MainActor in
            for _ in 0..<80 {
                if let err = model.error {
                    observedErrors.append(err)
                }
                try? await Task.sleep(nanoseconds: 15_000_000)
            }
        }

        // First file write triggers scheduleRefresh (300ms debounce).
        try "a".write(to: phpDir.appendingPathComponent("a"), atomically: true, encoding: .utf8)
        // Wait 380ms so the debounced refresh is now in-flight inside `bird state`.
        try? await Task.sleep(nanoseconds: 380_000_000)
        // Second file write triggers scheduleRefresh again while first refresh is in-flight.
        try "b".write(to: phpDir.appendingPathComponent("b"), atomically: true, encoding: .utf8)

        await observer.value
        #expect(observedErrors.isEmpty, "Unexpected errors observed during watcher burst: \(observedErrors)")
    }

    @Test("Cancelling a view task calling refresh, loadAvailable or runDoctor does not surface Cancelled error")
    @MainActor
    func cancelledViewTasksDoNotSurfaceError() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-cancel-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        sleep 0.3
        if [ "$1" = "doctor" ]; then
          echo '[]'
          exit 0
        fi
        cat <<'JSON'
        {"bird_version":"0.4.25","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":null,"tld":"test","php":null,"opcache":true,"xdebug":"off","php_versions":[],"php_memory_mb":null,"php_upload_mb":null,"php_available":[],"php_available_error":null,"sites":[],"proxies":[],"share_mail":[],"paths":[]}
        JSON
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let model = BirdModel(bird: fakeBird, startBackground: false)

        let t1 = Task { await model.refresh() }
        try? await Task.sleep(nanoseconds: 50_000_000)
        t1.cancel()
        await t1.value
        #expect(model.error == nil, "refresh() set error on cancel: \(String(describing: model.error))")

        let t2 = Task { await model.loadAvailable() }
        try? await Task.sleep(nanoseconds: 50_000_000)
        t2.cancel()
        await t2.value
        #expect(model.availableError == nil, "loadAvailable() set availableError on cancel: \(String(describing: model.availableError))")

        let t3 = Task { await model.runDoctor() }
        try? await Task.sleep(nanoseconds: 50_000_000)
        t3.cancel()
        await t3.value
        #expect(model.error == nil, "runDoctor() set error on cancel: \(String(describing: model.error))")
    }

    @Test("Parses streamed PHP update progress lines")
    func parsesPhpProgressLines() {
        var progress = PhpTaskProgress(
            action: .updateAll,
            targets: ["8.4", "8.5"],
            detail: "Checking available PHP builds…")
        #expect(progress.title == "Updating PHP (2 versions)…")
        #expect(progress.isUpdating("8.4"))
        #expect(progress.isUpdating("8.5"))

        let dl1 = progress.consume(line: "  ↓ PHP 8.4.27 cli  14.0/28.0 MB")
        #expect(!dl1)
        #expect(progress.currentMinor == "8.4")
        #expect(progress.detail == "Downloading PHP 8.4.27 cli (14.0 / 28.0 MB)")
        #expect(progress.fraction == 0.5)

        let dl2 = progress.consume(line: "  ↓ PHP 8.4.27 cli (28.0 MB)")
        #expect(!dl2)
        #expect(progress.detail == "Downloaded PHP 8.4.27 cli (28.0 MB)")
        #expect(progress.fraction == 1.0)

        let ext = progress.consume(line: "  … Extracting PHP 8.4.27 cli")
        #expect(!ext)
        #expect(progress.detail == "Extracting PHP 8.4.27 cli…")
        #expect(progress.fraction == nil)

        let done84 = progress.consume(line: "✓ PHP 8.4.26 → 8.4.27")
        #expect(done84)
        #expect(progress.completed.contains("8.4"))
        #expect(!progress.isUpdating("8.4"))
        #expect(progress.isUpdating("8.5"))
        #expect(progress.title == "Updating PHP (1 of 2)…")

        let restart = progress.consume(line: "  … Restarting PHP")
        #expect(!restart)
        #expect(progress.detail == "Restarting PHP…")
        #expect(progress.fraction == nil)
    }

    @Test("Streams live PHP update progress without spurious errors during file writes")
    @MainActor
    func streamsPhpUpdateProgressEndToEnd() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-php-progress-\(UUID().uuidString)")
        let phpDir = dir.appendingPathComponent("php")
        try FileManager.default.createDirectory(at: phpDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let versionFile = dir.appendingPathComponent("version.txt")
        try "8.4.26".write(to: versionFile, atomically: true, encoding: .utf8)

        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        if [ "$1" = "state" ]; then
          VER=$(cat "\(versionFile.path)")
          UPD='"8.4.27"'
          if [ "$VER" = "8.4.27" ]; then
            UPD='null'
          fi
          cat <<JSON
        {"bird_version":"0.4.25","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":null,"tld":"test","php":"8.4","opcache":true,"xdebug":"off","php_versions":[{"minor":"8.4","version":"$VER","source":"bird","xdebug":true,"memory_mb":512,"upload_mb":128,"memory_mb_override":null,"upload_mb_override":null,"update":$UPD}],"php_memory_mb":null,"php_upload_mb":null,"php_available":[{"minor":"8.4","version":"8.4.27"}],"php_available_error":null,"sites":[],"proxies":[],"share_mail":[],"paths":[]}
        JSON
          exit 0
        fi
        if [ "$1" = "php:update" ]; then
          if [ "$BIRD_PROGRESS" != "1" ]; then
            echo "missing BIRD_PROGRESS=1" >&2
            exit 1
          fi
          echo "  ↓ PHP 8.4.27 cli  10.0/20.0 MB" >&2
          printf 'step1' > "\(phpDir.path)/.manifest-seen"
          sleep 0.15
          echo "  … Extracting PHP 8.4.27 cli" >&2
          printf 'step2' > "\(phpDir.path)/extract"
          sleep 0.15
          printf '8.4.27' > "\(versionFile.path)"
          echo "✓ PHP 8.4.26 → 8.4.27"
          echo "  … Restarting PHP" >&2
          sleep 0.1
          exit 0
        fi
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let model = BirdModel(bird: fakeBird, startBackground: false)
        await model.refresh()
        await model.loadAvailable()
        #expect(model.updates["8.4"] == "8.4.27")

        // Stale error from earlier should be cleared when starting the update.
        model.error = "Old stale error"

        var sawDownloadProgress = false
        var observedErrors: [String] = []
        let progressSub = model.$phpProgress.sink { progress in
            if progress?.fraction == 0.5 {
                sawDownloadProgress = true
            }
        }
        let errorSub = model.$error.dropFirst().sink { err in
            if let err {
                observedErrors.append(err)
            }
        }
        defer {
            progressSub.cancel()
            errorSub.cancel()
        }

        model.updateAllPhp()

        for _ in 0..<240 {
            if !model.busy && model.phpProgress == nil && model.state?.phpVersions.first?.version == "8.4.27" {
                break
            }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }

        #expect(sawDownloadProgress)
        #expect(observedErrors.isEmpty, "Unexpected errors during php:update: \(observedErrors)")
        #expect(model.phpProgress == nil)
        #expect(model.error == nil)
        #expect(model.state?.phpVersions.first?.version == "8.4.27")
        #expect(model.updates.isEmpty)
    }
}

@Suite("Initial focus")
struct InitialFocusTests {
    private func isTextInput(_ responder: NSResponder?) -> Bool {
        (responder is NSTextView) || (responder is NSTextField)
    }

    @Test("SettingsPane does not auto-focus the Only let in field, while Tab and manual focus still work")
    @MainActor
    func settingsDoesNotAutoFocusMailField() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("bird-focus-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let fakeBird = dir.appendingPathComponent("bird")
        let script = """
        #!/bin/sh
        if [ "$1" = "state" ]; then
          cat <<'JSON'
        {"bird_version":"0.4.25","bird_home":"\(dir.path)","log":"\(dir.path)/daemon.log","service_installed":true,"daemon":null,"tld":"test","php":"8.4","opcache":true,"xdebug":"off","php_versions":[{"minor":"8.4","version":"8.4.27","source":"bird","xdebug":true,"memory_mb":512,"upload_mb":128,"memory_mb_override":null,"upload_mb_override":null,"update":null}],"php_memory_mb":null,"php_upload_mb":null,"php_available":null,"php_available_error":null,"sites":[{"name":"alpha","domain":"alpha.test","url":"https://alpha.test","path":"\(dir.path)","kind":"linked","secure":true,"php":"8.4","php_source":"global","php_installed":true}],"proxies":[],"share_mail":[],"paths":[]}
        JSON
          exit 0
        fi
        exit 0
        """
        try script.write(to: fakeBird, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: fakeBird.path)

        let model = BirdModel(bird: fakeBird, startBackground: false)
        await model.refresh()
        model.pane = .settings

        let host = NSHostingView(rootView: MainWindow(model: model).frame(width: 1040, height: 680))
        host.frame.size = NSSize(width: 1040, height: 680)
        let window = NSWindow(
            contentRect: NSRect(x: -10000, y: -10000, width: 1040, height: 680),
            styleMask: [.titled, .closable, .fullSizeContentView],
            backing: .buffered,
            defer: false)
        window.autorecalculatesKeyViewLoop = true
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        try? await Task.sleep(nanoseconds: 150_000_000)
        window.recalculateKeyViewLoop()

        // 1. Opening directly on Settings focuses the sink, not the text field.
        if let initial = window.initialFirstResponder {
            window.makeFirstResponder(initial)
        } else {
            window.selectKeyView(following: host)
        }
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: window)
        try? await Task.sleep(nanoseconds: 100_000_000)
        #expect(!isTextInput(window.firstResponder), "Expected SettingsPane not to focus text field on open, got \(String(describing: window.firstResponder))")

        // 2. Pressing Tab still moves focus to the Only let in field.
        window.selectNextKeyView(nil)
        try? await Task.sleep(nanoseconds: 50_000_000)
        #expect(isTextInput(window.firstResponder), "Expected Tab to focus Only let in field, got \(String(describing: window.firstResponder))")

        // 3. Re-activating the open window preserves intentional user focus in the field.
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: window)
        try? await Task.sleep(nanoseconds: 50_000_000)
        #expect(isTextInput(window.firstResponder), "Expected existing field focus to be preserved on re-activation")

        // 4. Closing and reopening the window clears focus from the field again.
        NotificationCenter.default.post(name: NSWindow.willCloseNotification, object: window)
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: window)
        try? await Task.sleep(nanoseconds: 100_000_000)
        #expect(!isTextInput(window.firstResponder), "Expected reopened window not to focus text field, got \(String(describing: window.firstResponder))")

        // 5. Switching from another pane to Settings does not focus the text field.
        model.pane = .sites
        try? await Task.sleep(nanoseconds: 100_000_000)
        model.pane = .settings
        try? await Task.sleep(nanoseconds: 150_000_000)
        #expect(!isTextInput(window.firstResponder), "Expected switching to Settings not to focus text field, got \(String(describing: window.firstResponder))")
    }
}
