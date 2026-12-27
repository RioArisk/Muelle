//! Whether a full-screen app, or the lock screen, covers a display.

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT},
        Graphics::Gdi::ClientToScreen,
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClientRect, GetForegroundWindow,
            GetShellWindow, GetWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
            IsIconic, IsWindowVisible, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_EX_TRANSPARENT, WS_MAXIMIZE,
        },
    },
    core::BOOL,
};

use super::{covers, is_cloaked, is_desktop, is_task_switcher, process_image};

/// Returns `true` if the foreground window covers the entire `screen`
/// (for example, video, presentation, or game). The desktop does not count,
/// and neither does a normally maximized window: its content still starts
/// below the title bar. Custom-frame apps may retain maximize/resize style
/// bits in full screen, so measure their content instead of those styles.
#[must_use]
pub fn foreground_is_fullscreen(screen: RECT) -> bool {
    // SAFETY: Read-only foreground lookup.
    foreground_covers(unsafe { GetForegroundWindow() }, screen)
}

fn foreground_covers(hwnd: HWND, screen: RECT) -> bool {
    // SAFETY: Read-only queries on the foreground window.
    unsafe {
        if hwnd.is_invalid() || is_desktop(hwnd) || is_task_switcher(hwnd) {
            return false;
        }
        // A window that is not on screen covers nothing. Right after signing
        // in, the foreground is often a shell host (Start, Search, the text
        // input host) whose screen-sized window is hidden or cloaked; taken
        // for a full-screen app, it kept the dock and the bar hidden.
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || is_cloaked(hwnd) {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() || is_launcher(hwnd) {
            return false;
        }
        // The same hosts also keep a screen-sized surface on screen while
        // Explorer is still starting, before the shell cloaks it: the dock
        // hid for 12 s after sign-in behind an empty CoreWindow. They are
        // never an app the user plays or watches full screen.
        if process_image(pid).is_some_and(|image| is_shell_overlay_host(&image)) {
            return false;
        }
        fullscreen_owner_chain(hwnd, screen)
    }
}

/// The Dock follows focus. The menu bar also respects a full-screen
/// application visible on a display without focus. Compute both together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayCoverage {
    Clear,
    Foreground,
    Background,
}

#[must_use]
pub fn display_coverage(screen: RECT) -> DisplayCoverage {
    display_coverage_in(screen, screen)
}

/// The reserved bar strip may already have been released by the shell.
/// Keep the expected workspace stable while deciding whether to restore it.
#[must_use]
pub fn display_coverage_in(screen: RECT, workspace: RECT) -> DisplayCoverage {
    // SAFETY: Read-only snapshot of the foreground handle for this decision.
    let front = unsafe { GetForegroundWindow() };
    if foreground_covers(front, screen) {
        return DisplayCoverage::Foreground;
    }
    let stack = WindowStack::read();
    stack.coverage_behind(screen, |hwnd| app_layer(hwnd, screen, workspace, front))
}

#[must_use]
pub fn display_is_fullscreen(screen: RECT) -> bool {
    display_coverage(screen) != DisplayCoverage::Clear
}

/// Z-order is independent of input focus. Win+D may raise the desktop
/// above a still-visible game; opening a flyout changes focus, not that order.
pub struct WindowStack {
    order: Vec<HWND>,
    desktop: Option<(usize, RECT)>,
}

impl WindowStack {
    pub fn read() -> Self {
        unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
            // SAFETY: `list` points to the Vec below, alive for the whole
            // synchronous enumeration.
            unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
            true.into()
        }
        let mut all: Vec<HWND> = Vec::new();
        // SAFETY: Read-only queries; EnumWindows lists top-level windows from the
        // top of the z-order down, and the Vec outlives the call.
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&raw mut all as isize));
            let desktop = crate::desktop_icons::desktop_view()
                .map(|(host, _)| host)
                .unwrap_or_else(|| GetShellWindow());
            let mut rect = RECT::default();
            let surface = (!desktop.is_invalid()
                && IsWindowVisible(desktop).as_bool()
                && !IsIconic(desktop).as_bool()
                && !is_cloaked(desktop)
                && GetWindowRect(desktop, &mut rect).is_ok()
                && rect.left < rect.right
                && rect.top < rect.bottom)
                .then_some((desktop, rect));
            Self::new(all, surface)
        }
    }

    fn new(order: Vec<HWND>, surface: Option<(HWND, RECT)>) -> Self {
        let desktop = surface.and_then(|(host, rect)| {
            order
                .iter()
                .position(|&hwnd| hwnd == host)
                .map(|i| (i, rect))
        });
        Self { order, desktop }
    }

    pub fn above(&self, screen: RECT) -> &[HWND] {
        match self.desktop {
            Some((index, rect)) if covers(rect, screen) => &self.order[..index],
            _ => &self.order,
        }
    }

    // The first app on this display decides. Transparent tools and shell
    // flyouts are skipped, never allowing a scan through the desktop.
    fn coverage_behind(
        &self,
        screen: RECT,
        mut classify: impl FnMut(HWND) -> Option<bool>,
    ) -> DisplayCoverage {
        if self.above(screen).iter().copied().find_map(&mut classify) == Some(true) {
            DisplayCoverage::Background
        } else {
            DisplayCoverage::Clear
        }
    }
}

/// None skips a tool or unrelated display. Some(false) is a visible
/// non-fullscreen surface and stops the search for windows below it.
fn app_layer(hwnd: HWND, screen: RECT, workspace: RECT, front: HWND) -> Option<bool> {
    // SAFETY: Only read native window metadata. Handles can disappear.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
            || is_cloaked(hwnd)
            || is_desktop(hwnd)
            || is_task_switcher(hwnd)
        {
            return None;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() || !intersects(rect, screen) {
            return None;
        }
        // The launcher is a tool window, but on its own display it
        // replaces the visible application while it has focus.
        if hwnd == front && is_launcher(hwnd) {
            return Some(false);
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & (WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) != 0 {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId()
            || process_image(pid).is_some_and(|image| is_shell_overlay_host(&image))
        {
            return None;
        }
        // A topmost app filling the foreground workspace is not a floating
        // video. Looking through it would find the game behind a maximized app.
        if ex & WS_EX_TOPMOST.0 != 0 && !fills_screen(hwnd, screen) {
            return topmost_workspace_layer(hwnd == front, rect, workspace);
        }
        Some(fullscreen_owner_chain(hwnd, screen))
    }
}

fn topmost_workspace_layer(focused: bool, rect: RECT, workspace: RECT) -> Option<bool> {
    (focused && covers(rect, workspace)).then_some(false)
}

pub(super) fn intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Windows' own overlay hosts: input panels, Start, Search, the shell's
/// flyouts. Not the lock screen, which really covers the desktop.
pub(super) fn is_shell_overlay_host(image: &str) -> bool {
    const HOSTS: [&str; 5] = [
        "TextInputHost.exe",
        "ShellExperienceHost.exe",
        "StartMenuExperienceHost.exe",
        "SearchHost.exe",
        "ShellHost.exe",
    ];
    let name = image.rsplit(['\\', '/']).next().unwrap_or(image);
    // Only Windows' copies: an app cannot borrow the name from elsewhere.
    let system = image
        .get(..11)
        .is_some_and(|root| root.eq_ignore_ascii_case(r"C:\Windows\"));
    system && HOSTS.iter().any(|host| name.eq_ignore_ascii_case(host))
}

/// Whether the lock screen is in front: Windows' own LockApp.
#[must_use]
pub fn foreground_is_lock_screen() -> bool {
    let mut pid = 0u32;
    // SAFETY: Read-only queries of the foreground window and its process id.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
    }
    process_image(pid).is_some_and(|image| is_lock_app(&image))
}

pub(super) fn is_lock_app(image: &str) -> bool {
    let name = image.rsplit(['\\', '/']).next().unwrap_or(image);
    // Only Windows' copy, as for the overlay hosts.
    let system = image
        .get(..11)
        .is_some_and(|root| root.eq_ignore_ascii_case(r"C:\Windows\"));
    system && name.eq_ignore_ascii_case("LockApp.exe")
}

/// Muelle's full-screen launcher, which runs in a process of its own and keeps
/// the dock and the bar on screen.
pub fn is_launcher(hwnd: HWND) -> bool {
    let mut class = [0u16; 32];
    // SAFETY: Reads into the buffer passed.
    let length =
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut class) };
    let length = usize::try_from(length).unwrap_or(0);
    String::from_utf16_lossy(&class[..length]) == "MuelleSearchWindow"
}

pub(super) fn fullscreen_owner_chain(mut hwnd: HWND, screen: RECT) -> bool {
    // A player's floating playback controls can take focus while their owner
    // stays full screen. Follow only that owner chain, never unrelated windows.
    // SAFETY: Read-only queries; bound traversal even if a window changes owners.
    unsafe {
        for _ in 0..16 {
            // A shell flyout may be owned by a screen-sized desktop window.
            // The desktop itself is never a full-screen media owner.
            if is_desktop(hwnd) || is_launcher(hwnd) {
                return false;
            }
            if IsWindowVisible(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
                && !is_cloaked(hwnd)
                && fills_screen(hwnd, screen)
            {
                return true;
            }
            let Ok(owner) = GetWindow(hwnd, GW_OWNER) else {
                break;
            };
            if owner.is_invalid() {
                break;
            }
            hwnd = owner;
        }
    }
    false
}

pub(super) fn fills_screen(hwnd: HWND, screen: RECT) -> bool {
    // SAFETY: Read-only queries with stack outputs; none sends a synchronous
    // message to the app, so a hung player cannot block the dock here.
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() || !covers(rect, screen) {
            return false;
        }
        // Browsers can draw their title bar inside the client area. When
        // normally maximized they still overflow the screen by the invisible
        // resize border; full-screen content fits the monitor itself.
        if GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_MAXIMIZE.0 != 0 && rect != screen {
            return false;
        }
        if GetClientRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let mut top_left = POINT {
            x: rect.left,
            y: rect.top,
        };
        let mut bottom_right = POINT {
            x: rect.right,
            y: rect.bottom,
        };
        ClientToScreen(hwnd, &mut top_left).as_bool()
            && ClientToScreen(hwnd, &mut bottom_right).as_bool()
            && covers(
                RECT {
                    left: top_left.x,
                    top: top_left.y,
                    right: bottom_right.x,
                    bottom: bottom_right.y,
                },
                screen,
            )
    }
}

#[cfg(test)]
mod desktop_tests {
    use super::*;
    const MAIN: RECT = RECT {
        left: 0,
        top: 0,
        right: 2560,
        bottom: 1440,
    };
    const SIDE: RECT = RECT {
        left: -1600,
        top: 0,
        right: 0,
        bottom: 2560,
    };
    const BOTH: RECT = RECT {
        left: -1600,
        top: 0,
        right: 2560,
        bottom: 2560,
    };
    fn h(n: usize) -> HWND {
        HWND(n as *mut _)
    }

    #[test]
    fn focused_topmost_workspace_blocks_background_game_but_not_picture_in_picture() {
        let work = RECT { top: 35, ..MAIN };
        let pip = RECT {
            left: 2100,
            top: 1100,
            ..MAIN
        };
        let stack = WindowStack::new(vec![h(1), h(2)], None);
        let result = |focused, rect| {
            stack.coverage_behind(MAIN, |hwnd| {
                if hwnd == h(1) {
                    topmost_workspace_layer(focused, rect, work)
                } else {
                    Some(true)
                }
            })
        };
        assert_eq!(result(true, work), DisplayCoverage::Clear);
        assert_eq!(result(true, pip), DisplayCoverage::Background);
        assert_eq!(result(false, work), DisplayCoverage::Background);
        assert_eq!(result(true, SIDE), DisplayCoverage::Background);
    }

    #[test]
    fn tray_and_launcher_focus_never_expose_a_game_below_explorer() {
        let (tray, launcher, desktop, game) = (h(1), h(2), h(3), h(4));
        for popup in [tray, launcher] {
            let stack = WindowStack::new(vec![popup, desktop, game], Some((desktop, BOTH)));
            assert_eq!(stack.above(MAIN), [popup]);
            let coverage = stack.coverage_behind(MAIN, |hwnd| {
                assert_ne!(hwnd, game, "must not read a game hidden by the desktop");
                None
            });
            assert_eq!(coverage, DisplayCoverage::Clear);
        }
    }

    #[test]
    fn a_game_above_explorer_counts_only_on_its_display() {
        let (tray, desktop, game) = (h(1), h(2), h(3));
        let stack = WindowStack::new(vec![tray, game, desktop], Some((desktop, BOTH)));
        let on = |screen| {
            stack.coverage_behind(screen, |hwnd| {
                (hwnd == game && screen == MAIN).then_some(true)
            })
        };
        assert_eq!(on(MAIN), DisplayCoverage::Background);
        assert_eq!(on(SIDE), DisplayCoverage::Clear);
        assert_eq!(
            stack.coverage_behind(MAIN, |hwnd| Some(hwnd == game)),
            DisplayCoverage::Clear
        );
    }

    #[test]
    fn only_a_present_desktop_covering_the_target_can_hide_a_game() {
        let (desktop, game) = (h(1), h(2));
        for surface in [None, Some((h(9), BOTH)), Some((desktop, SIDE))] {
            let stack = WindowStack::new(vec![desktop, game], surface);
            assert_eq!(
                stack.coverage_behind(MAIN, |hwnd| (hwnd == game).then_some(true)),
                DisplayCoverage::Background
            );
        }
    }

    #[test]
    #[ignore = "read-only display and shell snapshot; does not open any window"]
    fn native_desktop_stack() {
        let monitor = crate::system::primary_monitor().expect("primary monitor");
        let stack = WindowStack::read();
        let (index, bounds) = stack.desktop.expect("visible Explorer desktop");
        assert!(covers(bounds, monitor.screen));
        assert_eq!(stack.above(monitor.screen).len(), index);
        println!(
            "display coverage {:?}, desktop at {} of {}",
            display_coverage(monitor.screen),
            index,
            stack.order.len()
        );
    }
}
