//! Weather widget data from MET Norway's free forecast API (no key; the same
//! source Nusa uses). Fetched on a worker thread, at most every 30 minutes.

use crate::sys;

#[derive(Clone, Debug, PartialEq)]
pub struct Weather {
    pub temp: f32,
    /// High / low over the next 24 hours.
    pub hi: f32,
    pub lo: f32,
    /// MET symbol code, e.g. "partlycloudy_day".
    pub symbol: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sky {
    Clear,
    PartCloud,
    Cloud,
    Rain,
    Snow,
    Thunder,
    Fog,
}

/// Fetch for a location; posts `WM_APP_WEATHER` with `Option<Weather>`.
pub fn fetch(lat: f64, lng: f64) {
    std::thread::spawn(move || {
        sys::com_mta();
        sys::post(sys::WM_APP_WEATHER, get(lat, lng));
    });
}

fn get(lat: f64, lng: f64) -> Option<Weather> {
    use windows::core::HSTRING;
    // Two decimals (~1 km) is plenty for weather and keeps the request coarse.
    let url = format!("https://api.met.no/weatherapi/locationforecast/2.0/compact?lat={lat:.2}&lon={lng:.2}");
    let client = windows::Web::Http::HttpClient::new().ok()?;
    if let Ok(h) = client.DefaultRequestHeaders() {
        // MET asks every client to identify itself.
        let _ = h.UserAgent().and_then(|ua| ua.TryParseAdd(&HSTRING::from("Islet/0.1 (open-source notch for Windows)")));
    }
    let uri = windows::Foundation::Uri::CreateUri(&HSTRING::from(url)).ok()?;
    let body = client.GetStringAsync(&uri).ok()?.join().ok()?.to_string();
    parse(&body)
}

pub fn parse(json: &str) -> Option<Weather> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let ts = v["properties"]["timeseries"].as_array()?;
    let first = ts.first()?;
    let temp = first["data"]["instant"]["details"]["air_temperature"].as_f64()? as f32;
    let symbol = ["next_1_hours", "next_6_hours", "next_12_hours"]
        .iter()
        .find_map(|k| first["data"][k]["summary"]["symbol_code"].as_str())
        .unwrap_or("cloudy")
        .to_string();
    let temps: Vec<f32> = ts.iter().take(24).filter_map(|t| t["data"]["instant"]["details"]["air_temperature"].as_f64()).map(|t| t as f32).collect();
    let hi = temps.iter().copied().fold(temp, f32::max);
    let lo = temps.iter().copied().fold(temp, f32::min);
    Some(Weather { temp, hi, lo, symbol })
}

/// (condition, kind of sky, is night) for a MET symbol code.
pub fn describe(symbol: &str) -> (&'static str, Sky, bool) {
    let night = symbol.ends_with("_night") || symbol.ends_with("_polartwilight");
    let base = symbol.split('_').next().unwrap_or(symbol);
    let (label, sky) = match base {
        "clearsky" => (if night { "Clear" } else { "Sunny" }, Sky::Clear),
        "fair" => ("Mostly clear", Sky::PartCloud),
        "partlycloudy" => ("Partly cloudy", Sky::PartCloud),
        "cloudy" => ("Cloudy", Sky::Cloud),
        "fog" => ("Fog", Sky::Fog),
        b if b.contains("thunder") => ("Thunderstorms", Sky::Thunder),
        b if b.contains("snow") => ("Snow", Sky::Snow),
        b if b.contains("sleet") => ("Sleet", Sky::Snow),
        b if b.contains("lightrain") => ("Light rain", Sky::Rain),
        b if b.contains("heavyrain") => ("Heavy rain", Sky::Rain),
        b if b.contains("rain") => ("Rain", Sky::Rain),
        _ => ("Cloudy", Sky::Cloud),
    };
    (label, sky, night)
}

/// The soft light behind the card: the colour of that sky.
pub fn sky_color(sky: Sky, night: bool) -> [f32; 4] {
    let hex = |c: u32| [((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0, 1.0];
    match (sky, night) {
        (Sky::Clear, false) => hex(0x4FA8FF),
        (Sky::Clear, true) | (Sky::PartCloud, true) => hex(0x3A3F9E),
        (Sky::PartCloud, false) => hex(0x6FA6D9),
        (Sky::Cloud, _) => hex(0x8C97AA),
        (Sky::Rain, _) => hex(0x4C78A8),
        (Sky::Snow, _) => hex(0xCFE4FF),
        (Sky::Thunder, _) => hex(0x6E4BB8),
        (Sky::Fog, _) => hex(0xA3ABB3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_met_compact() {
        let j = r#"{"properties":{"timeseries":[
            {"time":"2026-11-27T10:00:00Z","data":{"instant":{"details":{"air_temperature":11.4}},"next_1_hours":{"summary":{"symbol_code":"partlycloudy_day"}}}},
            {"time":"2026-11-27T11:00:00Z","data":{"instant":{"details":{"air_temperature":13.0}}}},
            {"time":"2026-11-27T12:00:00Z","data":{"instant":{"details":{"air_temperature":8.5}},"next_6_hours":{"summary":{"symbol_code":"rain"}}}}
        ]}}"#;
        let w = parse(j).unwrap();
        assert_eq!(w, Weather { temp: 11.4, hi: 13.0, lo: 8.5, symbol: "partlycloudy_day".into() });
        assert_eq!(parse("{}"), None);
    }

    #[test]
    fn symbols_read_naturally() {
        assert_eq!(describe("clearsky_day"), ("Sunny", Sky::Clear, false));
        assert_eq!(describe("clearsky_night"), ("Clear", Sky::Clear, true));
        assert_eq!(describe("lightrainshowersandthunder_day").1, Sky::Thunder);
        assert_eq!(describe("heavysnow").1, Sky::Snow);
        assert_eq!(describe("lightrain").0, "Light rain");
    }

    /// Live MET request (network): `cargo test -- --ignored met_live`.
    #[test]
    #[ignore]
    fn met_live() {
        let w = get(51.5, -0.12).expect("MET answered");
        assert!(w.temp > -60.0 && w.temp < 60.0, "{w:?}");
    }
}
