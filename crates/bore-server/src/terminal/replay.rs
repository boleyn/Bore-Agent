use super::B64;
use base64::Engine;
use std::collections::VecDeque;

const CAPACITY: usize = 512 * 1024;

// Keep raw bytes so a character split across two reads is not damaged.
#[derive(Default)]
pub(super) struct Replay {
    bytes: VecDeque<u8>,
    pub cursor: u64,
}
impl Replay {
    pub fn append(&mut self, chunk: &[u8]) {
        self.cursor += chunk.len() as u64;
        self.bytes
            .drain(..(self.bytes.len() + chunk.len()).saturating_sub(CAPACITY));
        self.bytes.extend(chunk);
    }
    pub fn since(&self, from: u64) -> String {
        let oldest = self.cursor - self.bytes.len() as u64;
        let mut start = from.saturating_sub(oldest) as usize;
        if from < oldest {
            start = self
                .bytes
                .iter()
                .take(CAPACITY / 2)
                .position(|&b| b == b'\n')
                .map_or(0, |i| i + 1);
            while self.bytes.get(start).is_some_and(|&b| b & 0xc0 == 0x80) {
                start += 1;
            }
        }
        let (head, tail) = self.bytes.as_slices();
        if start >= head.len() {
            B64.encode(&tail[start - head.len()..])
        } else if tail.is_empty() {
            B64.encode(&head[start..])
        } else {
            B64.encode([&head[start..], tail].concat())
        }
    }
}
