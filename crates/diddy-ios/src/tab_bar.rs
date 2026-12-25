//! The system's own tab bar at the bottom of a phone. Since iOS 26 it floats and is of Liquid
//! Glass, with a drop of it that follows the finger from tab to tab; older systems get Diddy's bar.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use diddy_ui::native::{self, SystemTab, TabBar, TabPicture};
use gpui::{App, AsyncApp, Hsla, NativeView, Rgba, Window};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSAttributedStringKey, NSData, NSDictionary, NSString};
use objc2_ui_kit::{
    NSFontAttributeName, NSForegroundColorAttributeName, NSStringDrawing as _, UIBezierPath,
    UIColor, UIFont, UIFontWeightSemibold, UIGraphicsImageRenderer, UIGraphicsImageRendererContext,
    UIImage, UIImageRenderingMode, UITabBar, UITabBarDelegate, UITabBarItem,
    UITabBarItemPositioning, UIUserInterfaceStyle, UIView,
};

struct Shown {
    place: Retained<Place>,
    items: Vec<Retained<UITabBarItem>>,
    view: NativeView,
    /// What the bar shows now.
    drawn: Option<TabBar>,
    /// The bar does not keep it.
    _delegate: Retained<Delegate>,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
}

struct PlaceState {
    bar: Retained<UITabBar>,
    side: Cell<f64>,
    under: Cell<f64>,
}

define_class!(
    // SAFETY: `UIView` has no requirements for subclasses, and this one has no `Drop`.
    #[unsafe(super = UIView)]
    #[thread_kind = MainThreadOnly]
    #[name = "DiddyTabBarPlace"]
    #[ivars = PlaceState]
    /// Where Diddy wants the glass. The bar around it goes to the edges of the screen, as in every
    /// app, and puts its glass about there.
    struct Place;

    impl Place {
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // SAFETY: what every `UIView` does first.
            let () = unsafe { msg_send![super(self), layoutSubviews] };
            let PlaceState { bar, side, under } = self.ivars();
            let place = self.bounds().size;
            let width = place.width + 2. * side.get();
            let height = bar.sizeThatFits(CGSize::new(width, 0.)).height;
            let top = place.height + under.get() - height;
            bar.setFrame(CGRect::new(
                CGPoint::new(-side.get(), top),
                CGSize::new(width, height),
            ));
        }
    }
);

define_class!(
    // SAFETY: `NSObject` has no requirements for subclasses, and this one has no `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "DiddyTabBarDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UITabBarDelegate for Delegate {
        /// Only a finger does this, not `setSelectedItem`.
        #[unsafe(method(tabBar:didSelectItem:))]
        fn selected(&self, _bar: &UITabBar, item: &UITabBarItem) {
            let index = usize::try_from(item.tag()).unwrap_or_default();
            // iOS calls from its run loop, where the app is not busy.
            if let Some(app) = APP.with_borrow(Clone::clone) {
                app.update(|cx| native::choose_tab(index, cx));
            }
        }
    }
);

/// The bar, showing `wanted`.
pub fn show(wanted: &TabBar, window: &mut Window, cx: &mut App) -> Option<NativeView> {
    // As old as the bar of glass.
    AnyClass::get(c"UIGlassEffect")?;
    let main = MainThreadMarker::new()?;
    SHOWN.with_borrow_mut(|shown| {
        if shown.is_none() {
            APP.set(Some(cx.to_async()));
            *shown = Shown::new(main, wanted.tabs.len(), window, cx);
        }
        let shown = shown.as_mut()?;
        shown.update(wanted, main);
        Some(shown.view.clone())
    })
}

impl Shown {
    fn new(main: MainThreadMarker, tabs: usize, window: &mut Window, cx: &mut App) -> Option<Self> {
        let bar = UITabBar::new(main);
        let items: Vec<_> = (0..tabs)
            .map(|index| {
                let item = UITabBarItem::new(main);
                item.setTag(index as isize);
                item
            })
            .collect();
        bar.setItems(Some(&NSArray::from_retained_slice(&items)));
        bar.setItemPositioning(UITabBarItemPositioning::Fill);
        // SAFETY: the initializer of `NSObject`.
        let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(main), init] };
        bar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

        let place = Place::alloc(main).set_ivars(PlaceState {
            bar: bar.clone(),
            side: Cell::default(),
            under: Cell::default(),
        });
        // SAFETY: the designated initializer of `UIView`.
        let place: Retained<Place> =
            unsafe { msg_send![super(place), initWithFrame: CGRect::ZERO] };
        place.addSubview(&bar);
        // SAFETY: a new `UIView` without a superview, which nobody else moves.
        let view = unsafe { NativeView::new(NonNull::from(&*place).cast(), window, cx) };
        let view = view
            .inspect_err(|err| tracing::error!("no tab bar of the system: {err:#}"))
            .ok()?;
        Some(Self {
            place,
            items,
            view,
            drawn: None,
            _delegate: delegate,
        })
    }

    fn update(&mut self, wanted: &TabBar, main: MainThreadMarker) {
        let before = self.drawn.as_ref();
        if before == Some(wanted) {
            return;
        }
        let PlaceState { bar, side, under } = self.place.ivars();
        for (index, (item, tab)) in self.items.iter().zip(&wanted.tabs).enumerate() {
            if before.and_then(|before| before.tabs.get(index)) != Some(tab) {
                fill(item, tab, wanted, main);
            }
            item.setBadgeColor(Some(&color(wanted.badge)));
        }
        bar.setTintColor(Some(&color(wanted.tint)));
        self.place.setOverrideUserInterfaceStyle(if wanted.dark {
            UIUserInterfaceStyle::Dark
        } else {
            UIUserInterfaceStyle::Light
        });
        side.set(wanted.side.into());
        under.set(wanted.under.into());
        self.place.setNeedsLayout();
        if let Some(item) = self.items.get(wanted.selected)
            && bar.selectedItem().as_deref() != Some(&**item)
        {
            bar.setSelectedItem(Some(item));
        }
        self.drawn = Some(wanted.clone());
    }
}

fn fill(item: &UITabBarItem, tab: &SystemTab, bar: &TabBar, main: MainThreadMarker) {
    item.setImage(picture(&tab.picture, bar, main).as_deref());
    item.setSelectedImage(picture(&tab.selected, bar, main).as_deref());
    let badge = tab.badge.as_ref().map(|badge| NSString::from_str(badge));
    item.setBadgeValue(badge.as_deref());
    let label = NSString::from_str(&tab.label);
    // SAFETY: every `NSObject` takes a string or null for this in UIKit.
    let () = unsafe { msg_send![item, setAccessibilityLabel: &*label] };
}

fn picture(
    picture: &TabPicture,
    bar: &TabBar,
    main: MainThreadMarker,
) -> Option<Retained<UIImage>> {
    let read =
        |png: &[u8]| UIImage::imageWithData_scale(&NSData::with_bytes(png), bar.scale.into());
    let (image, mode) = match picture {
        TabPicture::Glyph(png) => (read(png)?, UIImageRenderingMode::AlwaysTemplate),
        TabPicture::Photo(png) => (read(png)?, UIImageRenderingMode::AlwaysOriginal),
        TabPicture::Letters {
            text,
            disc,
            color: ink,
        } => (
            letters(text, color(*disc), color(*ink), bar.picture.into(), main),
            UIImageRenderingMode::AlwaysOriginal,
        ),
    };
    Some(image.imageWithRenderingMode(mode))
}

/// As the avatars in the rest of Diddy.
fn letters(
    text: &str,
    disc: Retained<UIColor>,
    ink: Retained<UIColor>,
    side: f64,
    main: MainThreadMarker,
) -> Retained<UIImage> {
    let text = NSString::from_str(text);
    // SAFETY: constants of UIKit; the values have the classes that belong to the keys.
    let look: Retained<NSDictionary<NSAttributedStringKey, AnyObject>> = unsafe {
        let font = UIFont::systemFontOfSize_weight(side * 0.42, UIFontWeightSemibold);
        NSDictionary::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[font.as_ref() as &AnyObject, ink.as_ref()],
        )
    };
    let square = CGRect::new(CGPoint::ZERO, CGSize::new(side, side));
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        disc.setFill();
        UIBezierPath::bezierPathWithOvalInRect(square).fill();
        // SAFETY: the attributes above.
        unsafe {
            let size = text.sizeWithAttributes(Some(&look));
            let at = CGPoint::new((side - size.width) / 2., (side - size.height) / 2.);
            text.drawAtPoint_withAttributes(at, Some(&look));
        }
    });
    let _ = main;
    let renderer =
        UIGraphicsImageRenderer::initWithSize(UIGraphicsImageRenderer::alloc(), square.size);
    // SAFETY: the block takes the context the renderer hands it, and is only run before it returns.
    unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) }
}

fn color(color: Hsla) -> Retained<UIColor> {
    let Rgba { r, g, b, a } = color.to_rgb();
    UIColor::colorWithRed_green_blue_alpha(r.into(), g.into(), b.into(), a.into())
}
