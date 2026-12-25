//! Diddy patch: views of UIKit in the middle of what GPUI draws (`gpui::NativeView`).
//!
//! On macOS GPUI has them beneath its layer and cuts holes into what it draws. A glass of UIKit
//! would have nothing to refract there. So this parts the scene at the native views (split.rs):
//! what is drawn before them goes to the window's layer, what is drawn after them to transparent
//! layers over it, and the views lie between. Those layers only exist while a view is shown.
//!
//! A finger reaches a view where GPUI says that nothing it drew covers the view there.

use super::split::Parts;
use gpui::{DevicePixels, NativeViewId, PlatformAtlas, ScaledPixels, Scene, Size};
use gpui_platform_apple::metal_renderer::{Context, MetalRenderer};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, ProtocolObject};
use objc2::{
    AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use objc2_ui_kit::{UIView, UIViewAutoresizing};
use std::any::Any;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

define_class!(
    // SAFETY: `CAMetalLayer` has no requirements for subclasses, and this one has no `Drop`.
    #[unsafe(super = CAMetalLayer)]
    #[name = "GPUILayerSwitch"]
    #[ivars = RefCell<Retained<CAMetalLayer>>]
    /// The layer the renderer knows, which is never on the screen. It hands out the drawables of
    /// the layer to draw to now, so that one renderer with one atlas serves both.
    struct LayerSwitch;

    impl LayerSwitch {
        #[unsafe(method_id(nextDrawable))]
        fn next_drawable(&self) -> Option<Retained<ProtocolObject<dyn CAMetalDrawable>>> {
            let layer = self.ivars().borrow().clone();
            layer.nextDrawable()
        }
    }
);

impl LayerSwitch {
    fn new(layer: Retained<CAMetalLayer>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(RefCell::new(layer));
        // SAFETY: the initializer of `CALayer`.
        unsafe { msg_send![super(this), init] }
    }

    /// Sets `layer` up as the renderer has set up this one.
    fn prepare(&self, layer: &CAMetalLayer, opaque: bool) {
        layer.setDevice(self.device().as_deref());
        layer.setPixelFormat(self.pixelFormat());
        layer.setFramebufferOnly(self.framebufferOnly());
        layer.setMaximumDrawableCount(self.maximumDrawableCount());
        layer.setNeedsDisplayOnBoundsChange(true);
        layer.setOpaque(opaque);
    }
}

define_class!(
    // SAFETY: `UIView` has no requirements for subclasses, and this one has no `Drop`.
    #[unsafe(super = UIView)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUIOverlayView"]
    struct OverlayView;

    impl OverlayView {
        #[unsafe(method(layerClass))]
        fn layer_class() -> &'static AnyClass {
            CAMetalLayer::class()
        }
    }
);

struct Overlay {
    view: Retained<OverlayView>,
    layer: Retained<CAMetalLayer>,
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.view.removeFromSuperview();
    }
}

struct Attached {
    id: NativeViewId,
    view: Retained<UIView>,
    /// The overlay right over it, counted from 1, or 0 before it was shown.
    under: usize,
}

struct Attachment {
    id: NativeViewId,
    views: Weak<RefCell<Vec<Attached>>>,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        let Some(views) = self.views.upgrade() else {
            return;
        };
        views.borrow_mut().retain(|attached| {
            if attached.id == self.id {
                attached.view.removeFromSuperview();
            }
            attached.id != self.id
        });
    }
}

/// Draws a window: its layer, and over it native views and overlays in turns.
pub(super) struct WindowRenderer {
    renderer: MetalRenderer,
    switch: Retained<LayerSwitch>,
    window_view: Retained<UIView>,
    window_layer: Retained<CAMetalLayer>,
    overlays: Vec<Overlay>,
    views: Rc<RefCell<Vec<Attached>>>,
    drawable_size: CGSize,
    parts: Parts,
}

impl WindowRenderer {
    pub(super) fn new(
        window_view: Retained<UIView>,
        window_layer: Retained<CAMetalLayer>,
    ) -> anyhow::Result<Self> {
        let switch = LayerSwitch::new(window_layer.clone());
        let renderer = MetalRenderer::from_layer(Context::default(), &switch, false)?;
        switch.prepare(&window_layer, true);
        Ok(Self {
            renderer,
            switch,
            window_view,
            window_layer,
            overlays: Vec::new(),
            views: Rc::default(),
            drawable_size: CGSize::ZERO,
            parts: Parts::default(),
        })
    }

    pub(super) fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.renderer.sprite_atlas().clone()
    }

    pub(super) fn update_drawable_size(&mut self, size: Size<DevicePixels>) {
        self.renderer.update_drawable_size(size);
        self.drawable_size = CGSize::new(size.width.0 as f64, size.height.0 as f64);
        self.window_layer.setDrawableSize(self.drawable_size);
        for Overlay { layer, .. } in &self.overlays {
            layer.setContentsScale(self.window_layer.contentsScale());
            layer.setDrawableSize(self.drawable_size);
        }
    }

    /// The native view that `part` belongs to.
    pub(super) fn owner_of(&self, part: &UIView) -> Option<NativeViewId> {
        let views = self.views.borrow();
        let owner = views.iter().find(|attached| part.isDescendantOfView(&attached.view));
        owner.map(|attached| attached.id)
    }

    /// Puts `view` into the window, hidden until a scene has it.
    pub(super) fn attach(&self, id: NativeViewId, view: Retained<UIView>) -> Box<dyn Any> {
        view.setHidden(true);
        // Beneath the overlays and what else is in the window, such as the fields of a sign-in.
        self.window_view.insertSubview_atIndex(&view, 0);
        self.views.borrow_mut().push(Attached { id, view, under: 0 });
        Box::new(Attachment {
            id,
            views: Rc::downgrade(&self.views),
        })
    }

    pub(super) fn draw(&mut self, scene: &Scene) {
        if scene.native_views.is_empty() {
            self.place_views(scene);
            if !self.overlays.is_empty() {
                self.overlays.clear();
                self.present_with_transaction(false);
            }
            self.renderer.draw(scene);
            return;
        }
        let mut parts = std::mem::take(&mut self.parts);
        let place = |view: usize| {
            let view = &scene.native_views[view];
            view.bounds.intersect(&view.content_mask.bounds)
        };
        parts.split(scene, scene.batches(), place);
        self.stack(scene, &parts);
        self.place_views(scene);

        for (index, part) in parts.scenes().iter().enumerate() {
            let Some(overlay) = index.checked_sub(1).map(|index| &self.overlays[index]) else {
                self.renderer.draw(part);
                continue;
            };
            self.switch.ivars().replace(overlay.layer.clone());
            // Clears to nothing instead of black.
            self.renderer.update_transparency(true);
            self.renderer.draw(part);
            self.renderer.update_transparency(false);
        }
        self.switch.ivars().replace(self.window_layer.clone());
        self.parts = parts;
    }

    /// Brings the overlays and the native views into the order of `parts`.
    fn stack(&mut self, scene: &Scene, parts: &Parts) {
        let wanted = parts.scenes().len() - 1;
        let mut moved = self.overlays.len() != wanted;
        self.overlays.truncate(wanted);
        while self.overlays.len() < wanted {
            self.overlays.push(self.new_overlay());
        }
        let mut views = self.views.borrow_mut();
        for (painted, under) in scene.native_views.iter().zip(parts.over_view()) {
            if let Some(attached) = views.iter_mut().find(|attached| attached.id == painted.id) {
                moved |= attached.under != *under;
                attached.under = *under;
            }
        }
        if !moved {
            return;
        }
        // The ones that are hidden stay at the bottom.
        let mut place = 0;
        let mut put = |view: &UIView| {
            self.window_view.insertSubview_atIndex(view, place);
            place += 1;
        };
        for level in 0..=wanted {
            for attached in views.iter().filter(|attached| attached.under == level) {
                put(&attached.view);
            }
            if let Some(overlay) = self.overlays.get(level.wrapping_sub(1)) {
                put(&overlay.view);
            }
        }
        for attached in views.iter_mut().filter(|attached| attached.under > wanted) {
            attached.under = 0;
            self.window_view.insertSubview_atIndex(&attached.view, 0);
        }
        drop(views);
        self.present_with_transaction(true);
    }

    fn place_views(&self, scene: &Scene) {
        let scale = self.window_layer.contentsScale();
        for Attached { id, view, .. } in self.views.borrow().iter() {
            let painted = scene.native_views.iter().find(|painted| painted.id == *id);
            if let Some(painted) = painted {
                let bounds = painted.bounds;
                let points = |length: ScaledPixels| f64::from(length.as_f32()) / scale;
                let frame = CGRect::new(
                    CGPoint::new(points(bounds.origin.x), points(bounds.origin.y)),
                    CGSize::new(points(bounds.size.width), points(bounds.size.height)),
                );
                if view.frame() != frame {
                    view.setFrame(frame);
                }
            }
            if view.isHidden() != painted.is_none() {
                view.setHidden(painted.is_none());
            }
        }
    }

    fn new_overlay(&self) -> Overlay {
        let main_thread = MainThreadMarker::from(&*self.window_view);
        let frame = self.window_view.bounds();
        // SAFETY: the designated initializer of `UIView`.
        let view: Retained<OverlayView> =
            unsafe { msg_send![OverlayView::alloc(main_thread), initWithFrame: frame] };
        view.setUserInteractionEnabled(false);
        view.setOpaque(false);
        view.setAutoresizingMask(
            UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
        );
        let layer = view
            .layer()
            .downcast::<CAMetalLayer>()
            .expect("the class of its layer is CAMetalLayer");
        self.switch.prepare(&layer, false);
        layer.setContentsScale(self.window_layer.contentsScale());
        layer.setDrawableSize(self.drawable_size);
        Overlay { view, layer }
    }

    /// While UIKit's views are between the layers, all of them have to change in the same frame,
    /// or the glass runs behind what is drawn on it.
    fn present_with_transaction(&mut self, on: bool) {
        self.renderer.set_presents_with_transaction(on);
        self.window_layer.setPresentsWithTransaction(on);
        for Overlay { layer, .. } in &self.overlays {
            layer.setPresentsWithTransaction(on);
        }
    }
}
