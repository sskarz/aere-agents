//
//  What `aere-secure` is tested on: lines, handshakes, proofs, names and links made by today's Swift code, with the keys that
//  made them. The keys are made up here (`madeUp`) or made for one line and never used again.
//
@testable import AereAgentKit
import Crypto
import Foundation

/// Bytes that are plainly nobody's key: a hash of a name.
private func madeUp(_ name: String) -> Data { Data(SHA256.hash(data: Data("made up for a test: \(name)".utf8))) }
private func identity(_ name: String) -> RemoteIdentity { RemoteIdentity(secret: madeUp(name))! }

// MARK: Lines

private struct Sealed: Encodable { var from: String; var number: Int; var channel: UInt8; var kind: UInt8; var payload: Data; var bytes: Data }
private struct Line: Encodable {
    var dialsSecret: Data, listensSecret: Data, dialsOpening: Data, listensOpening: Data, binding: String
    var frames: [Sealed]
}

/// The key a line made for itself. Nothing in the app can read it.
private func ownKey(of line: RemoteSecureLine) -> Data {
    (Mirror(reflecting: line).descendant("own") as! Curve25519.KeyAgreement.PrivateKey).rawRepresentation
}

private func line() -> Line {
    var dials = RemoteSecureLine(.dials), listens = RemoteSecureLine(.listens)
    let first = dials.opening, second = try! listens.take(first)!
    precondition(try! dials.take(second) == nil && dials.binding == listens.binding)
    var made = Line(dialsSecret: ownKey(of: dials), listensSecret: ownKey(of: listens), dialsOpening: first, listensOpening: second, binding: dials.binding!, frames: [])
    let said: [RemoteSecureLine.Frame] = [
        .init(.word, .line, RemoteWire.line(RemoteDirectWord.connects)), .init(.asks, .begin, Data("1".utf8)), .init(.asks, .line, Data("caf\u{E9} / \"hi\"".utf8)),
        .init(.back, .line, Data([0, 1, 254, 255])), .init(.asks, .line), .init(.back, .end),
    ]
    // Past 256 the counter takes a second byte.
    for number in 0..<300 {
        let frame = said[number % said.count]
        for from in ["dials", "listens"] {
            let bytes = from == "dials" ? dials.seal(frame)! : listens.seal(frame)!
            if from == "dials" { precondition(try! listens.take(bytes) == nil && listens.next() == frame) } else { precondition(try! dials.take(bytes) == nil && dials.next() == frame) }
            if number < said.count || (254...258).contains(number) {
                made.frames.append(Sealed(from: from, number: number, channel: frame.channel.rawValue, kind: frame.kind.rawValue, payload: frame.payload, bytes: bytes))
            }
        }
    }
    return made
}

// MARK: Handshakes

private struct Handshake: Encodable {
    var name: String, deviceSecret: Data, hostSecret: Data, deviceName: String, hostName: String, kind: String?, binding: String?
    var deviceNonce: String, hostNonce: String
    /// As they went over: hello, challenge, prove.
    var greetings: [RemoteGreeting]
    var code: String
}

private func handshake(_ name: String, kind: RemoteDeviceKind = .mac, deviceName: String = "Sam\u{2019}s MacBook", binding: String? = nil) -> Handshake {
    let one = identity("device"), two = identity("host")
    var device = RemoteDeviceHandshake(identity: one, name: deviceName, kind: kind, knownHost: two.id, binding: binding)
    var host = RemoteHostHandshake(identity: two, name: "Mac mini", binding: binding)
    guard case .send(let challenge) = host.receive(device.hello), case .challenge(_, _, _, let hostNonce, _) = challenge,
          case .send(let proof) = device.receive(challenge), case .prove(_, let nonce) = proof,
          case .proved(one.id, _, kind, let code) = host.receive(proof), device.receive(.waiting(code: "")) == .showCode(code) else { preconditionFailure(name) }
    return Handshake(name: name, deviceSecret: madeUp("device"), hostSecret: madeUp("host"), deviceName: deviceName, hostName: "Mac mini", kind: kind.rawValue,
                     binding: binding, deviceNonce: nonce, hostNonce: hostNonce, greetings: [device.hello, challenge, proof], code: code)
}

/// Betas 46 and 47 spoke version 1 and said no kind.
private func oldHandshake() -> Handshake {
    let one = identity("device"), two = identity("host"), nonce = RemoteNonce.make(), sealed = RemoteNonce.sealed(nonce)
    var host = RemoteHostHandshake(identity: two, name: "Mac mini")
    let hello = RemoteGreeting.hello(version: 1, oldest: 1, device: one.id, name: "Old", sealed: sealed)
    guard case .send(let challenge) = host.receive(hello), case .challenge(1, _, _, let hostNonce, _) = challenge else { preconditionFailure() }
    let digest = RemoteTranscriptDigest(version: 1, device: one.id, deviceName: "Old", deviceSealed: sealed, kind: nil, host: two.id, hostName: "Mac mini", hostNonce: hostNonce)
    let proof = RemoteGreeting.prove(signature: one.sign(digest.signed(by: .device)), nonce: nonce)
    guard case .proved(_, _, .mac, let code) = host.receive(proof) else { preconditionFailure() }
    return Handshake(name: "version 1", deviceSecret: madeUp("device"), hostSecret: madeUp("host"), deviceName: "Old", hostName: "Mac mini", kind: nil, binding: nil,
                     deviceNonce: nonce, hostNonce: hostNonce, greetings: [hello, challenge, proof], code: code)
}

// MARK: Proofs, names

private struct Proofs: Encodable { var secret: Data; var id: String; var sign: String; var device: String; var macVoucher: String; var phoneVoucher: String; var binding: String; var presence: String }
private struct Name: Encodable { var said: String; var cleaned: String }

// MARK: Links and SSH

private struct Link: Encodable { var text: String; var json: String }
/// What is read from something pasted: the link as it is afterwards, or why not. `now`: seconds since 1970. No `now`: an invite.
private struct Pasted: Encodable { var name: String; var pasted: String; var now: Double?; var json: String?; var problem: String? }
private struct SSH: Encodable {
    var secret: Data, publicLine: String, privateFileHash: Data, setupLine: String, deviceLine: String, device: String, knownHosts: String, arguments: [String]
}

private func sorted(_ value: some Encodable) -> String {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
    encoder.dateEncodingStrategy = .secondsSince1970
    return String(decoding: try! encoder.encode(value), as: UTF8.self)
}
private func said(_ problem: RemoteSetupLink.Problem) -> String {
    switch problem { case .unreadable: "unreadable"; case .expired: "expired"; case .newer: "newer" }
}

func recordSecure(_ write: (String, [String]) throws -> Void) throws {
    func text(_ value: some Encodable) -> String { String(decoding: RemoteWire.line(value), as: UTF8.self) }
    let lines = [line(), line()]
    try write("secure-lines.jsonl", lines.map(text))
    try write("handshakes.jsonl", [
        handshake("over SSH"), handshake("direct", binding: lines[0].binding), handshake("a phone", kind: .phone, binding: lines[1].binding),
        handshake("another alphabet", deviceName: "\u{5C71}\u{7530}\u{306E}Mac \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"), oldHandshake(),
    ].map(text))
    let host = identity("host"), device = identity("device").id
    try write("proofs.jsonl", [text(Proofs(secret: madeUp("host"), id: host.id, sign: RemoteDirect.sign(of: host.id), device: device, macVoucher: host.voucher(for: device),
                                           phoneVoucher: host.voucher(for: device, kind: .phone), binding: lines[0].binding, presence: host.presence(on: lines[0].binding)))])
    let names = ["  My\u{202E}\n Mac\u{200B}  ", "\u{200B}", "", String(repeating: "a", count: 99), "Sam\u{2019}s MacBook Pro", "a  b", " \u{202E} x ", String(repeating: "a ", count: 80),
                 "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} Mac", "tab\there", "no\u{A0}break \u{A0}", "\u{3000}wide\u{3000}", "e\u{301}" + String(repeating: "e\u{301}", count: 70), "\u{E000}private", "\u{2028}line",
                 "\u{1F1FA}\u{1F1F8}\u{1F1EB}\u{1F1F7}", "a\u{AD}b"]
    try write("names.jsonl", names.map { text(Name(said: $0, cleaned: RemoteNames.cleaned($0))) })

    let key = RemoteSSHKey(secret: madeUp("setup link"))!, hostKey = RemoteSSHKey(secret: madeUp("ssh host"))!.publicLine
    let expires = Date(timeIntervalSince1970: 1_798_300_800.25)
    let invite = RemoteDirectInvite(name: "Box", kind: .linux, sign: RemoteDirect.sign(of: host.id), route: RemoteDirectRoute(addresses: ["192.168.1.20", "box.local"], port: 47_371))
    let setup = RemoteSetupLink(name: "Sam\u{2019}s Box", host: host.id, user: "sam", addresses: ["box.local", "192.168.1.20"], hostKey: hostKey, secret: key.secret, expires: expires)
    try write("links.jsonl", [text(Link(text: invite.text, json: sorted(invite))), text(Link(text: setup.text, json: sorted(setup)))])

    var pasted: [Pasted] = []
    func paste(_ name: String, _ words: String, now: Double = 1_798_300_700) {
        switch RemoteSetupLink.read(words, now: Date(timeIntervalSince1970: now)) {
        case .success(let link): pasted.append(Pasted(name: name, pasted: words, now: now, json: sorted(link)))
        case .failure(let why): pasted.append(Pasted(name: name, pasted: words, now: now, problem: said(why)))
        }
    }
    func pasteInvite(_ name: String, _ words: String) {
        switch RemoteDirectInvite.read(words) {
        case .success(let link)?: pasted.append(Pasted(name: name, pasted: words, json: sorted(link)))
        case .failure(let why)?: pasted.append(Pasted(name: name, pasted: words, problem: said(why)))
        case nil: pasted.append(Pasted(name: name, pasted: words))
        }
    }
    func changed(_ change: (inout RemoteSetupLink) -> Void) -> String { var link = setup; change(&link); return link.text }
    func changedInvite(_ change: (inout RemoteDirectInvite) -> Void) -> String { var link = invite; change(&link); return link.text }
    func broken(_ text: String) -> String { "Here: \n" + text.prefix(60) + "\r\n  " + text.dropFirst(60) + "\n" }
    paste("as it is", setup.text)
    paste("line breaks and words before", broken(setup.text))
    paste("words after", "Here: " + setup.text + "\n\nSent from my Mac")
    paste("capitals", setup.text.replacingOccurrences(of: "aere-setup", with: "AERE-Setup"))
    paste("half", String(setup.text.dropLast(20)))
    paste("something else", "https://example.com")
    paste("an invite", invite.text)
    paste("a little late", setup.text, now: 1_798_300_860)
    paste("too late", setup.text, now: 1_798_300_861)
    paste("newer", changed { $0.version = 2 })
    paste("version 0", changed { $0.version = 0 })
    paste("a bad address among good ones", changed { $0.addresses = ["-v", "box.local", "a b", "box.local:22", "fe80::1%en0"] })
    paste("only an option as address", changed { $0.addresses = ["-oProxyCommand=touch"] })
    paste("an option as user", changed { $0.user = "-l" })
    paste("two host keys", changed { $0.hostKey = hostKey + "\n* " + hostKey })
    paste("a host key with a comment", changed { $0.hostKey = hostKey + " me@box" })
    paste("a short host", changed { $0.host = "aG9zdA==" })
    paste("a short secret", changed { $0.secret = Data([1, 2, 3]) })
    paste("many addresses", changed { $0.addresses = (1...12).map { "10.0.0.\($0)" } })
    paste("a name that hides", changed { $0.name = "a\u{202E}b\n" })
    pasteInvite("invite as it is", invite.text)
    pasteInvite("invite with line breaks", broken(invite.text))
    pasteInvite("invite and words after", "Here: " + invite.text + "\nSent from my Mac")
    pasteInvite("invite in capitals", invite.text.replacingOccurrences(of: "aere-mac", with: "Aere-Mac"))
    pasteInvite("half an invite", String(invite.text.dropLast(30)))
    pasteInvite("no invite", "https://example.com")
    pasteInvite("a setup link", setup.text)
    pasteInvite("newer invite", changedInvite { $0.version = 2 })
    pasteInvite("invite without a sign", changedInvite { $0.sign = "x" })
    pasteInvite("invite to one of the system's ports", changedInvite { $0.route.port = 22 })
    pasteInvite("invite to an option", changedInvite { $0.route.addresses = ["-oProxyCommand=x"] })
    pasteInvite("invite with odd addresses", changedInvite { $0.route.addresses = ["box.local", "me@box", "box.local", "ssh box", "box:22", "10.0.0.4", "[fe80::1]", "fe80::1", " box"] })
    pasteInvite("invite with many addresses", changedInvite { $0.route.addresses = (1...30).map { "10.0.0.\($0)" } })
    try write("pasted.jsonl", pasted.map(text))

    let helper = "/Applications/Aere Browser.app/Contents/Helpers/aere", route = RemoteOwnKeyRoute(user: "sam", addresses: ["box.local"], hostKey: hostKey)
    try write("ssh.jsonl", [text(SSH(secret: key.secret, publicLine: key.publicLine, privateFileHash: Data(SHA256.hash(data: Data(key.privateFile.utf8))),
                                     setupLine: RemoteAuthorizedKeys.line(key: key.publicLine, helperPath: helper, expires: expires)!,
                                     deviceLine: RemoteAuthorizedKeys.line(key: key.publicLine, helperPath: helper, device: device)!, device: device,
                                     knownHosts: route.knownHosts, arguments: route.arguments(address: "box.local", keyFile: "/a b/key", knownHostsFile: "/a b/hosts")!))])
}
