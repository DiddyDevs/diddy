//! Passes files on to other apps: the share sheet and the photo library of iOS.
#![allow(unsafe_code)]

use std::path::Path;

use block2::RcBlock;
use diddy_ui::native::{Handed, Refused, Sharing};
use gpui::{Bounds, Pixels};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{MainThreadMarker, MainThreadOnly, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSError, NSString, NSURL};
use objc2_ui_kit::{
    UIActivityType, UIActivityViewController, UIApplication, UIViewController, UIWindowScene,
};

// Its classes are looked up by name, so nothing else links it.
#[link(name = "Photos", kind = "framework")]
unsafe extern "C" {}

type Answer = async_channel::Sender<Result<(), Refused>>;

/// `PHAccessLevelAddOnly`: Diddy sees nothing of the library.
const ADD_ONLY: isize = 1;
/// `PHAuthorizationStatusAuthorized` and `PHAuthorizationStatusLimited`.
const ALLOWED: [isize; 2] = [3, 4];
/// `PHAssetResourceTypePhoto` and `PHAssetResourceTypeVideo`.
const PHOTO: isize = 1;
const VIDEO: isize = 2;

pub fn sharing() -> Sharing {
    Sharing {
        share,
        save_to_photos,
    }
}

fn answered(asked: async_channel::Receiver<Result<(), Refused>>) -> Handed {
    Box::pin(async move {
        // UIKit may let go of the block without a word when the app is shut down.
        let gone = || Err(Refused::Failed("no answer".into()));
        asked.recv().await.unwrap_or_else(|_| gone())
    })
}

fn share(file: &Path, from: Bounds<Pixels>) -> Handed {
    let (answer, asked) = async_channel::bounded(1);
    if let Err(error) = open_sheet(file, from, answer.clone()) {
        answer.try_send(Err(Refused::Failed(error))).ok();
    }
    answered(asked)
}

fn open_sheet(file: &Path, from: Bounds<Pixels>, answer: Answer) -> Result<(), String> {
    let main = MainThreadMarker::new().ok_or("not on the main thread")?;
    let top = top_view_controller(main).ok_or("no window to show the sheet in")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()));
    let item: &AnyObject = &url;
    let items = NSArray::from_slice(&[item]);
    // SAFETY: made on the main thread from a file's URL, which is something to share.
    let sheet = unsafe {
        UIActivityViewController::initWithActivityItems_applicationActivities(
            UIActivityViewController::alloc(main),
            &items,
            None,
        )
    };
    let closed = RcBlock::new(
        move |activity: *mut UIActivityType, done: Bool, _: *mut NSArray, error: *mut NSError| {
            // Someone who changes their mind within an app is back on the sheet, which still
            // needs the file.
            if done.as_bool() || activity.is_null() {
                answer.try_send(result(error)).ok();
            }
        },
    );
    // SAFETY: a block of the type the property has; the sheet copies it.
    unsafe { sheet.setCompletionWithItemsHandler(RcBlock::as_ptr(&closed)) };
    // An iPad shows the sheet at the button and refuses to without one.
    if let Some(popover) = sheet.popoverPresentationController() {
        let size = CGSize::new(
            f32::from(from.size.width).into(),
            f32::from(from.size.height).into(),
        );
        let at = CGPoint::new(
            f32::from(from.origin.x).into(),
            f32::from(from.origin.y).into(),
        );
        popover.setSourceView(top.view().as_deref());
        popover.setSourceRect(CGRect::new(at, size));
    }
    top.presentViewController_animated_completion(&sheet, true, None);
    Ok(())
}

fn top_view_controller(main: MainThreadMarker) -> Option<Retained<UIViewController>> {
    let mut top = UIApplication::sharedApplication(main)
        .connectedScenes()
        .into_iter()
        .filter_map(|scene| scene.downcast::<UIWindowScene>().ok())
        .find_map(|scene| scene.keyWindow())?
        .rootViewController()?;
    while let Some(over) = top.presentedViewController() {
        top = over;
    }
    Some(top)
}

fn save_to_photos(file: &Path, video: bool) -> Handed {
    let path = file.to_string_lossy().into_owned();
    Box::pin(async move {
        if !may_add().await {
            return Err(Refused::NotAllowed);
        }
        add(path, video).await
    })
}

/// Whether the user lets Diddy add photos. iOS asks them the first time.
async fn may_add() -> bool {
    let (answer, asked) = async_channel::bounded(1);
    let decided = RcBlock::new(move |status: isize| {
        answer.try_send(ALLOWED.contains(&status)).ok();
    });
    let Some(library) = AnyClass::get(c"PHPhotoLibrary") else {
        return false;
    };
    // SAFETY: a class method with these arguments since iOS 14, allowed on every thread. The
    // block is called on some queue and only holds a channel.
    unsafe {
        let () = msg_send![
            library,
            requestAuthorizationForAccessLevel: ADD_ONLY,
            handler: &*decided,
        ];
    }
    asked.recv().await.unwrap_or(false)
}

/// Adds the file as it is, so that a GIF still moves.
fn add(path: String, video: bool) -> Handed {
    let (answer, asked) = async_channel::bounded(1);
    let changes = RcBlock::new(move || {
        let Some(request) = AnyClass::get(c"PHAssetCreationRequest") else {
            return;
        };
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path));
        let kind = if video { VIDEO } else { PHOTO };
        // SAFETY: only allowed in here, with arguments of these types; no options are fine.
        unsafe {
            let request: Retained<AnyObject> = msg_send![request, creationRequestForAsset];
            let () = msg_send![
                &*request,
                addResourceWithType: kind,
                fileURL: &*url,
                options: None::<&AnyObject>,
            ];
        }
    });
    let done = RcBlock::new(move |added: Bool, error: *mut NSError| {
        let result = match result(error) {
            Ok(()) if !added.as_bool() => Err(Refused::Failed("not added".into())),
            result => result,
        };
        answer.try_send(result).ok();
    });
    if let Some(library) = AnyClass::get(c"PHPhotoLibrary") {
        // SAFETY: both blocks have the types the method takes. The library copies them, calls
        // each once on a queue of its own, and they hold a path and a channel.
        unsafe {
            let library: Retained<AnyObject> = msg_send![library, sharedPhotoLibrary];
            let () = msg_send![
                &*library,
                performChanges: &*changes,
                completionHandler: &*done,
            ];
        }
    }
    answered(asked)
}

fn result(error: *mut NSError) -> Result<(), Refused> {
    // SAFETY: the system hands over an error or null.
    match unsafe { error.as_ref() } {
        Some(error) => Err(Refused::Failed(error.localizedDescription().to_string())),
        None => Ok(()),
    }
}
