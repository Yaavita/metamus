// Стандартный Quick Look (QLPreviewPanel) с автозапуском воспроизведения.
// Никакого System Events и никаких синтетических клавиш: аудио-превью Quick Look
// само начинает играть, когда панель становится key в активном приложении.
// Пробел панели посылать нельзя — QLPreviewPanel трактует его как «закрыть».
import AppKit
import QuickLookUI
import Darwin

private let debugEnabled = ProcessInfo.processInfo.environment["QLPREVIEW_DEBUG"] == "1"

private func debugLog(_ message: @autoclosure () -> String) {
    guard debugEnabled else { return }
    FileHandle.standardError.write(Data("qlpreview: \(message())\n".utf8))
}

private func die(_ message: String, code: Int32 = 2) -> Never {
    FileHandle.standardError.write(Data("qlpreview: \(message)\n".utf8))
    exit(code)
}

// Один helper на пользователя: lock + Unix-сокет во временной папке.
// Повторный запуск не открывает вторую панель, а переключает уже открытую.
private let runtimeDirectory = FileManager.default.temporaryDirectory
private let socketPath = runtimeDirectory.appendingPathComponent("metamus-qlpreview.sock").path
private let lockPath = runtimeDirectory.appendingPathComponent("metamus-qlpreview.lock").path

private func withUnixAddress<T>(_ path: String, _ body: (UnsafePointer<sockaddr>, socklen_t) -> T) -> T? {
    var address = sockaddr_un()
    address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
    address.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8CString)
    guard bytes.count <= MemoryLayout.size(ofValue: address.sun_path) else { return nil }
    withUnsafeMutablePointer(to: &address.sun_path) { pointer in
        let destination = UnsafeMutableRawPointer(pointer).assumingMemoryBound(to: CChar.self)
        for (index, byte) in bytes.enumerated() {
            destination[index] = byte
        }
    }
    return withUnsafePointer(to: &address) { pointer in
        pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { socketAddress in
            body(socketAddress, socklen_t(MemoryLayout<sockaddr_un>.size))
        }
    }
}

private func tryAcquireLock() -> Int32? {
    let fd = open(lockPath, O_CREAT | O_RDWR, mode_t(S_IRUSR | S_IWUSR))
    guard fd >= 0 else { return nil }
    guard flock(fd, LOCK_EX | LOCK_NB) == 0 else {
        close(fd)
        return nil
    }
    ftruncate(fd, 0)
    let pid = "\(getpid())\n"
    _ = pid.withCString { write(fd, $0, strlen($0)) }
    return fd
}

private func forwardToRunningHelper(_ path: String) -> Bool {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { return false }
    defer { close(fd) }
    guard let result = withUnixAddress(socketPath, { connect(fd, $0, $1) }), result == 0 else {
        return false
    }
    var timeout = timeval(tv_sec: 1, tv_usec: 0)
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
    var payload = Array(path.utf8)
    payload.append(0)
    let sent = payload.withUnsafeBytes { write(fd, $0.baseAddress, payload.count) }
    guard sent == payload.count else { return false }
    var ack = [UInt8](repeating: 0, count: 16)
    let received = read(fd, &ack, ack.count)
    guard received > 0 else { return false }
    let text = String(bytes: ack.prefix { $0 != 0 }, encoding: .utf8)
    return text == "OK"
}

private enum Startup {
    case server(Int32)
    case forwarded
    case failed(String)
}

private func acquireOrForward(_ path: String) -> Startup {
    let deadline = Date().addingTimeInterval(3.0)
    while Date() < deadline {
        if let lockFD = tryAcquireLock() { return .server(lockFD) }
        if forwardToRunningHelper(path) { return .forwarded }
        usleep(50_000)
    }
    if let lockFD = tryAcquireLock() { return .server(lockFD) }
    return .failed("другой qlpreview держит lock, но не отвечает")
}

private final class SingleInstanceServer {
    private let lockFD: Int32
    private var listenFD: Int32 = -1
    private var source: DispatchSourceRead?
    private var stopped = false
    var onPath: ((String) -> Bool)?

    init(lockFD: Int32) throws {
        self.lockFD = lockFD
        unlink(socketPath)
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw NSError(domain: "qlpreview", code: 1) }
        guard let bound = withUnixAddress(socketPath, { bind(fd, $0, $1) }), bound == 0 else {
            let code = errno
            close(fd)
            throw NSError(domain: "qlpreview", code: Int(code), userInfo: [NSLocalizedDescriptionKey: "bind: \(String(cString: strerror(code)))"])
        }
        chmod(socketPath, mode_t(S_IRUSR | S_IWUSR))
        guard listen(fd, 8) == 0 else {
            let code = errno
            close(fd)
            unlink(socketPath)
            throw NSError(domain: "qlpreview", code: Int(code), userInfo: [NSLocalizedDescriptionKey: "listen: \(String(cString: strerror(code)))"])
        }
        let flags = fcntl(fd, F_GETFL, 0)
        _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK)
        listenFD = fd
        debugLog("server listening at \(socketPath)")
    }

    func start() {
        guard listenFD >= 0 else { return }
        let readSource = DispatchSource.makeReadSource(fileDescriptor: listenFD, queue: .main)
        readSource.setEventHandler { [weak self] in self?.acceptPendingConnections() }
        readSource.resume()
        source = readSource
    }

    private func acceptPendingConnections() {
        while true {
            let client = accept(listenFD, nil, nil)
            guard client >= 0 else { return }
            var timeout = timeval(tv_sec: 1, tv_usec: 0)
            setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
            var noSigPipe: Int32 = 1
            setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &noSigPipe, socklen_t(MemoryLayout<Int32>.size))
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                let path = Self.readPath(client)
                DispatchQueue.main.async {
                    guard let self, !self.stopped else {
                        close(client)
                        return
                    }
                    let accepted = path.map { self.onPath?($0) ?? false } ?? false
                    Self.writeAck(client, accepted: accepted)
                    close(client)
                }
            }
        }
    }

    private static func readPath(_ fd: Int32) -> String? {
        var buffer = [UInt8](repeating: 0, count: 4096)
        var total = 0
        while total < buffer.count {
            let count = buffer.withUnsafeMutableBytes { raw in
                read(fd, raw.baseAddress!.advanced(by: total), raw.count - total)
            }
            if count <= 0 { break }
            total += count
            if buffer[0..<total].contains(0) { break }
        }
        let bytes = buffer[0..<total].prefix { $0 != 0 }
        return String(bytes: bytes, encoding: .utf8)
    }

    private static func writeAck(_ fd: Int32, accepted: Bool) {
        var payload = Array((accepted ? "OK" : "ERR").utf8)
        payload.append(0)
        _ = payload.withUnsafeBytes { write(fd, $0.baseAddress, payload.count) }
    }

    func stop() {
        guard !stopped else { return }
        stopped = true
        source?.cancel()
        source = nil
        if listenFD >= 0 {
            close(listenFD)
            listenFD = -1
        }
        unlink(socketPath)
        close(lockFD)
        debugLog("server stopped")
    }
}

private final class PreviewItem: NSObject, QLPreviewItem {
    var url: URL
    init(url: URL) { self.url = url }
    var previewItemURL: URL? { url }
    var previewItemTitle: String? { url.lastPathComponent }
}

private final class PreviewController: NSObject, QLPreviewPanelDataSource, QLPreviewPanelDelegate {
    private var item: PreviewItem
    private(set) var panel: QLPreviewPanel?
    var onClose: (() -> Void)?

    init(url: URL) {
        item = PreviewItem(url: url)
    }

    func install() -> Bool {
        guard let sharedPanel = QLPreviewPanel.shared() else { return false }
        panel = sharedPanel
        sharedPanel.dataSource = self
        sharedPanel.delegate = self
        // Панель должна переживать деактивацию helper-а; уровень чиним в тике.
        sharedPanel.hidesOnDeactivate = false
        sharedPanel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        sharedPanel.currentPreviewItemIndex = 0
        sharedPanel.reloadData()
        return true
    }

    func show(_ url: URL) {
        guard let sharedPanel = panel else { return }
        // Новый объект, а не смена URL у старого: QL кеширует preview item.
        item = PreviewItem(url: url)
        sharedPanel.currentPreviewItemIndex = 0
        sharedPanel.reloadData()
        sharedPanel.makeKeyAndOrderFront(nil)
        sharedPanel.orderFrontRegardless()
        // Именно пара вызовов делает helper активным (и панель key) на macOS 14:
        // новый NSApp.activate() без ignoringOtherApps фокуса не забирает.
        NSApp.activate(ignoringOtherApps: true)
        NSRunningApplication.current.activate(options: [.activateAllWindows])
        debugLog("showing \(url.path)")
    }

    func numberOfPreviewItems(in panel: QLPreviewPanel!) -> Int { 1 }

    func previewPanel(_ panel: QLPreviewPanel!, previewItemAt index: Int) -> QLPreviewItem! {
        debugLog("dataSource item -> \(item.url.lastPathComponent)")
        return item
    }

    func windowWillClose(_ notification: Notification) {
        debugLog("windowWillClose")
        onClose?()
    }
}

private final class AppController: NSObject, NSApplicationDelegate {
    private let initialPath: String
    private let lockFD: Int32
    private var server: SingleInstanceServer?
    private var preview: PreviewController?
    private var previousApp: NSRunningApplication?
    private var timer: Timer?
    private var hasShownPanel = false
    private var invisibleTicks = 0
    private var closeScheduled = false
    private var terminating = false
    private let startedAt = Date()

    init(path: String, lockFD: Int32) {
        initialPath = path
        self.lockFD = lockFD
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        previousApp = NSWorkspace.shared.frontmostApplication
        if previousApp?.processIdentifier == getpid() {
            previousApp = nil
        }

        let controller = PreviewController(url: URL(fileURLWithPath: initialPath))
        guard controller.install() else {
            die("QLPreviewPanel недоступна")
        }
        controller.onClose = { [weak self] in self?.panelClosed() }
        preview = controller

        do {
            let instanceServer = try SingleInstanceServer(lockFD: lockFD)
            instanceServer.onPath = { [weak self] path in self?.show(path: path) ?? false }
            instanceServer.start()
            server = instanceServer
        } catch {
            die("не удалось поднять single-instance сервер: \(error.localizedDescription)")
        }

        guard show(path: initialPath) else {
            die("файл не найден: \(initialPath)")
        }

        let watchdog = Timer(timeInterval: 0.2, repeats: true) { [weak self] _ in
            self?.tick()
        }
        RunLoop.main.add(watchdog, forMode: .common)
        timer = watchdog
    }

    @discardableResult
    private func show(path: String) -> Bool {
        guard FileManager.default.fileExists(atPath: path) else { return false }
        closeScheduled = false
        invisibleTicks = 0
        preview?.show(URL(fileURLWithPath: path))
        return true
    }

    private func tick() {
        guard let panel = preview?.panel else { return }
        if panel.isVisible {
            hasShownPanel = true
            invisibleTicks = 0
            let floating = NSWindow.Level.floating.rawValue
            if panel.level.rawValue < floating {
                panel.level = .floating
                panel.orderFrontRegardless()
                debugLog("panel level -> floating")
            }
        } else if hasShownPanel && !closeScheduled {
            invisibleTicks += 1
            if invisibleTicks >= 3 {
                panelClosed()
            }
        } else if !hasShownPanel && Date().timeIntervalSince(startedAt) > 8 {
            die("панель Quick Look не появилась")
        }
    }

    private func panelClosed() {
        guard !closeScheduled else { return }
        closeScheduled = true
        debugLog("panel closed")
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in
            guard let self, self.closeScheduled else { return }
            self.terminate()
        }
    }

    private func terminate() {
        guard !terminating else { return }
        terminating = true
        timer?.invalidate()
        timer = nil
        server?.stop()
        server = nil
        if let previous = previousApp, previous.processIdentifier != getpid() {
            debugLog("restoring \(previous.localizedName ?? "previous app")")
            previous.activate(options: [.activateAllWindows])
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) {
            NSApp.terminate(nil)
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationWillTerminate(_ notification: Notification) {
        timer?.invalidate()
        server?.stop()
    }
}

signal(SIGPIPE, SIG_IGN)

let arguments = CommandLine.arguments
guard arguments.count >= 2 else {
    die("использование: qlpreview <файл>")
}
let initialPath = arguments[1]
guard FileManager.default.fileExists(atPath: initialPath) else {
    die("файл не найден: \(initialPath)")
}

switch acquireOrForward(initialPath) {
case .forwarded:
    exit(0)
case .failed(let message):
    die(message, code: 3)
case .server(let lockFD):
    let application = NSApplication.shared
    application.setActivationPolicy(.accessory)
    let controller = AppController(path: initialPath, lockFD: lockFD)
    application.delegate = controller
    application.run()
}
