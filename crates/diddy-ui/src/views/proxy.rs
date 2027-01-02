//! The "Proxy" dialog. Opened from the settings and from the sign-in, as a server that is blocked
//! cannot even be signed in to; `DiddyRoot` shows it above both.

use diddy_i18n::t;
use diddy_proxy::{Proxy, Wrong};
use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, Focusable as _, SharedString, Window, actions, div, px};

use crate::components::{Button, InputEvent, Modal, TextInput, v_flex};
use crate::native::FieldKind;
use crate::settings as prefs;
use crate::theme::{ActiveTheme as _, font_size, fs};

actions!(diddy, [OpenProxy]);

pub struct ProxyClosed {
    /// Another proxy is in use than before.
    pub changed: bool,
}

pub struct ProxyDialog {
    address: Entity<TextInput>,
    error: Option<SharedString>,
}

impl EventEmitter<ProxyClosed> for ProxyDialog {}

fn wrong_text(wrong: Wrong) -> &'static str {
    match wrong {
        Wrong::Address => {
            t!("This is not the address of a proxy. Enter it like socks5://127.0.0.1:1080.")
        }
        Wrong::Kind => t!("Diddy can use HTTP and SOCKS5 proxies."),
    }
}

/// What the settings say about the proxy at `address`, never with its password.
pub(super) fn proxy_note(address: &str) -> String {
    match Proxy::parse(address) {
        Ok(Some(proxy)) => t!("Diddy connects through {{proxy}}.", proxy = proxy),
        Ok(None) => t!(
            "Reach your server through an HTTP or SOCKS5 proxy, for example where it is blocked."
        )
        .into(),
        // Only from a file somebody edited.
        Err(wrong) => wrong_text(wrong).into(),
    }
}

impl ProxyDialog {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = prefs::get(cx).proxy.clone();
        let address = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Address)
                .placeholder("socks5://127.0.0.1:1080")
                .default_value(saved)
        });
        cx.subscribe(&address, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => this.save(cx),
            InputEvent::PressEscape => this.cancel(cx),
            InputEvent::Change => {
                this.error = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        address.focus_handle(cx).focus(window, cx);
        Self {
            address,
            error: None,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let typed = self.address.read(cx).value().trim().to_owned();
        if let Err(wrong) = Proxy::parse(&typed) {
            self.error = Some(wrong_text(wrong).into());
            cx.notify();
            return;
        }
        let changed = prefs::get(cx).proxy != typed;
        prefs::edit(cx, |settings| settings.proxy = typed);
        cx.emit(ProxyClosed { changed });
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(ProxyClosed { changed: false });
    }
}

impl Render for ProxyDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hint = |text: &'static str| {
            div()
                .text_size(fs(font_size::CAPTION))
                .text_color(cx.theme().muted_foreground)
                .child(text)
        };
        let modal = Modal::new("proxy", t!("Proxy"))
            .on_close(cx.listener(|this, _, _, cx| this.cancel(cx)))
            .child(div().text_size(fs(font_size::BODY)).child(t!(
                "Enter the address of an HTTP or SOCKS5 proxy. Leave it empty to connect without one."
            )))
            .child(self.address.clone())
            .error(self.error.clone())
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(hint(t!(
                        "With a name and password: socks5://name:password@host:port"
                    )))
                    .child(hint(t!(
                        "Calls and embedded videos do not go through the proxy. Connections that are already open change only when Diddy starts again."
                    ))),
            )
            .footer(
                Button::new("proxy-cancel", t!("Cancel"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
            .footer(
                Button::new("proxy-save", t!("Save"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            );
        div().absolute().top_0().left_0().size_full().child(modal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_name_the_proxy_without_its_password() {
        assert_eq!(
            proxy_note("socks5://me:s3cret@10.0.0.1"),
            "Diddy connects through socks5://10.0.0.1:1080."
        );
        assert!(proxy_note("").starts_with("Reach your server"));
        assert_eq!(proxy_note("ftp://a"), wrong_text(Wrong::Kind));
    }
}
