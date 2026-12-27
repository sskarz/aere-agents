// Added for Aere Agents.
//! What zbus 5 does with a message that has something it doesn't know: our
//! copy reads on (RUSTSEC-2026-0724, `AERE.md`).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use futures_util::StreamExt as _;
use tokio::io::AsyncWriteExt as _;
use zbus::message::Flags;
use zbus::zvariant::LE;
use zbus::zvariant::serialized::{Context, Data};

const GUID: &str = "0123456789abcdef0123456789abcdef";

/// The most bytes asked for at once so far.
static MOST: AtomicUsize = AtomicUsize::new(0);

struct Watched;

// SAFETY: `System` does the work.
unsafe impl GlobalAlloc for Watched {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        MOST.fetch_max(layout.size(), Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        unsafe { System.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        MOST.fetch_max(size, Relaxed);
        unsafe { System.realloc(at, layout, size) }
    }
}

#[global_allocator]
static WATCHED: Watched = Watched;

/// A little-endian call of `m` on `/` as it comes from the bus, with these
/// flags and one more header field at the end.
fn bytes(flags: u8, field: &[u8]) -> Vec<u8> {
    let mut fields = vec![1, 1, b'o', 0, 1, 0, 0, 0, b'/', 0, 0, 0, 0, 0, 0, 0];
    fields.extend([3, 1, b's', 0, 1, 0, 0, 0, b'm', 0, 0, 0, 0, 0, 0, 0]);
    fields.extend(field);
    let mut bytes = vec![b'l', 1, flags, 1];
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(7u32.to_le_bytes());
    bytes.extend(u32::try_from(fields.len()).unwrap().to_le_bytes());
    bytes.extend(fields);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    bytes
}

fn received(flags: u8, field: &[u8]) -> zbus::Result<zbus::Message> {
    let bytes = bytes(flags, field);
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

/// Bytes under the code 10, which isn't known, with this signature.
fn not_known(signature: &str, value: &[u8]) -> Vec<u8> {
    let mut field = vec![10, u8::try_from(signature.len()).unwrap()];
    field.extend(signature.as_bytes());
    field.push(0);
    field.extend(value);
    field
}

/// A connection goes on after a message whose header can't be read whole:
/// the one after it arrives, and no other in its place.
#[tokio::test]
async fn a_connection_goes_on() {
    // Variants in variants, more than may be.
    let deep = [[1, b'v', 0].repeat(80), vec![1, b'y', 0, 5]].concat();
    // A list with less in it than it says.
    let short = [&[0u8; 3][..], &[200, 0, 0, 0, 1, 2]].concat();
    for (name, field) in [
        ("a byte", not_known("y", &[5])),
        ("a handle that didn't come", not_known("h", &[7, 0, 0, 0])),
        ("too deep", not_known("v", &deep)),
        ("too short", not_known("ay", &short)),
        ("no signature", not_known("", &[])),
        ("not a type", not_known("!", &[0])),
        ("the code 0", vec![0, 1, b'y', 0, 5]),
        ("a path that is a number", vec![1, 1, b'y', 0, 5]),
    ] {
        let (here, mut there) = tokio::net::UnixStream::pair().unwrap();
        let connection = zbus::connection::Builder::authenticated_socket(here, GUID)
            .unwrap()
            .p2p()
            .build()
            .await
            .unwrap();
        let mut messages = zbus::MessageStream::from(&connection);
        there.write_all(&bytes(0, &field)).await.unwrap();
        there.write_all(&bytes(0, SENDER)).await.unwrap();
        let last = async {
            loop {
                let message = messages.next().await.expect(name).expect(name);
                if message.header().sender().is_some() {
                    return message;
                }
                is_the_call(&message);
            }
        };
        is_the_call(&last.await);
    }
}

/// A value that is left out isn't built: as a `Value`, a list of bytes takes
/// some 60 times its length.
#[test]
fn what_is_left_out_takes_no_memory() {
    const LONG: usize = 16 << 20;
    let mut value = vec![0; 3];
    value.extend(u32::try_from(LONG).unwrap().to_le_bytes());
    value.resize(value.len() + LONG, 1);
    let bytes = bytes(0, &not_known("ay", &value));
    let before = MOST.load(Relaxed);
    let context = Context::new_dbus(LE, 0);
    // SAFETY: as above.
    is_the_call(&unsafe { zbus::Message::from_bytes(Data::new(bytes, context)) }.unwrap());
    let most = MOST.load(Relaxed);
    assert!(most <= before.max(LONG), "{most} bytes at once");
}
