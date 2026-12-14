//! The Wayland objects of Tessera's own surfaces (see `river::surface`):
//! a `wl_surface` with a river role and the `wl_shm` buffers its pixels go
//! into.
//!
//! The model decides *when* a surface changes (always inside a manage or
//! render sequence, see [`Conn::commit_surface`]); this part only holds the
//! objects and copies pixels. Pixels are staged into a free buffer as soon
//! as Tessera has drawn them ([`Conn::stage_buffer`]) and attached with the
//! commit the model asks for.
//!
//! # Buffers
//!
//! Each buffer has a file of its own (a memfd) and a `wl_shm` pool of
//! exactly its size. The pixels are written with `pwrite` rather than
//! through a memory mapping: no `unsafe`, and a copy of a few megabytes per
//! drawn frame costs nothing next to drawing it. A buffer is busy from the
//! commit that attaches it until river releases it (`wl_buffer.release`);
//! a surface keeps as many as river holds plus one to draw into, which in
//! practice is two (double buffering). Buffers of an old size are destroyed
//! once they are free.

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, anyhow};
use rustix::fs::MemfdFlags;
use tiny_skia::Pixmap;
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_compositor::WlCompositor,
    wl_region::WlRegion,
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use super::{Conn, State};
use crate::render;
use crate::river::model::SurfaceKind;
use crate::river::protocols::window_management::{
    river_decoration_v1::RiverDecorationV1, river_node_v1::RiverNodeV1,
    river_shell_surface_v1::RiverShellSurfaceV1,
};

/// The river role of a surface.
enum Role {
    Shell {
        shell: RiverShellSurfaceV1,
        node: RiverNodeV1,
    },
    Decoration(RiverDecorationV1),
}

/// A `wl_shm` buffer with its own pool and file.
struct ShmBuffer {
    file: File,
    pool: WlShmPool,
    buffer: WlBuffer,
    width: i32,
    height: i32,
    /// Attached and not yet released by river.
    busy: Arc<AtomicBool>,
}

impl ShmBuffer {
    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    fn destroy(self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

/// Pixels waiting for the next commit.
#[derive(Debug, Clone, Copy)]
struct Staged {
    /// Index into [`SurfaceObjects::buffers`].
    index: usize,
    /// Size the buffer is shown at, in logical pixels.
    width: i32,
    height: i32,
}

/// One Tessera surface.
pub(super) struct SurfaceObjects {
    surface: WlSurface,
    role: Role,
    viewport: Option<WpViewport>,
    buffers: Vec<ShmBuffer>,
    staged: Option<Staged>,
    /// Is a buffer attached (the surface is mapped)?
    attached: bool,
}

impl SurfaceObjects {
    pub(super) fn shell_surface(&self) -> Option<&RiverShellSurfaceV1> {
        match &self.role {
            Role::Shell { shell, .. } => Some(shell),
            Role::Decoration(_) => None,
        }
    }
}

impl Conn {
    /// Can surfaces be drawn at a fractional scale (wp_viewporter)? Without
    /// it they are drawn at scale 1 and river scales them.
    pub fn has_viewporter(&self) -> bool {
        self.state.viewporter.is_some()
    }

    /// Creates the objects of surface `id`. Without `input` the surface is
    /// click-through (an empty input region).
    pub fn create_surface(
        &mut self,
        id: u32,
        kind: SurfaceKind,
        input: bool,
    ) -> anyhow::Result<()> {
        let s = &mut self.state;
        let compositor: &WlCompositor = s
            .compositor
            .as_ref()
            .ok_or_else(|| anyhow!("river offers no wl_compositor"))?;
        if s.shm.is_none() {
            return Err(anyhow!("river offers no wl_shm"));
        }
        let window = match kind {
            SurfaceKind::Decoration { window } => Some(
                s.windows
                    .get(&window)
                    .map(|w| w.window.clone())
                    .ok_or_else(|| anyhow!("the window of the decoration is gone"))?,
            ),
            SurfaceKind::Shell { .. } => None,
        };
        let surface = compositor.create_surface(&self.qh, id);
        let role = match window {
            Some(window) => Role::Decoration(window.get_decoration_above(&surface, &self.qh, ())),
            None => {
                let shell = s.wm.get_shell_surface(&surface, &self.qh, ());
                let node = shell.get_node(&self.qh, ());
                Role::Shell { shell, node }
            }
        };
        if !input {
            let region: WlRegion = compositor.create_region(&self.qh, ());
            surface.set_input_region(Some(&region));
            region.destroy();
        }
        let viewport = s
            .viewporter
            .as_ref()
            .map(|v| v.get_viewport(&surface, &self.qh, ()));
        s.surfaces.insert(
            id,
            SurfaceObjects {
                surface,
                role,
                viewport,
                buffers: Vec::new(),
                staged: None,
                attached: false,
            },
        );
        Ok(())
    }

    /// Destroys the objects of surface `id`. Allowed at any time.
    pub fn destroy_surface(&mut self, id: u32) {
        let Some(objects) = self.state.surfaces.remove(&id) else {
            return;
        };
        match objects.role {
            Role::Shell { shell, node } => {
                node.destroy();
                shell.destroy();
            }
            Role::Decoration(decoration) => decoration.destroy(),
        }
        if let Some(viewport) = objects.viewport {
            viewport.destroy();
        }
        objects.surface.destroy();
        for buffer in objects.buffers {
            buffer.destroy();
        }
    }

    /// Copies `pixmap` into a free buffer of surface `id`, to be shown at
    /// `width` × `height` logical pixels with its next commit. Replaces
    /// pixels staged earlier and not committed yet.
    pub fn stage_buffer(
        &mut self,
        id: u32,
        pixmap: &Pixmap,
        width: i32,
        height: i32,
    ) -> anyhow::Result<()> {
        let shm = self.state.shm.clone().context("river offers no wl_shm")?;
        let objects = self
            .state
            .surfaces
            .get_mut(&id)
            .ok_or_else(|| anyhow!("surface {id} does not exist"))?;
        let (pw, ph) = (
            i32::try_from(pixmap.width())?,
            i32::try_from(pixmap.height())?,
        );
        objects.staged = None;
        // Free buffers of another size are of no use any more.
        let (keep, old): (Vec<ShmBuffer>, Vec<ShmBuffer>) = std::mem::take(&mut objects.buffers)
            .into_iter()
            .partition(|b| b.is_busy() || (b.width, b.height) == (pw, ph));
        objects.buffers = keep;
        for buffer in old {
            buffer.destroy();
        }
        let index = match objects
            .buffers
            .iter()
            .position(|b| !b.is_busy() && (b.width, b.height) == (pw, ph))
        {
            Some(index) => index,
            None => {
                objects.buffers.push(new_buffer(&shm, &self.qh, pw, ph)?);
                objects.buffers.len() - 1
            }
        };
        objects.buffers[index]
            .file
            .write_all_at(&render::argb8888(pixmap), 0)
            .context("writing a wl_shm buffer")?;
        objects.staged = Some(Staged {
            index,
            width: width.max(1),
            height: height.max(1),
        });
        Ok(())
    }

    /// Applies the state of surface `id` with the coming `render_finish`:
    /// position (global for a shell surface, relative to the window for a
    /// decoration), the staged buffer (or none when hidden), committed
    /// in sync with the frame. Only inside a manage or render sequence.
    pub(super) fn commit_surface(&mut self, id: u32, x: i32, y: i32, visible: bool) {
        let Some(objects) = self.state.surfaces.get_mut(&id) else {
            return;
        };
        match &objects.role {
            Role::Shell { shell, node } => {
                node.set_position(x, y);
                shell.sync_next_commit();
            }
            Role::Decoration(decoration) => {
                decoration.set_offset(x, y);
                decoration.sync_next_commit();
            }
        }
        let staged = objects.staged.take();
        if visible {
            if let Some(staged) = staged {
                let buffer = &objects.buffers[staged.index];
                objects.surface.attach(Some(&buffer.buffer), 0, 0);
                objects.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
                if let Some(viewport) = &objects.viewport {
                    viewport.set_destination(staged.width, staged.height);
                }
                buffer.busy.store(true, Ordering::Release);
                objects.attached = true;
            }
        } else if objects.attached {
            objects.surface.attach(None, 0, 0);
            objects.attached = false;
        }
        objects.surface.commit();
    }

    /// Puts a shell surface above everything (rendering state).
    pub(super) fn place_surface_top(&self, id: u32) {
        if let Some(Role::Shell { node, .. }) = self.state.surfaces.get(&id).map(|o| &o.role) {
            node.place_top();
        }
    }
}

/// A new ARGB8888 buffer of `width` × `height` pixels in a memfd of its
/// own.
fn new_buffer(
    shm: &WlShm,
    qh: &QueueHandle<State>,
    width: i32,
    height: i32,
) -> anyhow::Result<ShmBuffer> {
    let stride = width
        .checked_mul(render::ARGB8888_BYTES_PER_PIXEL as i32)
        .context("surface too wide")?;
    let size = stride.checked_mul(height).context("surface too large")?;
    let fd = rustix::fs::memfd_create("tessera-surface", MemfdFlags::CLOEXEC)
        .context("creating a memfd for a wl_shm buffer")?;
    let file = File::from(fd);
    file.set_len(u64::try_from(size)?)
        .context("sizing a wl_shm buffer")?;
    let pool = shm.create_pool(file.as_fd(), size, qh, ());
    let busy = Arc::new(AtomicBool::new(false));
    let buffer = pool.create_buffer(
        0,
        width,
        height,
        stride,
        wl_shm::Format::Argb8888,
        qh,
        busy.clone(),
    );
    Ok(ShmBuffer {
        file,
        pool,
        buffer,
        width,
        height,
        busy,
    })
}

impl Dispatch<WlBuffer, Arc<AtomicBool>> for State {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Release);
        }
    }
}

impl Dispatch<WlSurface, u32> for State {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: wayland_client::protocol::wl_surface::Event,
        _: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Outputs entered and preferred scales: the scale comes from the
        // output under the surface instead (`Model::scale_at`).
    }
}

delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlShmPool);
delegate_noop!(State: ignore WlRegion);
delegate_noop!(State: ignore WpViewporter);
delegate_noop!(State: ignore WpViewport);
delegate_noop!(State: ignore RiverShellSurfaceV1);
delegate_noop!(State: ignore RiverDecorationV1);
