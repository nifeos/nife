//! **The windows over the compositor's input rings**: where the compositor finds each focusable
//! client's ring, and where a display terminal finds its own. The spawner lists them on the startup
//! page. A ring's layout is `moho_abi::compositor::input_ring`'s; this module names only the two
//! windows.
//!
//! Name: provisional, minted 2026-12-24 (UTC) by lane/5233-compositor-input-ring.

use startup_page_contract::WindowKind;

/// The compositor's window over every focusable client's ring, one page each, in client order.
///
/// Name: provisional, minted 2026-12-24 (UTC) by lane/5233-compositor-input-ring.
pub const COMPOSITOR_RINGS_KIND: WindowKind = WindowKind(35);

/// A display terminal's own ring, one page.
///
/// Name: provisional, minted 2026-12-24 (UTC) by lane/5233-compositor-input-ring.
pub const TERMINAL_RING_KIND: WindowKind = WindowKind(36);
