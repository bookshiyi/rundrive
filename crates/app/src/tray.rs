//! StatusNotifierItem tray adapter.
//!
//! `ksni` runs its own D-Bus thread; menu callbacks only push a [`TrayAction`]
//! into an unbounded channel. The GPUI foreground owns the receiver and decides
//! what to do, so no GPUI type ever crosses the tray thread.

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::StandardItem;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const TRAY_ID: &str = "io.github.bookshiyi.rundrive";
const ICON_NAME: &str = "folder";

/// What the user picked in the tray menu.
///
/// The adapter only forwards this value; the GPUI foreground owns the window
/// and decides whether to show it or quit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Quit,
}

/// Keeps the tray service alive for the lifetime of the process.
///
/// The service shuts down when this handle is dropped, so the composition root
/// moves it into a task that lives as long as the app.
pub struct TrayHandle {
    _handle: Handle<RunDriveTray>,
}

pub struct RunDriveTray {
    sender: UnboundedSender<TrayAction>,
    summary: String,
}

impl ksni::Tray for RunDriveTray {
    fn id(&self) -> String {
        TRAY_ID.to_string()
    }

    fn title(&self) -> String {
        "RunDrive".to_string()
    }

    fn icon_name(&self) -> String {
        ICON_NAME.to_string()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            icon_name: ICON_NAME.to_string(),
            title: "RunDrive".to_string(),
            description: self.summary.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.sender.send(TrayAction::Show);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Show RunDrive".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.sender.send(TrayAction::Show);
                }),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Quit".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.sender.send(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Starts the tray service and returns its handle plus the action receiver.
///
/// A missing StatusNotifier host is reported as an error so the composition root
/// can fall back to `QuitMode::LastWindowClosed` instead of leaving an
/// unreachable process running.
pub fn spawn_tray() -> Result<(TrayHandle, UnboundedReceiver<TrayAction>), String> {
    let (sender, receiver) = unbounded_channel();
    let tray = RunDriveTray {
        sender,
        summary: "RunDrive is running.".to_string(),
    };
    let handle = tray
        .spawn()
        .map_err(|error| format!("the system tray is unavailable: {error}"))?;
    Ok((TrayHandle { _handle: handle }, receiver))
}
