# zbus 5 (Aere's copy)

This is `zbus` 5.19.0 from crates.io (MIT, from
[z-galaxy/zbus](https://github.com/z-galaxy/zbus)) without its tests, benches
and examples, with one fault mended:
[RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724). A
message on the bus with a header field or a flag that zbus didn't know made it
stop reading, so that any program on the bus could cut the app off from it:
no more file dialogs, no keyring, no screen reader.

zbus mended it in 6.9 only, and what GPUI builds on (`ashpd`, `oo7`,
`accesskit_unix`, `atspi`) needs 5. The workspace patches this copy in
(`[patch.crates-io]` in the root `Cargo.toml`). It goes again as soon as there
is a zbus 5 with the fault mended, or GPUI's Linux part is on zbus 6.9.

What differs from the published crate, each marked in its file:

- `src/message/field_code.rs`, `src/message/fields.rs`: a header field with a
  code that zbus doesn't know is passed over, without building its value, as
  6.9 does. Code 0, which isn't valid, still is an error.
- `src/connection/socket/mod.rs`: a message whose header fields can't be read
  all the same (the value of an unknown field is a handle that didn't come, or
  nests too deep) is dropped, and the one after it is read. This is ours: 6.9
  reads more of them and ends the connection at the rest. If the dropped one
  was the answer to a call, that call waits as for an answer that never comes.
  Messages that came together with file descriptors during the handshake are
  as before: one that can't be read ends the connection.
- `src/message/header.rs`: flags that zbus doesn't know are accepted, as in 6.0
  and later; here they are left out.
- `Cargo.toml`: only the test below is named. `CHANGELOG.md` isn't here.

Left as it is, in 6.9 too: a message of an unknown type (not a call, a reply,
an error or a signal) ends the connection.

`tests/not_known.rs` tests it; `Cargo.lock` is only for that:

```
cargo test --locked --manifest-path vendor/zbus/Cargo.toml --no-default-features --features p2p,tokio --test not_known
```

A notice about a later fault in zbus 5 doesn't fail the Dependencies check for
this copy, since it isn't taken from crates.io: look at
https://rustsec.org/packages/zbus.html when dependencies are updated.
