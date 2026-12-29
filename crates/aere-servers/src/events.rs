//! Server-sent events, a chunk at a time.

use crate::MAX_MESSAGE;

/// Gives the `data` of each event that is whole.
#[derive(Default)]
pub(crate) struct Events {
    line: Vec<u8>,
    data: Vec<u8>,
    /// `data` had a line: an event may be of an empty one.
    has_data: bool,
    was_return: bool,
    is_too_long: bool,
}

impl Events {
    /// `Err`: an event is longer than any message may be.
    pub fn add(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>, ()> {
        let mut events = Vec::new();
        for byte in chunk {
            // A line ends with \n, \r or \r\n.
            let is_second = *byte == b'\n' && self.was_return;
            self.was_return = *byte == b'\r';
            if is_second {
                continue;
            }
            if matches!(byte, b'\n' | b'\r') {
                events.extend(self.end_line());
            } else {
                self.line.push(*byte);
            }
            self.is_too_long |= self.line.len() + self.data.len() > MAX_MESSAGE;
            if self.is_too_long {
                return Err(());
            }
        }
        Ok(events)
    }

    fn end_line(&mut self) -> Option<Vec<u8>> {
        if self.line.is_empty() {
            self.has_data = false;
            let event = std::mem::take(&mut self.data);
            return (!event.is_empty()).then_some(event);
        }
        if let Some(value) = self.line.strip_prefix(b"data:") {
            if self.has_data {
                self.data.push(b'\n');
            }
            self.has_data = true;
            self.data
                .extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
        }
        self.line.clear();
        None
    }
}
