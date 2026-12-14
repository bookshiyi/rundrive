use chrono::{DateTime, Utc};
use rundrive_application::Clock;

/// Wall-clock implementation of the application `Clock` port.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}
