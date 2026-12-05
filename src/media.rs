//! Now playing from any player via Global System Media Transport Controls
//! (Spotify, Apple Music, browsers…). Pure event subscription — no polling.

use std::hash::{Hash, Hasher};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::System::Com::IStream;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;

use crate::sys::{self, Decoded, WM_APP_ART, WM_APP_MEDIA};

#[derive(Clone, Debug)]
pub struct Snap {
    pub title: String,
    pub artist: String,
    pub app: String,
    pub playing: bool,
    pub pos_ms: i64,
    pub dur_ms: i64,
    pub start_ticks: i64,
    pub at: Instant,
    pub can_seek: bool,
    pub key: u64,
    /// Every app with a media session: (id, name). The notch can switch between them.
    pub sessions: Vec<(String, String)>,
    /// This session's id.
    pub source: String,
}

impl Snap {
    pub fn position(&self) -> i64 {
        let p = self.pos_ms + if self.playing { self.at.elapsed().as_millis() as i64 } else { 0 };
        if self.dur_ms > 0 { p.clamp(0, self.dur_ms) } else { p.max(0) }
    }
}

struct State {
    mgr: Manager,
    session: Option<Session>,
    tokens: [i64; 3],
    art_key: u64,
    art_done: bool,
    /// A session the user picked; followed while it exists, else Windows' current one.
    picked: Option<String>,
}

static MEDIA: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> Option<std::sync::MutexGuard<'static, State>> {
    MEDIA.get().map(|m| m.lock().unwrap_or_else(|e| e.into_inner()))
}

pub fn start() {
    std::thread::spawn(|| {
        sys::com_mta();
        let Ok(mgr) = Manager::RequestAsync().and_then(|op| op.join()) else { return };
        let on_change = TypedEventHandler::new(|_, _| {
            rebind();
            Ok(())
        });
        let _ = mgr.CurrentSessionChanged(&on_change);
        let _ = mgr.SessionsChanged(&TypedEventHandler::new(|_, _| {
            rebind();
            Ok(())
        }));
        let _ = MEDIA.set(Mutex::new(State { mgr, session: None, tokens: [0; 3], art_key: 0, art_done: false, picked: None }));
        rebind();
    });
}

fn rebind() {
    {
        let Some(mut st) = state() else { return };
        let picked = st.picked.clone().and_then(|id| {
            let all = st.mgr.GetSessions().ok()?;
            (0..all.Size().ok()?).filter_map(|i| all.GetAt(i).ok()).find(|s| s.SourceAppUserModelId().is_ok_and(|a| a.to_string() == id))
        });
        if picked.is_none() {
            st.picked = None; // the picked app closed its session: follow Windows again
        }
        let cur = picked.or_else(|| st.mgr.GetCurrentSession().ok());
        if cur.is_some() && cur == st.session {
            drop(st);
            return refresh();
        }
        if let Some(old) = st.session.take() {
            let [a, b, c] = st.tokens;
            let _ = old.RemoveMediaPropertiesChanged(a);
            let _ = old.RemovePlaybackInfoChanged(b);
            let _ = old.RemoveTimelinePropertiesChanged(c);
        }
        if let Some(s) = &cur {
            st.tokens = [
                s.MediaPropertiesChanged(&TypedEventHandler::new(|_, _| {
                    refresh();
                    Ok(())
                }))
                .unwrap_or(0),
                s.PlaybackInfoChanged(&TypedEventHandler::new(|_, _| {
                    refresh();
                    Ok(())
                }))
                .unwrap_or(0),
                s.TimelinePropertiesChanged(&TypedEventHandler::new(|_, _| {
                    refresh();
                    Ok(())
                }))
                .unwrap_or(0),
            ];
        }
        st.session = cur;
        st.art_done = false;
    }
    refresh();
}

fn now_ticks() -> i64 {
    let ft = unsafe { GetSystemTimeAsFileTime() };
    ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
}

fn pretty_app(id: &str) -> String {
    let l = id.to_lowercase();
    for (needle, name) in [("spotify", "Spotify"), ("applemusic", "Apple Music"), ("msedge", "Edge"), ("chrome", "Chrome"), ("firefox", "Firefox"), ("zune", "Media Player"), ("vlc", "VLC"), ("brave", "Brave"), ("opera", "Opera"), ("tidal", "TIDAL"), ("deezer", "Deezer")] {
        if l.contains(needle) {
            return name.into();
        }
    }
    id.trim_end_matches(".exe").split(['!', '_']).next().unwrap_or(id).to_string()
}

fn read(s: &Session) -> Option<Snap> {
    let props = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = props.Title().map(|t| t.to_string()).unwrap_or_default();
    if title.is_empty() {
        return None;
    }
    let artist = props.Artist().map(|t| t.to_string()).unwrap_or_default();
    let album = props.AlbumTitle().map(|t| t.to_string()).unwrap_or_default();
    let info = s.GetPlaybackInfo().ok();
    let playing = info.as_ref().and_then(|i| i.PlaybackStatus().ok()) == Some(Status::Playing);
    let can_seek = info.and_then(|i| i.Controls().ok()).and_then(|c| c.IsPlaybackPositionEnabled().ok()).unwrap_or(false);
    let (mut pos_ms, mut dur_ms, mut start_ticks) = (0, 0, 0);
    if let Ok(tl) = s.GetTimelineProperties() {
        start_ticks = tl.StartTime().map(|t| t.Duration).unwrap_or(0);
        let end = tl.EndTime().map(|t| t.Duration).unwrap_or(0);
        let pos = tl.Position().map(|t| t.Duration).unwrap_or(0);
        dur_ms = (end - start_ticks).max(0) / 10_000;
        pos_ms = (pos - start_ticks).max(0) / 10_000;
        if playing {
            let upd = tl.LastUpdatedTime().map(|t| t.UniversalTime).unwrap_or(0);
            let d = (now_ticks() - upd) / 10_000;
            if upd > 0 && (0..3_600_000).contains(&d) {
                pos_ms += d;
            }
        }
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (&title, &artist, &album).hash(&mut hasher);
    let source = s.SourceAppUserModelId().map(|a| a.to_string()).unwrap_or_default();
    Some(Snap {
        sessions: sessions(),
        source,
        title,
        artist,
        app: s.SourceAppUserModelId().map(|a| pretty_app(&a.to_string())).unwrap_or_default(),
        playing,
        pos_ms,
        dur_ms,
        start_ticks,
        at: Instant::now(),
        can_seek: can_seek && dur_ms > 0,
        key: hasher.finish(),
    })
}

fn refresh() {
    let Some(session) = state().and_then(|st| st.session.clone()) else {
        sys::post(WM_APP_MEDIA, None::<Snap>);
        return;
    };
    let snap = read(&session);
    if let Some(sn) = &snap {
        let fetch = {
            let mut st = state();
            match st.as_deref_mut() {
                Some(st) if st.art_key != sn.key || !st.art_done => {
                    st.art_key = sn.key;
                    st.art_done = true;
                    true
                }
                _ => false,
            }
        };
        if fetch {
            let key = sn.key;
            std::thread::spawn(move || fetch_art(session, key));
        }
    }
    sys::post(WM_APP_MEDIA, snap);
}

/// Players often publish the new title before the new artwork; wait a beat,
/// then re-read so we don't show the previous track's cover.
fn fetch_art(s: Session, key: u64) {
    sys::com_mta();
    std::thread::sleep(Duration::from_millis(250));
    let decoded = (|| {
        let props = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
        let istream: IStream = unsafe { CreateStreamOverRandomAccessStream(&stream).ok()? };
        sys::decode_stream(&istream, 360)
    })();
    match decoded {
        Some((w, h, px)) => sys::post(WM_APP_ART, Decoded { key, w, h, px }),
        None => {
            if let Some(mut st) = state() {
                if st.art_key == key {
                    st.art_done = false; // retry on the next property change
                }
            }
            sys::post(WM_APP_ART, Decoded { key, w: 0, h: 0, px: Vec::new() });
        }
    }
}

/// Apps with a media session right now: (id, friendly name).
fn sessions() -> Vec<(String, String)> {
    let Some(st) = state() else { return Vec::new() };
    let Ok(all) = st.mgr.GetSessions() else { return Vec::new() };
    (0..all.Size().unwrap_or(0))
        .filter_map(|i| all.GetAt(i).ok())
        .filter_map(|s| s.SourceAppUserModelId().ok().map(|a| a.to_string()))
        .map(|id| (id.clone(), pretty_app(&id)))
        .collect()
}

/// Follow another app's session (the media page's source menu).
pub fn pick(id: String) {
    std::thread::spawn(move || {
        sys::com_mta();
        if let Some(mut st) = state() {
            st.picked = Some(id);
        }
        rebind();
    });
}

pub enum Cmd {
    Toggle,
    Next,
    Prev,
    Seek(i64, i64), // (ms, start_ticks)
}

pub fn command(c: Cmd) {
    let Some(s) = state().and_then(|st| st.session.clone()) else { return };
    // Fire-and-forget; the session's change events report the result.
    let _ = match c {
        Cmd::Toggle => s.TryTogglePlayPauseAsync().map(|_| ()),
        Cmd::Next => s.TrySkipNextAsync().map(|_| ()),
        Cmd::Prev => s.TrySkipPreviousAsync().map(|_| ()),
        Cmd::Seek(ms, start) => s.TryChangePlaybackPositionAsync(start + ms * 10_000).map(|_| ()),
    };
}
