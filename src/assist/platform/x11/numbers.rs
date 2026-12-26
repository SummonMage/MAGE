//! The X11 shape extension makes the space between badges transparent even
//! without a compositor. Never map a window until its input shape is empty.
use super::Snapshot;
use crate::assist::{marks, targeting};
use anyhow::{Result, ensure};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

pub(crate) struct NumberOverlay {
    close: mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for NumberOverlay {
    fn drop(&mut self) {
        let _ = self.close.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl NumberOverlay {
    pub(crate) fn show(
        screen: &Snapshot,
        numbers: &targeting::Numbers,
        start: Instant,
    ) -> Result<Self> {
        let deadline = start + Duration::from_millis(targeting::NUMBER_LIFETIME_MS);
        let (conn, index) = x11rb::connect(None)?;
        let root = &conn.setup().roots[index];
        let version = conn.shape_query_version()?.reply()?;
        ensure!((version.major_version, version.minor_version) >= (1, 1));
        ensure!(root.root_depth == 24);
        let width = screen.image.width().try_into()?;
        let height = screen.image.height().try_into()?;
        let mut bounds = Vec::new();
        let mut digits = Vec::new();
        for (i, badge) in numbers.badges().iter().enumerate() {
            let x = i16::try_from(badge.x - screen.origin.0 + if i < 9 { 6 } else { 0 })?;
            let y = i16::try_from(badge.y - screen.origin.1 + 4)?;
            let w = if i < 9 { 18 } else { 30 };
            bounds.push(Rectangle {
                x,
                y,
                width: w,
                height: 22,
            });
            let mut tile = image::RgbaImage::new(w.into(), 22);
            marks::number(&mut tile, 0, 0, i + 1);
            for (dx, dy, pixel) in tile.enumerate_pixels() {
                if pixel.0 == [255; 4] {
                    digits.push(Rectangle {
                        x: i16::try_from(i32::from(x) + dx as i32)?,
                        y: i16::try_from(i32::from(y) + dy as i32)?,
                        width: 1,
                        height: 1,
                    });
                }
            }
        }
        ensure!(!digits.is_empty());
        let pixmap = conn.generate_id()?;
        conn.create_pixmap(root.root_depth, pixmap, root.root, width, height)?
            .check()?;
        let gc = conn.generate_id()?;
        conn.create_gc(gc, pixmap, &CreateGCAux::new().foreground(0xde1e3e))?
            .check()?;
        conn.poly_fill_rectangle(pixmap, gc, &bounds)?.check()?;
        conn.change_gc(gc, &ChangeGCAux::new().foreground(root.white_pixel))?
            .check()?;
        conn.poly_fill_rectangle(pixmap, gc, &digits)?.check()?;
        let window = conn.generate_id()?;
        conn.create_window(
            root.root_depth,
            window,
            root.root,
            screen.origin.0.try_into()?,
            screen.origin.1.try_into()?,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            root.root_visual,
            &CreateWindowAux::new()
                .override_redirect(1)
                .background_pixmap(pixmap),
        )?
        .check()?;
        conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            b"MAGE Assist numbers",
        )?
        .check()?;
        conn.shape_rectangles(
            SO::SET,
            SK::BOUNDING,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &bounds,
        )?
        .check()?;
        conn.shape_rectangles(
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &[],
        )?
        .check()?;
        // The window manager may move a frame without moving its child within it.
        // Watch the whole chain, including brief focus changes between polls.
        let mut ancestor = screen.focus;
        for _ in 0..64 {
            let mut mask = EventMask::STRUCTURE_NOTIFY;
            if ancestor == screen.focus {
                mask |= EventMask::FOCUS_CHANGE;
            }
            conn.change_window_attributes(
                ancestor,
                &ChangeWindowAttributesAux::new().event_mask(mask),
            )?
            .check()?;
            ancestor = conn.query_tree(ancestor)?.reply()?.parent;
            if ancestor == root.root {
                break;
            }
        }
        ensure!(ancestor == root.root);
        let geo = conn.get_geometry(screen.window)?.reply()?;
        let pos = conn
            .translate_coordinates(screen.window, root.root, 0, 0)?
            .reply()?;
        ensure!(
            pos.same_screen && (pos.dst_x, pos.dst_y, geo.width, geo.height) == screen.geometry
        );
        ensure!(conn.get_input_focus()?.reply()?.focus == screen.focus);
        ensure!(conn.poll_for_event()?.is_none());
        ensure!(!crate::assist::cancelled() && Instant::now() < deadline);
        conn.map_window(window)?.check()?;
        let (close, rx) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("assist-numbers".into())
            .spawn(move || {
                while !crate::assist::cancelled() && matches!(conn.poll_for_event(), Ok(None)) {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero()
                        || !matches!(
                            rx.recv_timeout(remaining.min(Duration::from_millis(100))),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        )
                    {
                        break;
                    }
                }
                // Wait for the server to remove the pixels before returning to capture.
                if let Ok(cookie) = conn.destroy_window(window) {
                    let _ = cookie.check();
                }
            })?;
        Ok(Self {
            close,
            worker: Some(worker),
        })
    }
}
