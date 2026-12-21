//! Present CPU-rendered frames through wl_shm without loading a Vulkan driver.
use super::super::software::Rasterizer;
use crate::{Globals, Scene};
use anyhow::{Context, Result};
use std::{
    fs::File,
    os::{
        fd::{AsFd, FromRawFd},
        unix::fs::FileExt,
    },
};
use wayland_client::{
    Proxy,
    protocol::{wl_buffer::WlBuffer, wl_shm, wl_surface::WlSurface},
};

struct Buffer {
    file: File,
    handle: WlBuffer,
    size: (i32, i32),
    busy: bool,
}

impl Buffer {
    fn new(globals: &Globals, surface: &WlSurface, size: (i32, i32)) -> Result<Self> {
        let (width, height) = size;
        let stride = width.checked_mul(4).context("Invalid window width")?;
        let length = stride
            .checked_mul(height)
            .context("Wayland buffer too large")?;
        // SAFETY: The NUL-terminated name is static. Only a successful call
        // returns an owned descriptor, transferred exactly once to File.
        let file = unsafe {
            let fd = libc::memfd_create(c"kosh-frame".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            File::from_raw_fd(fd)
        };
        file.set_len(length as u64)?;
        let pool = globals
            .shm
            .create_pool(file.as_fd(), length, &globals.qh, ());
        let handle = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
            &globals.qh,
            surface.id(),
        );
        pool.destroy();
        Ok(Self {
            file,
            handle,
            size,
            busy: false,
        })
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.handle.destroy();
    }
}

#[derive(Default)]
pub(super) struct SoftwareRenderer {
    pub(super) raster: Rasterizer,
    buffers: [Option<Buffer>; 2],
    deferred: bool,
}

impl SoftwareRenderer {
    pub(super) fn draw(
        &mut self,
        scene: &Scene,
        globals: &Globals,
        surface: &WlSurface,
        size: (i32, i32),
    ) -> Result<()> {
        let (width, height) = size;
        if width <= 0 || height <= 0 {
            return Ok(());
        }
        // The compositor owns submitted buffers until wl_buffer.release.
        // Coalesce excess frames instead of allocating an unbounded queue.
        let Some(slot) = self
            .buffers
            .iter_mut()
            .find(|b| b.as_ref().is_none_or(|b| !b.busy))
        else {
            self.deferred = true;
            return Ok(());
        };
        let buffer = match slot {
            Some(b) if b.size == size => b,
            _ => slot.insert(Buffer::new(globals, surface, size)?),
        };
        self.raster.paint(
            scene,
            width as usize,
            height as usize,
            usize::MAX,
            |row, bytes| {
                buffer
                    .file
                    .write_all_at(bytes, row as u64 * width as u64 * 4)?;
                Ok(())
            },
        )?;
        surface.attach(Some(&buffer.handle), 0, 0);
        surface.damage(0, 0, i32::MAX, i32::MAX);
        buffer.busy = true;
        self.deferred = false;
        Ok(())
    }

    pub(super) fn release(&mut self, handle: &WlBuffer) -> bool {
        for buffer in self.buffers.iter_mut().flatten() {
            if buffer.handle == *handle {
                buffer.busy = false;
                return std::mem::take(&mut self.deferred);
            }
        }
        false
    }
}
