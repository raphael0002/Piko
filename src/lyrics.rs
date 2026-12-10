//! Synced lyrics from LRCLIB (free, no key). The only network request Perch
//! makes; sends artist, title and duration only. Toggle: settings.lyrics.

use crate::sys::{self, WM_APP_LYRICS};

pub struct Lyrics {
    pub key: u64,
    pub lines: Vec<(i64, String)>,
}

impl Lyrics {
    /// Index of the line being sung at `ms`.
    pub fn active(&self, ms: i64) -> Option<usize> {
        match self.lines.partition_point(|(t, _)| *t <= ms) {
            0 => None,
            n => Some(n - 1),
        }
    }
}

/// Parse LRC text: "[mm:ss.xx] line", multiple stamps per line allowed.
pub fn parse_lrc(text: &str) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(body) = rest.strip_prefix('[') {
            let Some(end) = body.find(']') else { break };
            let tag = &body[..end];
            rest = &body[end + 1..];
            let Some((m, s)) = tag.split_once(':') else { continue };
            let (Ok(m), Ok(s)) = (m.trim().parse::<i64>(), s.trim().parse::<f64>()) else { continue };
            stamps.push(m * 60_000 + (s * 1000.0).round() as i64);
        }
        let line = rest.trim().to_string();
        for t in stamps {
            out.push((t, line.clone()));
        }
    }
    out.sort_by_key(|l| l.0);
    out
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Browsers report a page's channel as the "artist" (titles carry the real one).
pub fn from_browser(app: &str) -> bool {
    matches!(app, "Chrome" | "Edge" | "Firefox" | "Brave" | "Opera")
}

/// Strip video noise: "Song (Official Video)" → "Song". For browser sources the
/// "artist" is usually a channel, so "Artist - Song" titles are split.
pub fn clean(artist: &str, title: &str, browser: bool) -> (String, String) {
    let mut t = title.to_string();
    for (open, close) in [('(', ')'), ('[', ']')] {
        while let (Some(a), Some(b)) = (t.find(open), t.find(close)) {
            if b <= a {
                break;
            }
            let inner = t[a + 1..b].to_lowercase();
            if ["official", "video", "lyric", "audio", "visualizer", "mv", "hd", "4k", "remaster"].iter().any(|w| inner.contains(w)) {
                t.replace_range(a..=b, "");
            } else {
                break;
            }
        }
    }
    let t = t.trim().to_string();
    if let Some((a, s)) = t.split_once(" - ") {
        if browser || artist.is_empty() {
            return (a.trim().to_string(), s.trim().to_string());
        }
    }
    (artist.trim_end_matches(" - Topic").to_string(), t)
}

pub fn fetch(key: u64, artist: String, title: String, dur_ms: i64, browser: bool) {
    std::thread::spawn(move || {
        sys::com_mta();
        let (artist, title) = clean(&artist, &title, browser);
        let lines = search(&artist, &title, dur_ms).unwrap_or_default();
        sys::post(WM_APP_LYRICS, Lyrics { key, lines });
    });
}

fn search(artist: &str, title: &str, dur_ms: i64) -> Option<Vec<(i64, String)>> {
    use windows::core::HSTRING;
    let url = format!("https://lrclib.net/api/search?track_name={}&artist_name={}", enc(title), enc(artist));
    let client = windows::Web::Http::HttpClient::new().ok()?;
    if let Ok(h) = client.DefaultRequestHeaders() {
        let _ = h.UserAgent().and_then(|ua| ua.TryParseAdd(&HSTRING::from(format!("Perch/{} (Windows)", env!("CARGO_PKG_VERSION")))));
    }
    let uri = windows::Foundation::Uri::CreateUri(&HSTRING::from(url)).ok()?;
    let body = client.GetStringAsync(&uri).ok()?.join().ok()?.to_string();
    let items: Vec<serde_json::Value> = serde_json::from_str(&body).ok()?;
    let want = dur_ms as f64 / 1000.0;
    let best = items
        .iter()
        .filter(|v| v["syncedLyrics"].is_string())
        .min_by_key(|v| ((v["duration"].as_f64().unwrap_or(0.0) - want).abs() * 10.0) as i64)?;
    if want > 0.0 && (best["duration"].as_f64().unwrap_or(0.0) - want).abs() > 8.0 {
        return None; // likely a different recording; wrong timing is worse than none
    }
    let lines = parse_lrc(best["syncedLyrics"].as_str()?);
    (!lines.is_empty()).then_some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc() {
        let l = parse_lrc("[ar:x]\n[00:01.50] one\n[00:03.00][01:00.25]two\n[00:02.0]\n");
        assert_eq!(l, vec![(1500, "one".into()), (2000, "".into()), (3000, "two".into()), (60250, "two".into())]);
        let ly = Lyrics { key: 0, lines: l };
        assert_eq!(ly.active(0), None);
        assert_eq!(ly.active(1500), Some(0));
        assert_eq!(ly.active(2999), Some(1));
        assert_eq!(ly.active(99_999), Some(3));
    }

    /// Live LRCLIB lookup. Network: run with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn lrclib_live() {
        let lines = search("Rick Astley", "Never Gonna Give You Up", 213_000).expect("synced lyrics");
        assert!(lines.len() > 20, "{}", lines.len());
        assert!(lines.windows(2).all(|w| w[0].0 <= w[1].0));
    }

    #[test]
    fn cleaning() {
        assert_eq!(clean("Rick Astley", "Never Gonna Give You Up (Official Video)", true), ("Rick Astley".into(), "Never Gonna Give You Up".into()));
        assert_eq!(clean("SomeChannel", "Daft Punk - One More Time [Official Audio]", true), ("Daft Punk".into(), "One More Time".into()));
        assert_eq!(clean("Adele - Topic", "Hello", true), ("Adele".into(), "Hello".into()));
        assert_eq!(clean("Queen", "Bohemian Rhapsody - Remastered 2011", false), ("Queen".into(), "Bohemian Rhapsody - Remastered 2011".into()));
        assert_eq!(enc("a b&c"), "a%20b%26c");
    }
}
