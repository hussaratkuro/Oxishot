//! Stylus input straight from the compositor through the Wayland tablet
//! protocol, on the window's own connection: position, pressure, the eraser
//! and the side buttons (one is a left click, the other the eraser). The window toolkit only sees a pen as a mouse, so
//! without this there is no pressure. Elsewhere (X11, other systems) the pen
//! keeps working as a mouse.

use eframe::egui;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Hover,
    Down,
    Move,
    Up,
    Leave,
}

/// One pen report, in the window's logical pixels.
#[derive(Clone, Copy, Debug)]
pub struct PenEvent {
    pub phase: Phase,
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
    /// The eraser end is down, or the eraser button is held.
    pub eraser: bool,
}

pub struct Pen {
    pub rx: Receiver<PenEvent>,
    /// Touchpad pinches, as zoom factors since the last report.
    pub pinch: Receiver<f32>,
    /// The compositor offers tablets and we're listening.
    #[allow(dead_code)]
    pub ready: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Pen {
    /// Stop listening; call before the window goes away.
    pub fn stop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Pen {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "linux")]
pub fn start(cc: &eframe::CreationContext<'_>) -> Option<Pen> {
    linux::start(cc).map_err(|e| eprintln!("oxishot: no stylus pressure: {e}")).ok().flatten()
}

#[cfg(not(target_os = "linux"))]
pub fn start(_cc: &eframe::CreationContext<'_>) -> Option<Pen> {
    None
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Pen, PenEvent, Phase};
    use eframe::egui;
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{channel, Sender};
    use std::sync::Arc;
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::protocol::{wl_pointer, wl_registry, wl_seat};
    use wayland_client::{event_created_child, Connection, Dispatch, Proxy, QueueHandle, WEnum};
    use wayland_protocols::wp::pointer_gestures::zv1::client::{
        zwp_pointer_gesture_pinch_v1::{self, ZwpPointerGesturePinchV1},
        zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
    };
    use wayland_protocols::wp::tablet::zv2::client::{
        zwp_tablet_manager_v2::ZwpTabletManagerV2,
        zwp_tablet_pad_group_v2::{self, ZwpTabletPadGroupV2},
        zwp_tablet_pad_ring_v2::ZwpTabletPadRingV2,
        zwp_tablet_pad_strip_v2::ZwpTabletPadStripV2,
        zwp_tablet_pad_v2::{self, ZwpTabletPadV2},
        zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
        zwp_tablet_tool_v2::{self, ZwpTabletToolV2},
        zwp_tablet_v2::ZwpTabletV2,
    };

    /// Linux input codes of the pen's side buttons: the first is a left click, the
    /// second the eraser. A real eraser button shows up as an eraser tool instead.
    const BTN_STYLUS: u32 = 0x14b;
    const BTN_STYLUS2: u32 = 0x14c;

    #[derive(Default)]
    struct Tool {
        eraser_end: bool,
        click: bool,
        eraser_button: bool,
        near: bool,
        down: bool,
        sent_down: bool,
        x: f32,
        y: f32,
        pressure: f32,
    }

    impl Tool {
        fn button(&mut self, code: u32, held: bool) {
            match code {
                BTN_STYLUS => self.click = held,
                BTN_STYLUS2 => self.eraser_button = held,
                _ => {}
            }
        }
        /// The tip touches, or the click button is held in the air.
        fn pressed(&self) -> bool {
            self.down || self.click
        }
        fn erasing(&self) -> bool {
            self.eraser_end || self.eraser_button
        }
        fn report(&self, phase: Phase) -> PenEvent {
            // A pen that reports no pressure still draws at the chosen width.
            let pressure = if self.pressure > 0.0 { self.pressure.max(0.02) } else { 0.5 };
            PenEvent { phase, x: self.x, y: self.y, pressure, eraser: self.erasing() }
        }
        fn gone(&mut self) {
            (self.near, self.down, self.click, self.eraser_button) = (false, false, false, false);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn side_buttons() {
            let mut t = Tool::default();
            t.button(BTN_STYLUS, true);
            assert!(t.pressed() && !t.erasing(), "the first button clicks and never erases");
            t.button(BTN_STYLUS, false);
            t.button(BTN_STYLUS2, true);
            assert!(!t.pressed() && t.erasing(), "the second erases, only once the tip touches");
            t.gone();
            assert!(!t.pressed() && !t.erasing(), "nothing stays held when the pen leaves");
            t.eraser_end = true;
            assert!(t.erasing(), "a real eraser keeps erasing");
        }
    }

    struct State {
        tx: Sender<PenEvent>,
        ctx: egui::Context,
        ready: Arc<AtomicBool>,
        seat: Option<wl_seat::WlSeat>,
        manager: Option<ZwpTabletManagerV2>,
        tablet_seat: Option<ZwpTabletSeatV2>,
        tools: HashMap<ObjectId, Tool>,
        // Touchpad pinches: our own pointer on the seat, and its pinch gesture.
        zoom_tx: Sender<f32>,
        gestures: Option<ZwpPointerGesturesV1>,
        pointer: Option<wl_pointer::WlPointer>,
        pinch: Option<ZwpPointerGesturePinchV1>,
        scale: f64,
    }

    impl State {
        fn try_seat(&mut self, qh: &QueueHandle<Self>) {
            if let (Some(seat), Some(m), None) = (&self.seat, &self.manager, &self.tablet_seat) {
                self.tablet_seat = Some(m.get_tablet_seat(seat, qh, ()));
                self.ready.store(true, Ordering::Relaxed);
            }
            if let (Some(p), Some(g), None) = (&self.pointer, &self.gestures, &self.pinch) {
                self.pinch = Some(g.get_pinch_gesture(p, qh, ()));
            }
        }
    }

    impl Dispatch<wl_pointer::WlPointer, ()> for State {
        fn event(_: &mut Self, _: &wl_pointer::WlPointer, _: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<ZwpPointerGesturesV1, ()> for State {
        fn event(_: &mut Self, _: &ZwpPointerGesturesV1, _: <ZwpPointerGesturesV1 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<ZwpPointerGesturePinchV1, ()> for State {
        fn event(state: &mut Self, _: &ZwpPointerGesturePinchV1, event: zwp_pointer_gesture_pinch_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            use zwp_pointer_gesture_pinch_v1::Event as E;
            match event {
                E::Begin { .. } => state.scale = 1.0,
                E::Update { scale, .. } if scale > 0.0 && state.scale > 0.0 => {
                    state.zoom_tx.send((scale / state.scale) as f32).ok();
                    state.scale = scale;
                    state.ctx.request_repaint();
                }
                _ => {}
            }
        }
    }

    pub fn start(cc: &eframe::CreationContext<'_>) -> Result<Option<Pen>, String> {
        let handle = cc.display_handle().map_err(|e| e.to_string())?;
        let RawDisplayHandle::Wayland(h) = handle.as_raw() else { return Ok(None) };
        // Safety: the display belongs to the window toolkit and outlives the app; we only
        // add our own event queue to it, as libwayland allows.
        let backend = unsafe { Backend::from_foreign_display(h.display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let (tx, rx) = channel();
        let ready = Arc::new(AtomicBool::new(false));
        let (zoom_tx, pinch) = channel();
        let mut state = State { tx, ctx: cc.egui_ctx.clone(), ready: ready.clone(), seat: None, manager: None, tablet_seat: None, tools: HashMap::new(), zoom_tx, gestures: None, pointer: None, pinch: None, scale: 1.0 };
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let thread = std::thread::Builder::new()
            .name("oxishot-pen".into())
            .spawn(move || {
                // Wait for events a fifth of a second at a time, so the thread can stop
                // before the window closes the connection it shares.
                let wait = rustix::time::Timespec { tv_sec: 0, tv_nsec: 200_000_000 };
                while !quit.load(Ordering::Relaxed) {
                    if queue.dispatch_pending(&mut state).is_err() {
                        break;
                    }
                    let _ = conn.flush();
                    let Some(guard) = queue.prepare_read() else { continue };
                    let ready = {
                        let fd = guard.connection_fd();
                        let mut fds = [rustix::event::PollFd::new(&fd, rustix::event::PollFlags::IN | rustix::event::PollFlags::ERR)];
                        matches!(rustix::event::poll(&mut fds, Some(&wait)), Ok(n) if n > 0)
                    };
                    if ready && guard.read().is_err_and(|e| !matches!(&e, wayland_client::backend::WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock)) {
                        break;
                    }
                }
                // Without the pen's reports, let the mouse and fingers work on their own.
                state.ready.store(false, Ordering::Relaxed);
                state.tx.send(Tool::default().report(Phase::Up)).ok();
                state.tx.send(Tool::default().report(Phase::Leave)).ok();
            })
            .map_err(|e| e.to_string())?;
        Ok(Some(Pen { rx, pinch, ready, stop, thread: Some(thread) }))
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for State {
        fn event(state: &mut Self, reg: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
            if let wl_registry::Event::Global { name, interface, version } = event {
                if interface == "wl_seat" && state.seat.is_none() {
                    state.seat = Some(reg.bind(name, version.min(5), qh, ()));
                } else if interface == "zwp_tablet_manager_v2" && state.manager.is_none() {
                    state.manager = Some(reg.bind(name, 1, qh, ()));
                } else if interface == "zwp_pointer_gestures_v1" && state.gestures.is_none() {
                    state.gestures = Some(reg.bind(name, 1, qh, ()));
                }
                state.try_seat(qh);
            }
        }
    }

    impl Dispatch<wl_seat::WlSeat, ()> for State {
        fn event(state: &mut Self, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
            // A pointer may only be asked for once the seat says it has one.
            if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = event {
                if c.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    state.try_seat(qh);
                }
            }
        }
    }

    impl Dispatch<ZwpTabletManagerV2, ()> for State {
        fn event(_: &mut Self, _: &ZwpTabletManagerV2, _: <ZwpTabletManagerV2 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<ZwpTabletSeatV2, ()> for State {
        fn event(state: &mut Self, _: &ZwpTabletSeatV2, event: zwp_tablet_seat_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            if let zwp_tablet_seat_v2::Event::ToolAdded { id } = event {
                state.tools.insert(id.id(), Tool::default());
            }
        }

        event_created_child!(State, ZwpTabletSeatV2, [
            zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, ()),
            zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, ()),
            zwp_tablet_seat_v2::EVT_PAD_ADDED_OPCODE => (ZwpTabletPadV2, ()),
        ]);
    }

    impl Dispatch<ZwpTabletV2, ()> for State {
        fn event(_: &mut Self, _: &ZwpTabletV2, _: <ZwpTabletV2 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<ZwpTabletPadV2, ()> for State {
        fn event(_: &mut Self, _: &ZwpTabletPadV2, _: zwp_tablet_pad_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}

        event_created_child!(State, ZwpTabletPadV2, [
            zwp_tablet_pad_v2::EVT_GROUP_OPCODE => (ZwpTabletPadGroupV2, ()),
        ]);
    }

    impl Dispatch<ZwpTabletPadGroupV2, ()> for State {
        fn event(_: &mut Self, _: &ZwpTabletPadGroupV2, _: zwp_tablet_pad_group_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}

        event_created_child!(State, ZwpTabletPadGroupV2, [
            zwp_tablet_pad_group_v2::EVT_RING_OPCODE => (ZwpTabletPadRingV2, ()),
            zwp_tablet_pad_group_v2::EVT_STRIP_OPCODE => (ZwpTabletPadStripV2, ()),
        ]);
    }

    impl Dispatch<ZwpTabletPadRingV2, ()> for State {
        fn event(_: &mut Self, _: &ZwpTabletPadRingV2, _: <ZwpTabletPadRingV2 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<ZwpTabletPadStripV2, ()> for State {
        fn event(_: &mut Self, _: &ZwpTabletPadStripV2, _: <ZwpTabletPadStripV2 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<ZwpTabletToolV2, ()> for State {
        fn event(state: &mut Self, tool: &ZwpTabletToolV2, event: zwp_tablet_tool_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            use zwp_tablet_tool_v2::Event as E;
            let id = tool.id();
            // A pen that goes away says so at once, or its palm rejection would stay on.
            if matches!(event, E::Removed | E::ProximityOut) {
                let t = state.tools.entry(id.clone()).or_default();
                t.gone();
                if std::mem::take(&mut t.sent_down) {
                    state.tx.send(t.report(Phase::Up)).ok();
                }
                state.tx.send(t.report(Phase::Leave)).ok();
                t.pressure = 0.0;
                state.ctx.request_repaint();
            }
            if matches!(event, E::Removed) {
                state.tools.remove(&id);
                tool.destroy();
                return;
            }
            let t = state.tools.entry(id).or_default();
            match event {
                E::Type { tool_type } => t.eraser_end = matches!(tool_type, WEnum::Value(zwp_tablet_tool_v2::Type::Eraser)),
                E::ProximityIn { .. } => {
                    t.gone();
                    t.near = true;
                }
                E::Down { .. } => t.down = true,
                E::Up => t.down = false,
                E::Motion { x, y } => {
                    t.x = x as f32;
                    t.y = y as f32;
                }
                E::Pressure { pressure } => t.pressure = pressure as f32 / 65535.0,
                E::Button { button, state: s, .. } => t.button(button, matches!(s, WEnum::Value(zwp_tablet_tool_v2::ButtonState::Pressed))),
                E::Frame { .. } => {
                    let send = |phase: Phase, t: &Tool| {
                        state.tx.send(t.report(phase)).ok();
                    };
                    if t.pressed() && !t.sent_down {
                        send(Phase::Down, t);
                    } else if !t.pressed() && t.sent_down {
                        send(Phase::Up, t);
                    } else if t.pressed() {
                        send(Phase::Move, t);
                    } else if t.near {
                        send(Phase::Hover, t);
                    }
                    t.sent_down = t.pressed();
                    state.ctx.request_repaint();
                }
                _ => {}
            }
        }
    }
}

/// Lets `egui` see a pen as a mouse too, so it can press buttons.
pub fn as_pointer(e: &PenEvent, zoom: f32, modifiers: egui::Modifiers) -> Vec<egui::Event> {
    let pos = egui::pos2(e.x / zoom, e.y / zoom);
    match e.phase {
        Phase::Hover | Phase::Move => vec![egui::Event::PointerMoved(pos)],
        Phase::Down => vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers }],
        Phase::Up => vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers }],
        Phase::Leave => vec![egui::Event::PointerGone],
    }
}
