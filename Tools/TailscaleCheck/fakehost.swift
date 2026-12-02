// TailscaleCheck's stand-in for the owner's computer: a tsnet node on the
// local test control that accepts tailnet connections on its own port 22 and
// forwards each one to 127.0.0.1:$FWD_PORT (the check's throwaway sshd).
// Writes its tailnet IPv4 to <ip-file>. A process of its own, so it has its
// own Go runtime beside the one in the check.
//
//   CONTROL_URL=... FWD_PORT=... fakehost <state-dir> <ip-file>
import Foundation
import TailscaleKit

struct FileLog: LogSink {
    var logFileHandle: Int32? = nil
    let path: String
    func log(_ m: String) {
        if let h = FileHandle(forWritingAtPath: path) { h.seekToEndOfFile(); h.write((m + "\n").data(using: .utf8)!); try? h.close() }
    }
}
func say(_ s: String) { FileHandle.standardError.write((s + "\n").data(using: .utf8)!) }
func pump(_ a: Int32, _ b: Int32) {
    var buf = [UInt8](repeating: 0, count: 65536)
    while true {
        let n = read(a, &buf, buf.count); if n <= 0 { break }
        var off = 0
        while off < n { let w = buf[off..<n].withUnsafeBytes { write(b, $0.baseAddress, n - off) }; if w <= 0 { shutdown(b, SHUT_WR); return }; off += w }
    }
    shutdown(b, SHUT_WR)
}

let args = CommandLine.arguments
guard args.count == 3, let control = ProcessInfo.processInfo.environment["CONTROL_URL"] else { say("usage"); exit(2) }
unsetenv("SSLKEYLOGFILE")
try? FileManager.default.createDirectory(atPath: args[1], withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
let logPath = args[1] + "/tsnet.log"; FileManager.default.createFile(atPath: logPath, contents: nil)
let node = try TailscaleNode(config: Configuration(hostName: "fakehost", path: args[1], authKey: nil,
                                                   controlURL: control, ephemeral: false),
                             logger: FileLog(path: logPath))
try await node.up()
guard let ip = try await node.addrs().ip4, let handle = node.tailscale else { say("no ip4"); exit(1) }
var listener: Int32 = -1
guard tailscale_listen(handle, "tcp", "\(ip):22", &listener) == 0 else { say("listen failed"); exit(1) }
try ip.write(toFile: args[2], atomically: true, encoding: .utf8)
say("ready")
while true {
    var conn: Int32 = -1
    guard tailscale_accept(listener, &conn) == 0, conn >= 0 else { continue }
    Thread.detachNewThread {
        let local = socket(AF_INET, SOCK_STREAM, 0)
        var sin = sockaddr_in(); sin.sin_family = sa_family_t(AF_INET); sin.sin_port = in_port_t(Int(ProcessInfo.processInfo.environment["FWD_PORT"] ?? "22") ?? 22).bigEndian
        sin.sin_addr.s_addr = inet_addr("127.0.0.1")
        let ok = withUnsafePointer(to: &sin) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(local, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) } }
        guard ok == 0 else { say("local sshd unreachable"); close(conn); return }
        let t = Thread { pump(conn, local) }; t.start()
        pump(local, conn)
        while !t.isFinished { usleep(10_000) }
        close(local); close(conn)
    }
}
