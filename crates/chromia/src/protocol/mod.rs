//! Chrome DevTools Protocol (CDP) server for chromia.
//!
//! Provides a WebSocket server that speaks CDP JSON-RPC, enabling
//! Puppeteer and Playwright to drive chromia as a drop-in
//! replacement for headless Chrome.

pub mod server;
pub mod session;
pub mod types;

pub use server::CdpServer;
pub use session::CdpSession;
pub use types::*;
