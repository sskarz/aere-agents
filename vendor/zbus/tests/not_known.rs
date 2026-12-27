// Added for Aere Agents.
//! What zbus 5 does with a message that has something it doesn't know: our
//! copy reads on (RUSTSEC-2026-0724, `AERE.md`).

use zbus::message::Flags;
use zbus::zvariant::LE;
use zbus::zvariant::serialized::{Context, Data};

/// A little-endian call of `m` on `/` as it comes from the bus, with these
/// flags and one more header field at the end.
fn received(flags: u8, field: &[u8]) -> zbus::Result<zbus::Message> {
    let mut fields = vec![1, 1, b'o', 0, 1, 0, 0, 0, b'/', 0, 0, 0, 0, 0, 0, 0];
    fields.extend([3, 1, b's', 0, 1, 0, 0, 0, b'm', 0, 0, 0, 0, 0, 0, 0]);
    fields.extend(field);
    let mut bytes = vec![b'l', 1, flags, 1];
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(7u32.to_le_bytes());
    bytes.extend(u32::try_from(fields.len()).unwrap().to_le_bytes());
    bytes.extend(fields);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    // SAFETY: the bytes are a D-Bus message, without file descriptors.
    unsafe { zbus::Message::from_bytes(Data::new(bytes, Context::new_dbus(LE, 0))) }
}

/// The sender, a field that is known.
const SENDER: &[u8] = &[7, 1, b's', 0, 4, 0, 0, 0, b':', b'1', b'.', b'7', 0];

fn is_the_call(message: &zbus::Message) {
    let header = message.header();
    assert_eq!(header.path().unwrap().as_str(), "/");
    assert_eq!(header.member().unwrap().as_str(), "m");
}

#[test]
fn a_message_is_read() {
    let message = received(0, SENDER).unwrap();
    is_the_call(&message);
    assert_eq!(message.header().sender().unwrap().as_str(), ":1.7");
}

#[test]
fn a_header_field_that_is_not_known_is_left_out() {
    for code in [10, 200, 255] {
        is_the_call(&received(0, &[code, 1, b'y', 0, 5]).unwrap());
        // What comes after it is still read.
        let mut both = vec![code, 1, b'y', 0, 5, 0, 0, 0];
        both.extend(SENDER);
        let message = received(0, &both).unwrap();
        is_the_call(&message);
        assert_eq!(message.header().sender().unwrap().as_str(), ":1.7");
    }
}

#[test]
fn a_flag_that_is_not_known_is_left_out() {
    let message = received(0x80 | 0x8 | 0x1, SENDER).unwrap();
    is_the_call(&message);
    assert_eq!(
        message.primary_header().flags(),
        Flags::NoReplyExpected,
        "the one that is known stays"
    );
}

#[test]
fn a_header_field_with_the_code_0_is_an_error() {
    assert!(received(0, &[0, 1, b'y', 0, 5]).is_err());
}
