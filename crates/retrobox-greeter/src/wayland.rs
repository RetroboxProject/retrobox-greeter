//! The in-session lock screen under Wayland (labwc): one layer-shell surface per output, on the
//! overlay layer, anchored to every edge and taking the keyboard exclusively, so the session behind
//! it is neither seen nor reached. The gamepads are grabbed (EVIOCGRAB) as on the X11 lock screen.
//!
//! A layer surface rather than ext-session-lock: with no password to protect, a lock screen that
//! dies must take the lock with it. Under ext-session-lock a crashed client leaves the compositor
//! locked, and nothing but a new lock client could unlock it.

use crate::x11::say_ready;
use greeter_ui::{
    backlight::{wlopm, Backlight},
    lock::{Effect, Input, LockUi},
    pads::Pads,
    suspended_total, Config, Renderer, Status, View,
};
use nix::poll::{poll, PollFd, PollFlags};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        WaylandSurface,
    },
    shm::{
        slot::{Buffer, SlotPool},
        Shm, ShmHandler,
    },
};
use std::{
    collections::HashSet,
    error::Error,
    os::unix::io::AsRawFd,
    time::{Duration, Instant},
};
use tiny_skia::Pixmap;
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, QueueHandle, WEnum,
};

type Res<T> = Result<T, Box<dyn Error>>;

/// `BTN_LEFT`: the button that drags.
const BTN_LEFT: u32 = 0x110;
/// A frame every this long while the screen is on (the clock, the fade, the circle of a swipe).
const FRAME: Duration = Duration::from_millis(33);

/// The lock screen on one output.
struct Out {
    output: Option<wl_output::WlOutput>,
    layer: LayerSurface,
    size: Option<(u32, u32)>,
    pix: Option<Pixmap>,
    buffer: Option<Buffer>,
}

struct State {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    outs: Vec<Out>,
    /// What the keyboard, the pointer and the touchscreen said since the last look.
    inputs: Vec<Input>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    touch: Option<wl_touch::WlTouch>,
    keys_down: HashSet<u32>,
    left_held: bool,
    /// The finger that drags; the others are ignored.
    finger: Option<i32>,
    /// The compositor showed a first frame (its frame callback came).
    shown: bool,
}

/// The keyboard's user data: raw key codes are all the lock screen needs, so no xkbcommon.
struct Keyboard;

impl State {
    fn add_surface(&mut self, qh: &QueueHandle<Self>, output: Option<wl_output::WlOutput>) {
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Overlay, Some("retrobox-lock"), output.as_ref());
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.set_size(0, 0);
        layer.commit();
        self.outs.push(Out { output, layer, size: None, pix: None, buffer: None });
    }

    /// The first output's size, which a swipe is measured against.
    fn main_size(&self) -> Option<(u32, u32)> {
        self.outs.iter().find_map(|o| o.size)
    }
}

/// Runs until unlocked (`Ok(true)`) or stopped (`Ok(false)`).
pub fn run(cfg: &Config, renderer: &mut Renderer) -> Res<bool> {
    let conn = Connection::connect_to_env().map_err(|e| format!("Wayland: {e}"))?;
    let (globals, mut queue) = registry_queue_init(&conn).map_err(|e| format!("Wayland: {e}"))?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|_| "Wayland: no wl_compositor")?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|_| "Wayland: the compositor has no layer-shell (zwlr_layer_shell_v1)")?;
    let shm = Shm::bind(&globals, &qh).map_err(|_| "Wayland: no wl_shm")?;
    let pool = SlotPool::new(1280 * 720 * 4, &shm).map_err(|e| format!("Wayland: shm pool: {e}"))?;
    let mut st = State {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        pool,
        outs: Vec::new(),
        inputs: Vec::new(),
        keyboard: None,
        pointer: None,
        touch: None,
        keys_down: HashSet::new(),
        left_held: false,
        finger: None,
        shown: false,
    };
    // The outputs are announced here, and each gets its surface (`new_output`).
    queue.roundtrip(&mut st)?;
    if st.outs.is_empty() {
        st.add_surface(&qh, None);
    }
    queue.roundtrip(&mut st)?;

    let mut light = Backlight::new();
    light.force_on(); // an earlier lock screen may have died with it off
    let mut dpms = false;
    greeter_ui::term::install();
    let result = event_loop(&conn, &mut queue, &qh, &mut st, cfg, renderer, &mut light, &mut dpms);
    light.on();
    if dpms {
        wlopm(true);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn event_loop(
    conn: &Connection,
    queue: &mut wayland_client::EventQueue<State>,
    qh: &QueueHandle<State>,
    st: &mut State,
    cfg: &Config,
    renderer: &mut Renderer,
    light: &mut Backlight,
    dpms: &mut bool,
) -> Res<bool> {
    let start = Instant::now();
    let mut pads = Pads::new(true);
    let mut status = Status::read(&cfg.clock_format, &cfg.language());
    let mut last_status = Instant::now();
    let mut ui: Option<LockUi> = None;
    let mut slept = suspended_total();
    let mut ready = false;
    let mut awake_before = true;

    loop {
        if greeter_ui::term::requested() {
            return Ok(false);
        }
        if st.outs.is_empty() {
            return Err("Wayland: the compositor closed the lock screen".into());
        }
        let awake = ui.as_ref().is_none_or(LockUi::awake);
        wait(conn, queue, st, if awake { FRAME } else { Duration::from_millis(60) })?;
        let now = Instant::now();

        if ui.is_none() {
            if let Some((w, h)) = st.main_size() {
                ui = Some(LockUi::new(cfg, w, h, now));
            }
        }
        let mut inputs: Vec<Input> = std::mem::take(&mut st.inputs);
        let polled = pads.poll();
        // The pad's button codes are offset so they cannot be taken for a keyboard's.
        inputs.extend(polled.presses.iter().map(|&c| Input::Press(0x1_0000 + u32::from(c))));
        if polled.active && polled.presses.is_empty() {
            inputs.push(Input::Activity);
        }
        let Some(lock) = ui.as_mut() else { continue };

        for inp in inputs {
            if lock.input(inp, now) == Some(Effect::Wake) {
                wake(light, dpms);
            }
        }
        let gap = suspended_total();
        if gap > slept + Duration::from_secs(1) {
            lock.resumed(now);
            wake(light, dpms);
        }
        slept = gap;
        if lock.tick(now) == Some(Effect::Blank) && !light.off() {
            *dpms = wlopm(false);
        }
        if lock.fade.done(now) {
            crate::x11::say("unlock");
            return Ok(true);
        }
        if !lock.awake() {
            awake_before = false;
            continue;
        }
        if !awake_before {
            // Back from dark: what is on screen is stale.
            awake_before = true;
            last_status = Instant::now() - Duration::from_secs(2);
        }
        if last_status.elapsed() >= Duration::from_secs(1) {
            status = Status::read(&cfg.clock_format, &cfg.language());
            last_status = Instant::now();
        }

        let view = View {
            locked: true,
            error: None,
            progress: lock.progress(now),
            fade: lock.fade.amount(now),
            swipe: lock.swipe(),
        };
        let t = start.elapsed().as_secs_f32();
        let ask_frame = !st.shown;
        for out in &mut st.outs {
            draw(out, &mut st.pool, qh, renderer, cfg, &status, view, t, ask_frame)?;
        }
        if st.shown && !ready {
            say_ready();
            ready = true;
        }
    }
}

/// Sends what is pending, waits up to `timeout` for the compositor, and handles what came.
fn wait(conn: &Connection, queue: &mut wayland_client::EventQueue<State>, st: &mut State, timeout: Duration) -> Res<()> {
    queue.dispatch_pending(st)?;
    conn.flush()?;
    if let Some(guard) = queue.prepare_read() {
        let fd = guard.connection_fd().as_raw_fd();
        let mut fds = [PollFd::new(fd, PollFlags::POLLIN)];
        let n = match poll(&mut fds, timeout.as_millis() as i32) {
            Ok(n) => n,
            Err(nix::errno::Errno::EINTR) => 0,
            Err(e) => return Err(e.into()),
        };
        if n > 0 {
            guard.read()?;
        }
    }
    queue.dispatch_pending(st)?;
    Ok(())
}

fn wake(light: &mut Backlight, dpms: &mut bool) {
    light.on();
    if *dpms {
        wlopm(true);
        *dpms = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw(
    out: &mut Out,
    pool: &mut SlotPool,
    qh: &QueueHandle<State>,
    renderer: &mut Renderer,
    cfg: &Config,
    status: &Status,
    view: View,
    t: f32,
    ask_frame: bool,
) -> Res<()> {
    let Some((w, h)) = out.size else { return Ok(()) };
    if out.pix.as_ref().is_none_or(|p| (p.width(), p.height()) != (w, h)) {
        out.pix = Pixmap::new(w, h);
        out.buffer = None;
    }
    let Some(pix) = out.pix.as_mut() else { return Ok(()) };
    let stride = w as i32 * 4;
    if out.buffer.is_none() {
        let (buffer, _) = pool.create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888)?;
        out.buffer = Some(buffer);
    }
    let Some(buffer) = out.buffer.as_mut() else { return Ok(()) };
    // Still with the compositor: this output skips a frame.
    let Some(canvas) = buffer.canvas(pool) else { return Ok(()) };
    renderer.render_into(pix, cfg, status, view, t);
    // tiny-skia is RGBA; ARGB8888 is B, G, R, A in memory.
    for (d, s) in canvas.chunks_exact_mut(4).zip(pix.data().chunks_exact(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = 255;
    }
    let surface = out.layer.wl_surface();
    surface.damage_buffer(0, 0, w as i32, h as i32);
    if ask_frame {
        surface.frame(qh, FrameCallbackData(surface.clone()));
    }
    buffer.attach_to(surface)?;
    out.layer.commit();
    Ok(())
}

impl CompositorHandler for State {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.shown = true;
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if !self.outs.iter().any(|o| o.output.as_ref() == Some(&output)) {
            self.add_surface(qh, Some(output));
        }
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.outs.retain(|o| o.output.as_ref() != Some(&output));
    }
}

impl LayerShellHandler for State {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.outs.retain(|o| &o.layer != layer);
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, configure: LayerSurfaceConfigure, _: u32) {
        let (w, h) = configure.new_size;
        if let Some(out) = self.outs.iter_mut().find(|o| &o.layer == layer) {
            out.size = (w > 0 && h > 0).then_some((w, h)).or(out.size).or(Some((1280, 720)));
        }
    }
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        match capability {
            Capability::Keyboard if self.keyboard.is_none() => self.keyboard = Some(seat.get_keyboard(qh, Keyboard)),
            Capability::Pointer if self.pointer.is_none() => self.pointer = self.seats.get_pointer(qh, &seat).ok(),
            Capability::Touch if self.touch.is_none() => self.touch = self.seats.get_touch(qh, &seat).ok(),
            _ => {}
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, capability: Capability) {
        match capability {
            Capability::Keyboard => {
                if let Some(k) = self.keyboard.take() {
                    k.release();
                }
                self.keys_down.clear();
            }
            Capability::Pointer => {
                if let Some(p) = self.pointer.take() {
                    p.release();
                }
            }
            Capability::Touch => {
                if let Some(t) = self.touch.take() {
                    t.release();
                }
            }
            _ => {}
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl Dispatch2<wl_keyboard::WlKeyboard, State> for Keyboard {
    fn event(&self, st: &mut State, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &Connection, _: &QueueHandle<State>) {
        match event {
            // Keys already down when the lock screen got the focus are not presses.
            wl_keyboard::Event::Enter { keys, .. } => {
                st.keys_down = keys.chunks_exact(4).map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]])).collect();
            }
            wl_keyboard::Event::Leave { .. } => st.keys_down.clear(),
            wl_keyboard::Event::Key { key, state, .. } => match state {
                WEnum::Value(wl_keyboard::KeyState::Pressed) => {
                    // A press only once until it is let go; Wayland sends no repeats anyway.
                    if st.keys_down.insert(key) {
                        // + 8: X's numbering, the same ids as the X11 lock screen.
                        st.inputs.push(Input::Press(key + 8));
                    }
                }
                _ => {
                    st.keys_down.remove(&key);
                }
            },
            _ => {}
        }
    }
}

impl PointerHandler for State {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for ev in events {
            let (x, y) = (ev.position.0 as i32, ev.position.1 as i32);
            let input = match ev.kind {
                PointerEventKind::Press { button: BTN_LEFT, .. } => {
                    self.left_held = true;
                    Input::PointerDown(x, y)
                }
                PointerEventKind::Release { button: BTN_LEFT, .. } => {
                    self.left_held = false;
                    Input::PointerUp
                }
                PointerEventKind::Motion { .. } if self.left_held => Input::PointerMove(x, y),
                PointerEventKind::Enter { .. } | PointerEventKind::Leave { .. } => continue,
                _ => Input::Activity,
            };
            self.inputs.push(input);
        }
    }
}

impl TouchHandler for State {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: wl_surface::WlSurface, id: i32, pos: (f64, f64)) {
        if self.finger.is_none() {
            self.finger = Some(id);
            self.inputs.push(Input::PointerDown(pos.0 as i32, pos.1 as i32));
        } else {
            self.inputs.push(Input::Activity);
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if self.finger == Some(id) {
            self.finger = None;
            self.inputs.push(Input::PointerUp);
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, pos: (f64, f64)) {
        if self.finger == Some(id) {
            self.inputs.push(Input::PointerMove(pos.0 as i32, pos.1 as i32));
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        // The compositor took the touch for itself: the drag is dropped, it does not unlock.
        if self.finger.take().is_some() {
            self.inputs.push(Input::PointerCancel);
        }
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(State);
smithay_client_toolkit::delegate_dispatch2!(State);
