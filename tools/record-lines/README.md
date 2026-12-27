# Recording lines from the Swift code

`main.swift` and `secure.swift` write the files in `recorded/` with today's Swift code, so the Rust side is tested on what the iPhone app and the Mac browser really say.

To record again, in a copy of [aere-browser](https://github.com/sskarz/aere-browser):

1. Put both into `linux/Sources/lines/`.
2. Add `.executableTarget(name: "lines", dependencies: ["AereAgentKit", .product(name: "Crypto", package: "swift-crypto")], swiftSettings: shared)` to the targets in `linux/Package.swift`.
3. In `linux/`: `swift run lines <this repo>/recorded`

The greetings and the lines come out new each time: their random bytes are the app's own. What `aere-secure`'s tests need to say the same again is recorded with them. The machines' keys are always the same: each is the hash of a sentence that says it is made up.

Everything in it is made up. Never record a real chat, address or key.
