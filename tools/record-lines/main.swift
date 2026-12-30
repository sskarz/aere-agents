//
//  Writes real lines of the language Aere's apps speak, as today's Swift code writes them, for the Rust side's tests.
//  Run: swift run lines <folder>
//
import AereAgentKit
import Foundation

let folder = URL(fileURLWithPath: CommandLine.arguments[1])
try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)

func text(_ value: some Encodable) -> String { String(decoding: RemoteWire.line(value), as: UTF8.self) }
func write(_ name: String, _ lines: [String]) throws {
    try Data((lines.joined(separator: "\n") + "\n").utf8).write(to: folder.appendingPathComponent(name))
    print(name, lines.count)
}
func id(_ n: Int) -> UUID { UUID(uuidString: String(format: "AB12CD34-0000-4000-8000-%012X", n))! }
let day = Date(timeIntervalSince1970: 1_798_300_800.25)

// MARK: Pieces

var question = AgentChatQuestion(header: "Library", text: "Which one?", options: [.init(label: "Postgres (Recommended)", detail: "Safe"), .init(label: "SQLite")],
                                 multiSelect: true, allowsOther: true, isSecret: false)
question.position = (1, 3)
question.source = "a server"
question.wasAnswered = true
question.earlierAnswer = ["SQLite"]
let plainQuestion = AgentChatQuestion(text: "Your key?", options: [], isSecret: true)

func tool(_ n: Int, full: Bool = false) -> RemoteTool {
    var tool = RemoteTool(id: "call-\(n)", title: "Run tests", kind: "execute", status: "completed")
    guard full else { return tool }
    tool.words = "Discord: send message"
    tool.detail = "swift test"
    tool.output = "ok \"quoted\" / slash \u{1F600} e\u{301}"
    tool.summary = "3 passed"
    tool.paths = ["Sources/a.swift"]
    tool.changes = [.init(path: "a.swift", old: "let a = 1", new: "let a = 2"), .init(path: "b.swift", old: nil, new: "+ new", isPatch: true)]
    tool.input = "{\"command\":\"swift test\"}"
    tool.isCut = true
    tool.plan = "# Plan"
    tool.media = [RemoteMediaName(target: "shot.png", words: "A picture")]
    return tool
}
func ask(full: Bool) -> RemoteAsk {
    var ask = RemoteAsk(id: "ask-1", tool: tool(9, full: full), options: [.init(id: "yes", name: "Allow", kind: "allow_once"), .init(id: "no", name: "Reject", kind: "reject_once")],
                        question: full ? question : nil, form: full ? "form-1" : nil)
    if full { ask.holdsTurn = false }
    return ask
}
func entry(_ n: Int, _ kind: String = "agent", _ words: String = "Hello") -> RemoteEntry { RemoteEntry(id: n, kind: kind, text: words) }
var fullEntry = entry(1, "user", "Look at \"this\" / that\nand \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}")
fullEntry.from = "the coordinator"
fullEntry.context = "This tab"
fullEntry.files = ["a.txt"]
fullEntry.media = [RemoteMediaName(target: "aere-file:x", words: "a.txt")]
fullEntry.isStreaming = false
fullEntry.isProblem = true
fullEntry.isOnCard = true
fullEntry.activity = RemoteActivity(tools: [tool(1), tool(2, full: true)], dropped: 2, thought: "Hm", thoughtSeconds: 4, isRunning: true)
fullEntry.card = "{\"id\":\"x\"}"

var fullState = RemoteChatState(title: "New grid", agent: "claude", agentName: "Claude Code", isCoordinator: true, status: "working", line: "Working \u{B7} 6 min",
                                turnSeconds: 12.5, turn: 3, waiting: ["next", "then"], ask: ask(full: true), asksMore: 2, closed: "This project is archived.")
fullState.held = [RemoteHeld(id: 7, hasMore: true, files: [id(70)]), nil]
fullState.isUnseen = true
fullState.wentWell = false
fullState.folder = "~/code/app"
fullState.isOwnCopy = true
fullState.earlier = id(71)
fullState.steps = [RemoteStep("Look", state: RemoteStep.done), RemoteStep("Do", state: RemoteStep.now), RemoteStep("Tell")]
let plainState = RemoteChatState(title: "Chat", agent: "codex", agentName: "Codex")

var fullChat = RemoteChat(id: id(1), project: id(2), revision: 5, state: fullState, entries: [fullEntry, entry(2)], isCut: true)
fullChat.stream = "stream-1"
fullChat.hidden = 12
fullChat.sizes = ["shot.png": [640, 480.5]]
let plainChat = RemoteChat(id: id(1), project: RemoteWire.noProject, revision: 1, state: plainState, entries: [])

var fullThread = RemoteThread(id: id(3), label: "t3", title: "New grid", agent: "claude", agentName: "Claude Code", group: "needsYou", line: "Wants to run: git push", since: day, question: "ask-1")
fullThread.isUnseen = true
fullThread.branch = "aere/t3-new-grid"
fullThread.pulls = ["https://github.com/a/b/pull/1"]
fullThread.merge = RemoteMerge(into: "main", commits: 2, commit: "abc123", asks: "Please bring main in first.")
let plainThread = RemoteThread(id: id(4), title: "Chat", agent: "opencode", agentName: "OpenCode")
let project = RemoteProject(id: id(2), name: "Aere", icon: "{\"symbol\":\"leaf\"}", folderLine: "aere \u{B7} own copy per thread", profile: "Work", needsYou: 1,
                            coordinator: plainThread, threads: [fullThread, plainThread], threadModels: ["claude": "opus"], isMuted: true)
let about = RemoteAbout(kind: .linux, route: RemoteDirectRoute(addresses: ["192.168.1.20", "100.101.1.2"], port: 47_800))
var fullProjects = RemoteProjects([project, RemoteProject(id: id(5), name: "Empty")], opensPorts: true, agents: [RemoteAgent(kind: "claude", name: "Claude Code", isSignedOut: true), RemoteAgent(kind: "codex", name: "Codex")],
                                  linuxProgram: "12", looksForAgents: false, about: about, chats: [plainThread], addresses: ["100.101.1.2"], takesPicks: true, showsMedia: true, saysUsage: true,
                                  keepsNotes: true, switchesAgents: true, takesEdits: true, takesFiles: true, startsThreads: true, makesProjects: true, changesProjects: true, showsArtifacts: true)
fullProjects.changedChats = [fullThread]

let choice = RemoteOption.Choice(value: "opus", name: "Opus", line: "Best", group: "Claude", onlyThere: true)
let option = RemoteOption(id: "model", name: "Model", kind: "model", value: "opus", choices: [choice, .init(value: "haiku", name: "Haiku")])
let setup = RemoteChatSetup(picks: ["model": "opus"], ownCopy: true, goesOnFrom: id(8))
let bytes = Data([0, 1, 2, 250, 251, 252, 253, 254, 255])

// MARK: Requests

let changesOfProjects: [RemoteProjectChange] = [
    .add(folder: "~/code/app", name: "App", agent: "claude", icon: "{}", id: id(6)), .add(folder: "", name: nil, agent: nil), .rename(project: id(2), name: "B"),
    .remove(project: id(2)), .makeFolder(path: "~/new"), .mute(project: id(2), true), .archive(project: id(2)),
    .instruct(project: id(2), "Be kind", before: ""), .model(project: id(2), option: "claude", value: ""), .lookForAgents,
]
let edits: [RemoteChatEdit] = [.rename("New"), .resolve, .reopen, .close, .delete, .bringIn(into: "main", commit: "abc")]
let queueEdits: [RemoteQueueEdit] = [.sendNow, .takeBack, .remove]
let ports: [RemotePortMessage] = [.open(port: 3000), .bytes(bytes), .took(12), .shut(problem: nil), .shut(problem: .nothingThere), .shut(problem: .refused), .shut(problem: .lost)]
let noteChanges: [RemoteNoteChange] = [
    .save(owner: id(9), file: "style.md", name: "Style", text: "Short.", was: "Long."), .save(owner: id(9), file: nil, name: "New", text: "x"),
    .delete(owner: id(9), file: "style.md"), .putBack(owner: id(9), file: "style.md"), .remember(false),
]
var requests: [RemoteRequest] = [
    .watch(chat: id(1), have: RemoteMark(stream: "s", revision: 4), most: 40), .watch(chat: id(1), have: nil), .unwatch(chat: id(1)), .seen(chat: id(1)),
    .send(id: "p1", project: id(2), chat: id(1), text: "Hi / \"you\"", files: [id(70)]), .send(id: "p1", project: id(2), chat: nil, text: "Hi"), .stop(id: "p2", chat: id(1)),
    .answer(id: "p3", chat: id(1), request: "ask-1", option: "yes", words: nil), .answer(id: "p3", chat: id(1), request: "ask-1", option: nil, words: ["a", "b"]),
    .card(id: "p4", chat: id(1), card: id(10), action: "start.0", words: nil), .card(id: "p4", chat: id(1), card: id(10), action: nil, words: ["x"]),
    .move(id: "p5", chat: id(1), request: "ask-1", back: true), .register(id: "p6", key: "ssh-ed25519 AAAA"),
    .folders(id: "p7", path: nil), .folders(id: "p7", path: "~/code"), .projectSettings(id: "p8", project: id(2)),
    .media(id: "p9", chat: id(1), RemoteMediaAsk("shot.png", press: .show, part: .init(of: .small, from: 5))), .media(id: "p9", chat: id(1), RemoteMediaAsk("shot.png", press: .again, part: .init(of: .whole))),
    .media(id: "p9", chat: id(1), RemoteMediaAsk("shot.png")),
    .artifact(id: "p10", chat: id(1), RemoteArtifactAsk(id(11), part: .init(version: 2, file: "index.html", from: 3))), .artifact(id: "p10", chat: id(1), RemoteArtifactAsk(id(11))),
    .file(id: "p11", RemoteFilePart(file: id(70), name: "a.txt", total: 9, from: 0, data: bytes)),
    .newChat(id: "p12", chat: id(12), folder: "~/code", agent: "claude", text: "Hi", setup: setup, files: [id(70)], project: id(2)), .newChat(id: "p12", chat: id(12), folder: nil, agent: nil, text: "Hi"),
    .newChat(id: "p12", chat: id(12), folder: nil, agent: nil, text: "Hi", setup: RemoteChatSetup()),
    .option(id: "p13", chat: id(1), option: "model", value: "opus"), .alerts(id: "p14", on: true, account: "abc"), .alerts(id: "p14", on: false, account: nil), .tryAlert(id: "p15"),
    .usage, .notes(true), .note(id: "p16", owner: id(9), file: "style.md"), .offersBrowser(true), .browseWaits(id: "b1", false),
    .browsed(id: "b1", result: "{}", error: nil, mayRead: true), .browsed(id: "b1", result: nil, error: "No", mayRead: false), .mutual(about), .mutual(RemoteAbout(kind: .macMini, route: nil)),
    .forgetMe, .askAgain, .ping,
]
requests += changesOfProjects.map { .project(id: "p20", $0) }
requests += edits.map { .edit(id: "p21", chat: id(1), $0) }
requests += queueEdits.map { .queue(id: "p22", chat: id(1), item: 7, text: "next", $0) }
requests += ports.map { .port(stream: 3, $0) }
requests += noteChanges.map { .changeNote(id: "p23", $0) }
requests += [.settings(true), .settings(false)]
let settingChanges: [RemoteSettingChange] = [
    .usual(agent: "claude", option: "model", value: "opus"), .usual(agent: "claude", option: "mode", value: nil), .usual(agent: "claude", option: "mode", value: "aere.full-access"),
    .usual(agent: "claude", option: "mode", value: "aere.full-access", isSure: true), .answersProjects(true),
]
requests += settingChanges.map { .changeSetting(id: "p24", $0) }
let keyChanges: [RemoteKeyChange] = [
    .put(agent: "opencode", service: "openrouter", key: "made-up-and-no-key"), .put(agent: "opencode", service: "local", key: nil, address: "http://127.0.0.1:9", isSure: true),
    .remove(agent: "opencode", service: "openrouter"),
]
requests += keyChanges.map { .changeKey(id: "p25", $0) }
requests += [
    .send(id: "p26", project: id(2), chat: id(1), text: "Go on", next: RemoteNextAgent(agent: "codex", picks: ["model": "opus", "mode": "aere.full-access"], isSure: true)),
    .send(id: "p26", project: id(2), chat: id(1), text: "Go on", next: RemoteNextAgent(agent: "codex", picks: ["mode": "aere.full-access"])), .send(id: "p26", project: id(2), chat: id(1), text: "Go on", next: RemoteNextAgent(agent: "opencode")),
    .option(id: "p27", chat: id(1), option: "mode", value: "aere.full-access", isSure: true), .option(id: "p27", chat: id(1), option: "mode", value: "aere.full-access"),
    .newChat(id: "p28", chat: id(12), folder: nil, agent: "claude", text: "Hi", setup: RemoteChatSetup(picks: ["mode": "aere.full-access"], isSure: true)),
    .newChat(id: "p28", chat: id(12), folder: nil, agent: "claude", text: "Hi", setup: RemoteChatSetup(picks: ["mode": "aere.full-access"])),
    .newChat(id: "p28", chat: id(12), folder: nil, agent: "codex", text: "Go on", setup: RemoteChatSetup(goesOnFrom: id(8))),
]
requests += [
    .makeFolder(path: "~/code/new"), .makeFolder(path: "~/.ssh/new"), .instruct(project: id(2), "Be brief", before: "Be kind"), .model(project: id(2), option: "thread.claude", value: "opus"), .model(project: id(2), option: "coordinator.claude", value: ""),
].map { .project(id: "p29", $0) }
// What an agent asked to change about its project, and the person's yes. (Keys: made up.)
requests += [
    .approve(id: "p30", chat: id(1), request: "ask-1", keys: ["PARCELS_KEY": "made-up-and-no-key"]), .approve(id: "p30", chat: id(1), request: "ask-1", keys: [:]),
    .card(id: "p31", chat: id(1), card: id(20), action: RemoteCard.undo, words: nil),
]
requests += [.agentsMay(project: id(2), "alone"), .agentChange(project: id(2), change: id(21), isUndone: true), .agentChange(project: id(2), change: id(21), isUndone: false)].map { .project(id: "p32", $0) }
try write("requests.jsonl", requests.map(text))

// MARK: What the host says

var fullChange = RemoteChatChange(chat: id(1), revision: 6)
fullChange.state = fullState
fullChange.dropped = 1
fullChange.from = 0
fullChange.entries = [fullEntry]
fullChange.isCut = true
var grown = RemoteChatChange(chat: id(1), revision: 7)
grown.grew = " more"
var media = RemoteMedia(.here, type: .png)
media.width = 640; media.height = 480.5; media.bytes = 9; media.mark = "m1"; media.moves = false; media.address = "https://example.com/a.png"
media.part = .init(from: 0, total: 9, mark: "m1", type: .jpeg, data: bytes)
var artifact = RemoteArtifact(.here)
artifact.title = "Page"; artifact.kind = "page"; artifact.version = 2; artifact.view = "index.html"; artifact.file = "index.html"; artifact.isAlone = true; artifact.picture = bytes
artifact.part = .init(from: 0, total: 9, type: "text/html", data: bytes)
let usage = RemoteUsage(agent: "claude", chat: id(1), full: 0.25, plan: "Claude Max",
                        limits: [.init(id: "plan", name: "Plan", meters: [.init(id: "5h", name: "5-hour limit", used: 0.31, text: "$1 of $2", resetsAt: day, isReached: true), .init(id: "w", name: "Week")])], isComing: true, needsSignIn: false)
let notes = RemoteNotes(isOn: true, groups: [.init(id: id(9), name: "Work", notes: [RemoteNote(file: "style.md", name: "Style", line: "How to write", by: "Saved by Codex", changed: day), RemoteNote(file: "b.md", name: "B", line: "", by: "")]), .init(id: id(10), notes: [])])
let act = RemoteAgentCommand(name: "review", line: "Looks at changes", hint: "what", inNewChat: true, act: .newChat, aliases: ["r"])
var events: [RemoteEvent] = [
    .projects(fullProjects), .projects(RemoteProjects([])), .chat(fullChat), .chat(plainChat), .changed(fullChange), .changed(grown), .changed(RemoteChatChange(chat: id(1), revision: 2)),
    .gone(chat: id(1)), .done(id: "p1", problem: nil), .done(id: "p1", problem: "It isn\u{2019}t there."),
    .folders(id: "p7", RemoteFolders(path: "/home/sam", parent: "/home", recent: [.init(path: "/home/sam/a", name: "a", isGit: true)], folders: [.init(path: "/home/sam/b", name: "b")], isCut: true, problem: "No")), .folders(id: "p7", RemoteFolders(folders: [])),
    .projectSettings(id: "p8", RemoteProjectSettings(instructions: "Be kind", most: 8000, models: [option])), .projectSettings(id: "p8", nil),
    .media(id: "p9", media), .artifact(id: "p10", artifact), .artifactChanged(id(11)), .file(id: "p11", RemoteFileState(have: 9)), .file(id: "p11", RemoteFileState(have: 0, problem: "Too large")),
    .mediaChanged(chat: id(1)), .options(RemoteOptions(agent: "claude", chat: id(1), options: [option], isComing: true)), .options(RemoteOptions(agent: "claude", options: [])),
    .commands(RemoteAgentCommands(agent: "claude", chat: id(1), commands: [act, RemoteAgentCommand(name: "x")])), .commands(RemoteAgentCommands(agent: "claude", commands: [])),
    .usage(usage), .usage(RemoteUsage(agent: "codex")), .notes(notes), .note(id: "p16", text: "Short."), .note(id: "p16", text: nil),
    .alerts(RemoteAlertOffer(isPossible: true, key: RemoteAlertKey(secret: bytes))), .alerts(RemoteAlertOffer(isPossible: false)),
    .browse(id: "b1", chat: id(1), agent: "Claude Code", step: "{}"), .stopBrowsing(id: "b1"), .browsingDone(chat: id(1)), .browsingOpen(chats: [id(1)]), .pong,
]
events += ports.map { .port(stream: 3, $0) }
events += [RemoteEnding.sharingOff, .removed, .agentsOff, .quitting].map { .ended($0) }
events += [RemoteMedia.State.web, .asks, .link, .offline, .missing, .there].map { .media(id: "p9", RemoteMedia($0)) }
events += [RemoteArtifact.State.gone, .missing, .later].map { .artifact(id: "p10", RemoteArtifact($0)) }
let ownKeys = RemoteKeys(services: [.init(id: "openrouter", name: "OpenRouter", shown: "sk-or-\u{2026}a1b2", problem: "Refused", isOnlyThere: true), .init(id: "local", name: "Your own server", isAddress: true)], profile: "Work")
let signInKey = RemoteKeys(services: [.init(id: "openai", name: "OpenAI", endsSignIn: "ChatGPT")], isSignIn: true)
let freeMode = RemoteOption(id: "mode", name: "Permissions", kind: "mode", value: "default", choices: [.init(value: "default", name: "Manual"), .init(value: "free", name: "Bypass", onlyThere: true)], usual: "free")
events += [
    .settings(RemoteAgentSettings(agents: [.init(kind: "opencode", name: "OpenCode", options: [option, freeMode], keepsOwnMode: true, keys: ownKeys), .init(kind: "codex", name: "Codex", options: [], keys: signInKey)], answersProjects: true)),
    .settings(RemoteAgentSettings(agents: [], answersProjects: false)), .keyChanged(id: "p25", RemoteKeyAnswer(problem: "Not checked", mayInsist: true)), .keyChanged(id: "p25", RemoteKeyAnswer()),
]
var settable = RemoteProjects([])
settable.switchesProjectAgents = true; settable.makesFolders = true; settable.takesFreeModes = true; settable.takesSettings = true
settable.projects = [RemoteProject(id: id(2), name: "Aere")]
settable.projects[0].threadAgent = "codex"; settable.projects[0].coordinatorModels = ["claude": "opus"]
events.append(.projects(settable))
// What an agent wants to change about its project, and what agents changed.
func asked(_ change: AgentProjectChange) -> RemoteEvent {
    let question = change.asked
    var chat = plainChat
    chat.state.ask = RemoteAsk(id: "ask-2", tool: tool(9), options: [.init(id: "choice.0", name: change.yes, kind: "answer"), .init(id: AgentChatQuestion.skipID, name: change.no, kind: "reject_once")], question: question, form: nil)
    return .chat(chat)
}
let parcels = AgentProjectChange(project: "Shop", tool: .init(name: "Parcels", target: "npx parcels-mcp", isProgram: true, keys: ["PARCELS_KEY"]))
let everything = AgentProjectChange(project: "Shop", skill: .init(name: "release-notes", summary: "Writing release notes", text: "Short.\nPlain."), instructions: .init(old: "", new: "Be kind"),
                                    models: [.init(role: "thread", agent: "codex", value: "gpt-6", old: "Automatic", new: "GPT-6"), .init(role: "coordinator", agent: "claude", value: nil, old: "Opus 5.6", new: "Automatic")])
var agentsMade = RemoteProjectSettings(instructions: "", most: 4000)
agentsMade.agentsMay = "ask"
agentsMade.changes = [.init(id: id(21), title: "Parcels, a tool", by: "Claude Code in t3", date: day, isUndone: false)]
events += [asked(parcels), asked(everything), .projectSettings(id: "p8", agentsMade)]
try write("events.jsonl", events.enumerated().map { text(RemoteNumbered(n: $0.offset + 1, event: $0.element)) })

// MARK: Coming in, and links

let refusals: [RemoteRefusal] = [.denied, .tryLater, .sharingOff, .hostIsOlder, .deviceIsOlder, .notOpen, .notForAgents, .wrongProof, .notLooking, .unanswered]
var greetings: [RemoteGreeting] = [
    .hello(version: 2, oldest: 1, device: "ZGV2aWNl", name: "Sam\u{2019}s Mac", sealed: "c2VhbA==", kind: "mac"), .hello(version: 1, oldest: 1, device: "ZGV2aWNl", name: "Old", sealed: "c2VhbA=="),
    .challenge(version: 2, host: "aG9zdA==", name: "Box", nonce: "bm9uY2U=", signature: "c2ln"), .prove(signature: "c2ln", nonce: "bm9uY2U="), .waiting(code: "482 913"), .welcome(app: "0.53"),
]
greetings += refusals.map { .refused($0) }
try write("greetings.jsonl", greetings.map(text))
let nearby = RemoteNearby(name: "Box", kind: "linux", sign: "ab12", addresses: ["100.101.1.2"], port: 47_800)
try write("direct.jsonl", [RemoteDirectWord.whoAreYou, .me(nearby), .me(RemoteNearby(name: "Old", kind: "mac", sign: "x")), .me(nil), .areYou(sign: "ab12"), .itsMe(proof: "c2ln"), .itsMe(proof: nil), .connects].map(text))
let hostCards: [RemoteHostCard] = [
    .init(id: id(20), .threadStarted(thread: id(3), label: "t3", agent: "claude", title: "New grid")), .init(id: id(20), .asked(thread: id(3), name: "t3", text: "Hi")), .init(id: id(20), .report(thread: id(3), from: "t3", text: "Done")),
    .init(id: id(20), .report(thread: nil, from: "t3", text: "Done")), .init(id: id(20), .ended(thread: id(3), from: "t3", text: "Bye", how: "Stopped")),
    .init(id: id(20), .permission(thread: id(3), threadTitle: "New grid", requestID: "ask-1", tool: "git push", toolKind: "execute", offersAlways: true, answer: nil)),
    .init(id: id(20), .permission(thread: id(3), threadTitle: "New grid", requestID: "ask-1", tool: "git push", toolKind: "plan", offersAlways: false, answer: "Allowed")),
    .init(id: id(20), .question(thread: id(3), threadTitle: "New grid", requestID: "ask-1", question: question, answer: nil)), .init(id: id(20), .question(thread: id(3), threadTitle: "New grid", requestID: "ask-1", question: plainQuestion, answer: "x")),
    .init(id: id(20), .reportedBack(at: day)),
    .init(id: id(20), .answered(agent: "Codex", answers: [.init(topic: "Library", words: ["SQLite"], isSkipped: false), .init(topic: "Key", words: [], isSkipped: true)])),
]
// A card and what an app that can't draw it shows instead.
struct Card: Encodable { var card: String; var words: String }
try write("cards.jsonl", hostCards.map { text(Card(card: $0.json, words: $0.words)) })
try write("alerts.jsonl", [text(RemoteAlert(title: "t3, New grid", line: "Wants to run: git push", project: id(2), chat: id(1), ask: "ask-1", deny: "no", at: day)), text(RemoteAlert(title: "Try", line: "It works", at: day))])
try recordSecure(write)

// MARK: Changes: a chat before and after, what is said about it, and what comes of it for a device that has only its end

struct Change: Encodable { var name: String; var before: RemoteChat; var after: RemoteChat; var change: RemoteChatChange?; var end: Int; var endBefore: RemoteChat; var endAfter: RemoteChat }
var changes: [Change] = []
func change(_ name: String, _ before: RemoteChat, end: Int = 2, _ make: (inout RemoteChat) -> Void) {
    var after = before
    make(&after)
    let change = before.change(to: after)
    let endBefore = before.ending(end)
    var endAfter = endBefore
    if let change { precondition(endAfter.apply(change), name) }
    changes.append(Change(name: name, before: before, after: after, change: change, end: end, endBefore: endBefore, endAfter: endAfter))
}
var base = RemoteChat(id: id(1), project: id(2), revision: 9, state: plainState, entries: (1...5).map { entry($0, $0 % 2 == 0 ? "agent" : "user", "Message \($0)") })
base.stream = "s"
change("nothing", base) { _ in }
change("grew", base) { $0.entries[4].text += " and more" }
change("grew by an accent", base) { $0.entries[4].text += "\u{301}" }
change("grew and stopped streaming", base) { $0.entries[4].text += "!"; $0.entries[4].isStreaming = false }
change("shorter", base) { $0.entries[4].text = "Mess" }
change("one more", base) { $0.entries.append(entry(6)) }
change("front went", base) { $0.entries.removeFirst(2) }
change("front went and one more", base) { $0.entries.removeFirst(1); $0.entries.append(entry(6)) }
change("one in the middle", base) { $0.entries[1].text = "Other" }
change("the last went", base) { $0.entries.removeLast() }
change("all went", base) { $0.entries = [] }
change("all others", base) { $0.entries = [entry(20), entry(21)] }
change("state", base) { $0.state.status = "working" }
change("cut", base) { $0.isCut = true }
change("everything", base, end: 3) { $0.state = fullState; $0.isCut = true; $0.entries.removeFirst(); $0.entries[1] = fullEntry; $0.entries.append(entry(9)) }
change("from none", { var c = base; c.entries = []; return c }()) { $0.entries = [entry(1)] }
change("the end is all of it", base, end: 10) { $0.entries[0].text = "Other" }
try write("changes.jsonl", changes.map(text))

// MARK: Fitting: what is cut, and where

struct Fit: Encodable { var name: String; var maxBytes: Int; var before: RemoteChat; var after: RemoteChat }
var fits: [Fit] = []
func fit(_ name: String, maxBytes: Int = RemoteWire.maxChatBytes, _ make: (inout RemoteChat) -> Void) {
    var chat = base
    chat.entries = [entry(1)]
    make(&chat)
    fits.append(Fit(name: name, maxBytes: maxBytes, before: chat, after: chat.fitted(maxBytes: maxBytes)))
}
fit("short") { _ in }
fit("many entries") { $0.entries = (1...230).map { entry($0, "user", "\($0)") } }
fit("few bytes", maxBytes: 500) { $0.entries = (1...20).map { entry($0, "user", String(repeating: "a", count: 40)) } }
fit("one too long for all", maxBytes: 50) { $0.entries = [entry(1), entry(2)] }
fit("long tool") { chat in
    var long = tool(1, full: true)
    let words = String(repeating: "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}e\u{301}", count: 2_100)
    let plain = String(repeating: "a", count: 4_100)
    long.output = words; long.detail = plain; long.words = plain; long.title = plain
    long.paths = (1...30).map { "p\($0)" }
    long.changes = (1...10).map { .init(path: "c\($0)", old: $0 == 1 ? plain : nil, new: "n", isPatch: nil) }
    long.media = (1...45).map { RemoteMediaName(target: $0 == 1 ? String(repeating: "x", count: 5_000) : "m\($0)", words: String(repeating: "w", count: 400)) }
    chat.entries[0].activity = RemoteActivity(tools: [long], thought: plain)
}
fit("long card") { $0.entries[0].card = String(repeating: "c", count: 60_001) }
fit("many waiting") { chat in
    chat.state.waiting = (1...25).map { $0 == 3 ? String(repeating: "w", count: 4_100) : "w\($0)" }
    chat.state.held = (1...25).map { $0 == 5 ? nil : RemoteHeld(id: $0) }
}
try write("fits.jsonl", fits.map(text))

struct Clip: Encodable { var text: String; var limit: Int; var clipped: String }
try write("clips.jsonl", [("abc", 3), ("abcd", 3), ("e\u{301}e\u{301}e\u{301}", 3), ("e\u{301}e\u{301}e\u{301}e\u{301}", 3), ("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}ab", 2), ("\r\n\r\n\r\n", 2), ("\u{1F1FA}\u{1F1F8}\u{1F1EB}\u{1F1F7}a", 1), ("", 0)]
    .map { text(Clip(text: $0.0, limit: $0.1, clipped: RemoteWire.clipped($0.0, to: $0.1))) })
