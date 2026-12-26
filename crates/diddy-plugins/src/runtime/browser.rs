//! Operator-reviewed components are lowered by jco during image creation.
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
    #[wasm_bindgen(catch,js_name=diddyPluginCommands)]
    fn commands(handle: u32) -> Result<String, JsValue>;
    #[wasm_bindgen(catch,js_name=diddyPluginEvent)]
    fn dispatch(
        handle: u32,
        event: &str,
        host: &Closure<dyn Fn(String, String) -> String>,
        operation: &str,
    ) -> Result<Option<String>, JsValue>;
    #[wasm_bindgen(catch,js_name=diddyUnloadPlugin)]
    fn unload(handle: u32) -> Result<(), JsValue>;
}

pub struct Runtime;
pub struct LoadedPlugin {
    handle: u32,
    commands: Vec<CommandSpec>,
    host: Arc<Mutex<HostState>>,
}

impl Runtime {
    pub fn with_cache(_: Limits, _: Option<&Path>) -> Result<Self> {
        Ok(Self)
    }
    pub fn load(&self, id: &[u8], config: HostConfig) -> Result<LoadedPlugin> {
        if id != config.plugin_id.as_bytes()
            || crate::manifest::validate_id(&config.plugin_id).is_err()
        {
            anyhow::bail!("Only bundled components can run in this browser")
        }
        let handle =
            load(&config.plugin_id).map_err(|_| anyhow::anyhow!("Cannot start bundled plugin"))?;
        let can_register = config.permissions.contains(&Permission::Commands);
        let mut plugin = LoadedPlugin {
            handle,
            commands: vec![],
            host: Arc::new(Mutex::new(HostState::new(config))),
        };
        if can_register {
            let specs =
                commands(handle).map_err(|_| anyhow::anyhow!("Cannot read plugin commands"))?;
            plugin.commands = clean_commands(serde_json::from_str(&specs)?);
        }
        Ok(plugin)
    }
}
fn args<T: serde::de::DeserializeOwned>(data: &str) -> Result<T, String> {
    serde_json::from_str(data).map_err(|_| "Invalid host arguments".into())
}
fn invoke(host: &mut HostState, name: &str, data: &str) -> Result<Value, String> {
    match name {
        "ownUserId" => return Ok(json!(host.own_user_id()?)),
        "sendMessage" => host.send_message(args(data)?)?,
        "notify" => {
            let (title, body) = args(data)?;
            host.notify(title, body)?;
        }
        "storageGet" => return Ok(json!(host.storage_get(args(data)?)?)),
        "storageSet" => {
            let (key, value) = args(data)?;
            host.storage_set(key, value)?;
        }
        "storageDelete" => host.storage_delete(args(data)?)?,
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
    pub fn commands(&self) -> &[CommandSpec] {
        &self.commands
    }
    pub fn on_message(&mut self, message: &MessageEvent) -> Result<Vec<Effect>, CallError> {
        self.call("message", Some(message.room_id.clone()), json!(message))
            .map(|(_, effects)| effects)
    }
    pub fn on_command(
        &mut self,
        command: &CommandInvocation,
    ) -> Result<(CommandReply, Vec<Effect>), CallError> {
        let (reply, effects) =
            self.call("command", Some(command.room_id.clone()), json!(command))?;
        let reply = serde_json::from_str(reply.as_deref().unwrap_or_default())
            .map_err(|_| CallError::Trapped("Invalid command reply".into()))?;
        Ok((reply, effects))
    }
    pub fn on_event(
        &mut self,
        event: &PluginEvent,
    ) -> Result<(Result<(), String>, Vec<Effect>), CallError> {
        let (error, effects) = self.call("event", None, json!(event))?;
        Ok((error.map_or(Ok(()), Err), effects))
    }

    fn call(
        &mut self,
        operation: &str,
        room: Option<String>,
        event: Value,
    ) -> Result<(Option<String>, Vec<Effect>), CallError> {
        self.host
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .begin_call(room);
        let host = self.host.clone();
        let callback = Closure::new(move |name: String, data: String| {
            let mut state = host.lock().unwrap_or_else(PoisonError::into_inner);
            json!(invoke(&mut state, &name, &data)).to_string()
        });
        let result = dispatch(self.handle, &event.to_string(), &callback, operation);
        let effects = self
            .host
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .finish_call();
        let error = result.map_err(|_| CallError::Trapped("Bundled plugin stopped".into()))?;
        Ok((error, effects))
    }
}
impl Drop for LoadedPlugin {
    fn drop(&mut self) {
        let _ = unload(self.handle);
    }
}
