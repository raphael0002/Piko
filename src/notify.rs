//! Windows toast notifications → Today page + "new message" pill.
//! Contents stay in memory only. Uses the live NotificationChanged event when
//! Windows grants it; otherwise the list refreshes whenever Today is opened.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification, UserNotificationChangedKind};
use windows::Win32::System::Com::IStream;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;

use crate::sys::{self, WM_APP_NOTES};

#[derive(Clone, Debug)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub title: String,
    pub body: String,
    pub at_ms: i64,
    pub icon: Option<(u32, u32, Vec<u8>)>,
    /// App identity, used to open the app when the notification is clicked.
    pub aumid: String,
}

/// Payload of WM_APP_NOTES: full recent list + the id that just arrived (for the pill).
pub struct Batch {
    pub notes: Vec<Note>,
    pub fresh: Option<u32>,
}

static LISTENER: OnceLock<UserNotificationListener> = OnceLock::new();
pub static LIVE: AtomicBool = AtomicBool::new(false);
/// Ids already seen; `None` until the first fetch (so startup never pops a pill).
static SEEN: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

/// Ids in `now` that were not in `seen`, newest first by time.
fn new_ids(seen: &Option<HashSet<u32>>, now: &[(u32, i64)]) -> Vec<u32> {
    let Some(seen) = seen else { return Vec::new() };
    let mut v: Vec<(u32, i64)> = now.iter().filter(|(id, _)| !seen.contains(id)).copied().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    v.into_iter().map(|x| x.0).collect()
}

fn to_unix_ms(universal: i64) -> i64 {
    universal / 10_000 - 11_644_473_600_000
}

fn now_universal() -> i64 {
    let ft = unsafe { GetSystemTimeAsFileTime() };
    ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
}

fn read(n: &UserNotification, with_icon: bool) -> Option<Note> {
    let binding = n.Notification().ok()?.Visual().ok()?.GetBinding(&KnownNotificationBindings::ToastGeneric().ok()?).ok()?;
    let texts: Vec<String> = binding.GetTextElements().ok()?.into_iter().filter_map(|t| t.Text().ok()).map(|t| t.to_string()).filter(|t| !t.trim().is_empty()).collect();
    let aumid = n.AppInfo().ok().and_then(|a| a.AppUserModelId().ok()).map(|s| s.to_string()).unwrap_or_default();
    let info = n.AppInfo().ok().and_then(|a| a.DisplayInfo().ok());
    let app = info.as_ref().and_then(|d| d.DisplayName().ok()).map(|s| s.to_string()).unwrap_or_default();
    let icon = if with_icon {
        info.and_then(|d| d.GetLogo(windows::Foundation::Size { Width: 64.0, Height: 64.0 }).ok()).and_then(|r| {
            let stream = r.OpenReadAsync().ok()?.join().ok()?;
            let is: IStream = unsafe { CreateStreamOverRandomAccessStream(&stream).ok()? };
            sys::decode_stream(&is, 64)
        })
    } else {
        None
    };
    Some(Note {
        id: n.Id().ok()?,
        app,
        title: texts.first().cloned().unwrap_or_default(),
        body: texts.get(1..).map(|t| t.join(" · ")).unwrap_or_default(),
        at_ms: to_unix_ms(n.CreationTime().map(|t| t.UniversalTime).unwrap_or_else(|_| now_universal())),
        icon,
        aumid,
    })
}

/// Open the app that sent a notification (same route as the Start menu).
pub fn open_app(aumid: &str) -> bool {
    if aumid.is_empty() || aumid.contains(['"', '\0']) {
        return false;
    }
    crate::sys::open_path(&format!("shell:AppsFolder\\{aumid}"));
    true
}

/// Fetch the list; a notification that wasn't there last time becomes the pill.
fn fetch(_hint: Option<u32>) {
    let Some(l) = LISTENER.get() else { return };
    let Ok(list) = l.GetNotificationsAsync(NotificationKinds::Toast).and_then(|op| op.join()) else { return };
    let mut notes: Vec<Note> = list.into_iter().filter_map(|n| read(&n, true)).collect();
    notes.sort_by_key(|n| std::cmp::Reverse(n.at_ms));
    let ids: Vec<(u32, i64)> = notes.iter().map(|n| (n.id, n.at_ms)).collect();
    // Hold the lock through the post so concurrent fetches arrive in order.
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = new_ids(&seen, &ids).first().copied();
    *seen = Some(ids.iter().map(|x| x.0).collect());
    notes.truncate(12);
    sys::post(WM_APP_NOTES, Batch { notes, fresh });
}

/// Unpackaged apps don't get NotificationChanged. Windows persists every toast
/// to wpndatabase.db, so sleep on a directory change notification for that
/// folder instead (no polling), coalescing bursts of writes.
fn watch_database() {
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Threading::WaitForSingleObject;
    let Some(base) = std::env::var_os("LOCALAPPDATA") else { return };
    let dir = std::path::PathBuf::from(base).join("Microsoft\\Windows\\Notifications");
    let dir = windows::core::HSTRING::from(dir.as_os_str());
    unsafe {
        let Ok(h) = FindFirstChangeNotificationW(&dir, false, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE) else { return };
        loop {
            if WaitForSingleObject(h, u32::MAX).0 != 0 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = FindNextChangeNotification(h); // re-arm before reading so nothing is missed
            fetch(None);
        }
    }
}

pub fn start() {
    std::thread::spawn(|| {
        sys::com_mta();
        let Ok(l) = UserNotificationListener::Current() else { return };
        let mut status = l.GetAccessStatus().unwrap_or(UserNotificationListenerAccessStatus::Denied);
        if status != UserNotificationListenerAccessStatus::Allowed {
            status = l.RequestAccessAsync().and_then(|op| op.join()).unwrap_or(status);
        }
        if status != UserNotificationListenerAccessStatus::Allowed {
            return;
        }
        let handler = TypedEventHandler::new(|_, args: windows_core::Ref<'_, windows::UI::Notifications::UserNotificationChangedEventArgs>| {
            if let Some(a) = args.as_ref() {
                let added = a.ChangeKind().map(|k| k == UserNotificationChangedKind::Added).unwrap_or(false);
                let id = a.UserNotificationId().ok();
                fetch(if added { id } else { None });
            }
            Ok(())
        });
        LIVE.store(l.NotificationChanged(&handler).is_ok(), Ordering::Relaxed);
        let _ = LISTENER.set(l);
        fetch(None);
        if !LIVE.load(Ordering::Relaxed) {
            watch_database();
        }
    });
}

/// Re-read the list (Today page opened while the live event is unavailable).
pub fn refresh() {
    if LISTENER.get().is_some() {
        std::thread::spawn(|| {
            sys::com_mta();
            fetch(None);
        });
    }
}

pub fn clear() {
    if let Some(l) = LISTENER.get() {
        let _ = l.ClearNotifications();
        refresh();
    }
}

/// "2m", "3h", "Tue"
pub fn ago(at_ms: i64, now_ms: i64) -> String {
    let s = ((now_ms - at_ms) / 1000).max(0);
    match s {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_unseen_ids_are_fresh() {
        use std::collections::HashSet;
        assert!(super::new_ids(&None, &[(1, 10)]).is_empty(), "first fetch never pops");
        let seen = Some(HashSet::from([1, 2]));
        assert_eq!(super::new_ids(&seen, &[(1, 10), (3, 30), (4, 40), (2, 20)]), vec![4, 3]);
        assert!(super::new_ids(&seen, &[(1, 10)]).is_empty(), "dismissals are not new");
    }

    #[test]
    fn ago_buckets() {
        assert_eq!(super::ago(0, 30_000), "now");
        assert_eq!(super::ago(0, 125_000), "2m");
        assert_eq!(super::ago(0, 7_300_000), "2h");
        assert_eq!(super::ago(0, 3 * 86_400_000), "3d");
    }
}
