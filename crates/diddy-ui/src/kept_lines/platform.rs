//! A platform that is another one in all but its text system.
//!
//! Every method of [`Platform`] is passed on, those with a default too: one left out would
//! silently do nothing. A new GPUI may bring more of them.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use futures_channel::oneshot;
use gpui::{
    Action, ActivationPolicy, ActivityGuard, AnyWindowHandle, AppLifecyclePhase,
    BackgroundExecutor, ClipboardItem, ClipboardReadError, CursorStyle, ForegroundExecutor,
    GraphicalEnvironment, Keymap, Menu, MenuItem, OwnedMenu, PathPromptOptions, Platform,
    PlatformDisplay, PlatformGestures, PlatformInfo, PlatformKeyboardLayout,
    PlatformKeyboardMapper, PlatformTextSystem, PlatformWindow, PowerMode, ScreenCaptureSource,
    SystemNotification, SystemNotificationResponse, Task, ThermalState, WindowAppearance,
    WindowButtonLayout, WindowParams, WindowingRequest,
};
use smallvec::SmallVec;

use super::text_system::KeepingTextSystem;

pub(super) struct KeepingPlatform {
    platform: Rc<dyn Platform>,
    text_system: Arc<dyn PlatformTextSystem>,
}

impl KeepingPlatform {
    pub(super) fn new(platform: Rc<dyn Platform>) -> Self {
        let text_system = Arc::new(KeepingTextSystem::new(platform.text_system()));
        Self {
            platform,
            text_system,
        }
    }
}

impl Platform for KeepingPlatform {
    fn platform_info(&self) -> PlatformInfo {
        self.platform.platform_info()
    }

    fn background_executor(&self) -> BackgroundExecutor {
        self.platform.background_executor()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.platform.foreground_executor()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        self.platform.run(on_finish_launching);
    }

    fn quit(&self) {
        self.platform.quit();
    }

    fn set_initial_windowing(&self, request: WindowingRequest) {
        self.platform.set_initial_windowing(request);
    }

    fn request_windowing(&self, request: WindowingRequest) -> Task<anyhow::Result<()>> {
        self.platform.request_windowing(request)
    }

    fn restart(&self, binary_path: Option<PathBuf>, arguments: Vec<OsString>) {
        self.platform.restart(binary_path, arguments);
    }

    fn activate(&self, ignoring_other_apps: bool) {
        self.platform.activate(ignoring_other_apps);
    }

    fn set_activation_policy(&self, policy: ActivationPolicy) {
        self.platform.set_activation_policy(policy);
    }

    fn hide(&self) {
        self.platform.hide();
    }

    fn hide_other_apps(&self) {
        self.platform.hide_other_apps();
    }

    fn unhide_other_apps(&self) {
        self.platform.unhide_other_apps();
    }

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        self.platform.displays()
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.platform.primary_display()
    }

    fn on_displays_changed(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_displays_changed(callback);
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.platform.active_window()
    }

    fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        self.platform.window_stack()
    }

    fn is_screen_capture_supported(&self) -> bool {
        self.platform.is_screen_capture_supported()
    }

    fn screen_capture_sources(
        &self,
    ) -> oneshot::Receiver<anyhow::Result<Vec<Rc<dyn ScreenCaptureSource>>>> {
        self.platform.screen_capture_sources()
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        self.platform.open_window(handle, options)
    }

    fn window_appearance(&self) -> WindowAppearance {
        self.platform.window_appearance()
    }

    fn set_window_appearance(&self, appearance: Option<WindowAppearance>) {
        self.platform.set_window_appearance(appearance);
    }

    fn button_layout(&self) -> Option<WindowButtonLayout> {
        self.platform.button_layout()
    }

    fn text_scale_factor(&self) -> f32 {
        self.platform.text_scale_factor()
    }

    fn on_text_scale_factor_change(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_text_scale_factor_change(callback);
    }

    fn open_url(&self, url: &str) {
        self.platform.open_url(url);
    }

    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        self.platform.on_open_urls(callback);
    }

    fn register_url_scheme(&self, url: &str) -> Task<anyhow::Result<()>> {
        self.platform.register_url_scheme(url)
    }

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>> {
        self.platform.prompt_for_paths(options)
    }

    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<anyhow::Result<Option<PathBuf>>> {
        self.platform.prompt_for_new_path(directory, suggested_name)
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        self.platform.can_select_mixed_files_and_dirs()
    }

    fn reveal_path(&self, path: &Path) {
        self.platform.reveal_path(path);
    }

    fn open_with_system(&self, path: &Path) {
        self.platform.open_with_system(path);
    }

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.platform.on_quit(callback);
    }

    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_reopen(callback);
    }

    fn on_system_sleep(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_system_sleep(callback);
    }

    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_system_wake(callback);
    }

    fn on_app_lifecycle(&self, callback: Box<dyn FnMut(AppLifecyclePhase)>) {
        self.platform.on_app_lifecycle(callback);
    }

    fn on_memory_warning(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_memory_warning(callback);
    }

    fn gestures(&self) -> Option<Rc<dyn PlatformGestures>> {
        self.platform.gestures()
    }

    fn set_menus(&self, menus: Vec<Menu>, keymap: &Keymap) {
        self.platform.set_menus(menus, keymap);
    }

    fn get_menus(&self) -> Option<Vec<OwnedMenu>> {
        self.platform.get_menus()
    }

    fn set_dock_menu(&self, menu: Vec<MenuItem>, keymap: &Keymap) {
        self.platform.set_dock_menu(menu, keymap);
    }

    fn perform_dock_menu_action(&self, action: usize) {
        self.platform.perform_dock_menu_action(action);
    }

    fn add_recent_document(&self, path: &Path) {
        self.platform.add_recent_document(path);
    }

    fn update_jump_list(
        &self,
        menus: Vec<MenuItem>,
        entries: Vec<SmallVec<[PathBuf; 2]>>,
    ) -> Task<Vec<SmallVec<[PathBuf; 2]>>> {
        self.platform.update_jump_list(menus, entries)
    }

    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>) {
        self.platform.on_app_menu_action(callback);
    }

    fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_will_open_app_menu(callback);
    }

    fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>) {
        self.platform.on_validate_app_menu_command(callback);
    }

    fn debug_state(&self) -> serde_json::Value {
        self.platform.debug_state()
    }

    fn thermal_state(&self) -> ThermalState {
        self.platform.thermal_state()
    }

    fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_thermal_state_change(callback);
    }

    fn prevent_idle_sleep(&self, reason: &str) -> Task<anyhow::Result<ActivityGuard>> {
        self.platform.prevent_idle_sleep(reason)
    }

    fn power_mode(&self) -> PowerMode {
        self.platform.power_mode()
    }

    fn on_power_mode_change(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_power_mode_change(callback);
    }

    fn set_app_identity(&self, identifier: &str, name: &str) {
        self.platform.set_app_identity(identifier, name);
    }

    fn show_system_notification(&self, notification: SystemNotification) {
        self.platform.show_system_notification(notification);
    }

    fn dismiss_system_notification(&self, tag: &str) -> Task<()> {
        self.platform.dismiss_system_notification(tag)
    }

    fn on_system_notification_response(
        &self,
        callback: Box<dyn FnMut(SystemNotificationResponse)>,
    ) {
        self.platform.on_system_notification_response(callback);
    }

    fn compositor_name(&self) -> &'static str {
        self.platform.compositor_name()
    }

    fn graphical_environment(&self) -> Option<GraphicalEnvironment> {
        self.platform.graphical_environment()
    }

    fn app_path(&self) -> anyhow::Result<PathBuf> {
        self.platform.app_path()
    }

    fn path_for_auxiliary_executable(&self, name: &str) -> anyhow::Result<PathBuf> {
        self.platform.path_for_auxiliary_executable(name)
    }

    fn set_cursor_style(&self, style: CursorStyle) {
        self.platform.set_cursor_style(style);
    }

    fn hide_cursor_until_mouse_moves(&self) {
        self.platform.hide_cursor_until_mouse_moves();
    }

    fn is_cursor_visible(&self) -> bool {
        self.platform.is_cursor_visible()
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        self.platform.should_auto_hide_scrollbars()
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        self.platform.read_from_clipboard()
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        self.platform.write_to_clipboard(item);
    }

    fn read_from_clipboard_async(&self) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        self.platform.read_from_clipboard_async()
    }

    #[cfg(target_os = "macos")]
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        self.platform.read_from_find_pasteboard()
    }

    #[cfg(target_os = "macos")]
    fn write_to_find_pasteboard(&self, item: ClipboardItem) {
        self.platform.write_to_find_pasteboard(item);
    }

    fn write_credentials(
        &self,
        url: &str,
        username: &str,
        password: &[u8],
    ) -> Task<anyhow::Result<()>> {
        self.platform.write_credentials(url, username, password)
    }

    #[cfg(target_os = "macos")]
    fn write_credentials_if_not_exists(
        &self,
        url: &str,
        username: &str,
        password: &[u8],
    ) -> Task<anyhow::Result<bool>> {
        self.platform
            .write_credentials_if_not_exists(url, username, password)
    }

    fn read_credentials(&self, url: &str) -> Task<anyhow::Result<Option<(String, Vec<u8>)>>> {
        self.platform.read_credentials(url)
    }

    fn delete_credentials(&self, url: &str) -> Task<anyhow::Result<()>> {
        self.platform.delete_credentials(url)
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        self.platform.keyboard_layout()
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        self.platform.keyboard_mapper()
    }

    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        self.platform.on_keyboard_layout_change(callback);
    }
}
