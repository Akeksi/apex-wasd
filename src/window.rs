//! The window and its event loop. Redraws only when something on screen changes, and
//! not at all while minimized.

use crate::raster::{Raster, Target};
use egui::ViewportId;
use softbuffer::{Context, Surface};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents, EventLoop};
use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
use winit::window::{Icon, Window, WindowId};

pub trait Ui {
    /// Picks up new state; true if the window should be redrawn.
    fn poll(&mut self) -> bool;
    fn draw(&mut self, ctx: &egui::Context);
}

struct Open {
    window: Rc<Window>,
    surface: Surface<Rc<Window>, Rc<Window>>,
    input: egui_winit::State,
}

struct Runner<U> {
    ui: U,
    title: &'static str,
    size: LogicalSize<f64>,
    ctx: egui::Context,
    raster: Raster,
    open: Option<Open>,
    minimized: bool,
    focused: bool,
    /// When egui itself wants another frame (animations, tooltips).
    repaint_at: Option<Instant>,
    error: Option<String>,
}

pub fn run<U: Ui>(title: &'static str, size: [f64; 2], ctx: egui::Context, ui: U) -> Result<(), String> {
    let event_loop = EventLoop::new().map_err(|e| e.to_string())?;
    let mut runner = Runner {
        ui,
        title,
        size: LogicalSize::new(size[0], size[1]),
        ctx,
        raster: Raster::default(),
        open: None,
        minimized: false,
        focused: true,
        repaint_at: None,
        error: None,
    };
    event_loop.run_app(&mut runner).map_err(|e| e.to_string())?;
    runner.error.map_or(Ok(()), Err)
}

impl<U: Ui> Runner<U> {
    fn create(&self, el: &ActiveEventLoop) -> Result<Open, String> {
        let icon = Icon::from_resource(1, None).ok();
        let mut attrs = Window::default_attributes()
            .with_title(self.title)
            .with_window_icon(icon.clone())
            .with_taskbar_icon(icon)
            .with_drag_and_drop(false)
            .with_inner_size(self.size)
            .with_min_inner_size(LogicalSize::new(380.0, 300.0));
        if let Some(m) = el.primary_monitor() {
            let (screen, size) = (m.size(), self.size.to_physical::<u32>(m.scale_factor()));
            attrs = attrs.with_position(PhysicalPosition::new(
                m.position().x + screen.width.saturating_sub(size.width) as i32 / 2,
                m.position().y + screen.height.saturating_sub(size.height + 80) as i32 / 2,
            ));
        }
        let window = Rc::new(el.create_window(attrs).map_err(|e| e.to_string())?);
        let context = Context::new(window.clone()).map_err(|e| e.to_string())?;
        let surface = Surface::new(&context, window.clone()).map_err(|e| e.to_string())?;
        let scale = window.scale_factor() as f32;
        let input = egui_winit::State::new(self.ctx.clone(), ViewportId::ROOT, &window, Some(scale), None, Some(1024));
        Ok(Open { window, surface, input })
    }

    fn redraw(&mut self) -> Result<(), String> {
        let Some(open) = &mut self.open else { return Ok(()) };
        let size = open.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };
        let input = open.input.take_egui_input(&open.window);
        let out = self.ctx.run(input, |ctx| self.ui.draw(ctx));
        open.input.handle_platform_output(&open.window, out.platform_output);
        let delay = out.viewport_output.get(&ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
        self.repaint_at = Instant::now().checked_add(delay);

        self.raster.update_textures(&out.textures_delta);
        let shapes = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        open.surface.resize(w, h).map_err(|e| e.to_string())?;
        let mut pixels = open.surface.buffer_mut().map_err(|e| e.to_string())?;
        let mut target = Target { pixels: &mut pixels, width: size.width as usize, height: size.height as usize };
        self.raster.paint(&mut target, &shapes, out.pixels_per_point);
        pixels.present().map_err(|e| e.to_string())
    }
}

impl<U: Ui> ApplicationHandler for Runner<U> {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.open.is_some() {
            return;
        }
        // winit registers for raw keyboard input by default, and Windows then skips this
        // process's own keyboard hook while its window is in front.
        el.listen_device_events(DeviceEvents::Never);
        match self.create(el) {
            Ok(open) => {
                open.window.request_redraw();
                self.open = Some(open);
            }
            Err(e) => {
                self.error = Some(e);
                el.exit();
            }
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if !matches!(cause, StartCause::ResumeTimeReached { .. }) || self.minimized {
            return;
        }
        let due = self.repaint_at.is_some_and(|t| t <= Instant::now());
        if self.ui.poll() || due {
            if let Some(o) = &self.open {
                o.window.request_redraw();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match &event {
            WindowEvent::CloseRequested => return el.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.redraw() {
                    self.error = Some(e);
                    el.exit();
                }
                return;
            }
            WindowEvent::Resized(s) => self.minimized = s.width == 0 || s.height == 0,
            WindowEvent::Focused(f) => self.focused = *f,
            _ => {}
        }
        if let Some(o) = &mut self.open {
            if o.input.on_window_event(&o.window, &event).repaint && !self.minimized {
                o.window.request_redraw();
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        el.set_control_flow(if self.minimized {
            ControlFlow::Wait
        } else {
            let tick = Instant::now() + Duration::from_millis(if self.focused { 33 } else { 66 });
            ControlFlow::WaitUntil(self.repaint_at.map_or(tick, |t| t.min(tick)))
        });
    }
}
