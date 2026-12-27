import Foundation

// record <folder>: writes a project's memory as today's Aere does. read <folder>: says what it finds there.
let base = URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true)
let project = UUID(uuidString: "0B9F6D2E-1C54-4A6B-9E0D-3F2A7C815D44")!
let root = base.appendingPathComponent(project.uuidString, isDirectory: true)
let tidyFolder = ProjectMemoryTidyStore.folder(base, project: project)
let coordinator = ProjectMemoryAuthor(label: "coordinator", agent: "Claude Code")
let thread = ProjectMemoryAuthor(label: "t3", agent: "Antigravity")
let tidy = ProjectMemoryAuthor(label: "tidy", agent: "Claude Code")
var clock = Date(timeIntervalSince1970: 1_797_000_000.25)
func now() -> Date { clock += 61.5; return clock }
func note(_ name: String, _ description: String, _ body: String, _ extra: String = "") -> String {
    "---\nname: \(name)\ndescription: \(description)\n\(extra)---\n\(body)"
}

if CommandLine.arguments[1] == "record" {
    typealias Store = ProjectMemoryStore
    _ = try Store.create("release-flow.md", text: note("Release flow", "How betas are released; read before release work", "One beta a day.\n"), by: coordinator, in: root, now: now()).get()
    _ = try Store.create("Units.md", text: note("Größen & Maße", "In Kelvin, never Celsius 🌡️", "Kelvin.\n"), by: thread, in: root, now: now()).get()
    let said = ["Every PR gets an independent code review before merging, then merge."].map(Store.normalizedQuote)
    _ = try Store.create("review.md", text: note("Code review", "Every PR is reviewed before merging", "Rule: every PR gets an independent code review before merging.\n",
        "type: rule\nsource: \"every PR gets an independent code review before merging\"\n"), by: thread, in: root, personTexts: said, now: now()).get()
    _ = try Store.replace("release-flow.md", old: "One beta a day.", new: "One beta a day, after the person's OK.", by: thread, in: root, now: now()).get()
    _ = try Store.create("old-plan.md", text: note("Old plan", "A plan that changed", "Plan A.\n"), by: coordinator, in: root, now: now()).get()
    _ = try Store.delete("old-plan.md", by: .person, in: root, now: now()).get()
    try Data("Written by hand, no front matter.\r\n".utf8).write(to: root.appendingPathComponent("by hand.md"))
    ProjectMemoryTidyStore.updateTally(in: tidyFolder) { tally in for chat in ["a", "b"] { tally.count(chat, now: now()) } }
    let began = ProjectMemoryTidyStore.fingerprint(of: root)
    let staged = try ProjectMemoryTidyStore.stage(root, in: tidyFolder)
    _ = try Store.replace("Units.md", old: "Kelvin.\n", new: "Kelvin, since 2026-12-01.\n", by: tidy, in: staged, now: now()).get()
    let outcome = try ProjectMemoryTidyStore.swapIn(staged: staged, for: root, in: tidyFolder, startedFrom: began, now: now())!
    ProjectMemoryTidyStore.updateTally(in: tidyFolder) { tally in
        tally.lastTidyAt = outcome.at; tally.countingSince = outcome.at; tally.chats = []; tally.last = outcome
    }
} else {
    let overview = ProjectMemoryStore.overview(of: root)
    print("index", overview.indexLines, overview.indexBytes)
    for note in overview.notes {
        print(note.file, "|", note.name, "|", note.description, "|", note.isRule, "|", note.by?.line ?? "outside Aere", "|", Int(note.at.timeIntervalSince1970))
        for version in ProjectMemoryStore.versions(of: note.file, in: root) { print("  version", version.at.timeIntervalSince1970, version.by) }
    }
    let tally = ProjectMemoryTidyStore.tally(in: tidyFolder)
    print("tally", tally.lastTidyAt?.timeIntervalSince1970 ?? 0, tally.chats, tally.last?.words ?? "-", tally.last?.undone ?? false, tally.needsRule)
    for snapshot in ProjectMemoryTidyStore.snapshots(in: tidyFolder) {
        print("snapshot", snapshot.at.timeIntervalSince1970, ProjectMemoryStore.overview(of: snapshot.url).notes.count)
    }
}
