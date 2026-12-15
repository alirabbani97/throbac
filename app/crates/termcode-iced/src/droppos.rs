//! Where the pointer is now, in physical pixels from the top left of the window under it. winit's
//! file-drop event carries no position, so the app asks the system when a file lands, to tell a
//! drop on the Assets panel from one on the chat. `None` when it can't tell (Wayland, macOS;
//! on Windows also when the window under the pointer isn't throbac's): the caller falls back to what's on screen.

/// X11: the deepest window under the pointer, descending from the root. throbac's window has
/// no child windows, so when the drop is on it, that's the one.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn pointer() -> Option<(f32, f32)> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    std::env::var_os("DISPLAY")?;
    let (conn, screen) = x11rb::connect(None).ok()?;
    let mut window = conn.setup().roots.get(screen)?.root;
    for _ in 0..16 {
        let r = conn.query_pointer(window).ok()?.reply().ok()?;
        if !r.same_screen {
            return None;
        }
        if r.child == x11rb::NONE {
            return Some((f32::from(r.win_x), f32::from(r.win_y)));
        }
        window = r.child;
    }
    None
}

/// Windows: the cursor, in the client area of the window under it when that window is this
/// process's.
#[cfg(windows)]
pub fn pointer() -> Option<(f32, f32)> {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(p: *mut Point) -> i32;
        fn WindowFromPoint(p: Point) -> isize;
        fn GetAncestor(hwnd: isize, flags: u32) -> isize;
        fn ScreenToClient(hwnd: isize, p: *mut Point) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    }
    const GA_ROOT: u32 = 2;
    let mut p = Point { x: 0, y: 0 };
    // SAFETY: plain Win32 calls on a local POINT and window handles the system gave back.
    unsafe {
        if GetCursorPos(&mut p) == 0 {
            return None;
        }
        let hwnd = GetAncestor(WindowFromPoint(p), GA_ROOT);
        let mut pid = 0u32;
        if hwnd == 0 || GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid != std::process::id() {
            return None;
        }
        if ScreenToClient(hwnd, &mut p) == 0 {
            return None;
        }
    }
    Some((p.x as f32, p.y as f32))
}

#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
pub fn pointer() -> Option<(f32, f32)> {
    None
}
