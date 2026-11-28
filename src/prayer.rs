//! Offline prayer times (port of the PrayTimes.org astronomy) and moon phase.
//! Everything is computed locally from latitude/longitude and the UTC offset.

use std::f64::consts::PI;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize, Default)]
pub enum Method {
    #[default]
    Mwl,
    Isna,
    Egypt,
    Makkah,
    Karachi,
    Tehran,
    Kemenag,
    Singapore,
}

pub const METHODS: [Method; 8] = [Method::Mwl, Method::Isna, Method::Egypt, Method::Makkah, Method::Karachi, Method::Tehran, Method::Kemenag, Method::Singapore];

impl Method {
    pub fn label(self) -> &'static str {
        match self {
            Method::Mwl => "Muslim World League",
            Method::Isna => "ISNA (North America)",
            Method::Egypt => "Egyptian Authority",
            Method::Makkah => "Umm al-Qura, Makkah",
            Method::Karachi => "Karachi",
            Method::Tehran => "Tehran",
            Method::Kemenag => "Kemenag (Indonesia)",
            Method::Singapore => "MUIS (Singapore)",
        }
    }

    /// (fajr angle, isha: angle or minutes after maghrib, maghrib angle if not sunset)
    fn params(self) -> (f64, Isha, Option<f64>) {
        match self {
            Method::Mwl => (18.0, Isha::Angle(17.0), None),
            Method::Isna => (15.0, Isha::Angle(15.0), None),
            Method::Egypt => (19.5, Isha::Angle(17.5), None),
            Method::Makkah => (18.5, Isha::Minutes(90.0), None),
            Method::Karachi => (18.0, Isha::Angle(18.0), None),
            Method::Tehran => (17.7, Isha::Angle(14.0), Some(4.5)),
            Method::Kemenag => (20.0, Isha::Angle(18.0), None),
            Method::Singapore => (20.0, Isha::Angle(18.0), None),
        }
    }
}

enum Isha {
    Angle(f64),
    Minutes(f64),
}

pub const NAMES: [&str; 6] = ["Fajr", "Sunrise", "Dhuhr", "Asr", "Maghrib", "Isha"];

/// Six times as fractional local hours (None where the sun never reaches the
/// angle, e.g. Isha in a high-latitude summer).
#[derive(Debug, Clone, Copy)]
pub struct Times(pub [Option<f64>; 6]);

fn d2r(d: f64) -> f64 {
    d * PI / 180.0
}
fn r2d(r: f64) -> f64 {
    r * 180.0 / PI
}
fn fix(a: f64, b: f64) -> f64 {
    let a = a - b * (a / b).floor();
    if a < 0.0 { a + b } else { a }
}

fn julian(y: i32, m: u32, d: u32) -> f64 {
    let (mut y, mut m) = (y as f64, m as f64);
    if m <= 2.0 {
        y -= 1.0;
        m += 12.0;
    }
    let a = (y / 100.0).floor();
    let b = 2.0 - a + (a / 4.0).floor();
    (365.25 * (y + 4716.0)).floor() + (30.6001 * (m + 1.0)).floor() + d as f64 + b - 1524.5
}

/// (declination degrees, equation of time hours)
fn sun(jd: f64) -> (f64, f64) {
    let d = jd - 2451545.0;
    let g = fix(357.529 + 0.98560028 * d, 360.0);
    let q = fix(280.459 + 0.98564736 * d, 360.0);
    let l = fix(q + 1.915 * d2r(g).sin() + 0.020 * d2r(2.0 * g).sin(), 360.0);
    let e = 23.439 - 0.00000036 * d;
    let ra = r2d((d2r(e).cos() * d2r(l).sin()).atan2(d2r(l).cos())) / 15.0;
    let eqt = q / 15.0 - fix(ra, 24.0);
    let decl = r2d((d2r(e).sin() * d2r(l).sin()).asin());
    (decl, eqt)
}

#[allow(clippy::too_many_arguments)]
pub fn compute(year: i32, month: u32, day: u32, lat: f64, lng: f64, tz_hours: f64, method: Method, hanafi: bool) -> Times {
    let jd = julian(year, month, day) - lng / (15.0 * 24.0);
    let mid = |t: f64| fix(12.0 - sun(jd + t).1, 24.0);
    let angle_time = |angle: f64, t: f64, ccw: bool| -> Option<f64> {
        let decl = sun(jd + t).0;
        let c = (-d2r(angle).sin() - d2r(decl).sin() * d2r(lat).sin()) / (d2r(decl).cos() * d2r(lat).cos());
        if !(-1.0..=1.0).contains(&c) {
            return None;
        }
        let h = r2d(c.acos()) / 15.0;
        Some(mid(t) + if ccw { -h } else { h })
    };
    let asr = |factor: f64, t: f64| {
        let decl = sun(jd + t).0;
        let angle = -r2d((1.0 / (factor + d2r((lat - decl).abs()).tan())).atan());
        angle_time(angle, t, false)
    };
    let (fajr_a, isha_p, maghrib_a) = method.params();
    // Initial guesses (hours) as day fractions, as in PrayTimes.
    let t = [5.0, 6.0, 12.0, 13.0, 18.0, 18.0, 18.0].map(|h: f64| h / 24.0);
    let sunset = angle_time(0.833, t[4], false);
    let mut out = [
        angle_time(fajr_a, t[0], true),
        angle_time(0.833, t[1], true),
        Some(mid(t[2])),
        asr(if hanafi { 2.0 } else { 1.0 }, t[3]),
        match maghrib_a {
            Some(a) => angle_time(a, t[5], false),
            None => sunset,
        },
        match isha_p {
            Isha::Angle(a) => angle_time(a, t[6], false),
            Isha::Minutes(_) => None,
        },
    ];
    let adj = tz_hours - lng / 15.0;
    for v in out.iter_mut().flatten() {
        *v += adj;
    }
    if let (Isha::Minutes(m), Some(mg)) = (isha_p, out[4]) {
        out[5] = Some(mg + m / 60.0);
    }
    Times(out)
}

/// Moon phase for a unix-ms instant: (cycle fraction 0..1 where 0 = new,
/// 0.5 = full, illuminated fraction 0..1).
pub fn moon(ms: i64) -> (f64, f64) {
    let jd = ms as f64 / 86_400_000.0 + 2440587.5;
    let age = fix(jd - 2451550.1, 29.530588853) / 29.530588853;
    (age, (1.0 - (2.0 * PI * age).cos()) / 2.0)
}

pub fn moon_name(age: f64) -> &'static str {
    match (age * 8.0).round() as i32 % 8 {
        0 => "New moon",
        1 => "Waxing crescent",
        2 => "First quarter",
        3 => "Waxing gibbous",
        4 => "Full moon",
        5 => "Waning gibbous",
        6 => "Last quarter",
        _ => "Waning crescent",
    }
}

pub fn hm(h: f64) -> String {
    let m = (fix(h, 24.0) * 60.0).round() as i64 % 1440;
    format!("{:02}:{:02}", m / 60, m % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mins(h: Option<f64>) -> f64 {
        h.unwrap() * 60.0
    }

    #[test]
    fn london_solstice_matches_almanac() {
        // London, 2024-06-21, BST (+1). Almanac: sunrise 04:43, solar noon 13:02, sunset 21:21.
        let t = compute(2024, 6, 21, 51.5074, -0.1278, 1.0, Method::Mwl, false);
        assert!((mins(t.0[1]) - (4.0 * 60.0 + 43.0)).abs() <= 3.0, "sunrise {}", hm(t.0[1].unwrap()));
        assert!((mins(t.0[2]) - (13.0 * 60.0 + 2.0)).abs() <= 2.0, "noon {}", hm(t.0[2].unwrap()));
        assert!((mins(t.0[4]) - (21.0 * 60.0 + 21.0)).abs() <= 3.0, "sunset {}", hm(t.0[4].unwrap()));
        // MWL Isha (17°) does not occur at 51.5°N in midsummer.
        assert!(t.0[5].is_none());
    }

    #[test]
    fn jakarta_order_and_makkah_isha_offset() {
        let t = compute(2024, 1, 15, -6.2088, 106.8456, 7.0, Method::Kemenag, false);
        let v: Vec<f64> = t.0.iter().map(|x| x.expect("all times exist near the equator")).collect();
        assert!(v.windows(2).all(|w| w[0] < w[1]), "{:?}", v.iter().map(|h| hm(*h)).collect::<Vec<_>>());
        assert!((4.0..5.0).contains(&v[0]) && (11.5..12.5).contains(&v[2]) && (18.0..19.0).contains(&v[4]));
        let m = compute(2024, 1, 15, 21.4225, 39.8262, 3.0, Method::Makkah, false);
        assert!((mins(m.0[5]) - mins(m.0[4]) - 90.0).abs() < 0.01);
    }

    #[test]
    fn hanafi_asr_is_later() {
        let s = compute(2024, 3, 1, 24.86, 67.0, 5.0, Method::Karachi, false);
        let h = compute(2024, 3, 1, 24.86, 67.0, 5.0, Method::Karachi, true);
        assert!(h.0[3].unwrap() > s.0[3].unwrap() + 0.5);
    }

    #[test]
    fn moon_phases() {
        // 2024-01-11 11:57 UTC new moon; 2024-01-25 17:54 UTC full moon.
        let (age, lit) = moon(1704974220000);
        assert!(lit < 0.02 && !(0.03..0.97).contains(&age), "{age} {lit}");
        let (age, lit) = moon(1706205240000);
        assert!(lit > 0.98 && (age - 0.5).abs() < 0.03, "{age} {lit}");
        assert_eq!(moon_name(0.5), "Full moon");
    }
}
