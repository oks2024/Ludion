//! Window chrome shared by every windowed host: the fullscreen chord, the idle-cursor timer, the
//! resize debounce, the HiDPI-aware first window size, the `LUDION_FULLSCREEN` knob and window
//! titles.
//!
//! Everything here is pure (time arrives as a parameter, the platform as a value) so the rules are
//! testable without a window. All of it is host state: nothing reaches the sim, the `WorldHash`, a
//! snapshot or the wire.

use std::time::{Duration, Instant};

use ludion_core::codes::code;
use ludion_core::cursor::CursorGrab;
use ludion_core::diagnostics::Diagnostic;
use winit::dpi::LogicalSize;
use winit::event::ElementState;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{KeyCode, ModifiersState};

/// How long the cursor may sit still before an auto-hiding window hides it.
pub const CURSOR_IDLE: Duration = Duration::from_secs(2);

/// The share of the monitor a first window may take. winit 0.30 exposes no work area; the margin
/// stands in for the taskbar, menu bar and title bar.
pub const WORK_AREA_FRACTION: f64 = 0.9;

/// The environment variable that opens a game window fullscreen (`1`) or windowed (`0`).
pub const FULLSCREEN_ENV: &str = "LUDION_FULLSCREEN";

/// Which platform's window conventions apply. A value rather than a `cfg`, so tests build each one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPlatform {
    /// Alt+Enter or F11.
    Windows,
    /// Ctrl+Cmd+F.
    MacOs,
    /// Behaves like [`HostPlatform::Windows`].
    Other,
}

impl HostPlatform {
    /// The platform this process runs on.
    pub fn current() -> Self {
        match std::env::consts::OS {
            "macos" => Self::MacOs,
            "windows" => Self::Windows,
            _ => Self::Other,
        }
    }
}

/// What a window host does with a key event after the fullscreen chord has seen it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRoute {
    /// Not part of the chord: map and inject as usual.
    Forward,
    /// The chord was pressed: toggle fullscreen, inject nothing.
    Toggle,
    /// A repeat or the release of the chord's key: inject nothing.
    Swallow,
}

/// Recognises the platform's fullscreen chord and swallows its key for the whole press, so the game
/// never sees half of it.
#[derive(Debug, Default)]
pub struct FullscreenChord {
    swallowed: Option<KeyCode>,
}

impl FullscreenChord {
    /// Routes one key event. Modifiers themselves are always forwarded: they were pressed before the
    /// chord was complete.
    pub fn on_key(
        &mut self,
        platform: HostPlatform,
        code: KeyCode,
        mods: ModifiersState,
        state: ElementState,
        repeat: bool,
    ) -> KeyRoute {
        if self.swallowed == Some(code) {
            if state == ElementState::Released {
                self.swallowed = None;
            }
            return KeyRoute::Swallow;
        }
        if state == ElementState::Pressed && !repeat && is_chord(platform, code, mods) {
            self.swallowed = Some(code);
            return KeyRoute::Toggle;
        }
        KeyRoute::Forward
    }
}

fn is_chord(platform: HostPlatform, code: KeyCode, mods: ModifiersState) -> bool {
    let (shift, ctrl, alt, logo) = (
        mods.shift_key(),
        mods.control_key(),
        mods.alt_key(),
        mods.super_key(),
    );
    match platform {
        HostPlatform::MacOs => code == KeyCode::KeyF && ctrl && logo && !alt,
        HostPlatform::Windows | HostPlatform::Other => match code {
            KeyCode::Enter | KeyCode::NumpadEnter => alt && !shift && !ctrl && !logo,
            KeyCode::F11 => !alt && !ctrl && !logo,
            _ => false,
        },
    }
}

/// Hides the cursor after [`CURSOR_IDLE`] without motion and shows it again on the next motion.
/// Disabled, it never hides.
#[derive(Debug)]
pub struct CursorAutoHide {
    enabled: bool,
    hidden: bool,
    last_motion: Instant,
}

impl CursorAutoHide {
    /// A timer started at `now`; `enabled == false` never hides.
    pub fn new(enabled: bool, now: Instant) -> Self {
        Self {
            enabled,
            hidden: false,
            last_motion: now,
        }
    }

    /// The cursor moved: `Some(true)` when it must be shown again (it was hidden).
    pub fn on_motion(&mut self, now: Instant) -> Option<bool> {
        self.last_motion = now;
        if self.hidden {
            self.hidden = false;
            return Some(true);
        }
        None
    }

    /// `Some(false)` once, when the cursor has been idle for [`CURSOR_IDLE`] and must be hidden.
    pub fn poll(&mut self, now: Instant) -> Option<bool> {
        if self.enabled && !self.hidden && now >= self.last_motion + CURSOR_IDLE {
            self.hidden = true;
            return Some(false);
        }
        None
    }

    /// When the next [`poll`](Self::poll) may hide the cursor; `None` when disabled or already hidden.
    pub fn deadline(&self) -> Option<Instant> {
        (self.enabled && !self.hidden).then(|| self.last_motion + CURSOR_IDLE)
    }
}

/// What the window must do to the pointer grab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrabAction {
    /// Grab and hide the pointer.
    Lock,
    /// Keep the visible pointer inside the window.
    Confine,
    /// Free and show the pointer.
    Release,
}

/// One host call that applies a [`GrabAction`], in the order the host must run them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostOp {
    /// Move the pointer to the window centre.
    Recentre,
    /// Grab the pointer in `Locked` mode.
    Lock,
    /// Confine the visible pointer; the host falls back to a soft confine where the OS cannot.
    Confine,
    /// Hide the cursor.
    Hide,
    /// Free the pointer grab.
    Unlock,
    /// Show the cursor.
    Show,
    /// Restart the idle auto-hide timer.
    RestartIdle,
}

impl GrabAction {
    /// The host calls for this action, in order. Locking recentres *first*: macOS re-associates the
    /// mouse on a position set (undoing a lock), and Windows' `Locked` clips to the pointer's
    /// current position, so a later recentre would be clamped to nothing.
    pub fn ops(self) -> &'static [HostOp] {
        match self {
            GrabAction::Lock => &[HostOp::Recentre, HostOp::Lock, HostOp::Hide],
            GrabAction::Confine => &[HostOp::Confine, HostOp::Show],
            GrabAction::Release => &[HostOp::Unlock, HostOp::Show, HostOp::RestartIdle],
        }
    }
}

/// The grab in force: the game's wanted [`CursorGrab`] while the window is focused, else released,
/// so focus loss always frees the pointer and focus regain re-applies it. Each input returns the
/// actions to run in order, empty when nothing changes.
#[derive(Debug)]
pub struct PointerGrab {
    wanted: CursorGrab,
    focused: bool,
    applied: CursorGrab,
}

impl PointerGrab {
    /// `wanted` is the game's initial request; ungrabbed until [`start`](Self::start) seeds the window's focus.
    pub fn new(wanted: CursorGrab) -> Self {
        Self {
            wanted,
            focused: true,
            applied: CursorGrab::Released,
        }
    }

    /// The initial actions, once the window exists; `focused` is its focus at that moment.
    pub fn start(&mut self, focused: bool) -> &'static [GrabAction] {
        self.focused = focused;
        self.settle()
    }

    /// The game asked for a grab mode.
    pub fn request(&mut self, grab: CursorGrab) -> &'static [GrabAction] {
        self.wanted = grab;
        self.settle()
    }

    /// The window gained or lost focus.
    pub fn focus(&mut self, focused: bool) -> &'static [GrabAction] {
        self.focused = focused;
        self.settle()
    }

    /// The grab currently in force.
    pub fn applied(&self) -> CursorGrab {
        self.applied
    }

    /// Whether the pointer is currently locked (a confined pointer is not).
    pub fn is_locked(&self) -> bool {
        self.applied == CursorGrab::Locked
    }

    /// The OS refused a [`GrabAction::Confine`], so the pointer is still free; the next focus
    /// change or request tries again.
    pub fn confine_failed(&mut self) {
        self.applied = CursorGrab::Released;
    }

    /// Whether an idle cursor may hide: only a free pointer's, since a locked one is hidden
    /// already and a confined one is there to be seen.
    pub fn idle_hide_allowed(&self) -> bool {
        self.applied == CursorGrab::Released
    }

    fn settle(&mut self) -> &'static [GrabAction] {
        use CursorGrab::{Confined, Locked, Released};
        let target = if self.focused { self.wanted } else { Released };
        let from = std::mem::replace(&mut self.applied, target);
        match (from, target) {
            (Released, Released) | (Locked, Locked) | (Confined, Confined) => &[],
            (Released, Locked) => &[GrabAction::Lock],
            (Released, Confined) => &[GrabAction::Confine],
            (Locked | Confined, Released) => &[GrabAction::Release],
            (Locked, Confined) => &[GrabAction::Release, GrabAction::Confine],
            (Confined, Locked) => &[GrabAction::Release, GrabAction::Lock],
        }
    }
}

/// The pointer position of a soft confine, for where the OS cannot confine: the mouse stays
/// associated and the OS moves the pointer, and the host warps it back only at the window's edges.
/// All in physical pixels.
#[derive(Debug)]
pub struct SoftConfine {
    pos: [f64; 2],
    size: (u32, u32),
    /// The OS pointer may be outside the window: set until the OS reports it inside.
    warp: bool,
    /// Pointer news since the last warp. Without it an armed warp stays put: the OS may have moved
    /// the pointer since, and warping again would undo that.
    news: bool,
    /// The unclamped spot the next delta is measured from, outside the window: macOS counts the
    /// first delta after a warp from where the pointer was, not from where the warp put it.
    from: Option<[f64; 2]>,
}

/// A pointer delta in logical points (macOS `MouseMotion`) as window-surface physical pixels.
pub fn pointer_delta_to_physical(delta: (f64, f64), scale_factor: f64) -> [f64; 2] {
    [delta.0 * scale_factor, delta.1 * scale_factor]
}

impl SoftConfine {
    /// Where a confine puts the pointer, soft or not: its `last` known spot, else the centre of a
    /// `size` window.
    pub fn seeded(last: Option<[f64; 2]>, size: (u32, u32)) -> Self {
        let centre = [f64::from(size.0 / 2), f64::from(size.1 / 2)];
        Self::new(last.unwrap_or(centre), size)
    }

    /// Starts at `seed`, clamped into a `size` window; the host places the pointer at
    /// [`position`](Self::position) itself.
    pub fn new(seed: [f64; 2], size: (u32, u32)) -> Self {
        let mut confine = Self {
            pos: seed,
            size,
            warp: false,
            news: false,
            from: None,
        };
        confine.clamp();
        confine
    }

    /// The clamped position, rounded to a pixel.
    pub fn position(&self) -> [i32; 2] {
        self.pos.map(|v| v.round() as i32)
    }

    /// Predicts the pointer from a physical-pixel delta, ahead of the OS's report: reaching past an
    /// edge asks for a warp, a move that stays inside never does.
    pub fn motion(&mut self, d: [f64; 2]) {
        let from = self.from.take().unwrap_or(self.pos);
        let next = [from[0] + d[0], from[1] + d[1]];
        self.pos = next;
        let crossed = self.clamp();
        self.warp |= crossed;
        self.news = true;
        self.from = crossed.then_some(next);
    }

    /// The OS reported the pointer at `spot`, which is authoritative. Inside the window, returns the
    /// position to report, unclamped, and no warp is wanted. Outside (a held button drags past the edge; a
    /// spot at the width or height is already outside), returns `None`: the warp reports it.
    pub fn os_moved(&mut self, spot: [f64; 2]) -> Option<[f64; 2]> {
        let (width, height) = (f64::from(self.size.0), f64::from(self.size.1));
        self.warp = spot[0] < 0.0 || spot[1] < 0.0 || spot[0] >= width || spot[1] >= height;
        self.news |= self.warp;
        self.from = self.warp.then_some(spot);
        self.pos = spot;
        self.clamp();
        (!self.warp).then_some(spot)
    }

    /// The pointer left the view.
    pub fn left(&mut self) {
        self.warp = true;
        self.news = true;
    }

    /// The window changed size.
    pub fn resize(&mut self, size: (u32, u32)) {
        let (spot, before) = (self.pos, self.position());
        self.size = size;
        self.clamp();
        if self.position() != before {
            self.warp = true;
            self.news = true;
            self.from.get_or_insert(spot);
        }
    }

    /// Where to warp the pointer. A wanted warp stays wanted until [`os_moved`](Self::os_moved)
    /// reports a spot inside (a warp alone proves nothing, since the OS may measure the next delta
    /// from a spot it never reported), but is returned only once per piece of pointer news: a
    /// [`motion`](Self::motion), a [`left`](Self::left), an outside report or a resize that moved
    /// the position.
    pub fn take_warp(&mut self) -> Option<[i32; 2]> {
        (self.warp && std::mem::take(&mut self.news)).then(|| self.position())
    }

    /// Clamps into the window; whether that moved the position.
    fn clamp(&mut self) -> bool {
        let max = [self.size.0, self.size.1].map(|side| f64::from(side.saturating_sub(1)));
        let clamped = [
            self.pos[0].clamp(0.0, max[0]),
            self.pos[1].clamp(0.0, max[1]),
        ];
        std::mem::replace(&mut self.pos, clamped) != clamped
    }
}

/// How long a window must sit at one size before the render extent follows it.
pub const EXTENT_SETTLE: Duration = Duration::from_millis(200);

/// Debounces drag-resizes on the trailing edge: a drag yields one size, [`EXTENT_SETTLE`] after the
/// last resize.
#[derive(Debug, Default)]
pub struct ExtentDebounce {
    pending: Option<((u32, u32), Instant)>,
}

impl ExtentDebounce {
    /// The window became `size` at `now`; restarts the clock.
    pub fn on_resize(&mut self, size: (u32, u32), now: Instant) {
        self.pending = Some((size, now));
    }

    /// The settled size, once, when [`EXTENT_SETTLE`] has passed since the last resize.
    pub fn poll(&mut self, now: Instant) -> Option<(u32, u32)> {
        let (size, last) = self.pending?;
        if now >= last + EXTENT_SETTLE {
            self.pending = None;
            return Some(size);
        }
        None
    }

    /// When the next [`poll`](Self::poll) may yield; `None` when idle.
    pub fn deadline(&self) -> Option<Instant> {
        self.pending.map(|(_, last)| last + EXTENT_SETTLE)
    }
}

/// The first window's logical size: `requested` shrunk, aspect kept, to fit inside
/// [`WORK_AREA_FRACTION`] of the monitor; never upscaled. No monitor, no change.
pub fn first_window_size(
    requested: LogicalSize<f64>,
    monitor: Option<LogicalSize<f64>>,
) -> LogicalSize<f64> {
    let Some(monitor) = monitor else {
        return requested;
    };
    let scale = (monitor.width * WORK_AREA_FRACTION / requested.width)
        .min(monitor.height * WORK_AREA_FRACTION / requested.height)
        .min(1.0);
    if scale >= 1.0 {
        return requested;
    }
    LogicalSize::new(
        (requested.width * scale).round(),
        (requested.height * scale).round(),
    )
}

/// The primary monitor's size in logical pixels (else the first available monitor's).
pub fn monitor_logical_size(event_loop: &ActiveEventLoop) -> Option<LogicalSize<f64>> {
    let monitor = event_loop
        .primary_monitor()
        .or_else(|| event_loop.available_monitors().next())?;
    Some(monitor.size().to_logical(monitor.scale_factor()))
}

/// Resolves whether a window opens fullscreen: the `--fullscreen` flag beats the environment
/// outright (the environment is not even read), a trimmed `1`/`0` in `env` beats `default`, and an
/// empty or absent `env` defers to it.
///
/// # Errors
/// `L0037` for any other value.
pub fn resolve_fullscreen(
    flag: bool,
    env: Option<&str>,
    default: bool,
) -> Result<bool, Diagnostic> {
    if flag {
        return Ok(true);
    }
    match env.map(str::trim) {
        None | Some("") => Ok(default),
        Some("1") => Ok(true),
        Some("0") => Ok(false),
        Some(other) => Err(Diagnostic::new(
            code::FULLSCREEN_SETTING_INVALID,
            format!("{FULLSCREEN_ENV} is {other:?}, which is neither 1 nor 0"),
        )
        .with_help(format!(
            "set {FULLSCREEN_ENV}=1 to open fullscreen or {FULLSCREEN_ENV}=0 to open windowed, \
             or unset it; the --fullscreen flag overrides it"
        ))),
    }
}

/// [`resolve_fullscreen`] against the process environment.
///
/// # Errors
/// `L0037` for a malformed `LUDION_FULLSCREEN` (unless `flag` is set).
pub fn resolve_startup_fullscreen(flag: bool, default: bool) -> Result<bool, Diagnostic> {
    if flag {
        return Ok(true);
    }
    resolve_fullscreen(
        false,
        std::env::var(FULLSCREEN_ENV).ok().as_deref(),
        default,
    )
}

/// The game's window title: the builder's, else the manifest's `name`, else `Ludion`.
pub fn game_title(builder: Option<&str>, manifest_name: Option<&str>) -> String {
    builder.or(manifest_name).unwrap_or("Ludion").to_owned()
}

/// A development window's title: `"<game> — <scene file>"`, or just the game.
pub fn dev_title(game: &str, scene_file: Option<&str>) -> String {
    match scene_file {
        Some(file) => format!("{game} — {file}"),
        None => game.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESSED: ElementState = ElementState::Pressed;
    const RELEASED: ElementState = ElementState::Released;

    const LOCK: &[GrabAction] = &[GrabAction::Lock];
    const CONFINE: &[GrabAction] = &[GrabAction::Confine];
    const RELEASE: &[GrabAction] = &[GrabAction::Release];

    #[test]
    fn a_grab_starts_only_when_wanted() {
        assert_eq!(PointerGrab::new(CursorGrab::Locked).start(true), LOCK);
        assert_eq!(PointerGrab::new(CursorGrab::Confined).start(true), CONFINE);
        assert!(
            PointerGrab::new(CursorGrab::Released)
                .start(true)
                .is_empty()
        );
    }

    #[test]
    fn lock_recentres_before_it_locks() {
        assert_eq!(
            GrabAction::Lock.ops(),
            [HostOp::Recentre, HostOp::Lock, HostOp::Hide]
        );
        assert_eq!(GrabAction::Confine.ops(), [HostOp::Confine, HostOp::Show]);
        assert_eq!(
            GrabAction::Release.ops(),
            [HostOp::Unlock, HostOp::Show, HostOp::RestartIdle]
        );
    }

    #[test]
    fn an_unfocused_start_does_not_grab_until_focus() {
        let mut grab = PointerGrab::new(CursorGrab::Locked);
        assert!(grab.start(false).is_empty());
        assert_eq!(grab.focus(true), LOCK);
    }

    #[test]
    fn focus_loss_releases_and_regain_relocks() {
        let mut grab = PointerGrab::new(CursorGrab::Locked);
        grab.start(true);
        assert_eq!(grab.focus(false), RELEASE);
        assert!(!grab.is_locked());
        assert_eq!(grab.focus(true), LOCK);
        assert!(grab.is_locked());
    }

    #[test]
    fn focus_loss_releases_a_confine_and_regain_reconfines() {
        let mut grab = PointerGrab::new(CursorGrab::Confined);
        grab.start(true);
        assert!(!grab.is_locked());
        assert_eq!(grab.focus(false), RELEASE);
        assert_eq!(grab.applied(), CursorGrab::Released);
        assert_eq!(grab.focus(true), CONFINE);
        assert_eq!(grab.applied(), CursorGrab::Confined);
    }

    #[test]
    fn switching_between_lock_and_confine_releases_first() {
        let mut grab = PointerGrab::new(CursorGrab::Locked);
        grab.start(true);
        assert_eq!(
            grab.request(CursorGrab::Confined),
            [GrabAction::Release, GrabAction::Confine]
        );
        assert_eq!(
            grab.request(CursorGrab::Locked),
            [GrabAction::Release, GrabAction::Lock]
        );
    }

    #[test]
    fn a_release_request_survives_refocus() {
        let mut grab = PointerGrab::new(CursorGrab::Locked);
        grab.start(true);
        assert_eq!(grab.request(CursorGrab::Released), RELEASE);
        assert!(grab.focus(true).is_empty());
    }

    #[test]
    fn a_lock_request_waits_for_focus() {
        let mut grab = PointerGrab::new(CursorGrab::Released);
        grab.start(true);
        grab.focus(false);
        assert!(grab.request(CursorGrab::Locked).is_empty());
        assert_eq!(grab.focus(true), LOCK);
    }

    #[test]
    fn a_repeated_request_is_a_no_op() {
        let mut grab = PointerGrab::new(CursorGrab::Released);
        grab.start(true);
        assert_eq!(grab.request(CursorGrab::Locked), LOCK);
        assert!(grab.request(CursorGrab::Locked).is_empty());
        grab.request(CursorGrab::Confined);
        assert!(grab.request(CursorGrab::Confined).is_empty());
    }

    #[test]
    fn only_a_free_pointer_may_idle_hide() {
        let mut grab = PointerGrab::new(CursorGrab::Released);
        grab.start(true);
        assert!(grab.idle_hide_allowed());
        grab.request(CursorGrab::Confined);
        assert!(!grab.idle_hide_allowed());
        grab.request(CursorGrab::Released);
        assert!(grab.idle_hide_allowed());
        grab.request(CursorGrab::Locked);
        assert!(!grab.idle_hide_allowed());
    }

    #[test]
    fn a_confine_seeds_at_the_last_spot_else_the_centre() {
        assert_eq!(SoftConfine::seeded(None, (100, 80)).position(), [50, 40]);
        let outside = Some([300.0, 10.0]);
        assert_eq!(SoftConfine::seeded(outside, (100, 80)).position(), [99, 10]);
    }

    #[test]
    fn a_point_of_pointer_motion_is_scale_pixels() {
        assert_eq!(pointer_delta_to_physical((1.0, 0.0), 1.0), [1.0, 0.0]);
        assert_eq!(pointer_delta_to_physical((1.0, -1.0), 2.0), [2.0, -2.0]);
        assert_eq!(pointer_delta_to_physical((0.5, 0.0), 2.0), [1.0, 0.0]);
    }

    #[test]
    fn a_soft_confine_never_warps_inside_the_window() {
        let mut confine = SoftConfine::new([50.0, 40.0], (100, 80));
        confine.motion([10.3, -5.0]);
        assert_eq!(confine.take_warp(), None);
        assert_eq!(confine.os_moved([20.6, 30.0]), Some([20.6, 30.0]));
        assert_eq!(confine.take_warp(), None);
        // A predicted crossing the OS does not confirm is dropped.
        confine.motion([500.0, 0.0]);
        assert_eq!(confine.os_moved([98.0, 30.0]), Some([98.0, 30.0]));
        assert_eq!(confine.take_warp(), None);
    }

    #[test]
    fn a_soft_confine_warps_at_every_edge() {
        for (push, at, inside) in [
            ((-250.0, 0.0), [0, 50], [1.0, 50.0]),
            ((250.0, 0.0), [99, 50], [98.0, 50.0]),
            ((0.0, -250.0), [50, 0], [50.0, 1.0]),
            ((0.0, 250.0), [50, 79], [50.0, 78.0]),
        ] {
            let mut confine = SoftConfine::new([50.0, 50.0], (100, 80));
            assert_eq!(confine.take_warp(), None);
            confine.motion(pointer_delta_to_physical(push, 2.0));
            assert_eq!(confine.take_warp(), Some(at));
            // Without new evidence there is no second warp.
            assert_eq!(confine.take_warp(), None);
            confine.motion(pointer_delta_to_physical(push, 2.0));
            assert_eq!(confine.take_warp(), Some(at));
            assert!(confine.os_moved(inside).is_some());
            assert_eq!(confine.take_warp(), None);
        }
    }

    #[test]
    fn an_outside_report_or_a_leave_warps_back() {
        let mut confine = SoftConfine::new([50.0, 40.0], (100, 80));
        assert_eq!(confine.os_moved([130.0, 10.0]), None);
        assert_eq!(confine.take_warp(), Some([99, 10]));
        assert!(confine.os_moved([98.0, 10.0]).is_some());
        assert_eq!(confine.take_warp(), None);
        confine.left();
        assert_eq!(confine.take_warp(), Some([98, 10]));
        assert!(confine.os_moved([98.0, 10.0]).is_some());
        assert_eq!(confine.take_warp(), None);
    }

    #[test]
    fn an_armed_warp_fires_once_per_new_evidence() {
        let mut confine = SoftConfine::new([50.0, 40.0], (100, 80));
        confine.motion([80.0, 0.0]);
        assert_eq!(confine.take_warp(), Some([99, 40]));
        for _ in 0..3 {
            assert_eq!(confine.take_warp(), None);
        }
        confine.motion([1.0, 0.0]);
        assert_eq!(confine.take_warp(), Some([99, 40]));
        assert_eq!(confine.take_warp(), None);
    }

    #[test]
    fn a_slow_push_past_a_missed_prediction_keeps_warping() {
        let mut confine = SoftConfine::new([98.0, 40.0], (100, 80));
        // The prediction stays inside while the OS pointer has left the view.
        confine.motion([0.6, 0.0]);
        assert_eq!(confine.take_warp(), None);
        confine.left();
        assert_eq!(confine.take_warp(), Some([99, 40]));
        confine.motion([0.2, 0.0]);
        assert_eq!(confine.take_warp(), Some([99, 40]));
        assert!(confine.os_moved([99.2, 40.0]).is_some());
        assert_eq!(confine.take_warp(), None);
    }

    #[test]
    fn the_first_delta_after_an_edge_warp_is_measured_from_the_unclamped_spot() {
        let mut confine = SoftConfine::new([50.0, 40.0], (100, 80));
        confine.motion([80.0, 0.0]);
        assert_eq!(confine.take_warp(), Some([99, 40]));
        // The OS moved to 104 and reports it as a delta from 130.
        confine.motion([-26.0, 0.0]);
        assert_eq!(confine.take_warp(), Some([99, 40]));
        confine.motion([-54.0, 0.0]);
        assert_eq!(confine.position(), [50, 40]);
        confine.motion([10.0, 0.0]);
        assert_eq!(confine.position(), [60, 40]);
    }

    #[test]
    fn the_window_is_half_open_at_the_far_edges() {
        let mut confine = SoftConfine::new([50.0, 40.0], (100, 80));
        for spot in [[99.5, 40.0], [50.0, 79.5]] {
            assert_eq!(confine.os_moved(spot), Some(spot));
            assert_eq!(confine.take_warp(), None);
        }
        for (spot, at) in [([100.0, 40.0], [99, 40]), ([50.0, 80.0], [50, 79])] {
            assert_eq!(confine.os_moved(spot), None);
            assert_eq!(confine.take_warp(), Some(at));
        }
    }

    #[test]
    fn a_shrink_reclamps_with_a_warp_and_a_grow_makes_none() {
        let mut confine = SoftConfine::new([90.0, 70.0], (100, 80));
        confine.resize((60, 40));
        assert_eq!(confine.take_warp(), Some([59, 39]));
        assert!(confine.os_moved([59.0, 39.0]).is_some());
        confine.resize((200, 160));
        assert_eq!(confine.take_warp(), None);
    }

    fn route(
        chord: &mut FullscreenChord,
        platform: HostPlatform,
        code: KeyCode,
        mods: ModifiersState,
        state: ElementState,
        repeat: bool,
    ) -> KeyRoute {
        chord.on_key(platform, code, mods, state, repeat)
    }

    #[test]
    fn windows_chords_toggle() {
        for (code, mods) in [
            (KeyCode::Enter, ModifiersState::ALT),
            (KeyCode::NumpadEnter, ModifiersState::ALT),
            (KeyCode::F11, ModifiersState::empty()),
        ] {
            let mut chord = FullscreenChord::default();
            assert_eq!(
                route(
                    &mut chord,
                    HostPlatform::Windows,
                    code,
                    mods,
                    PRESSED,
                    false
                ),
                KeyRoute::Toggle,
                "{code:?}"
            );
        }
    }

    #[test]
    fn macos_chord_toggles_and_other_platforms_chords_do_not() {
        let mut chord = FullscreenChord::default();
        let ctrl_cmd = ModifiersState::CONTROL | ModifiersState::SUPER;
        assert_eq!(
            route(
                &mut chord,
                HostPlatform::MacOs,
                KeyCode::KeyF,
                ctrl_cmd,
                PRESSED,
                false
            ),
            KeyRoute::Toggle
        );
        let mut chord = FullscreenChord::default();
        assert_eq!(
            route(
                &mut chord,
                HostPlatform::MacOs,
                KeyCode::Enter,
                ModifiersState::ALT,
                PRESSED,
                false
            ),
            KeyRoute::Forward
        );
        assert_eq!(
            route(
                &mut chord,
                HostPlatform::Windows,
                KeyCode::KeyF,
                ctrl_cmd,
                PRESSED,
                false
            ),
            KeyRoute::Forward
        );
        assert_eq!(
            route(
                &mut chord,
                HostPlatform::Other,
                KeyCode::Enter,
                ModifiersState::ALT,
                PRESSED,
                false
            ),
            KeyRoute::Toggle
        );
    }

    #[test]
    fn near_misses_forward() {
        let mut chord = FullscreenChord::default();
        let alt_shift = ModifiersState::ALT | ModifiersState::SHIFT;
        assert_eq!(
            route(
                &mut chord,
                HostPlatform::Windows,
                KeyCode::Enter,
                alt_shift,
                PRESSED,
                false
            ),
            KeyRoute::Forward
        );
        assert_eq!(
            route(
                &mut chord,
                HostPlatform::Windows,
                KeyCode::F11,
                ModifiersState::CONTROL,
                PRESSED,
                false
            ),
            KeyRoute::Forward
        );
        assert_eq!(
            route(
                &mut chord,
                HostPlatform::Windows,
                KeyCode::Enter,
                ModifiersState::empty(),
                PRESSED,
                false
            ),
            KeyRoute::Forward
        );
    }

    #[test]
    fn the_chord_key_is_swallowed_until_released() {
        let mut chord = FullscreenChord::default();
        let p = HostPlatform::Windows;
        let alt = ModifiersState::ALT;
        assert_eq!(
            route(&mut chord, p, KeyCode::Enter, alt, PRESSED, false),
            KeyRoute::Toggle
        );
        assert_eq!(
            route(&mut chord, p, KeyCode::Enter, alt, PRESSED, true),
            KeyRoute::Swallow
        );
        // The release arrives after Alt was let go.
        assert_eq!(
            route(
                &mut chord,
                p,
                KeyCode::Enter,
                ModifiersState::empty(),
                RELEASED,
                false
            ),
            KeyRoute::Swallow
        );
        assert_eq!(
            route(
                &mut chord,
                p,
                KeyCode::Enter,
                ModifiersState::empty(),
                PRESSED,
                false
            ),
            KeyRoute::Forward,
            "after the release the key is the game's again"
        );
        assert_eq!(
            route(
                &mut chord,
                p,
                KeyCode::KeyA,
                ModifiersState::empty(),
                PRESSED,
                false
            ),
            KeyRoute::Forward
        );
    }

    #[test]
    fn the_cursor_hides_at_exactly_two_seconds_and_motion_rearms_it() {
        let t0 = Instant::now();
        let mut cursor = CursorAutoHide::new(true, t0);
        assert_eq!(cursor.deadline(), Some(t0 + CURSOR_IDLE));
        assert_eq!(
            cursor.poll(t0 + CURSOR_IDLE - Duration::from_millis(1)),
            None
        );
        assert_eq!(cursor.poll(t0 + CURSOR_IDLE), Some(false));
        assert_eq!(cursor.poll(t0 + CURSOR_IDLE * 2), None, "hides once");
        assert_eq!(cursor.deadline(), None);

        let t1 = t0 + Duration::from_secs(5);
        assert_eq!(cursor.on_motion(t1), Some(true));
        assert_eq!(cursor.on_motion(t1), None, "already shown");
        assert_eq!(cursor.deadline(), Some(t1 + CURSOR_IDLE));
        assert_eq!(cursor.poll(t1 + CURSOR_IDLE), Some(false));
    }

    #[test]
    fn a_burst_of_resizes_yields_only_the_last_size_once() {
        let t0 = Instant::now();
        let mut debounce = ExtentDebounce::default();
        assert_eq!(debounce.deadline(), None);
        assert_eq!(debounce.poll(t0), None, "idle yields nothing");

        let step = Duration::from_millis(50);
        debounce.on_resize((800, 600), t0);
        debounce.on_resize((900, 700), t0 + step);
        debounce.on_resize((1000, 800), t0 + step * 2);
        let last = t0 + step * 2;
        assert_eq!(debounce.deadline(), Some(last + EXTENT_SETTLE));
        assert_eq!(
            debounce.poll(last + EXTENT_SETTLE - Duration::from_millis(1)),
            None
        );
        assert_eq!(debounce.poll(last + EXTENT_SETTLE), Some((1000, 800)));
        assert_eq!(debounce.poll(last + EXTENT_SETTLE * 2), None, "yields once");
        assert_eq!(debounce.deadline(), None);
    }

    #[test]
    fn a_disabled_cursor_never_hides() {
        let t0 = Instant::now();
        let mut cursor = CursorAutoHide::new(false, t0);
        assert_eq!(cursor.deadline(), None);
        assert_eq!(cursor.poll(t0 + Duration::from_secs(3600)), None);
    }

    #[test]
    fn the_first_size_is_kept_on_a_big_monitor_and_shrunk_on_a_small_one() {
        let requested = LogicalSize::new(1280.0, 720.0);
        // 2560x1440 at 2x is 1280x720 logical: 90% of it is smaller than the request.
        let retina = LogicalSize::new(1280.0, 720.0);
        let shrunk = first_window_size(requested, Some(retina));
        assert!(
            shrunk.width <= 1152.0 && shrunk.height <= 648.0,
            "{shrunk:?}"
        );

        let roomy = LogicalSize::new(2560.0, 1440.0);
        assert_eq!(first_window_size(requested, Some(roomy)), requested);

        let small = first_window_size(requested, Some(LogicalSize::new(1366.0, 768.0)));
        assert!(
            small.width <= 1366.0 * 0.9 && small.height <= 768.0 * 0.9,
            "{small:?}"
        );
        assert!(
            (small.width / small.height - 1280.0 / 720.0).abs() < 0.01,
            "aspect kept: {small:?}"
        );
        assert_eq!(first_window_size(requested, None), requested);
    }

    #[test]
    fn fullscreen_resolution() {
        assert_eq!(
            resolve_fullscreen(true, Some("yes"), false).ok(),
            Some(true)
        );
        assert_eq!(resolve_fullscreen(false, Some("1"), false).ok(), Some(true));
        assert_eq!(
            resolve_fullscreen(false, Some(" 1 "), false).ok(),
            Some(true)
        );
        assert_eq!(resolve_fullscreen(false, Some("0"), true).ok(), Some(false));
        assert_eq!(resolve_fullscreen(false, Some(""), true).ok(), Some(true));
        assert_eq!(resolve_fullscreen(false, None, false).ok(), Some(false));
        let error = resolve_fullscreen(false, Some("yes"), false).unwrap_err();
        assert_eq!(error.code, code::FULLSCREEN_SETTING_INVALID);
        assert!(error.message.contains("yes"), "{}", error.message);
    }

    #[test]
    fn titles() {
        assert_eq!(game_title(Some("A"), Some("B")), "A");
        assert_eq!(game_title(None, Some("B")), "B");
        assert_eq!(game_title(None, None), "Ludion");
        assert_eq!(dev_title("G", Some("main.yaml")), "G — main.yaml");
        assert_eq!(dev_title("G", None), "G");
    }
}
