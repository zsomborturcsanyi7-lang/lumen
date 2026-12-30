//! Apple-tier 60 FPS spring physics & quintic ease-out animation state.
//! Uses dynamic 1 ms Windows multimedia timer resolution strictly while animating
//! (0 idle power cost) and wall-clock delta integration so motion never slows under load.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::Instant;

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use super::hit::HoverTarget;

type FnTimePeriod = unsafe extern "system" fn(u32) -> u32;

struct WinMmTimer {
    begin_period: FnTimePeriod,
    end_period: FnTimePeriod,
}

static WINMM: OnceLock<Option<WinMmTimer>> = OnceLock::new();

fn winmm_api() -> Option<&'static WinMmTimer> {
    WINMM.get_or_init(|| unsafe {
        let name: Vec<u16> = "winmm.dll\0".encode_utf16().collect();
        let h = LoadLibraryW(name.as_ptr());
        if h.is_null() {
            return None;
        }
        let bp = GetProcAddress(h, b"timeBeginPeriod\0".as_ptr())?;
        let ep = GetProcAddress(h, b"timeEndPeriod\0".as_ptr())?;
        Some(WinMmTimer {
            begin_period: std::mem::transmute::<*const c_void, FnTimePeriod>(bp as *const c_void),
            end_period: std::mem::transmute::<*const c_void, FnTimePeriod>(ep as *const c_void),
        })
    })
    .as_ref()
}

pub fn set_timer_res_1ms(enable: bool) {
    if let Some(api) = winmm_api() {
        unsafe {
            if enable {
                let _ = (api.begin_period)(1);
            } else {
                let _ = (api.end_period)(1);
            }
        }
    }
}

/// Critically-damped spring integrator for natural macOS/iOS motion.
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub pos: f32,
    pub vel: f32,
    pub target: f32,
    pub initialized: bool,
}

impl Spring {
    pub const fn new(initial: f32) -> Self {
        Self {
            pos: initial,
            vel: 0.0,
            target: initial,
            initialized: false,
        }
    }

    pub fn snap(&mut self, value: f32) {
        self.pos = value;
        self.target = value;
        self.vel = 0.0;
        self.initialized = true;
    }

    pub fn set_target(&mut self, target: f32) {
        if !self.initialized {
            self.snap(target);
        } else {
            self.target = target;
        }
    }

    /// Steps spring physics with stable fixed sub-steps regardless of frame dt.
    pub fn step(&mut self, dt: f32, stiffness: f32, damping: f32) -> bool {
        if !self.initialized {
            return false;
        }
        let diff = self.target - self.pos;
        if diff.abs() < 0.12 && self.vel.abs() < 0.5 {
            if self.pos != self.target || self.vel != 0.0 {
                self.pos = self.target;
                self.vel = 0.0;
            }
            return false;
        }
        let sub = (dt / 0.010).ceil().clamp(1.0, 8.0) as usize;
        let h = dt / sub as f32;
        for _ in 0..sub {
            let accel = (self.target - self.pos) * stiffness - self.vel * damping;
            self.vel += accel * h;
            self.pos += self.vel * h;
        }
        true
    }
}

pub fn ease_out_quint(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u * u * u
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

pub struct AnimState {
    pub hover_raw: f32,
    pub hover_t: f32,
    pub prev_hover: HoverTarget,
    pub prev_hover_t: f32,
    pub popup_raw: f32,
    pub popup_t: f32,
    pub palette_raw: f32,
    pub palette_t: f32,
    pub shield_raw: f32,
    pub shield_t: f32,
    pub focus_t: f32,
    pub tab_pill_x: Spring,
    pub tab_pill_w: Spring,
    pub menu_row_y: Spring,
    pub onboard_slide: Spring,
    pub toast_t: f32,
    pub spinner_deg: f32,
    pub spinner_phase: f32,
    pub last_frame: Instant,
    pub high_fps: bool,
}

impl AnimState {
    pub fn new() -> Self {
        Self {
            hover_raw: 1.0,
            hover_t: 1.0,
            prev_hover: HoverTarget::None,
            prev_hover_t: 0.0,
            popup_raw: 1.0,
            popup_t: 1.0,
            palette_raw: 1.0,
            palette_t: 1.0,
            shield_raw: 1.0,
            shield_t: 1.0,
            focus_t: 0.0,
            tab_pill_x: Spring::new(0.0),
            tab_pill_w: Spring::new(0.0),
            menu_row_y: Spring::new(-1.0),
            onboard_slide: Spring::new(0.0),
            toast_t: 1.0,
            spinner_deg: 0.0,
            spinner_phase: 0.0,
            last_frame: Instant::now(),
            high_fps: false,
        }
    }

    pub fn on_hover_change(&mut self, old: HoverTarget, new_hover: &HoverTarget) {
        let resume = if new_hover == &self.prev_hover && !matches!(self.prev_hover, HoverTarget::None) {
            self.prev_hover_t.clamp(0.0, 0.95)
        } else {
            0.0
        };
        if !matches!(old, HoverTarget::None) {
            self.prev_hover = old;
            self.prev_hover_t = self.hover_t;
        } else {
            self.prev_hover = HoverTarget::None;
            self.prev_hover_t = 0.0;
        }
        self.hover_raw = resume;
        self.hover_t = ease_out_quint(resume);
    }

    pub fn on_popup_open(&mut self) {
        self.popup_raw = 0.0;
        self.popup_t = 0.0;
        self.menu_row_y.initialized = false;
        self.last_frame = Instant::now();
    }

    pub fn on_palette_open(&mut self) {
        self.palette_raw = 0.0;
        self.palette_t = 0.0;
        self.last_frame = Instant::now();
    }

    pub fn on_shield_open(&mut self) {
        self.shield_raw = 0.0;
        self.shield_t = 0.0;
        self.last_frame = Instant::now();
    }

    pub fn on_toast_push(&mut self) {
        self.toast_t = 0.0;
        self.last_frame = Instant::now();
    }

    /// Returns `true` only when a visible animation or loading spinner needs 60-120 FPS ticks.
    /// When `false`, the app should stay on a slow idle timer for ~0% idle CPU.
    pub fn is_busy(&self, loading: bool, any_popup: bool, url_focused: bool, toast_active: bool) -> bool {
        let focus_target = if url_focused { 1.0 } else { 0.0 };
        loading
            || self.hover_raw < 1.0
            || self.prev_hover_t > 0.0
            || (any_popup && self.popup_raw < 1.0)
            || self.palette_raw < 1.0
            || self.shield_raw < 1.0
            || (self.focus_t - focus_target).abs() > 0.01
            || (toast_active && self.toast_t < 1.0)
            || (self.tab_pill_x.initialized && (self.tab_pill_x.target - self.tab_pill_x.pos).abs() >= 0.12)
            || (self.tab_pill_w.initialized && (self.tab_pill_w.target - self.tab_pill_w.pos).abs() >= 0.12)
            || (self.menu_row_y.initialized && (self.menu_row_y.target - self.menu_row_y.pos).abs() >= 0.12)
            || (self.onboard_slide.initialized && (self.onboard_slide.target - self.onboard_slide.pos).abs() >= 0.12)
    }

    pub fn tick_overlays(&mut self, palette_open: bool, shield_open: bool, toast_active: bool, dt: f32) -> bool {
        let mut active = false;
        if palette_open && self.palette_raw < 1.0 {
            self.palette_raw = (self.palette_raw + dt / 0.12).min(1.0);
            self.palette_t = ease_out_quint(self.palette_raw);
            active = true;
        } else if !palette_open {
            self.palette_raw = 1.0;
            self.palette_t = 1.0;
        }
        if shield_open && self.shield_raw < 1.0 {
            self.shield_raw = (self.shield_raw + dt / 0.12).min(1.0);
            self.shield_t = ease_out_quint(self.shield_raw);
            active = true;
        } else if !shield_open {
            self.shield_raw = 1.0;
            self.shield_t = 1.0;
        }
        if toast_active && self.toast_t < 1.0 {
            self.toast_t = (self.toast_t + dt / 0.16).min(1.0);
            active = true;
        } else if !toast_active {
            self.toast_t = 1.0;
        }
        active
    }

    /// Advances all active springs/curves using exact wall-clock delta `dt`
    /// and returns `(still_dirty, dt_secs)`.
    pub fn tick(
        &mut self,
        loading: bool,
        any_popup: bool,
        url_focused: bool,
        hover_row_y: Option<f32>,
    ) -> (bool, f32) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.002, 0.10);
        self.last_frame = now;
        let mut active = false;

        if self.hover_raw < 1.0 {
            self.hover_raw = (self.hover_raw + dt / 0.095).min(1.0);
            self.hover_t = ease_out_quint(self.hover_raw);
            active = true;
        }
        if self.prev_hover_t > 0.0 {
            self.prev_hover_t = (self.prev_hover_t - dt / 0.085).max(0.0);
            if self.prev_hover_t == 0.0 {
                self.prev_hover = HoverTarget::None;
            }
            active = true;
        }

        if any_popup && self.popup_raw < 1.0 {
            self.popup_raw = (self.popup_raw + dt / 0.13).min(1.0);
            self.popup_t = ease_out_quint(self.popup_raw);
            active = true;
        } else if !any_popup {
            self.popup_raw = 1.0;
            self.popup_t = 1.0;
        }

        let focus_target = if url_focused { 1.0 } else { 0.0 };
        if (self.focus_t - focus_target).abs() > 0.01 {
            let dir = if url_focused { 1.0 } else { -1.0 };
            self.focus_t = (self.focus_t + dir * dt / 0.10).clamp(0.0, 1.0);
            active = true;
        } else {
            self.focus_t = focus_target;
        }

        if self.toast_t < 1.0 {
            self.toast_t = (self.toast_t + dt / 0.15).min(1.0);
            active = true;
        }

        if self.tab_pill_x.step(dt, 520.0, 42.0) {
            active = true;
        }
        if self.tab_pill_w.step(dt, 520.0, 42.0) {
            active = true;
        }

        if let Some(ry) = hover_row_y {
            self.menu_row_y.set_target(ry);
        }
        if self.menu_row_y.step(dt, 560.0, 44.0) {
            active = true;
        }

        if self.onboard_slide.step(dt, 480.0, 40.0) {
            active = true;
        }

        if loading {
            self.spinner_deg = (self.spinner_deg + dt * 420.0) % 360.0;
            self.spinner_phase = (self.spinner_phase + dt * 3.0) % (std::f32::consts::TAU);
            active = true;
        }
        (active, dt)
    }

    /// Smoothly glides `scroll_f` toward `scroll_target` with responsive Apple-style ease.
    pub fn step_scroll(scroll_target: i32, scroll_f: &mut f32, scroll: &mut i32, dt: f32) -> bool {
        let tgt = scroll_target as f32;
        let diff = tgt - *scroll_f;
        if diff.abs() < 0.45 {
            let changed = *scroll != scroll_target;
            *scroll_f = tgt;
            *scroll = scroll_target;
            return changed;
        }
        let alpha = 1.0 - (-dt * 24.0).exp();
        *scroll_f += diff * alpha;
        let rounded = scroll_f.round() as i32;
        *scroll = rounded;
        true
    }
}

impl Drop for AnimState {
    fn drop(&mut self) {
        if self.high_fps {
            set_timer_res_1ms(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges_without_overshoot_lock() {
        let mut s = Spring::new(0.0);
        s.snap(10.0);
        s.set_target(210.0);
        let mut steps = 0;
        while s.step(0.016, 520.0, 42.0) && steps < 300 {
            steps += 1;
        }
        assert!(steps > 3 && steps < 90);
        assert!((s.pos - 210.0).abs() < 0.2);
    }

    #[test]
    fn ease_curves_monotonic_bounds() {
        assert_eq!(ease_out_quint(0.0), 0.0);
        assert_eq!(ease_out_quint(1.0), 1.0);
        assert!(ease_out_quint(0.5) > 0.9);
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!(ease_out_cubic(0.5) > ease_out_cubic(0.25));
    }

    #[test]
    fn idle_anim_state_is_not_busy() {
        let mut a = AnimState::new();
        assert!(!a.is_busy(false, false, false, false));
        a.on_palette_open();
        assert!(a.is_busy(false, true, false, false));
        for _ in 0..30 {
            a.tick_overlays(true, false, false, 0.016);
        }
        assert!(!a.is_busy(false, true, false, false));
    }
}
