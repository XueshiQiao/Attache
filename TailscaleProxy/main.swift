//
//  main.swift — attache-ts-proxy
//
//  ssh's ProxyCommand for a host reached through Attaché's embedded
//  Tailscale node:
//
//      ProxyCommand='<…>/attache-ts-proxy' '<state>/proxy.sock' %h %p
//
//  It connects to the app's bridge (TailscaleBridge), names the target, and
//  then carries ssh's stdin to the socket and the socket to ssh's stdout.
//  ssh shows whatever this prints on stderr, so every failure is a sentence.
//

import Foundation

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data(("attache-ts-proxy: " + message + "\n").utf8))
    exit(255)
}

let args = CommandLine.arguments
guard args.count == 4 else { fail("usage: attache-ts-proxy <socket> <host> <port>") }

let fd = socket(AF_UNIX, SOCK_STREAM, 0)
guard fd >= 0 else { fail("could not make a socket") }
var on: Int32 = 1
setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
signal(SIGPIPE, SIG_IGN)

var addr = sockaddr_un()
addr.sun_family = sa_family_t(AF_UNIX)
let path = Array(args[1].utf8)
guard path.count < MemoryLayout.size(ofValue: addr.sun_path) else { fail("socket path too long") }
withUnsafeMutableBytes(of: &addr.sun_path) { raw in
    raw.copyBytes(from: path)
    raw[path.count] = 0
}
let connected = withUnsafePointer(to: &addr) {
    $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
    }
}
guard connected == 0 else {
    fail("Attaché's Tailscale is not running. Open Attaché and turn it on in Settings → Tailscale.")
}

let request = Array("\(args[2]) \(args[3])\n".utf8)
guard request.withUnsafeBytes({ write(fd, $0.baseAddress, request.count) }) == request.count else {
    fail("the bridge closed the connection")
}

// The bridge's one-line answer, read a byte at a time so nothing past the
// newline — the far end's first bytes — is taken from ssh.
var answer = [UInt8]()
var byte: UInt8 = 0
while answer.count < 4096 {
    guard read(fd, &byte, 1) == 1 else { fail("the bridge closed the connection") }
    if byte == 0x0a { break }
    answer.append(byte)
}
let line = String(decoding: answer, as: UTF8.self)
if line.hasPrefix("ERR ") { fail(String(line.dropFirst(4))) }
guard line == "OK" else { fail("unexpected answer from the bridge") }

func pump(from a: Int32, to b: Int32) {
    var buf = [UInt8](repeating: 0, count: 65536)
    while true {
        let n = read(a, &buf, buf.count)
        if n < 0, errno == EINTR { continue }
        if n <= 0 { return }
        var off = 0
        while off < n {
            let w = buf[off..<n].withUnsafeBytes { write(b, $0.baseAddress, n - off) }
            if w < 0, errno == EINTR { continue }
            if w <= 0 { return }
            off += w
        }
    }
}

Thread.detachNewThread {
    pump(from: STDIN_FILENO, to: fd)
    shutdown(fd, SHUT_WR)
}
pump(from: fd, to: STDOUT_FILENO)
exit(0)
