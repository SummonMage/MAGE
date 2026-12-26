//! The GPUI process keeps the X11 selection alive after the Assist request returns.

use super::lifecycle::Offer;
use anyhow::{Result, ensure};
use image::{ImageEncoder, RgbaImage, codecs::png::PngEncoder};
use std::{
    os::fd::AsRawFd,
    sync::{Arc, Mutex, Weak},
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{Event, xproto::*},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

const LIFETIME: Duration = Duration::from_secs(300);
const MAX_RGBA: usize = 16 * 1024 * 1024;
const MAX_PNG: usize = 16 * 1024 * 1024;
const MAX_CHUNK: usize = 128 * 1024;
const MAX_TRANSFERS: usize = 8;
const IDLE: Duration = Duration::from_secs(5);
const TRANSFER_LIFETIME: Duration = Duration::from_secs(30);

// The worker owns the connection. Stop must also interrupt a worker blocked in X11.
static ACTIVE: Mutex<(u64, Weak<RustConnection>)> = Mutex::new((0, Weak::new()));

pub(super) fn clear() {
    let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    active.0 = active.0.wrapping_add(1);
    if let Some(conn) = active.1.upgrade() {
        // SAFETY: The strong reference keeps our private X11 socket open for this call.
        unsafe { libc::shutdown(conn.stream().as_raw_fd(), libc::SHUT_RDWR) };
    }
    active.1 = Weak::new();
}

pub fn copy(image: RgbaImage) -> Result<(), String> {
    let generation = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).0;
    super::check()?;
    let offer = Offer::new()?;
    let png = encode(image).map_err(|e| e.to_string())?;
    let owner = Owner::open(png, generation, &offer).map_err(|e| format!("X11 clipboard: {e}"))?;
    super::check()?;
    thread::Builder::new()
        .name("assist-clipboard".into())
        .spawn(move || owner.serve(offer))
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn encode(image: RgbaImage) -> Result<Vec<u8>> {
    let (width, height) = image.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    ensure!(
        (1..=(MAX_RGBA / 4) as u64).contains(&pixels),
        "Select a smaller, nonempty region."
    );
    let mut png = Vec::new();
    PngEncoder::new(&mut png).write_image(
        &image.as_raw()[..pixels as usize * 4],
        width,
        height,
        image::ExtendedColorType::Rgba8,
    )?;
    ensure!(
        png.len() <= MAX_PNG,
        "Select a smaller region for the clipboard."
    );
    Ok(png)
}

fn chunk_limit(request_limit: usize) -> usize {
    // Leave room for ChangeProperty, the BIG-REQUESTS length word and padding.
    request_limit.saturating_sub(32).min(MAX_CHUNK)
}

struct Owner {
    conn: Arc<RustConnection>,
    window: Window,
    clipboard: Atom,
    targets: Atom,
    mime: Atom,
    timestamp: Atom,
    acquired: Timestamp,
    incr: Atom,
    chunk: usize,
    png: Vec<u8>,
    transfers: Vec<Transfer>,
}

struct Transfer {
    window: Window,
    property: Atom,
    offset: usize,
    started: Instant,
    progress: Instant,
}

impl Owner {
    fn open(png: Vec<u8>, generation: u64, offer: &Offer) -> Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let conn = Arc::new(conn);
        let chunk = chunk_limit(conn.maximum_request_bytes());
        ensure!(chunk >= 1024, "The X11 request limit is too small.");
        let window = conn.generate_id()?;
        conn.create_window(
            0,
            window,
            conn.setup().roots[screen].root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::default().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
        let clipboard = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
        let targets = conn.intern_atom(false, b"TARGETS")?.reply()?.atom;
        let mime = conn.intern_atom(false, b"image/png")?.reply()?.atom;
        let timestamp = conn.intern_atom(false, b"TIMESTAMP")?.reply()?.atom;
        let incr = conn.intern_atom(false, b"INCR")?.reply()?.atom;
        // A checked property change queues a server timestamp before the round trip returns.
        conn.change_property32(
            PropMode::REPLACE,
            window,
            timestamp,
            AtomEnum::INTEGER,
            &[0],
        )?
        .check()?;
        let acquired = match conn.poll_for_event()? {
            Some(Event::PropertyNotify(e))
                if e.window == window
                    && e.atom == timestamp
                    && e.response_type == PROPERTY_NOTIFY_EVENT =>
            {
                e.time
            }
            _ => anyhow::bail!("Could not timestamp the clipboard."),
        };
        ensure!(!super::cancelled() && !offer.revoked(), "Stopped.");
        {
            let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(active.0 == generation, "Stopped.");
            if let Some(previous) = active.1.upgrade() {
                // SAFETY: This is another private connection held open by the strong reference.
                unsafe { libc::shutdown(previous.stream().as_raw_fd(), libc::SHUT_RDWR) };
            }
            active.0 = active.0.wrapping_add(1);
            active.1 = Arc::downgrade(&conn);
        }
        conn.set_selection_owner(window, clipboard, acquired)?
            .check()?;
        ensure!(
            conn.get_selection_owner(clipboard)?.reply()?.owner == window,
            "Could not own the clipboard."
        );
        Ok(Self {
            conn,
            window,
            clipboard,
            targets,
            mime,
            timestamp,
            acquired,
            incr,
            chunk,
            png,
            transfers: Vec::new(),
        })
    }

    fn serve(mut self, offer: Offer) {
        // Dropping this connection destroys only our window, never a later owner's selection.
        let start = Instant::now();
        let mut next_check = start;
        while start.elapsed() < LIFETIME && !super::cancelled() {
            let now = Instant::now();
            if now >= next_check {
                if offer.revoked() {
                    break;
                }
                next_check = now + Duration::from_millis(100);
            }
            for i in (0..self.transfers.len()).rev() {
                let transfer = &self.transfers[i];
                if now.duration_since(transfer.progress) >= IDLE
                    || now.duration_since(transfer.started) >= TRANSFER_LIFETIME
                {
                    self.finish(i);
                }
            }
            match self.conn.poll_for_event() {
                Err(_) => break,
                Ok(Some(Event::SelectionClear(e)))
                    if e.response_type == SELECTION_CLEAR_EVENT
                        && e.owner == self.window
                        && e.selection == self.clipboard =>
                {
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(if self.transfers.is_empty() {
                    20
                } else {
                    2
                })),
                Ok(Some(Event::DestroyNotify(e))) if e.response_type == DESTROY_NOTIFY_EVENT => {
                    self.transfers.retain(|t| t.window != e.window);
                }
                Ok(Some(Event::PropertyNotify(e)))
                    if e.response_type == PROPERTY_NOTIFY_EVENT && e.state == Property::DELETE =>
                {
                    if let Some(i) = self.pending(e.window, e.atom) {
                        self.advance(i);
                    }
                }
                Ok(Some(Event::SelectionRequest(req)))
                    if req.owner == self.window
                        && req.selection == self.clipboard
                        && req.response_type == SELECTION_REQUEST_EVENT =>
                {
                    // A requestor may disappear before we can send its reply.
                    let _ = self.reply(req);
                }
                _ => {}
            }
        }
    }

    fn pending(&self, window: Window, property: Atom) -> Option<usize> {
        self.transfers
            .iter()
            .position(|t| t.window == window && t.property == property)
    }

    fn watch(&self, window: Window, mask: EventMask) -> Result<()> {
        self.conn
            .change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(mask))?
            .check()?;
        Ok(())
    }

    fn finish(&mut self, i: usize) {
        let window = self.transfers.swap_remove(i).window;
        if !self.transfers.iter().any(|t| t.window == window) {
            let _ = self.watch(window, EventMask::NO_EVENT);
        }
    }

    fn advance(&mut self, i: usize) {
        // A delete acknowledges the previous value. The last acknowledgement gets
        // a zero-length property of the real type, even for an exact chunk multiple.
        let t = &mut self.transfers[i];
        let end = (t.offset + self.chunk).min(self.png.len());
        let bytes = &self.png[t.offset..end];
        let sent = self
            .conn
            .change_property8(PropMode::REPLACE, t.window, t.property, self.mime, bytes)
            .is_ok_and(|cookie| cookie.check().is_ok());
        if sent && !bytes.is_empty() {
            t.offset = end;
            t.progress = Instant::now();
        } else {
            self.finish(i);
        }
    }

    fn begin(&mut self, window: Window, property: Atom) -> Result<()> {
        ensure!(self.transfers.len() < MAX_TRANSFERS, "Too many transfers.");
        self.watch(
            window,
            EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY,
        )?;
        let now = Instant::now();
        self.transfers.push(Transfer {
            window,
            property,
            offset: 0,
            started: now,
            progress: now,
        });
        self.conn
            .change_property32(
                PropMode::REPLACE,
                window,
                property,
                self.incr,
                &[self.png.len() as u32],
            )?
            .check()?;
        Ok(())
    }

    fn reply(&mut self, req: SelectionRequestEvent) -> Result<()> {
        let property = if req.property == x11rb::NONE {
            req.target
        } else {
            req.property
        };
        let mut incremental = false;
        let success = if req.requestor == self.window
            || self.pending(req.requestor, property).is_some()
            || (req.time != x11rb::CURRENT_TIME
                && (req.time.wrapping_sub(self.acquired) as i32) < 0)
        {
            false
        } else if req.target == self.targets {
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    req.requestor,
                    property,
                    AtomEnum::ATOM,
                    &[self.targets, self.timestamp, self.mime],
                )?
                .check()
                .is_ok()
        } else if req.target == self.timestamp {
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    req.requestor,
                    property,
                    AtomEnum::INTEGER,
                    &[self.acquired],
                )?
                .check()
                .is_ok()
        } else if req.target == self.mime && self.png.len() > self.chunk {
            incremental = true;
            self.begin(req.requestor, property).is_ok()
        } else if req.target == self.mime {
            self.conn
                .change_property8(
                    PropMode::REPLACE,
                    req.requestor,
                    property,
                    self.mime,
                    &self.png,
                )?
                .check()
                .is_ok()
        } else {
            false
        };
        let notified = self
            .conn
            .send_event(
                false,
                req.requestor,
                EventMask::NO_EVENT,
                SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: if success { property } else { x11rb::NONE },
                },
            )?
            .check();
        if incremental
            && (!success || notified.is_err())
            && let Some(i) = self.pending(req.requestor, property)
        {
            self.finish(i);
        }
        notified?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_preserves_rgba_pixels() {
        let image = RgbaImage::from_pixel(3, 2, image::Rgba([8, 29, 240, 127]));
        let bytes = encode(image.clone()).unwrap();
        assert_eq!(image::load_from_memory(&bytes).unwrap().to_rgba8(), image);
        assert!(encode(RgbaImage::new(0, 1)).is_err());
    }

    #[test]
    fn direct_transfer_respects_both_limits() {
        assert_eq!(chunk_limit(1024), 992);
        assert_eq!(chunk_limit(0), 0);
        assert_eq!(chunk_limit(usize::MAX), MAX_CHUNK);
    }
}
