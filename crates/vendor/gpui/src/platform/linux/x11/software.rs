//! Upload strips to a server-side pixmap, then swap the complete frame.
use super::super::software::Rasterizer;
use crate::{DevicePixels, GpuSpecs, Scene, Size};
use anyhow::Result;
use blade_graphics::Extent;
use std::rc::Rc;
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::xproto::{self, ConnectionExt, CreateGCAux, ImageFormat},
    xcb_ffi::XCBConnection,
};

pub(super) fn supports_software(xcb: &XCBConnection) -> bool {
    let setup = xcb.setup();
    setup.image_byte_order == xproto::ImageOrder::LSB_FIRST
        && setup
            .pixmap_formats
            .iter()
            .any(|f| f.depth == 24 && f.bits_per_pixel == 32)
        && setup.roots.iter().all(|root| {
            root.allowed_depths.iter().any(|d| {
                d.depth == 24
                    && d.visuals.iter().any(|v| {
                        (v.red_mask, v.green_mask, v.blue_mask) == (0xff0000, 0xff00, 0xff)
                    })
            })
        })
}

pub(super) struct SoftwareRenderer {
    pub(super) raster: Rasterizer,
    pub(super) size: Extent,
    connection: Rc<XCBConnection>,
    window: u32,
    gc: u32,
    pixmap: Option<u32>,
}

impl SoftwareRenderer {
    pub(super) fn new(connection: Rc<XCBConnection>, window: u32, size: Extent) -> Result<Self> {
        let gc = connection.generate_id()?;
        connection
            .create_gc(gc, window, &CreateGCAux::new().graphics_exposures(0))?
            .check()?;
        log::info!("Using the X11 software renderer");
        Ok(Self {
            connection,
            window,
            gc,
            size,
            pixmap: None,
            raster: Rasterizer::default(),
        })
    }

    pub(super) fn resize(&mut self, size: Size<DevicePixels>) {
        let width = size.width.0.max(1) as u32;
        let height = size.height.0.max(1) as u32;
        if (width, height) != (self.size.width, self.size.height) {
            self.size.width = width;
            self.size.height = height;
            self.release_pixmap();
        }
    }

    fn release_pixmap(&mut self) {
        if let Some(id) = self.pixmap.take() {
            let _ = self.connection.free_pixmap(id);
        }
    }

    pub(super) fn specs(&self) -> GpuSpecs {
        GpuSpecs {
            is_software_emulated: true,
            device_name: "CPU".into(),
            driver_name: "X11".into(),
            driver_info: "Software renderer".into(),
        }
    }

    pub(super) fn draw(&mut self, scene: &Scene) -> Result<()> {
        let xcb = &self.connection;
        let width = u16::try_from(self.size.width)?;
        let height = u16::try_from(self.size.height)?;
        if width == 0 || height == 0 {
            return Ok(());
        }
        let target = if let Some(id) = self.pixmap {
            id
        } else {
            let id = xcb.generate_id()?;
            xcb.create_pixmap(24, id, self.window, width, height)?
                .check()?;
            self.pixmap = Some(id);
            id
        };
        let stride = usize::from(width) * 4;
        self.raster.paint(
            scene,
            width.into(),
            height.into(),
            xcb.maximum_request_bytes().saturating_sub(64),
            |start, bytes| {
                xcb.put_image(
                    ImageFormat::Z_PIXMAP,
                    target,
                    self.gc,
                    width,
                    (bytes.len() / stride) as u16,
                    0,
                    i16::try_from(start)?,
                    0,
                    24,
                    bytes,
                )?;
                Ok(())
            },
        )?;
        xcb.copy_area(target, self.window, self.gc, 0, 0, 0, 0, width, height)?;
        xcb.flush()?;
        Ok(())
    }
}

impl Drop for SoftwareRenderer {
    fn drop(&mut self) {
        self.release_pixmap();
        let _ = self.connection.free_gc(self.gc);
    }
}
