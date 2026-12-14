use std::sync::Arc;

use rundrive_application::{AppEvent, EventSink};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// Event sink that forwards application events to the UI over a Tokio
/// unbounded channel. Tokio channels do not require a reactor, so the GPUI
/// foreground can drain them without owning a runtime.
#[derive(Debug)]
pub struct ChannelEventSink {
    sender: UnboundedSender<AppEvent>,
}

pub fn event_channel() -> (Arc<ChannelEventSink>, UnboundedReceiver<AppEvent>) {
    let (sender, receiver) = unbounded_channel();
    (Arc::new(ChannelEventSink { sender }), receiver)
}

impl EventSink for ChannelEventSink {
    fn emit(&self, event: AppEvent) {
        if self.sender.send(event).is_err() {
            tracing::warn!("application event receiver was dropped");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rundrive_domain::{Account, AccountId, AccountType};

    #[test]
    fn events_are_forwarded_to_the_receiver() {
        let (sink, mut receiver) = event_channel();
        let account = Account::new(
            AccountId::new("a1").unwrap(),
            "Ada".to_string(),
            AccountType::Personal,
            "consumers".to_string(),
        )
        .unwrap();
        sink.emit(AppEvent::SignedIn {
            account: account.clone(),
        });
        assert_eq!(receiver.try_recv().unwrap(), AppEvent::SignedIn { account });
    }
}
