//! The plain-data pointer-grab vocabulary shared across the sim→window boundary.
//!
//! A [`CursorGrab`] is a request to the window host: free the pointer, lock it or confine it. The
//! engine's `CursorLock` resource emits them, the window host (`ludion`, `ludion-window`) receives
//! them, and neither may depend on the other, so the type lives here, in the dependency-light core,
//! like the [`rumble`](crate::rumble) commands.
//!
//! Host state: never hashed, recorded or on the wire.

/// What the window does with the pointer.
///
/// # Example
///
/// ```
/// use ludion_core::cursor::CursorGrab;
///
/// assert_eq!(CursorGrab::default(), CursorGrab::Released);
/// assert_ne!(CursorGrab::Confined, CursorGrab::Locked);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorGrab {
    /// The pointer is free.
    #[default]
    Released,
    /// Grabbed, hidden and centred; only raw motion flows.
    Locked,
    /// Visible and kept inside the window.
    Confined,
}
