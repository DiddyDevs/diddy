//! Diddy patch: choosing files and photos, and a place for files the user saves.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context as _, anyhow};
use block2::RcBlock;
use futures::channel::oneshot;
use gpui::{PathPromptOptions, Result};
use gpui_platform_apple::main_thread_marker;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::ProtocolObject;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, extern_class, extern_methods,
    msg_send,
};
use objc2_foundation::{NSArray, NSError, NSItemProvider, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_photos_ui::{
    PHPickerConfiguration, PHPickerConfigurationAssetRepresentationMode, PHPickerResult,
};
use objc2_ui_kit::{
    UIApplication, UIDocumentPickerDelegate, UIDocumentPickerViewController, UIResponder,
    UIViewController, UIWindowScene,
};
use objc2_uniform_type_identifiers::{UTType, UTTypeItem};

type Picked = Result<Option<Vec<PathBuf>>>;
type Answer = oneshot::Sender<Picked>;

/// How many photos can be chosen at once.
const PHOTOS: isize = 20;

thread_local! {
    /// The pickers know their delegate only weakly. Kept until the next one opens, as it must not
    /// go while the picker still calls it.
    static DELEGATE: RefCell<Option<Retained<Delegate>>> = const { RefCell::new(None) };
}

extern_class!(
    /// `objc2-photos-ui` has this class only for macOS.
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct PHPickerViewController;
);

impl PHPickerViewController {
    extern_methods!(
        #[unsafe(method(initWithConfiguration:))]
        #[unsafe(method_family = init)]
        unsafe fn init_with_configuration(
            this: Allocated<Self>,
            configuration: &PHPickerConfiguration,
        ) -> Retained<Self>;

        /// The picker keeps its delegate only weakly.
        #[unsafe(method(setDelegate:))]
        #[unsafe(method_family = none)]
        unsafe fn set_delegate(&self, delegate: Option<&Delegate>);
    );
}

struct Ivars {
    answer: Cell<Option<Answer>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUIFilePickerDelegate"]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UIDocumentPickerDelegate for Delegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn picked_documents(
            &self,
            _picker: &UIDocumentPickerViewController,
            urls: &NSArray<NSURL>,
        ) {
            let paths = urls.iter().filter_map(|url| path_of(&url)).collect();
            self.answer(Ok(Some(paths)));
        }

        #[unsafe(method(documentPickerWasCancelled:))]
        fn cancelled(&self, _picker: &UIDocumentPickerViewController) {
            self.answer(Ok(None));
        }
    }

    /// `PHPickerViewControllerDelegate`, whose only method this is.
    impl Delegate {
        #[unsafe(method(picker:didFinishPicking:))]
        fn picked_photos(
            &self,
            picker: &PHPickerViewController,
            results: &NSArray<PHPickerResult>,
        ) {
            picker.dismissViewControllerAnimated_completion(true, None);
            if let Some(answer) = self.ivars().answer.take() {
                export_photos(results, answer);
            }
        }
    }
);

impl Delegate {
    fn new(main_thread: MainThreadMarker, answer: Answer) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(Ivars {
            answer: Cell::new(Some(answer)),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn answer(&self, picked: Picked) {
        if let Some(answer) = self.ivars().answer.take() {
            answer.send(picked).ok();
        }
    }
}

fn path_of(url: &NSURL) -> Option<PathBuf> {
    url.path().map(|path| PathBuf::from(path.to_string()))
}

/// Shows `picker` over whatever is on the screen.
fn present(main_thread: MainThreadMarker, picker: &UIViewController) -> Result<()> {
    let mut top = UIApplication::sharedApplication(main_thread)
        .connectedScenes()
        .into_iter()
        .filter_map(|scene| scene.downcast::<UIWindowScene>().ok())
        .find_map(|scene| scene.keyWindow())
        .and_then(|window| window.rootViewController())
        .context("no window to show the dialog in")?;
    while let Some(over) = top.presentedViewController() {
        top = over;
    }
    top.presentViewController_animated_completion(picker, true, None);
    Ok(())
}

/// The system's dialog for files, which come as copies of the app's own.
pub(super) fn pick_files(options: &PathPromptOptions) -> oneshot::Receiver<Picked> {
    let (answer, picked) = oneshot::channel();
    if !options.files {
        answer
            .send(Err(anyhow!("Folders cannot be chosen on iOS")))
            .ok();
        return picked;
    }
    let main_thread = main_thread_marker().expect("UIKit requires the main thread");
    let types = NSArray::from_slice(&[unsafe { UTTypeItem } as &UTType]);
    let picker = UIDocumentPickerViewController::initForOpeningContentTypes_asCopy(
        UIDocumentPickerViewController::alloc(main_thread),
        &types,
        true,
    );
    picker.setAllowsMultipleSelection(options.multiple);
    let delegate = Delegate::new(main_thread, answer);
    picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    show(main_thread, &picker, delegate);
    picked
}

/// The system's dialog for photos and videos. It needs no permission: the app gets only what is
/// chosen, as JPEG and H.264 where the phone has another format.
pub fn pick_photos(several: bool) -> oneshot::Receiver<Picked> {
    let (answer, picked) = oneshot::channel();
    let main_thread = main_thread_marker().expect("UIKit requires the main thread");
    let picker = unsafe {
        let configuration = PHPickerConfiguration::new();
        configuration.setSelectionLimit(if several { PHOTOS } else { 1 });
        configuration.setPreferredAssetRepresentationMode(
            PHPickerConfigurationAssetRepresentationMode::Compatible,
        );
        PHPickerViewController::init_with_configuration(
            PHPickerViewController::alloc(main_thread),
            &configuration,
        )
    };
    let delegate = Delegate::new(main_thread, answer);
    unsafe { picker.set_delegate(Some(&delegate)) };
    show(main_thread, &picker, delegate);
    picked
}

fn show(main_thread: MainThreadMarker, picker: &UIViewController, delegate: Retained<Delegate>) {
    if let Err(error) = present(main_thread, picker) {
        delegate.answer(Err(error));
    }
    DELEGATE.set(Some(delegate));
}

/// Photos that are being copied out of the library.
struct Export {
    /// In the order they were chosen in; `None` for one that failed.
    paths: Vec<Option<PathBuf>>,
    left: usize,
    answer: Option<Answer>,
}

fn export_photos(results: &NSArray<PHPickerResult>, answer: Answer) {
    let providers: Vec<_> = results
        .iter()
        .map(|result| unsafe { result.itemProvider() })
        .collect();
    if providers.is_empty() {
        answer.send(Ok(None)).ok();
        return;
    }
    let export = Arc::new(Mutex::new(Export {
        paths: vec![None; providers.len()],
        left: providers.len(),
        answer: Some(answer),
    }));
    for (index, provider) in providers.iter().enumerate() {
        let export = export.clone();
        let done = RcBlock::new(move |url: *mut NSURL, _error: *mut NSError| {
            // The file is only there until this returns.
            let copied = NonNull::new(url)
                .and_then(|url| path_of(unsafe { url.as_ref() }))
                .and_then(|path| keep(&path).ok());
            let mut export = export.lock().unwrap_or_else(PoisonError::into_inner);
            export.paths[index] = copied;
            export.left -= 1;
            if export.left > 0 {
                return;
            }
            let paths: Vec<_> = export.paths.drain(..).flatten().collect();
            if let Some(answer) = export.answer.take() {
                let picked = if paths.is_empty() {
                    Err(anyhow!("The photos could not be read"))
                } else {
                    Ok(Some(paths))
                };
                answer.send(picked).ok();
            }
        });
        unsafe {
            provider.loadFileRepresentationForTypeIdentifier_completionHandler(
                &photo_type(provider),
                &done,
            )
        };
    }
}

fn photo_type(provider: &NSItemProvider) -> Retained<NSString> {
    let movie = NSString::from_str("public.movie");
    if provider.hasItemConformingToTypeIdentifier(&movie) {
        movie
    } else {
        NSString::from_str("public.image")
    }
}

/// Copies a file into a directory of its own, as several can have the same name.
fn keep(path: &Path) -> std::io::Result<PathBuf> {
    let name = path.file_name().unwrap_or_default();
    let directory = std::env::temp_dir()
        .join("picked")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&directory)?;
    let kept = directory.join(name);
    std::fs::copy(path, &kept)?;
    Ok(kept)
}

/// Where a file the user saves goes: the app's folder in the Files app. The system's own dialog
/// only takes files that exist already, while callers write theirs once they have a path.
pub(super) fn new_document(suggested_name: Option<&str>) -> Result<PathBuf> {
    let directory = std::env::home_dir()
        .context("no home directory")?
        .join("Documents");
    std::fs::create_dir_all(&directory)?;
    let name = Path::new(suggested_name.unwrap_or("Untitled"));
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let ending = name
        .extension()
        .map(|ending| format!(".{}", ending.to_string_lossy()))
        .unwrap_or_default();
    (1..1000)
        .map(|number| match number {
            1 => directory.join(format!("{stem}{ending}")),
            _ => directory.join(format!("{stem} {number}{ending}")),
        })
        .find(|path| !path.exists())
        .context("too many files of this name")
}
