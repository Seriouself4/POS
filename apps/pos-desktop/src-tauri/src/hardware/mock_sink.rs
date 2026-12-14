use std::sync::{Arc, Mutex};

use pos_core::escpos::{EscPosError, PrinterSink};

/// Thread-safe in-memory sink that records raw ESC/POS byte buffers for tests and headless verification.
#[derive(Clone, Default)]
pub struct CapturingMockSink {
    pub jobs: Arc<Mutex<Vec<Vec<u8>>>>,
    pub inner: Arc<Mutex<pos_core::escpos::MockPrinterSink>>,
}

impl CapturingMockSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn recorded_jobs(&self) -> Vec<Vec<u8>> {
        self.jobs.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn last_job(&self) -> Option<Vec<u8>> {
        self.jobs.lock().ok().and_then(|g| g.last().cloned())
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.jobs.lock() {
            g.clear();
        }
    }
}

impl PrinterSink for CapturingMockSink {
    fn send(&mut self, bytes: &[u8]) -> Result<(), EscPosError> {
        if let Ok(mut guard) = self.jobs.lock() {
            guard.push(bytes.to_vec());
        }
        if let Ok(mut inner) = self.inner.lock() {
            inner.send(bytes)?;
        }
        Ok(())
    }
}
