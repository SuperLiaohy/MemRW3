use std::cell::Cell;
use std::marker::PhantomData;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WindowHandle,
};

#[derive(Clone, Copy)]
struct DialogParent {
    window: RawWindowHandle,
    display: RawDisplayHandle,
}

impl HasWindowHandle for DialogParent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: `DialogParent` is installed only by `bind_native_dialog_parent`,
        // which ties `DialogParentGuard<'a>` to the borrowed `&'a eframe::Frame`
        // and restores the previous thread-local value on `Drop`. Because
        // `DIALOG_PARENT` is thread-local and `DialogParentGuard` is `!Send`,
        // the raw handle can only be borrowed while that frame is live on this thread.
        Ok(unsafe { WindowHandle::borrow_raw(self.window) })
    }
}

impl HasDisplayHandle for DialogParent {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: Same scoped lifetime invariant as `window_handle()` above.
        Ok(unsafe { DisplayHandle::borrow_raw(self.display) })
    }
}

thread_local! {
    static DIALOG_PARENT: Cell<Option<DialogParent>> = const { Cell::new(None) };
}

/// RAII scope guard that keeps the thread-local native dialog parent bound
/// strictly for the lifetime of a borrowed `eframe::Frame`.
pub struct DialogParentGuard<'a> {
    previous: Option<DialogParent>,
    /// Prevent sending across threads and tie the guard to `&'a eframe::Frame`.
    _marker: PhantomData<(&'a eframe::Frame, *mut ())>,
}

impl Drop for DialogParentGuard<'_> {
    fn drop(&mut self) {
        DIALOG_PARENT.with(|cell| cell.set(self.previous));
    }
}

/// Bind the live application window as the modal parent for native dialogs
/// during the returned guard's lifetime.
pub fn bind_native_dialog_parent(frame: &eframe::Frame) -> DialogParentGuard<'_> {
    let parent = frame
        .window_handle()
        .ok()
        .zip(frame.display_handle().ok())
        .map(|(window, display)| DialogParent {
            window: window.as_raw(),
            display: display.as_raw(),
        });
    let previous = DIALOG_PARENT.with(|cell| cell.replace(parent));
    DialogParentGuard {
        previous,
        _marker: PhantomData,
    }
}

pub fn file_dialog() -> rfd::FileDialog {
    DIALOG_PARENT.with(|parent| {
        let dialog = rfd::FileDialog::new();
        match parent.get() {
            Some(parent) => dialog.set_parent(&parent),
            None => dialog,
        }
    })
}

pub fn message_dialog() -> rfd::MessageDialog {
    DIALOG_PARENT.with(|parent| {
        let dialog = rfd::MessageDialog::new();
        match parent.get() {
            Some(parent) => dialog.set_parent(&parent),
            None => dialog,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::DIALOG_PARENT;

    #[test]
    fn dialog_parent_starts_cleared_outside_ui_frame() {
        DIALOG_PARENT.with(|cell| {
            assert!(cell.get().is_none());
        });
    }
}
