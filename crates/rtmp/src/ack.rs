use crate::{control, Message, ACKNOWLEDGEMENT};

/// Receive-side acknowledgement bookkeeping (RTMP 1.0, §§5.4.3 and 5.4.4).
///
/// `total` is a monotonic `u64` count of bytes received on the connection. The
/// Acknowledgement sequence number is that count modulo 2^32: it wraps after
/// 4 GiB instead of saturating or truncating the comparison. An ACK is due once
/// the window has arrived since the previous one; window 0 disables ACKs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AckTracker {
    window: u32,
    last_ack: u64,
}

impl AckTracker {
    pub fn new(window: u32) -> Self {
        Self {
            window,
            last_ack: 0,
        }
    }
    pub fn window(&self) -> u32 {
        self.window
    }
    /// Apply a peer's Window Acknowledgement Size.
    pub fn set_window(&mut self, window: u32) {
        self.window = window;
    }
    /// Sequence number to acknowledge, or `None` while no ACK is due.
    pub fn poll(&mut self, total: u64) -> Option<u32> {
        if self.window == 0 || total.saturating_sub(self.last_ack) < u64::from(self.window) {
            return None;
        }
        self.last_ack = total;
        Some(Self::sequence_number(total))
    }
    /// 32-bit wire value for a 64-bit byte count (wraps modulo 2^32).
    pub fn sequence_number(total: u64) -> u32 {
        total as u32
    }
    /// Acknowledgement control message carrying `sequence`.
    pub fn acknowledgement(sequence: u32) -> Message {
        control(ACKNOWLEDGEMENT, sequence.to_be_bytes().to_vec())
    }
}
