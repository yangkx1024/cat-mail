//! Coalesces repeated reads of changing state (message list, sidebar accounts, tray count)
//! so only one runs at a time.

/// Serializes read operations so at most one runs at a time.
///
/// If a new read is requested while one is running, one more read runs after the current
/// one finishes. Cancelling the UI task alone is not enough because the engine still
/// finishes a read it has started.
#[derive(Debug, Default)]
pub struct Coalesce {
    running: bool,
    again: bool,
}

impl Coalesce {
    /// Requests a read. Returns `true` to start now, or `false` to queue one more read
    /// after the active one finishes.
    pub fn start(&mut self) -> bool {
        if self.running {
            self.again = true;
            return false;
        }
        self.running = true;
        true
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Marks the active read as finished. Returns `true` if another read was requested
    /// in the meantime.
    pub fn finish(&mut self) -> bool {
        self.running = false;
        std::mem::take(&mut self.again)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_during_a_read_reads_once_more() {
        let mut reads = Coalesce::default();
        assert!(reads.start());
        assert!(!reads.start());
        assert!(!reads.start());
        assert!(reads.finish());
        assert!(reads.start());
        assert!(!reads.finish());
        assert!(reads.start());
    }
}
