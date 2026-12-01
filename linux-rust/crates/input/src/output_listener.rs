//! The Windows half of `PenScreenMapper.cs` (`Resolve()`: ask the OS which
//! monitor the pen is on and how it is rotated), as a Wayland output listener.
//!
//! The compositor is the owner of the output layout, so this module binds every
//! `wl_output` (plus its `zxdg_output_v1`) and pushes the current result into
//! [`pen_screen_mapper`] after every `wl_output.done` and every output removal.
//! Event-driven: the thread blocks in `blocking_dispatch`, nothing is polled.

use crate::pen_screen_mapper::{self, Output, PenMapping};
use std::io;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_output::{self, Transform, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::{self, ZxdgOutputManagerV1};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};

const SOURCE: &str = "PEN-MAP";

/// One bound `wl_output` with everything the mapping needs.
struct OutputInfo {
    /// The registry name of the global; also the user data of the proxies.
    global: u32,
    output: WlOutput,
    xdg_output: Option<ZxdgOutputV1>,
    name: Option<String>,
    transform: Transform,
    logical_position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
    /// `wl_output` alone, for a compositor without `xdg_output`: the position, the
    /// current mode in pixels and the integer scale.
    position: Option<(i32, i32)>,
    mode: Option<(i32, i32)>,
    scale: i32,
}

impl OutputInfo {
    /// The output's rectangle in global logical coordinates: `xdg_output`'s, else the
    /// one `wl_output` implies (mode / scale, turned by the transform).
    fn rectangle(&self) -> Option<(i32, i32, i32, i32)> {
        if let (Some((x, y)), Some((w, h))) = (self.logical_position, self.logical_size) {
            return Some((x, y, w, h));
        }
        // With `xdg_output` bound its answer is the only right one: wait for it.
        if self.xdg_output.is_some() {
            return None;
        }
        let (x, y) = self.position?;
        let (w, h) = self.mode?;
        let scale = self.scale.max(1);
        let (w, h) = (w / scale, h / scale);
        let turned = matches!(
            self.transform,
            Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
        );
        Some(if turned { (x, y, h, w) } else { (x, y, w, h) })
    }
}

struct State {
    outputs: Vec<OutputInfo>,
    xdg_manager: Option<ZxdgOutputManagerV1>,
}

/// Connects to the Wayland compositor and starts the listener thread, which lives as long as the process.
/// Returns an error when no compositor is reachable (the mapper then keeps its fallback rectangle).
pub fn start() -> io::Result<()> {
    let connection = Connection::connect_to_env().map_err(io::Error::other)?;
    let (globals, mut event_queue) =
        registry_queue_init::<State>(&connection).map_err(io::Error::other)?;
    let qh = event_queue.handle();
    let mut state = State { outputs: Vec::new(), xdg_manager: None };

    let existing = globals.contents().clone_list();
    for global in existing {
        state.add_global(globals.registry(), global.name, &global.interface, global.version, &qh);
    }
    state.publish();

    std::thread::Builder::new()
        .name("pen-output-listener".into())
        .spawn(move || {
            // The connection and the registry must outlive the loop.
            let _connection = connection;
            let _registry = globals;
            loop {
                if let Err(err) = event_queue.blocking_dispatch(&mut state) {
                    sky_feather_base::log::write_err(SOURCE, "wayland output listener ended", &err);
                    break;
                }
            }
        })?;
    Ok(())
}

impl State {
    fn add_global(
        &mut self,
        registry: &WlRegistry,
        name: u32,
        interface: &str,
        version: u32,
        qh: &QueueHandle<State>,
    ) {
        if interface == WlOutput::interface().name {
            let output = registry.bind::<WlOutput, u32, State>(name, version.min(4), qh, name);
            let xdg_output = self
                .xdg_manager
                .as_ref()
                .map(|manager| manager.get_xdg_output(&output, qh, name));
            self.outputs.push(OutputInfo {
                global: name,
                output,
                xdg_output,
                name: None,
                transform: Transform::Normal,
                logical_position: None,
                logical_size: None,
                position: None,
                mode: None,
                scale: 1,
            });
        } else if interface == ZxdgOutputManagerV1::interface().name && self.xdg_manager.is_none() {
            let manager =
                registry.bind::<ZxdgOutputManagerV1, (), State>(name, version.min(3), qh, ());
            // Outputs that arrived before the manager get their xdg outputs now.
            for info in self.outputs.iter_mut().filter(|info| info.xdg_output.is_none()) {
                info.xdg_output = Some(manager.get_xdg_output(&info.output, qh, info.global));
            }
            self.xdg_manager = Some(manager);
        }
    }

    fn remove_global(&mut self, name: u32) {
        if let Some(index) = self.outputs.iter().position(|info| info.global == name) {
            let info = self.outputs.remove(index);
            if let Some(xdg_output) = info.xdg_output {
                xdg_output.destroy();
            }
            if info.output.version() >= 3 {
                info.output.release();
            }
            self.publish();
        }
    }

    /// Hands every output with a known rectangle to the mapper, which picks the pen's.
    fn publish(&self) {
        let outputs = self
            .outputs
            .iter()
            .filter_map(|info| {
                let (left, top, width, height) = info.rectangle()?;
                let orientation = match info.transform {
                    Transform::Normal | Transform::Flipped => 1,
                    // wl_output counts its rotations counter-clockwise, the mapper's
                    // orientation (DISPLAYCONFIG_ROTATION) clockwise: 90 and 270 swap.
                    Transform::_270 | Transform::Flipped270 => 2,
                    Transform::_180 | Transform::Flipped180 => 3,
                    Transform::_90 | Transform::Flipped90 => 4,
                    _ => 1,
                };
                Some(Output { name: info.name.clone(), mapping: PenMapping { left, top, width, height, orientation } })
            })
            .collect();
        pen_screen_mapper::set_outputs(outputs);
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => {
                state.add_global(registry, name, &interface, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => state.remove_global(name),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _output: &WlOutput,
        event: wl_output::Event,
        global: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(info) = state.outputs.iter_mut().find(|info| info.global == *global) else {
            return;
        };
        match event {
            wl_output::Event::Geometry { x, y, transform, .. } => {
                info.position = Some((x, y));
                if let WEnum::Value(transform) = transform {
                    info.transform = transform;
                }
            }
            wl_output::Event::Mode { flags: WEnum::Value(flags), width, height, .. }
                if flags.contains(wl_output::Mode::Current) =>
            {
                info.mode = Some((width, height));
            }
            wl_output::Event::Scale { factor } => info.scale = factor,
            wl_output::Event::Name { name } => info.name = Some(name),
            wl_output::Event::Done => state.publish(),
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for State {
    fn event(
        _state: &mut Self,
        _manager: &ZxdgOutputManagerV1,
        _event: zxdg_output_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZxdgOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        xdg_output: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        global: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(info) = state.outputs.iter_mut().find(|info| info.global == *global) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => info.logical_position = Some((x, y)),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                info.logical_size = Some((width, height));
            }
            // Before version 3 the xdg_output's own `done` closes the update; from version 3
            // on it is deprecated and `wl_output.done` does it.
            zxdg_output_v1::Event::Done if xdg_output.version() < 3 => state.publish(),
            _ => {}
        }
    }
}
