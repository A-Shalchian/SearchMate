use searchmate_core::menus;
use slint::platform::WindowEvent as Input;
use slint::winit_030::winit::event::{MouseScrollDelta, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Timer, TimerMode, Weak, Window};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const NOTCH: f32 = 100.0;
const FRAME: Duration = Duration::from_millis(8);
/// The time in which about two thirds of the way is done.
const PACE: f32 = 0.055;

/// Turns the steps of a mouse wheel into many small ones.
#[derive(Clone, Default)]
pub struct Wheel(Rc<State>);

#[derive(Default)]
struct State {
    mouse: Cell<(f32, f32)>,
    left: Cell<(f32, f32)>,
    last: Cell<Option<Instant>>,
    timer: RefCell<Timer>,
}

impl Wheel {
    /// Says whether the event was a wheel step that is taken care of here.
    pub fn takes<T: ComponentHandle + 'static>(&self, window: &Window, event: &WindowEvent, ui: &Weak<T>) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let scale = window.scale_factor();
                self.0.mouse.set((position.x as f32 / scale, position.y as f32 / scale));
                false
            }
            WindowEvent::MouseWheel { delta: MouseScrollDelta::LineDelta(x, y), .. } if menus::animations_on() => {
                let (left_x, left_y) = self.0.left.get();
                // Turning the wheel back stops at once instead of finishing the old way first.
                let add = |left: f32, step: f32| if left * step < 0.0 { step } else { left + step };
                self.0.left.set((add(left_x, x * NOTCH), add(left_y, y * NOTCH)));
                if self.0.last.get().is_none() {
                    self.0.last.set(Some(Instant::now()));
                    self.start(ui.clone());
                }
                true
            }
            _ => false,
        }
    }

    fn start<T: ComponentHandle + 'static>(&self, ui: Weak<T>) {
        let state = self.0.clone();
        self.0.timer.borrow().start(TimerMode::Repeated, FRAME, move || {
            let Some(ui) = ui.upgrade() else { return };
            let now = Instant::now();
            let passed = state.last.replace(Some(now)).map_or(FRAME, |last| now - last);
            let (left_x, left_y) = state.left.get();
            let (delta_x, delta_y) = (step(left_x, passed), step(left_y, passed));
            state.left.set((left_x - delta_x, left_y - delta_y));
            if state.left.get() == (0.0, 0.0) {
                state.last.set(None);
                state.timer.borrow().stop();
            }
            let (x, y) = state.mouse.get();
            ui.window().dispatch_event(Input::PointerScrolled { position: LogicalPosition::new(x, y), delta_x, delta_y });
        });
    }
}

fn step(left: f32, passed: Duration) -> f32 {
    if left.abs() < 0.6 { left } else { left * (1.0 - (-passed.as_secs_f32() / PACE).exp()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_steps_add_up_to_the_whole_way() {
        let (mut left, mut frames) = (-NOTCH, 0);
        while left != 0.0 {
            let now = step(left, FRAME);
            assert!(now < 0.0 && now >= left);
            left -= now;
            frames += 1;
        }
        assert!((20..60).contains(&frames), "{frames} frames");
    }
}
