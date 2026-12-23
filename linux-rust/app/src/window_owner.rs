//! Makes one window an owned window of another (WPF's `Owner`): on Wayland, its xdg_toplevel
//! gets the owner's as parent, and the compositor keeps it above the owner.
use std::error::Error;

use i_slint_backend_winit::WinitWindowAccessor;
use i_slint_backend_winit::winit::platform::wayland::WindowExtWayland;
use i_slint_backend_winit::winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use i_slint_backend_winit::winit::window::Window as WinitWindow;
use slint::ComponentHandle;
use sky_feather_base::log;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::{Connection, Proxy};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

/// Names `owner` as the parent of `child`, as soon as the child's winit window exists.
/// Nothing happens off Wayland or while the owner is hidden.
pub fn set_owner<C: ComponentHandle + 'static, O: ComponentHandle + 'static>(child: &C, owner: &O) {
    let child = child.as_weak();
    let owner = owner.as_weak();
    let spawned = slint::spawn_local(async move {
        let (Some(child), Some(owner)) = (child.upgrade(), owner.upgrade()) else { return };
        if !child.window().is_visible() || !owner.window().is_visible() {
            return;
        }
        if let Err(err) = own(child.window(), owner.window()).await {
            log::write_err("UI", "Window owner could not be set", &err);
        }
    });
    if let Err(err) = spawned {
        log::write_err("UI", "Window owner could not be set", &err);
    }
}

/// The winit windows are dropped with this call: a kept one stays on screen when hidden.
async fn own(child: &slint::Window, owner: &slint::Window) -> Result<(), Box<dyn Error>> {
    let owner = owner.winit_window().await?;
    let child = child.winit_window().await?;
    set_parent(&child, &owner)
}

fn set_parent(child: &WinitWindow, owner: &WinitWindow) -> Result<(), Box<dyn Error>> {
    let RawDisplayHandle::Wayland(display) = child.display_handle()?.as_raw() else { return Ok(()) };
    let Some(child_ptr) = child.xdg_toplevel() else { return Ok(()) };
    let Some(owner_ptr) = owner.xdg_toplevel() else { return Ok(()) };

    // SAFETY: the display is winit's live connection; a guest backend does not close it.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let toplevel = |ptr: std::ptr::NonNull<std::ffi::c_void>| -> Result<XdgToplevel, Box<dyn Error>> {
        // SAFETY: winit owns the xdg_toplevel and its window is alive for this whole call.
        let id = unsafe { ObjectId::from_ptr(XdgToplevel::interface(), ptr.as_ptr().cast()) }?;
        Ok(XdgToplevel::from_id(&connection, id)?)
    };
    toplevel(child_ptr)?.set_parent(Some(&toplevel(owner_ptr)?));
    connection.flush()?;
    Ok(())
}
