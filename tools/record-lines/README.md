# Recording lines from the Swift code

`main.swift` writes the files in `recorded/` with today's Swift code, so the Rust side is tested on what the iPhone app and the Mac browser really say.

To record again, in a copy of [aere-browser](https://github.com/sskarz/aere-browser):

1. Put `main.swift` into `linux/Sources/lines/`.
2. Add `.executableTarget(name: "lines", dependencies: ["AereAgentKit"])` to the targets in `linux/Package.swift`.
3. In `linux/`: `swift run lines <this repo>/recorded`

Everything in it is made up. Never record a real chat, address or key.
