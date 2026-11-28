//! Calendar events in To-do, from a private iCal address (Google Calendar →
//! Settings → "Secret address in iCal format"; Outlook and iCloud publish the
//! same). No sign-in. Fetched on a worker thread every 15 minutes; recurring
//! events are expanded over the coming week.

use crate::store::{civil_from_days, days_from_civil};
use crate::sys;

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub start: i64,
    pub end: i64,
    pub title: String,
    pub all_day: bool,
    /// Video-meeting link found in the event (Meet, Zoom, Teams, Webex), for a Join button.
    pub join: Option<String>,
}

/// First video-meeting link in any text field of the event.
pub fn meeting_link(text: &str) -> Option<String> {
    const HOSTS: [&str; 6] = ["meet.google.com/", "zoom.us/j/", "zoom.us/my/", "teams.microsoft.com/l/meetup-join", "teams.live.com/meet", "webex.com/"];
    let mut rest = text;
    while let Some(i) = rest.find("https://") {
        // Stop at whitespace, quotes/brackets, and the backslash of iCal escapes like "\n".
        let url: String = rest[i..].chars().take_while(|c| !c.is_whitespace() && !"\"'<>()[]{},\\".contains(*c)).collect();
        let url = url.trim_end_matches(['.', ';', '\\']).to_string();
        if HOSTS.iter().any(|h| url[8..].split('/').next().is_some_and(|host| host.ends_with(h.split('/').next().unwrap_or(""))) && url.contains(h)) {
            return Some(url);
        }
        rest = &rest[i + 8..];
    }
    None
}

const DAY: i64 = 86_400_000;

/// Fetch and post `WM_APP_CAL` with `Option<Vec<Event>>` (None = couldn't load).
pub fn fetch(url: String) {
    std::thread::spawn(move || {
        sys::com_mta();
        let url = url.trim().replacen("webcal://", "https://", 1);
        let res = (|| -> Option<Vec<Event>> {
            use windows::core::HSTRING;
            let c = windows::Web::Http::HttpClient::new().ok()?;
            let uri = windows::Foundation::Uri::CreateUri(&HSTRING::from(url)).ok()?;
            let body = c.GetStringAsync(&uri).ok()?.join().ok()?.to_string();
            body.contains("BEGIN:VCALENDAR").then(|| parse(&body, crate::store::now_ms(), &civil_to_ms))
        })();
        sys::post(sys::WM_APP_CAL, res);
    });
}

/// Local wall-clock time → unix ms, DST-aware (Windows' own rules).
pub fn civil_to_ms(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
    let local = SYSTEMTIME { wYear: y as u16, wMonth: mo as u16, wDay: d as u16, wHour: h as u16, wMinute: mi as u16, wSecond: s as u16, ..Default::default() };
    let mut utc = SYSTEMTIME::default();
    let mut ft = FILETIME::default();
    unsafe {
        if TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).is_err() || SystemTimeToFileTime(&utc, &mut ft).is_err() {
            return utc_ms(y, mo, d, h, mi, s);
        }
    }
    (((ft.dwHighDateTime as i64) << 32 | ft.dwLowDateTime as i64) - 116_444_736_000_000_000) / 10_000
}

fn utc_ms(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    days_from_civil(y, mo, d) * DAY + ((h * 60 + mi) * 60 + s) * 1000
}

/// Civil fields of "20261127", "20261127T090000" or "20261127T090000Z": (y, mo, d, h, mi, s, utc).
fn civil(v: &str) -> Option<(i64, i64, i64, i64, i64, i64, bool)> {
    let n = |a: usize, b: usize| v.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (n(0, 4)?, n(4, 6)?, n(6, 8)?);
    if v.len() == 8 {
        return Some((y, mo, d, 0, 0, 0, false));
    }
    Some((y, mo, d, n(9, 11)?, n(11, 13)?, n(13, 15).unwrap_or(0), v.ends_with('Z')))
}

/// → (ms, all-day).
fn when(v: &str, date_only: bool, local: &dyn Fn(i64, i64, i64, i64, i64, i64) -> i64) -> Option<(i64, bool)> {
    let (y, mo, d, h, mi, s, utc) = civil(v)?;
    if date_only || v.len() == 8 {
        return Some((local(y, mo, d, 0, 0, 0), true));
    }
    Some((if utc { utc_ms(y, mo, d, h, mi, s) } else { local(y, mo, d, h, mi, s) }, false))
}

/// iCal text → events overlapping [now − 1 h, now + 7 days], sorted by start.
/// A TZID other than UTC is read as local time (the calendar's own zone is
/// almost always the user's; ponytail: map IANA zones if that ever bites).
pub fn parse(ics: &str, now: i64, local: &dyn Fn(i64, i64, i64, i64, i64, i64) -> i64) -> Vec<Event> {
    // Unfold continuation lines (RFC 5545 §3.1).
    let mut lines: Vec<String> = Vec::new();
    for raw in ics.lines() {
        if (raw.starts_with(' ') || raw.starts_with('\t')) && !lines.is_empty() {
            lines.last_mut().unwrap().push_str(&raw[1..]);
        } else {
            lines.push(raw.to_string());
        }
    }
    let (from, to) = (now - 3_600_000, now + 7 * DAY);
    let mut out = Vec::new();
    let mut ev: Option<Vec<(String, String, String)>> = None; // (name, params, value)
    for l in lines {
        match l.as_str() {
            "BEGIN:VEVENT" => ev = Some(Vec::new()),
            "END:VEVENT" => {
                if let Some(props) = ev.take() {
                    expand(&props, from, to, local, &mut out);
                }
            }
            _ => {
                if let (Some(props), Some((head, value))) = (ev.as_mut(), l.split_once(':')) {
                    let (name, params) = head.split_once(';').unwrap_or((head, ""));
                    props.push((name.to_ascii_uppercase(), params.to_ascii_uppercase(), value.to_string()));
                }
            }
        }
    }
    out.sort_by_key(|e: &Event| (e.start, e.title.clone()));
    out.dedup();
    out
}

fn expand(props: &[(String, String, String)], from: i64, to: i64, local: &dyn Fn(i64, i64, i64, i64, i64, i64) -> i64, out: &mut Vec<Event>) {
    let get = |n: &str| props.iter().find(|p| p.0 == n);
    if get("STATUS").is_some_and(|p| p.2.eq_ignore_ascii_case("CANCELLED")) || get("RECURRENCE-ID").is_some() {
        return;
    }
    let Some((_, sp, sv)) = get("DTSTART") else { return };
    let Some((start, all_day)) = when(sv, sp.contains("VALUE=DATE") && !sp.contains("DATE-TIME"), local) else { return };
    let end = match get("DTEND").and_then(|(_, p, v)| when(v, p.contains("VALUE=DATE") && !p.contains("DATE-TIME"), local)) {
        Some((e, _)) => e,
        None => start + if all_day { DAY } else { duration(get("DURATION").map(|p| p.2.as_str()).unwrap_or("")) },
    };
    let len = (end - start).max(0);
    let title = unescape(get("SUMMARY").map(|p| p.2.as_str()).unwrap_or("(No title)"));
    let join = ["URL", "LOCATION", "X-GOOGLE-CONFERENCE", "DESCRIPTION"].iter().find_map(|k| get(k).and_then(|p| meeting_link(&p.2.replace("\\n", " "))));
    let excluded: Vec<i64> = props.iter().filter(|p| p.0 == "EXDATE").flat_map(|p| p.2.split(',').filter_map(|v| when(v, all_day, local)).map(|w| w.0).collect::<Vec<_>>()).collect();
    let mut push = |s: i64| {
        if s < to && s + len.max(1) > from && !excluded.contains(&s) {
            out.push(Event { start: s, end: s + len, title: title.clone(), all_day, join: join.clone() });
        }
    };
    let Some((_, _, rule)) = get("RRULE") else {
        push(start);
        return;
    };
    let r = |k: &str| rule.split(';').find_map(|kv| kv.split_once('=').filter(|(a, _)| a.eq_ignore_ascii_case(k)).map(|(_, b)| b.to_ascii_uppercase()));
    let interval = r("INTERVAL").and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).max(1);
    let count = r("COUNT").and_then(|v| v.parse::<i64>().ok());
    let until = r("UNTIL").and_then(|v| when(&v, v.len() == 8, local)).map(|w| w.0 + if v_is_date(&r("UNTIL")) { DAY - 1 } else { 0 });
    // Keep the wall-clock time across DST: step in civil days, rebuild each instance
    // from DTSTART's own date and time of day.
    let Some((y0, m0, d0, h0, mi0, s0, utc)) = civil(sv) else { return };
    let day0 = days_from_civil(y0, m0, d0);
    let at = |day: i64| {
        let (y, m, d) = civil_from_days(day);
        match (all_day, utc) {
            (true, _) => local(y, m, d, 0, 0, 0),
            (false, true) => utc_ms(y, m, d, h0, mi0, s0),
            (false, false) => local(y, m, d, h0, mi0, s0),
        }
    };
    const DOW: [&str; 7] = ["TH", "FR", "SA", "SU", "MO", "TU", "WE"]; // days_from_civil(…)=0 is a Thursday
    let byday: Vec<usize> = r("BYDAY").map(|v| v.split(',').filter_map(|d| DOW.iter().position(|x| d.ends_with(x))).collect()).unwrap_or_default();
    let mut n = 0i64;
    let horizon = days_from_civil_ms(to) + 1;
    match r("FREQ").as_deref() {
        Some("DAILY") => {
            let mut day = day0;
            while day <= horizon {
                let s = at(day);
                if until.is_some_and(|u| s > u) || count.is_some_and(|c| n >= c) {
                    break;
                }
                push(s);
                n += 1;
                day += interval;
            }
        }
        Some("WEEKLY") => {
            let days: Vec<usize> = if byday.is_empty() { vec![day0.rem_euclid(7) as usize] } else { byday };
            let week0 = day0 - (day0 - 4).rem_euclid(7); // Monday of the first week
            let mut week = week0;
            'weeks: while week <= horizon {
                for off in 0..7 {
                    let day = week + off;
                    if day < day0 || !days.contains(&(day.rem_euclid(7) as usize)) {
                        continue;
                    }
                    let s = at(day);
                    if until.is_some_and(|u| s > u) || count.is_some_and(|c| n >= c) || day > horizon {
                        break 'weeks;
                    }
                    push(s);
                    n += 1;
                }
                week += 7 * interval;
            }
        }
        _ => push(start), // monthly/yearly: show the original occurrence only
    }
}

fn v_is_date(v: &Option<String>) -> bool {
    v.as_ref().is_some_and(|v| v.len() == 8)
}

fn days_from_civil_ms(ms: i64) -> i64 {
    let t = crate::store::local_at(ms);
    days_from_civil(t.year as i64, t.month as i64, t.day as i64)
}

/// "PT1H30M", "P1D" → ms (default one hour).
fn duration(v: &str) -> i64 {
    let mut total = 0;
    let mut num = 0i64;
    for c in v.chars() {
        match c {
            '0'..='9' => num = num * 10 + c as i64 - '0' as i64,
            'W' => (total, num) = (total + num * 7 * DAY, 0),
            'D' => (total, num) = (total + num * DAY, 0),
            'H' => (total, num) = (total + num * 3_600_000, 0),
            'M' => (total, num) = (total + num * 60_000, 0),
            'S' => (total, num) = (total + num * 1000, 0),
            _ => {}
        }
    }
    if total == 0 { 3_600_000 } else { total }
}

fn unescape(s: &str) -> String {
    s.replace("\\n", " ").replace("\\N", " ").replace("\\,", ",").replace("\\;", ";").replace("\\\\", "\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tests read local times as UTC so they don't depend on the machine's zone.
    fn as_utc(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
        utc_ms(y, mo, d, h, mi, s)
    }

    const NOW: i64 = 1_795_737_600_000; // 2026-11-27 00:00 UTC (a Friday)

    #[test]
    fn single_and_all_day_events() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART:20261127T090000Z\r\nDTEND:20261127T100000Z\r\nSUMMARY:Stand-up\\, team\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261128\r\nDTEND;VALUE=DATE:20261129\r\nSUMMARY:Long wee\r\n kend\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART:20261125T090000Z\r\nSUMMARY:Past\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nSTATUS:CANCELLED\r\nDTSTART:20261127T120000Z\r\nSUMMARY:Gone\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let e = parse(ics, NOW, &as_utc);
        assert_eq!(e.len(), 2, "{e:?}");
        assert_eq!(e[0].title, "Stand-up, team");
        assert_eq!(e[0].end - e[0].start, 3_600_000);
        assert_eq!((e[1].title.as_str(), e[1].all_day), ("Long weekend", true)); // folded line
    }

    #[test]
    fn weekly_and_daily_rules() {
        let ics = "BEGIN:VEVENT\nDTSTART;TZID=Europe/London:20261102T083000\nDURATION:PT30M\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR\nEXDATE;TZID=Europe/London:20261130T083000\nSUMMARY:Gym\nEND:VEVENT\nBEGIN:VEVENT\nDTSTART:20261126T200000\nRRULE:FREQ=DAILY;COUNT=3\nSUMMARY:Read\nEND:VEVENT\n";
        let e = parse(ics, NOW, &as_utc);
        let gym: Vec<i64> = e.iter().filter(|x| x.title == "Gym").map(|x| x.start).collect();
        // Fri 27, (Mon 30 excluded), Wed 2 Dec; Fri 4 Dec 08:30 is past the 7-day window
        assert_eq!(gym, vec![as_utc(2026, 11, 27, 8, 30, 0), as_utc(2026, 12, 2, 8, 30, 0)]);
        assert!(e.iter().filter(|x| x.title == "Gym").all(|x| x.end - x.start == 30 * 60_000));
        let read: Vec<i64> = e.iter().filter(|x| x.title == "Read").map(|x| x.start).collect();
        // COUNT=3 from the 26th: 26 (before the window), 27, 28
        assert_eq!(read, vec![as_utc(2026, 11, 27, 20, 0, 0), as_utc(2026, 11, 28, 20, 0, 0)]);
    }

    /// Live: Google's public holiday feed parses (network): `cargo test -- --ignored ics_live`.
    #[test]
    #[ignore]
    fn ics_live() {
        use windows::core::HSTRING;
        let url = "https://calendar.google.com/calendar/ical/en.usa%23holiday%40group.v.calendar.google.com/public/basic.ics";
        let c = windows::Web::Http::HttpClient::new().unwrap();
        let body = c.GetStringAsync(&windows::Foundation::Uri::CreateUri(&HSTRING::from(url)).unwrap()).unwrap().join().unwrap().to_string();
        assert!(body.contains("BEGIN:VEVENT"));
        // Look a whole year ahead by moving "now" back: every holiday in the feed should parse.
        let all = parse(&body, crate::store::now_ms() - 400 * DAY, &civil_to_ms);
        let year: Vec<_> = (0..60).flat_map(|w| parse(&body, crate::store::now_ms() + w * 7 * DAY, &civil_to_ms)).collect();
        assert!(!year.is_empty(), "no holidays parsed in the coming year");
        assert!(year.iter().all(|e| e.all_day && !e.title.is_empty()));
        let _ = all;
    }

    #[test]
    fn meeting_links_are_found() {
        assert_eq!(meeting_link("Join: https://meet.google.com/abc-defg-hij\\nor dial"), Some("https://meet.google.com/abc-defg-hij".into()));
        assert_eq!(meeting_link("<a href=\"https://us02web.zoom.us/j/8123?pwd=x\">Zoom</a>"), Some("https://us02web.zoom.us/j/8123?pwd=x".into()));
        assert_eq!(meeting_link("https://example.com/doc then https://teams.microsoft.com/l/meetup-join/19%3a"), Some("https://teams.microsoft.com/l/meetup-join/19%3a".into()));
        assert_eq!(meeting_link("https://evil.com/meet.google.com/x"), None, "the host must really be the meeting service");
        assert_eq!(meeting_link("no links here"), None);
        let ics = "BEGIN:VEVENT\nDTSTART:20261127T150000Z\nSUMMARY:Sync\nDESCRIPTION:Agenda\\nhttps://meet.google.com/aaa-bbbb-ccc\nEND:VEVENT\n";
        assert_eq!(parse(ics, NOW, &as_utc)[0].join.as_deref(), Some("https://meet.google.com/aaa-bbbb-ccc"));
    }

    #[test]
    fn durations() {
        assert_eq!(duration("PT1H30M"), 90 * 60_000);
        assert_eq!(duration("P1D"), DAY);
        assert_eq!(duration(""), 3_600_000);
    }
}
