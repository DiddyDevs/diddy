//! The connections of a call to its media servers, over livekit-client in the page
//! (`crates/diddy-browser/web/calls.js`), and this device's microphone, camera and screen, which
//! the page keeps as well.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use diddy_rtc::media::{Demand, StreamKind};
use diddy_rtc::port::{LinkEvent, LinkId, MediaKey, Token};
use serde_json::{Value, json};
use tracing::warn;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;

use crate::browser_rules::{Ask, Links, Own, Report};
use crate::rtc::call::Media;

#[wasm_bindgen]
extern "C" {
    /// `BrowserCall` in calls.js. What fails there fails with words for the log.
    #[derive(Clone)]
    pub type Page;

    #[wasm_bindgen(catch, js_name = diddyStartCall)]
    async fn start_call(
        config: JsValue,
        report: &Closure<dyn FnMut(String)>,
    ) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = diddyDevices)]
    async fn page_devices(kind: &str) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method)]
    fn connect(this: &Page, link: u32, url: &str, jwt: &str, encrypted: bool);
    #[wasm_bindgen(method)]
    fn disconnect(this: &Page, link: u32);
    #[wasm_bindgen(method, js_name = setKey)]
    fn set_key(this: &Page, identity: &str, index: u8, key: &[u8]);
    #[wasm_bindgen(method, js_name = useKey)]
    fn use_key(this: &Page, identity: &str, index: u8);
    #[wasm_bindgen(method)]
    fn receive(this: &Page, link: u32, track: &str, wanted: JsValue);

    /// Resolves once our streams go there, or fails.
    #[wasm_bindgen(method, catch, js_name = publishOn)]
    pub async fn publish_on(this: &Page, link: Option<u32>) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method)]
    pub fn configure(this: &Page, config: JsValue);
    #[wasm_bindgen(method, js_name = setLevels)]
    pub fn set_levels(this: &Page, levels: JsValue);
    #[wasm_bindgen(method)]
    pub fn input(this: &Page, id: Option<String>) -> js_sys::Promise;
    #[wasm_bindgen(method, catch)]
    pub async fn output(this: &Page, id: Option<String>) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, js_name = prepareCamera)]
    pub fn prepare_camera(this: &Page);
    #[wasm_bindgen(method, catch)]
    pub async fn camera(this: &Page, on: bool) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, catch, js_name = cameraDevice)]
    pub async fn camera_device(this: &Page, id: Option<String>) -> Result<JsValue, JsValue>;
    /// Without options it ends.
    #[wasm_bindgen(method, catch)]
    pub async fn share(this: &Page, options: JsValue) -> Result<JsValue, JsValue>;
    /// Resolves once the clip is over.
    #[wasm_bindgen(method, catch)]
    pub fn play(this: &Page, samples: &[f32], gain: f32) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(method, js_name = stopClip)]
    pub fn stop_clip(this: &Page);
    /// When the newest picture is from, and its size. Without identities our own.
    #[wasm_bindgen(method)]
    pub fn look(this: &Page, identities: Option<Vec<String>>, screen: bool) -> Option<Vec<f64>>;
    /// That picture in this size: a canvas, or a `Uint8Array` of RGBA.
    #[wasm_bindgen(method, catch)]
    pub fn frame(
        this: &Page,
        identities: Option<Vec<String>>,
        screen: bool,
        width: u32,
        height: u32,
    ) -> Result<Option<js_sys::Object>, JsValue>;
    #[wasm_bindgen(method)]
    pub async fn ping(this: &Page) -> JsValue;
    /// Lets go of everything. Safe to repeat.
    #[wasm_bindgen(method)]
    pub async fn stop(this: &Page);
    #[wasm_bindgen(method, js_name = stop)]
    fn stop_now(this: &Page) -> js_sys::Promise;
}

/// For the log.
pub fn words(error: &JsValue) -> String {
    let words = error.as_string();
    words.unwrap_or_else(|| "the page did not say why".to_owned())
}

/// As JavaScript has it. `undefined` for what is null.
pub fn object(value: &Value) -> JsValue {
    if value.is_null() {
        return JsValue::UNDEFINED;
    }
    js_sys::JSON::parse(&value.to_string()).unwrap_or(JsValue::UNDEFINED)
}

/// With their IDs and names.
pub async fn devices(kind: &str) -> Vec<(String, String)> {
    let devices = page_devices(kind).await.unwrap_or_else(|error| {
        warn!("cannot list devices: {}", words(&error));
        JsValue::UNDEFINED
    });
    serde_wasm_bindgen::from_value(devices).unwrap_or_default()
}

/// What our own devices do.
#[derive(Debug)]
pub enum OwnEvent {
    Changed(Own),
    CameraStopped,
}

/// The page's half of a call. Dropping it lets go of everything there.
pub struct BrowserLiveKit {
    inner: Rc<Inner>,
    /// The page calls it until it is told to stop.
    _report: Closure<dyn FnMut(String)>,
}

struct Inner {
    page: Page,
    links: RefCell<Links>,
    cannot_encrypt: Cell<bool>,
}

impl BrowserLiveKit {
    /// `config`: see `BrowserCall.configure`. Fails with words for the log.
    pub async fn start(
        config: &Value,
        events: async_channel::Sender<(LinkId, LinkEvent)>,
        own: async_channel::Sender<OwnEvent>,
    ) -> Result<Self, String> {
        // Only noted here: the page may report in the middle of something that we asked of it.
        let (reported, reports) = async_channel::unbounded::<String>();
        let report = Closure::new(move |json: String| {
            // Fails when nobody listens any more.
            let _ = reported.try_send(json);
        });
        let page = start_call(object(config), &report)
            .await
            .map_err(|error| words(&error))?;
        let inner = Rc::new(Inner {
            page: page.unchecked_into(),
            links: RefCell::default(),
            cannot_encrypt: Cell::new(false),
        });
        // Until the page cannot report any more.
        spawn_local({
            let inner = inner.clone();
            async move {
                while let Ok(json) = reports.recv().await {
                    match serde_json::from_str(&json) {
                        Ok(report) => inner.on_report(report, &events, &own),
                        Err(error) => warn!("the page reports nonsense: {error}"),
                    }
                }
            }
        });
        Ok(Self {
            inner,
            _report: report,
        })
    }

    pub fn page(&self) -> Page {
        self.inner.page.clone()
    }

    /// Whether a connection was given up because this browser cannot encrypt.
    pub fn cannot_encrypt(&self) -> bool {
        self.inner.cannot_encrypt.get()
    }
}

impl Inner {
    fn on_report(
        &self,
        report: Report,
        events: &async_channel::Sender<(LinkId, LinkEvent)>,
        own: &async_channel::Sender<OwnEvent>,
    ) {
        // These fail when nobody listens any more, who then does not need it.
        match report {
            Report::Own(changed) => drop(own.try_send(OwnEvent::Changed(changed))),
            Report::CameraStopped => drop(own.try_send(OwnEvent::CameraStopped)),
            Report::CannotEncrypt { why } => {
                warn!("this browser cannot encrypt calls: {why}");
                self.cannot_encrypt.set(true);
            }
            report => {
                let known = self.links.borrow_mut().report(report);
                let Some((link, news, asks)) = known else {
                    return;
                };
                for event in news {
                    let _ = events.try_send((link, event));
                }
                self.ask(asks);
            }
        }
    }

    fn ask(&self, asks: Vec<Ask>) {
        for Ask {
            link,
            track,
            quality,
        } in asks
        {
            let wanted = quality.map_or(
                Value::Null,
                |it| json!({"enabled": it.enabled, "size": it.size}),
            );
            self.page.receive(link.0, &track, object(&wanted));
        }
    }
}

impl Media for BrowserLiveKit {
    fn connect(&self, link: LinkId, token: Token, encrypted: bool) {
        self.inner.links.borrow_mut().open(link, encrypted);
        self.inner
            .page
            .connect(link.0, &token.url, &token.jwt, encrypted);
    }

    fn disconnect(&self, link: LinkId) {
        self.inner.links.borrow_mut().close(link);
        self.inner.page.disconnect(link.0);
    }

    fn set_key(&self, identity: &str, index: u8, key: &MediaKey) {
        self.inner.page.set_key(identity, index, &key.0);
    }

    fn use_key(&self, identity: &str, index: u8) {
        self.inner.page.use_key(identity, index);
    }

    fn set_demand(&self, identity: &str, kind: StreamKind, demand: Demand) {
        let asks = self
            .inner
            .links
            .borrow_mut()
            .set_demand(identity, kind, demand);
        self.inner.ask(asks);
    }
}

impl Drop for BrowserLiveKit {
    fn drop(&mut self) {
        // Nothing is reported from now on. The servers are told in the background, which cannot
        // fail.
        let _ = self.inner.page.stop_now();
    }
}
