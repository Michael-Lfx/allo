//! Request delivery through the installed desktop application's own identity.
use super::wake;
use std::sync::Weak;
use tauri::{AppHandle, Runtime};
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager,
    },
    core::{HSTRING, IInspectable},
};

// Never put a message, document, account or model output on the lock screen.
const REMINDER: &str = r#"<toast><visual><binding template="ToastGeneric"><text>Flowy</text><text>有一条新提醒，请打开主聊查看。</text></binding></visual></toast>"#;

pub(super) fn send<R: Runtime>(
    desktop: &Weak<AppHandle<R>>,
) -> Result<bool, String> {
    let Some(app) = desktop.upgrade() else {
        return Ok(false);
    };
    let id = HSTRING::from(&app.config().identifier);
    let Ok(port) = ToastNotificationManager::CreateToastNotifierWithId(&id)
    else {
        return Ok(false);
    };
    if !matches!(port.Setting(), Ok(NotificationSetting::Enabled)) {
        return Ok(false);
    }
    let prepare = || -> windows::core::Result<ToastNotification> {
        let document = XmlDocument::new()?;
        document.LoadXml(&HSTRING::from(REMINDER))?;
        let toast = ToastNotification::CreateToastNotification(&document)?;
        let desktop = desktop.clone();
        toast.Activated(
            &TypedEventHandler::<ToastNotification, IInspectable>::new(
                move |_, _| {
                    if let Some(app) = desktop.upgrade() {
                        let target = app.clone();
                        let _ = app.run_on_main_thread(move || wake(&target));
                    }
                    Ok(())
                },
            ),
        )?;
        Ok(toast)
    };
    let Ok(toast) = prepare() else {
        return Ok(false);
    };
    port.Show(&toast)
        .map(|()| true)
        .map_err(|_| "notification unconfirmed".into())
}
