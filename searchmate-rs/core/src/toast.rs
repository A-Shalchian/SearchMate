//! A notification that stays in the Windows notification list until it is clicked, also when Do Not Disturb is on.
//! Windows throws the older kind away then, and nobody sees it.

use std::sync::Mutex;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager};
use windows::core::{HSTRING, Result};

/// The installer gives this name to the start menu entry. Windows takes notifications only from names it finds there.
const APP: &str = "com.searchmate.app";
const TAG: &str = "update";

/// Windows forgets who to tell about a click when this is dropped.
static SHOWN: Mutex<Option<ToastNotification>> = Mutex::new(None);

/// With `quietly` it only goes into the list.
pub fn show(title: &str, text: &str, quietly: bool, clicked: impl Fn() + Send + 'static) -> Result<()> {
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP))?;
    // Before the first notification of an app Windows answers this with an error, and that is no reason to stop.
    if notifier.Setting().is_ok_and(|s| s != NotificationSetting::Enabled) {
        return Ok(());
    }
    let page = XmlDocument::new()?;
    page.LoadXml(&HSTRING::from(xml(title, text)))?;
    let toast = ToastNotification::CreateToastNotification(&page)?;
    toast.SetTag(&HSTRING::from(TAG))?;
    toast.SetSuppressPopup(quietly)?;
    toast.Activated(&TypedEventHandler::new(move |_, _| {
        clicked();
        Ok(())
    }))?;
    notifier.Show(&toast)?;
    *SHOWN.lock().unwrap() = Some(toast);
    Ok(())
}

pub fn clear() {
    let _ = ToastNotificationManager::History().and_then(|all| all.ClearWithId(&HSTRING::from(APP)));
}

fn xml(title: &str, text: &str) -> String {
    let plain = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        plain(title),
        plain(text)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_can_read_the_text() {
        crate::shell::init_thread();
        let page = XmlDocument::new().unwrap();
        page.LoadXml(&HSTRING::from(xml("a & b", "<c>"))).unwrap();
        assert_eq!(page.DocumentElement().unwrap().InnerText().unwrap(), "a & b<c>");
    }
}
