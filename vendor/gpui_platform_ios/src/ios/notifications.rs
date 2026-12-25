//! Diddy patch: GPUI's system notifications with `UNUserNotificationCenter`, which upstream leaves
//! out, and what only a phone has: a sound, the badge on the app's icon and the permission.

use super::platform::IosPlatformState;
use block2::{DynBlock, RcBlock};
use futures::channel::oneshot;
use gpui::{SystemNotification, SystemNotificationResponse};
use gpui_platform_apple::main_thread_marker;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{UIApplication, UIApplicationState};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings, UNNotificationSound, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::{Rc, Weak},
};

/// What the user lets the app do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationAccess {
    NotAsked,
    Allowed,
    Denied,
}

type OnResponse = Box<dyn FnMut(SystemNotificationResponse)>;

#[derive(Default)]
pub(super) struct Notifications {
    delegate: RefCell<Option<Retained<Delegate>>>,
    on_response: super::CallbackSlot<OnResponse>,
    /// What was tapped before the app listened: the tap may be what started it.
    unheard: RefCell<Vec<SystemNotificationResponse>>,
    /// The last response, which UIKit can report twice: to the delegate and with the scene.
    last: RefCell<Option<Retained<UNNotificationResponse>>>,
    delivering: Cell<bool>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUIIosNotificationDelegate"]
    #[ivars = Weak<IosPlatformState>]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            notification: &UNNotification,
            answer: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // Whoever looks at the app sees it there. Behind the control center or in the app
            // switcher it is in front as well, but nobody can.
            let looking = UIApplication::sharedApplication(self.mtm()).applicationState()
                == UIApplicationState::Active;
            let content = notification.request().content();
            let shown = UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List;
            answer.call((if !looking {
                shown | UNNotificationPresentationOptions::Sound
            } else if content.categoryIdentifier().to_string() == IN_FRONT {
                shown
            } else {
                UNNotificationPresentationOptions::empty()
            },));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            if let Some(platform) = self.ivars().upgrade() {
                responded(&platform, response);
            }
            done.call(());
        }
    }
);

/// Before UIKit runs: a tap that starts the app is only reported to a delegate it already has.
pub(super) fn install(platform: &Rc<IosPlatformState>, main_thread: MainThreadMarker) {
    let delegate = Delegate::alloc(main_thread).set_ivars(Rc::downgrade(platform));
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    center().setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The center only holds it weakly.
    platform.notifications.delegate.replace(Some(delegate));
}

fn center() -> Retained<UNUserNotificationCenter> {
    UNUserNotificationCenter::currentNotificationCenter()
}

pub(super) fn listen(platform: &Rc<IosPlatformState>, callback: OnResponse) {
    platform.notifications.on_response.set(callback);
    deliver_soon(platform);
}

/// A notification was tapped.
pub(super) fn responded(platform: &Rc<IosPlatformState>, response: &UNNotificationResponse) {
    let same = |other: &UNNotificationResponse| {
        let (this, other) = (response.notification(), other.notification());
        this.request().identifier() == other.request().identifier() && this.date() == other.date()
    };
    let state = &platform.notifications;
    if state.last.borrow().as_deref().is_some_and(same) {
        return;
    }
    state.last.replace(Some(objc2::Message::retain(response)));
    state.unheard.borrow_mut().push(SystemNotificationResponse {
        tag: response.notification().request().identifier().to_string().into(),
        action_id: None,
    });
    deliver_soon(platform);
}

/// Not from within UIKit's call or the app's own, which may still hold what the app touches.
fn deliver_soon(platform: &Rc<IosPlatformState>) {
    if platform.notifications.delivering.replace(true) {
        return;
    }
    let weak = Rc::downgrade(platform);
    platform
        .foreground_executor
        .spawn(async move {
            let Some(platform) = weak.upgrade() else {
                return;
            };
            let state = &platform.notifications;
            state.delivering.set(false);
            let responses = state.unheard.take();
            let mut left = responses.into_iter();
            let heard = state.on_response.with(|callback| {
                for response in left.by_ref() {
                    callback(response);
                }
            });
            if heard.is_none() {
                state.unheard.borrow_mut().extend(left);
            }
        })
        .detach();
}

/// What GPUI's `SystemNotification` leaves out.
#[derive(Clone, Copy, Debug, Default)]
pub struct NotificationStyle<'a> {
    /// iOS stacks those with the same one.
    pub thread: Option<&'a str>,
    /// A file in the app or in its `Library/Sounds`; silent without one.
    pub sound: Option<&'a str>,
    /// Also shown, without its sound, while the app is on the screen.
    pub in_front: bool,
}

/// Marks a notification that is also shown while the app is on the screen.
const IN_FRONT: &str = "in-front";

/// Shows `notification`, in place of the one with its tag.
pub fn show_notification(notification: &SystemNotification, style: NotificationStyle) {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&notification.title));
    content.setBody(&NSString::from_str(&notification.body));
    if style.in_front {
        content.setCategoryIdentifier(&NSString::from_str(IN_FRONT));
    }
    if let Some(thread) = style.thread {
        content.setThreadIdentifier(&NSString::from_str(thread));
    }
    if let Some(sound) = style.sound {
        let sound = UNNotificationSound::soundNamed(&NSString::from_str(sound));
        content.setSound(Some(&sound));
    }
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&notification.tag),
        &content,
        None,
    );
    let done = RcBlock::new(|error: *mut NSError| {
        // SAFETY: the center hands over an error or null.
        if let Some(error) = unsafe { error.as_ref() } {
            log::warn!("no notification: {}", error.localizedDescription());
        }
    });
    center().addNotificationRequest_withCompletionHandler(&request, Some(&done));
}

/// Takes the notification with `tag` back, shown or not yet.
pub fn dismiss_notification(tag: &str) {
    let tags = NSArray::from_retained_slice(&[NSString::from_str(tag)]);
    let center = center();
    center.removePendingNotificationRequestsWithIdentifiers(&tags);
    center.removeDeliveredNotificationsWithIdentifiers(&tags);
}

/// The number on the app's icon; none for 0.
pub fn set_badge(count: usize) {
    center().setBadgeCount_withCompletionHandler(count.min(isize::MAX as usize) as _, None);
}

/// What the user allows, asking them first if `ask` is set and they never were.
pub async fn notification_access(ask: bool) -> NotificationAccess {
    if ask {
        let (sender, receiver) = oneshot::channel();
        let sender = Cell::new(Some(sender));
        let asked = RcBlock::new(move |_: Bool, _: *mut NSError| {
            if let Some(sender) = sender.take() {
                sender.send(()).ok();
            }
        });
        center().requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert
                | UNAuthorizationOptions::Sound
                | UNAuthorizationOptions::Badge,
            &asked,
        );
        receiver.await.ok();
    }
    let (sender, receiver) = oneshot::channel();
    let sender = Cell::new(Some(sender));
    let told = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
        // SAFETY: the center hands over an object that lives as long as this call.
        let status = unsafe { settings.as_ref() }.authorizationStatus();
        if let Some(sender) = sender.take() {
            sender.send(access(status)).ok();
        }
    });
    center().getNotificationSettingsWithCompletionHandler(&told);
    receiver.await.unwrap_or(NotificationAccess::NotAsked)
}

fn access(status: UNAuthorizationStatus) -> NotificationAccess {
    match status {
        UNAuthorizationStatus::NotDetermined => NotificationAccess::NotAsked,
        UNAuthorizationStatus::Denied => NotificationAccess::Denied,
        _ => NotificationAccess::Allowed,
    }
}

/// Opens the page for this app's notifications in the system's settings.
pub fn open_notification_settings() {
    let Some(main_thread) = main_thread_marker() else {
        return;
    };
    // SAFETY: a constant of UIKit, there since iOS 16.
    let page = unsafe { objc2_ui_kit::UIApplicationOpenNotificationSettingsURLString };
    if let Some(url) = objc2_foundation::NSURL::URLWithString(page) {
        // SAFETY: no options.
        unsafe {
            UIApplication::sharedApplication(main_thread)
                .openURL_options_completionHandler(&url, &objc2_foundation::NSDictionary::new(), None);
        }
    }
}
