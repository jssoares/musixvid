//! Dropping files on the window under native Wayland.
//!
//! WHY this exists: winit 0.30 does not deliver `DroppedFile`/`HoveredFile`
//! on Wayland, and on GNOME drags from the file manager never reach XWayland
//! windows either. So we talk to the compositor's drag-and-drop protocol
//! ourselves, on winit's existing connection.
//!
//! How: winit owns the Wayland connection. We wrap the same `wl_display` in
//! a second `wayland-client` handle (a "foreign display"), make our OWN
//! event queue on it, and create only our own objects there (the data device
//! for the seat and the offers it hands us). winit's queue and objects are
//! never touched, so we can't steal its events; its window surface is only
//! compared by pointer to know the drag is over our window.
//!
//! `poll()` runs once per loop iteration and never blocks: it reads whatever
//! is waiting on the socket, runs our queue's handlers and returns what
//! happened. The dropped data itself is read from a pipe on a small thread,
//! because the app that started the drag writes it whenever it gets to it.
//!
//! WHEN to create it: GNOME (mutter) sends drag-and-drop AND clipboard
//! ("selection") events only to the NEWEST data device an app made. egui's
//! clipboard (smithay-clipboard, on its own thread) makes one too, shortly
//! after the window opens. So the app creates us about a second after start
//! (see `poll_wayland_drop`), which makes ours the newest and lets drops
//! reach us. The cost: egui's clipboard no longer hears about new clipboard
//! contents, so paste (Ctrl+V) is served from here instead (`paste_text`);
//! copying out of egui still goes through egui's own clipboard and works.

use std::ffi::OsString;
use std::io::Read;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::backend::{Backend, WaylandError};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, event_created_child};

/// The one format we ask for: a list of `file://` URIs, one per line.
const URI_LIST: &str = "text/uri-list";

/// What happened to a drag since the last `poll()`.
#[derive(Debug, PartialEq)]
pub enum DropEvent {
    /// Files are being dragged over the window.
    Hover,
    /// The drag left the window without dropping.
    Cancel,
    /// A file was dropped (one event per file).
    File(PathBuf),
}

pub struct WaylandDrop {
    queue: EventQueue<State>,
    state: State,
    /// Set after a Wayland error: we stop trying, "Open track…" still works.
    broken: bool,
}

/// Everything our queue's handlers can see and change.
struct State {
    /// winit's `wl_surface` pointer for our window.
    surface: *mut std::ffi::c_void,
    /// The offer for a drag over our window that carries file URIs.
    current: Option<WlDataOffer>,
    /// A dropped offer whose data is still being read on a thread.
    receiving: Option<(WlDataOffer, Receiver<std::io::Result<Vec<u8>>>)>,
    /// What's on the clipboard right now, if it has text (for paste).
    selection: Option<WlDataOffer>,
    events: Vec<DropEvent>,
}

/// Per-offer data, filled in by the offer's own events.
#[derive(Default)]
struct OfferInfo {
    /// MIME types the drag source can give us.
    mimes: Mutex<Vec<String>>,
    /// The compositor settled on "copy" (needed before we may call `finish`).
    copy: AtomicBool,
}

impl WaylandDrop {
    /// Set up drag-and-drop for `window`. Returns None (and logs one line if
    /// something went wrong) when the window is not a Wayland window.
    pub fn new(window: &(impl HasWindowHandle + HasDisplayHandle)) -> Option<WaylandDrop> {
        let (Ok(display), Ok(win)) = (window.display_handle(), window.window_handle()) else {
            return None;
        };
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(win)) = (display.as_raw(), win.as_raw())
        else {
            return None; // X11 or another platform: winit's own drop events apply.
        };
        match Self::connect(display.display.as_ptr(), win.surface.as_ptr()) {
            Ok(drop) => Some(drop),
            Err(e) => {
                println!("track: dropping files on the window is unavailable on Wayland ({e}); use Open track…");
                None
            }
        }
    }

    fn connect(display: *mut std::ffi::c_void, surface: *mut std::ffi::c_void) -> Result<WaylandDrop, String> {
        // SAFETY: the display pointer comes from winit and stays valid while
        // the window exists; the app drops us (see `App::exiting`) before
        // winit closes the connection.
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        // One round trip at start-up (not per frame) to list the globals.
        let (globals, queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let manager: WlDataDeviceManager = globals.bind(&qh, 1..=3, ()).map_err(|e| e.to_string())?;
        let seat: WlSeat = globals.bind(&qh, 1..=1, ()).map_err(|e| e.to_string())?;
        // The data device is what the compositor sends drag events to.
        manager.get_data_device(&seat, &qh, ());
        queue.flush().map_err(|e| e.to_string())?;
        let state = State { surface, current: None, receiving: None, selection: None, events: Vec::new() };
        Ok(WaylandDrop { queue, state, broken: false })
    }

    /// Call once per loop iteration. Never blocks.
    pub fn poll(&mut self) -> Vec<DropEvent> {
        if self.broken {
            return Vec::new();
        }
        self.check_received();
        // Read what's waiting on the socket (winit also reads it; whoever
        // reads sorts events into each queue). WouldBlock just means nothing
        // was there.
        if let Some(guard) = self.queue.prepare_read()
            && let Err(e) = guard.read()
            && !matches!(&e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock)
        {
            return self.fail(&e.to_string());
        }
        if let Err(e) = self.queue.dispatch_pending(&mut self.state) {
            return self.fail(&e.to_string());
        }
        // Send our replies (accept, finish, ...) straight away.
        if let Err(WaylandError::Protocol(e)) = self.queue.flush() {
            return self.fail(&e.to_string());
        }
        std::mem::take(&mut self.state.events)
    }

    /// Has the reading thread got the dropped data? Then turn it into files
    /// and tell the drag source we're done.
    fn check_received(&mut self) {
        let Some((offer, rx)) = &self.state.receiving else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(std::io::Error::other("reader thread stopped")),
        };
        match result {
            Ok(bytes) => {
                let paths = parse_uri_list(&String::from_utf8_lossy(&bytes));
                if paths.is_empty() {
                    println!("track: the drop held no local files");
                }
                self.state.events.extend(paths.into_iter().map(DropEvent::File));
            }
            Err(e) => println!("track: could not read the dropped files: {e}"),
        }
        // `finish` only exists from version 3 and only after an action was
        // chosen; calling it otherwise is a protocol error.
        let copy = offer.data::<OfferInfo>().is_some_and(|i| i.copy.load(Ordering::Relaxed));
        if offer.version() >= 3 && copy {
            offer.finish();
        }
        offer.destroy();
        self.state.receiving = None;
    }

    /// The clipboard's text, for Ctrl+V. Blocks for at most half a second
    /// while the app that copied it writes it to us. None if the clipboard
    /// holds no text (or something went wrong).
    pub fn paste_text(&mut self) -> Option<String> {
        if self.broken {
            return None;
        }
        // Pick up a clipboard change that may still be waiting on the socket.
        // (Any drag events read here are kept for the next `poll()`.)
        if let Some(guard) = self.queue.prepare_read() {
            let _ = guard.read();
        }
        self.queue.dispatch_pending(&mut self.state).ok()?;
        let offer = self.state.selection.as_ref()?;
        let mime = text_mime(offer)?;
        // Same pipe trick as for drops: the other app writes into it.
        let (mut reader, writer) = std::io::pipe().ok()?;
        offer.receive(mime, writer.as_fd());
        drop(writer);
        self.queue.flush().ok()?;
        // Read on a thread so a stuck app can't freeze us: wait 0.5 s at most.
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = tx.send(reader.read_to_end(&mut bytes).map(|_| bytes));
        });
        let bytes = rx.recv_timeout(std::time::Duration::from_millis(500)).ok()?.ok()?;
        let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
        (!text.is_empty()).then_some(text)
    }

    fn fail(&mut self, error: &str) -> Vec<DropEvent> {
        println!("track: Wayland drag-and-drop stopped ({error}); use Open track…");
        self.broken = true;
        vec![DropEvent::Cancel]
    }
}

impl State {
    fn on_drop(&mut self) {
        let Some(offer) = self.current.take() else { return };
        // The drag source writes the URI list into a pipe we give it.
        let (mut reader, writer) = match std::io::pipe() {
            Ok(pipe) => pipe,
            Err(e) => {
                println!("track: could not read the dropped files: {e}");
                offer.destroy();
                return;
            }
        };
        offer.receive(URI_LIST.to_string(), writer.as_fd());
        // libwayland copied the fd when it queued the request, so close ours
        // now: the reader then sees end-of-file once the source is done.
        drop(writer);
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = tx.send(reader.read_to_end(&mut bytes).map(|_| bytes));
        });
        self.receiving = Some((offer, rx));
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(state: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_device::Event::Enter { serial, surface, id, .. } => {
                if let Some(old) = state.current.take() {
                    old.destroy();
                }
                let Some(offer) = id else { return };
                let ours = surface.id().as_ptr().cast() == state.surface;
                let has_files = offer
                    .data::<OfferInfo>()
                    .is_some_and(|i| i.mimes.lock().unwrap().iter().any(|m| m == URI_LIST));
                if ours && has_files {
                    // Say we take file URIs, as a copy (the file stays put).
                    offer.accept(serial, Some(URI_LIST.to_string()));
                    if offer.version() >= 3 {
                        offer.set_actions(DndAction::Copy, DndAction::Copy);
                    }
                    state.current = Some(offer);
                    state.events.push(DropEvent::Hover);
                } else {
                    offer.accept(serial, None);
                    offer.destroy();
                }
            }
            wl_data_device::Event::Leave => {
                if let Some(offer) = state.current.take() {
                    offer.destroy();
                    state.events.push(DropEvent::Cancel);
                }
            }
            wl_data_device::Event::Drop => state.on_drop(),
            // The clipboard changed: keep the new offer if it has text, so
            // Ctrl+V can read it later. The old one is no longer valid.
            wl_data_device::Event::Selection { id } => {
                if let Some(old) = state.selection.take() {
                    old.destroy();
                }
                if let Some(offer) = id {
                    if text_mime(&offer).is_some() {
                        state.selection = Some(offer);
                    } else {
                        offer.destroy();
                    }
                }
            }
            _ => {} // Motion: nothing to do, we accept anywhere in the window.
        }
    }

    // New offers announced by `data_offer` events are created on our queue.
    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, OfferInfo::default()),
    ]);
}

impl Dispatch<WlDataOffer, OfferInfo> for State {
    fn event(_: &mut Self, _: &WlDataOffer, event: wl_data_offer::Event, info: &OfferInfo, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => info.mimes.lock().unwrap().push(mime_type),
            wl_data_offer::Event::Action { dnd_action: WEnum::Value(action) } => {
                info.copy.store(action.contains(DndAction::Copy), Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

/// The best text format `offer` has, if any (UTF-8 first).
fn text_mime(offer: &WlDataOffer) -> Option<String> {
    let info = offer.data::<OfferInfo>()?;
    let mimes = info.mimes.lock().unwrap();
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"]
        .into_iter()
        .find(|want| mimes.iter().any(|m| m == want))
        .map(str::to_string)
}

// Objects whose events we don't need.
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WlSeat, ()> for State {
    fn event(_: &mut Self, _: &WlSeat, _: <WlSeat as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(_: &mut Self, _: &WlDataDeviceManager, _: <WlDataDeviceManager as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

/// Local file paths from a `text/uri-list`: one URI per line (`\r\n` or
/// `\n`), `#` lines are comments, anything not `file:` is skipped.
pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(file_uri_to_path)
        .collect()
}

/// `file:///home/me/a%20b.wav` -> `/home/me/a b.wav`. A host name
/// (`file://laptop/...`) is ignored: the path is what we can open.
fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file:")?;
    let path = match rest.strip_prefix("//") {
        Some(after) => &after[after.find('/')?..], // skip the host part
        None => rest,
    };
    if !path.starts_with('/') {
        return None;
    }
    // Paths are bytes on Linux, not necessarily UTF-8.
    Some(PathBuf::from(OsString::from_vec(percent_decode(path))))
}

/// Turn `%XX` back into the byte it stands for; a stray `%` stays as is.
fn percent_decode(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(text: &str) -> Vec<String> {
        parse_uri_list(text).iter().map(|p| p.display().to_string()).collect()
    }

    #[test]
    fn spaces_and_escapes_are_decoded() {
        assert_eq!(paths("file:///home/me/My%20Song.wav\r\n"), ["/home/me/My Song.wav"]);
        assert_eq!(paths("file:///tmp/caf%C3%A9%2B100%25.flac"), ["/tmp/café+100%.flac"]);
        assert_eq!(paths("file:///tmp/50%.wav"), ["/tmp/50%.wav"]);
    }

    #[test]
    fn several_files_with_either_line_ending() {
        let want = ["/a/song.wav", "/a/song.mid"];
        assert_eq!(paths("file:///a/song.wav\r\nfile:///a/song.mid\r\n"), want);
        assert_eq!(paths("file:///a/song.wav\nfile:///a/song.mid\n"), want);
        assert_eq!(paths("\nfile:///a/song.wav\n\n  \nfile:///a/song.mid"), want);
    }

    #[test]
    fn hosts_are_ignored_and_other_uris_skipped() {
        assert_eq!(paths("file://laptop/home/me/a.wav"), ["/home/me/a.wav"]);
        assert_eq!(paths("file:/home/me/a.wav"), ["/home/me/a.wav"]);
        let mixed = "# comment\r\nhttps://example.com/a.wav\r\nsftp://host/b.wav\r\nfile:///c.wav\r\nfile://hostonly\r\n";
        assert_eq!(paths(mixed), ["/c.wav"]);
    }
}
