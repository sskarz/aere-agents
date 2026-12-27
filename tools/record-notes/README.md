# Recording a folder of notes from the Swift code

`main.swift` makes `crates/aere-notes/recorded/` with today's Swift code, so the Rust side is tested on a folder that today's Aere wrote. It also reads one, to see that Aere understands what the Rust side wrote.

To do it again, on Linux with a Swift toolchain:

1. Make a package with this `main.swift` in an executable target `record` that depends on `Crypto` from [swift-crypto](https://github.com/apple/swift-crypto).
2. Add `ProjectMemoryStore.swift` and `ProjectMemoryTidyStore.swift` from `Aere Browser/Agents/Projects/Memory` in [aere-browser](https://github.com/sskarz/aere-browser), with `CryptoKit` changed to `Crypto`, `Darwin` to `Glibc`, `st_mtimespec` and `st_ctimespec` to `st_mtim` and `st_ctim`.
3. Add an `enum AgentAttentionCaption` with a `static func singleLine(_ text: String, limit: Int? = nil) -> String` that returns the text.
4. `swift run record record <a new folder>`, or `swift run record read <a folder>`.

Everything in it is made up. Never record real notes.
