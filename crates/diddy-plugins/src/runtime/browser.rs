//! The two shipped components are lowered by jco during image creation.
//! The browser cannot meter arbitrary Wasm on the application thread. Never
//! instantiate user-provided components here. All effects still pass through
//! HostState, including encrypted recipients, rate limits and view validation.
use super::*;
use crate::host::HostState;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, PoisonError};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch,js_name=diddyLoadPlugin)]
    fn load(id: &str) -> Result<u32, JsValue>;
    #[wasm_bindgen(catch,js_name=diddyPluginEvent)]
    fn dispatch(
        handle: u32,
        event: &str,
        host: &Closure<dyn Fn(String, String) -> String>,
    ) -> Result<Option<String>, JsValue>;
    #[wasm_bindgen(catch,js_name=diddyUnloadPlugin)]
    fn unload(handle: u32) -> Result<(), JsValue>;
}

pub struct Runtime;
pub struct LoadedPlugin {
    handle: u32,
    host: Arc<Mutex<HostState>>,
}

impl Runtime {
    pub fn with_cache(_: Limits, _: Option<&Path>) -> Result<Self> {
        Ok(Self)
    }
    pub fn load(&self, id: &[u8], config: HostConfig) -> Result<LoadedPlugin> {
        if id != config.plugin_id.as_bytes()
            || !matches!(config.plugin_id.as_str(), "games" | "watch-together")
        {
            anyhow::bail!("Only bundled components can run in this browser")
        }
        let handle =
            load(&config.plugin_id).map_err(|_| anyhow::anyhow!("Cannot start bundled plugin"))?;
        Ok(LoadedPlugin {
            handle,
            host: Arc::new(Mutex::new(HostState::new(config))),
        })
    }
}
fn args<T: serde::de::DeserializeOwned>(data: &str) -> Result<T, String> {
    serde_json::from_str(data).map_err(|_| "Invalid host arguments".into())
}
fn invoke(host: &mut HostState, name: &str, data: &str) -> Result<Value, String> {
    match name {
        "settings" => return Ok(json!(host.browser_settings())),
        "language" => return Ok(json!(host.language())),
        "displayName" => return Ok(json!(host.display_name(args(data)?)?)),
        "encryptedDevices" => return Ok(json!(host.encrypted_devices()?)),
        "sendCallMessage" | "sendEncryptedCallMessage" => {
            let (kind, content, to) = args(data)?;
            if name == "sendEncryptedCallMessage" {
                host.send_encrypted_call_message(kind, content, to)?
            } else {
                host.send_call_message(kind, content, to)?
            }
        }
        "setTicks" => host.set_ticks(args(data)?)?,
        "setPage" => host.set_page(args(data)?)?,
        "pagePost" => host.page_post(args(data)?)?,
        "setCallView" => host.set_call_view(args(data)?)?,
        "httpGet" => return Ok(json!(host.http_get(args(data)?)?)),
        _ => return Err("Unknown plugin import".into()),
    }
    Ok(Value::Null)
}
impl LoadedPlugin {
    // Neither bundled plugin receives chat messages or registers commands.
    pub fn commands(&self) -> &[CommandSpec] {
        &[]
    }
    pub fn on_message(&mut self, _: &MessageEvent) -> Result<Vec<Effect>, CallError> {
        Ok(vec![])
    }
    pub fn on_command(
        &mut self,
        _: &CommandInvocation,
    ) -> Result<(CommandReply, Vec<Effect>), CallError> {
        Ok((CommandReply::Failed("Unknown command".into()), vec![]))
    }
    pub fn on_event(
        &mut self,
        event: &PluginEvent,
    ) -> Result<(Result<(), String>, Vec<Effect>), CallError> {
        let host = self.host.clone();
        let callback = Closure::new(move |name: String, data: String| {
            let mut state = host.lock().unwrap_or_else(PoisonError::into_inner);
            json!(invoke(&mut state, &name, &data)).to_string()
        });
        let result = dispatch(self.handle, &json!(event).to_string(), &callback);
        let effects = self
            .host
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .finish_call();
        let error = result.map_err(|_| CallError::Trapped("Bundled plugin stopped".into()))?;
        Ok((error.map_or(Ok(()), Err), effects))
    }
}
impl Drop for LoadedPlugin {
    fn drop(&mut self) {
        let _ = unload(self.handle);
    }
}
