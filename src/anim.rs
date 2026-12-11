//! Damped-spring animation. Frame-rate independent: integrates in fixed 1/480 s
//! sub-steps, so 60 Hz and 240 Hz displays produce the same curve.
//!
//! Motion profiles (Settings → Appearance): every spring passes through `profiled`,
//! so one setting re-times the whole UI. Snappy shortens and calms, Expressive lengthens
//! and adds bounce, Reduced (also chosen by Windows' "Animation effects" off) keeps short
//! motion but removes every bounce and elastic kick.

use std::sync::atomic::{AtomicU8, Ordering};

static PROFILE: AtomicU8 = AtomicU8::new(1);

/// 0 snappy, 1 balanced, 2 expressive, 3 reduced (critically damped, no kicks).
pub fn set_profile(p: u8) {
    PROFILE.store(p.min(3), Ordering::Relaxed);
}

/// (stiffness, damping) re-timed for the current profile. Inverts `spring()`:
/// duration = 2π/√k, bounce = 1 − c·duration/4π.
fn profiled(params: (f32, f32)) -> (f32, f32) {
    profiled_with(PROFILE.load(Ordering::Relaxed), params)
}

fn profiled_with(profile: u8, (k, c): (f32, f32)) -> (f32, f32) {
    let (dur_mul, bounce_mul) = match profile {
        0 => (0.82, 0.55),
        2 => (1.12, 1.45),
        3 => (0.85, 0.0),
        _ => return (k, c),
    };
    if k <= 0.0 {
        return (k, c);
    }
    let d = std::f32::consts::TAU / k.sqrt();
    let bounce = 1.0 - c * d / (2.0 * std::f32::consts::TAU);
    let b = if bounce > 0.0 { (bounce * bounce_mul).min(0.6) } else { bounce.max(0.0) * bounce_mul.min(1.0) };
    spring(d * dur_mul, b)
}

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub value: f32,
    pub target: f32,
    pub vel: f32,
    k: f32,
    c: f32,
    eps: f32,
}

/// SwiftUI `Spring(duration:bounce:)` → (stiffness, damping) at mass 1.
/// Apple's documented conversion: Spring(duration: 0.5, bounce: 0.3) =
/// stiffness 157.9, damping 17.6 (see test). `duration` is the *perceptual*
/// duration; bounce 0 = critically damped, >0 overshoots.
pub const fn spring(duration: f32, bounce: f32) -> (f32, f32) {
    let w = std::f32::consts::TAU / duration;
    (w * w, 2.0 * std::f32::consts::TAU * (1.0 - bounce) / duration)
}

// SwiftUI presets (WWDC23 "Animate with springs").
pub const SMOOTH: (f32, f32) = spring(0.5, 0.0);
pub const SNAPPY: (f32, f32) = spring(0.5, 0.15);
pub const BOUNCY: (f32, f32) = spring(0.5, 0.3);
/// `interactiveSpring` (response 0.15, dampingFraction 0.86): follows the finger/cursor.
pub const INTERACTIVE: (f32, f32) = spring(0.15, 0.14);

// Island choreography. Width is a touch quicker than height so the island
// stretches sideways first, like the iPhone's Dynamic Island.
// Matches macOS notch apps (boring.notch: open `.spring(response: 0.42, dampingFraction: 0.8)`,
// close critically damped): one soft overshoot on the way out, none on the way back.
// Notch tokens (Dynamic Notch design reference): duration in seconds, bounce.
/// `notch.expand`: idle → compact → expanded. Width runs a touch quicker so the island
/// stretches sideways first (its overshoot is what the height squash answers).
// Measured on the real app: these land within 1 DIP in ~0.3 s (was ~0.53 s).
pub const EXPAND_W: (f32, f32) = spring(0.27, 0.14);
pub const EXPAND: (f32, f32) = spring(0.30, 0.15);
/// `notch.collapse`: any shrink back, no overshoot.
pub const COLLAPSE: (f32, f32) = spring(0.24, 0.0);
/// `notch.alert`: an alert or a new live activity arrives (peeks, bubbles splitting off).
pub const ALERT: (f32, f32) = spring(0.36, 0.24);
/// `notch.hover`: hover grow / press feedback.
pub const HOVER: (f32, f32) = spring(0.24, 0.18);
pub const FADE: (f32, f32) = spring(0.26, 0.0);
pub const SLOW_FADE: (f32, f32) = spring(0.42, 0.0);
/// `content.in`: content follows the shell (scale 0.92 → 1, blur 8 → 0).
pub const REVEAL: (f32, f32) = spring(0.22, 0.0);
/// `content.out`: content leaves before the shell shrinks.
pub const CONTENT_OUT: (f32, f32) = spring(0.10, 0.0);
/// A bubble absorbed back into the notch: quick, no bounce, so it's gone before the shell grows.
pub const MERGE: (f32, f32) = spring(0.16, 0.0);
/// Volume/brightness bar: tracks the key repeat (~30 Hz) without lagging behind it.
pub const LEVEL: (f32, f32) = spring(0.12, 0.0);
pub const SCROLL: (f32, f32) = SMOOTH;
pub const POP: (f32, f32) = spring(0.36, 0.5);
pub const WOBBLE: (f32, f32) = spring(0.22, 0.75);

impl Spring {
    pub const fn new(v: f32, eps: f32) -> Self {
        Self { value: v, target: v, vel: 0.0, k: 400.0, c: 30.0, eps }
    }

    pub fn to(&mut self, target: f32, params: (f32, f32)) {
        let (k, c) = profiled(params);
        self.target = target;
        self.k = k;
        self.c = c;
    }

    pub fn snap(&mut self, v: f32) {
        self.value = v;
        self.target = v;
        self.vel = 0.0;
    }

    pub fn kick(&mut self, velocity: f32, params: (f32, f32)) {
        if PROFILE.load(Ordering::Relaxed) == 3 {
            return; // reduced motion: no elastic kicks
        }
        let (k, c) = profiled(params);
        self.vel += velocity;
        self.k = k;
        self.c = c;
    }

    pub fn settled(&self) -> bool {
        (self.value - self.target).abs() <= self.eps && self.vel.abs() <= self.eps * 20.0
    }

    /// Advance by `dt` seconds. Returns true while still moving.
    pub fn step(&mut self, dt: f32) -> bool {
        if self.settled() {
            self.value = self.target;
            self.vel = 0.0;
            return false;
        }
        // Clamp long stalls (window hidden, debugger) so we ease instead of teleporting.
        let mut t = dt.clamp(0.0, 0.05);
        while t > 0.0 {
            let h = t.min(1.0 / 480.0);
            let a = -self.k * (self.value - self.target) - self.c * self.vel;
            self.vel += a * h;
            self.value += self.vel * h;
            t -= h;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mut s: Spring, secs: f32) -> (Spring, f32) {
        let mut peak = s.value;
        let mut t = 0.0;
        while t < secs {
            s.step(1.0 / 144.0);
            peak = peak.max(s.value);
            t += 1.0 / 144.0;
        }
        (s, peak)
    }

    #[test]
    fn expand_overshoots_a_little_and_settles() {
        let mut s = Spring::new(0.0, 0.01);
        s.to(100.0, EXPAND);
        let (s, peak) = run(s, 1.5);
        // notch.expand (bounce 0.15): a small, visible overshoot (~0.6 %).
        assert!(peak > 100.2 && peak < 103.0, "peak {peak}");
        assert!(s.settled(), "{s:?}");
    }

    #[test]
    fn collapse_has_no_visible_bounce() {
        let mut s = Spring::new(0.0, 0.01);
        s.to(100.0, COLLAPSE);
        let (s, peak) = run(s, 1.0);
        assert!(peak < 100.5, "peak {peak}");
        assert!(s.settled());
    }

    #[test]
    fn level_bar_keeps_up_with_key_repeat() {
        // One brightness/volume step (10%) must be ~95% drawn in under 100 ms.
        let mut s = Spring::new(0.6, 0.001);
        s.to(0.7, LEVEL);
        let mut t = 0.0;
        while (s.value - 0.7).abs() > 0.005 {
            s.step(1.0 / 144.0);
            t += 1.0 / 144.0;
        }
        assert!(t < 0.1, "took {t}s");
    }

    #[test]
    fn matches_apple_documented_conversion() {
        let (k, c) = spring(0.5, 0.3);
        assert!((k - 157.9).abs() < 0.1, "{k}");
        assert!((c - 17.6).abs() < 0.1, "{c}");
    }

    #[test]
    fn profiles_retime_without_changing_balanced() {
        // Balanced is the identity; the inverse mapping round-trips Apple's conversion.
        assert_eq!(profiled_with(1, EXPAND), EXPAND);
        let (k, c) = profiled_with(0, EXPAND);
        let d = std::f32::consts::TAU / k.sqrt();
        assert!((d - 0.30 * 0.82).abs() < 0.01, "snappy is shorter: {d}");
        let b = 1.0 - c * d / (2.0 * std::f32::consts::TAU);
        assert!((b - 0.15 * 0.55).abs() < 0.01, "and calmer: {b}");
        // Critically damped springs never gain bounce.
        let (k, c) = profiled_with(2, COLLAPSE);
        let d = std::f32::consts::TAU / k.sqrt();
        assert!((1.0 - c * d / (2.0 * std::f32::consts::TAU)).abs() < 0.01);
    }

    #[test]
    fn reduced_profile_never_bounces() {
        for p in [EXPAND, ALERT, HOVER, POP, WOBBLE] {
            let (k, c) = profiled_with(3, p);
            let d = std::f32::consts::TAU / k.sqrt();
            let bounce = 1.0 - c * d / (2.0 * std::f32::consts::TAU);
            assert!(bounce.abs() < 0.01, "{p:?} still bounces: {bounce}");
        }
        // ...and still moves (no snapping): duration stays above zero.
        let (k, _) = profiled_with(3, EXPAND);
        assert!(k > 0.0 && k < 1e5);
    }

    #[test]
    fn tokens_are_snappy() {
        // Tuned shorter than the reference (0.50 / 0.40 / 0.55 s) for a desktop pointer, with the
        // same character: a little bounce opening and on alerts, none closing.
        let dur = |(k, _): (f32, f32)| std::f32::consts::TAU / k.sqrt();
        let bounce = |p: (f32, f32)| 1.0 - p.1 * dur(p) / (2.0 * std::f32::consts::TAU);
        assert!(dur(EXPAND) <= 0.41 && (0.1..0.2).contains(&bounce(EXPAND)));
        assert!(dur(COLLAPSE) <= 0.33 && bounce(COLLAPSE).abs() < 0.01);
        assert!(dur(ALERT) <= 0.46 && bounce(ALERT) > bounce(EXPAND));
        assert!(dur(MERGE) < dur(COLLAPSE));
    }

    #[test]
    fn retarget_keeps_velocity() {
        // Reversing mid-flight continues from the current position and speed: no jump.
        let mut s = Spring::new(0.0, 0.01);
        s.to(100.0, EXPAND);
        for _ in 0..12 {
            s.step(1.0 / 120.0);
        }
        let (pos, vel) = (s.value, s.vel);
        s.to(0.0, COLLAPSE);
        assert_eq!((s.value, s.vel), (pos, vel));
        s.step(1.0 / 120.0);
        assert!((s.value - pos).abs() < vel.abs() / 120.0 + 1.0, "continuous");
    }

    #[test]
    fn frame_rate_independent() {
        let mut a = Spring::new(0.0, 0.01);
        let mut b = a;
        a.to(50.0, EXPAND);
        b.to(50.0, EXPAND);
        for _ in 0..60 { a.step(1.0 / 60.0); }
        for _ in 0..240 { b.step(1.0 / 240.0); }
        assert!((a.value - b.value).abs() < 0.05);
    }
}
