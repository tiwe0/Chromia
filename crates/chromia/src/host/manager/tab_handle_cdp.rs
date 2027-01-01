//! Native CDP command & event-sink methods on [`TabHandle`], keeping
//! `tab_handle.rs` strictly below 800 lines.

use tokio::sync::{mpsc, oneshot};

use crate::cdp::{CdpEventOut, CdpInitScript, CdpTabCmd, CdpTabResponse};
use crate::host::HostError;
use crate::host::manager::tab_handle::{TabCmd, TabHandle};

pub(super) enum TabCdpCmd {
    Call {
        cmd: CdpTabCmd,
        reply: oneshot::Sender<Result<CdpTabResponse, HostError>>,
    },
    SetEventSink {
        sink: Option<mpsc::UnboundedSender<CdpEventOut>>,
    },
    SetInitScripts {
        scripts: Vec<CdpInitScript>,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
}

impl TabHandle {
    /// Execute a Layer 1 [`CdpTabCmd`] on this tab's dedicated V8 thread.
    pub async fn cdp_call(&self, cmd: CdpTabCmd) -> Result<CdpTabResponse, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Cdp(TabCdpCmd::Call { cmd, reply }))
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Attach or detach an asynchronous [`CdpEventOut`] sink on this tab.
    ///
    /// Enqueued FIFO on the tab command channel so it is guaranteed to take
    /// effect before any subsequent `cdp_call` or `navigate_with_options`, and
    /// usable synchronously from disconnect/Drop cleanup paths.
    pub fn set_cdp_event_sink(
        &self,
        sink: Option<mpsc::UnboundedSender<CdpEventOut>>,
    ) -> Result<(), HostError> {
        self.tx
            .send(TabCmd::Cdp(TabCdpCmd::SetEventSink { sink }))
            .map_err(|_| HostError::Disconnected)
    }

    /// Replace the tab's persistent `Page.addScriptToEvaluateOnNewDocument`
    /// script list (executed on every subsequent navigation / document load).
    pub async fn set_init_scripts(&self, scripts: Vec<CdpInitScript>) -> Result<(), HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Cdp(TabCdpCmd::SetInitScripts { scripts, reply }))
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }
}
