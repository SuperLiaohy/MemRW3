//! A single winit event loop owns the main window and every pop-out.
//! On a mixed desktop XWayland implements window levels. winit 0.30's
//! native Wayland set_window_level is a no-op.
fn prefer_x11(
    display: Option<&str>,
    wayland: Option<&str>,
    socket: Option<&str>,
    backend: Option<&str>,
    available: impl FnOnce() -> bool,
) -> bool {
    // Leave pure-X11, pure-Wayland and compositor-supplied sockets alone.
    display.is_some_and(|v| !v.is_empty())
        && wayland.is_some_and(|v| !v.is_empty())
        && socket.is_none_or(str::is_empty)
        && !backend.is_some_and(|v| v.eq_ignore_ascii_case("wayland"))
        && available()
}

#[cfg(target_os = "linux")]
pub(super) fn configure<T: 'static>(builder: &mut winit::event_loop::EventLoopBuilder<T>) {
    use std::env::var;
    use winit::platform::x11::EventLoopBuilderExtX11;
    if prefer_x11(
        var("DISPLAY").ok().as_deref(),
        var("WAYLAND_DISPLAY").ok().as_deref(),
        var("WAYLAND_SOCKET").ok().as_deref(),
        var("MEMRW3_WINDOW_BACKEND").ok().as_deref(),
        || x11rb::connect(None).is_ok(),
    ) {
        builder.with_x11();
    }
}

#[test]
fn mixed_desktops_prefer_working_xwayland_and_respect_wayland_overrides() {
    let x = Some(":0");
    let wl = Some("wayland-0");
    assert!(prefer_x11(x, wl, None, None, || true));
    assert!(!prefer_x11(x, wl, None, None, || false));
    let never = || panic!("must not probe X11");
    assert!(!prefer_x11(None, wl, None, None, never));
    assert!(!prefer_x11(Some(""), wl, None, None, never));
    assert!(!prefer_x11(x, None, None, None, never));
    assert!(!prefer_x11(x, wl, Some("5"), None, never));
    assert!(!prefer_x11(x, wl, None, Some("wayland"), never));
}
