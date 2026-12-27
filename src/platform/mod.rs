#[cfg(target_os = "android")]
mod android;
#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod cpal_input;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(any(
    target_vendor = "apple",
    target_os = "android",
    target_os = "linux",
    target_os = "windows",
    target_arch = "wasm32"
)))]
mod unsupported;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::Arc;

use crate::backend::Backend;

#[cfg(any(
    target_vendor = "apple",
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
))]
pub(crate) fn default_backend() -> Arc<dyn Backend> {
    #[cfg(target_os = "android")]
    let platform = android::Android;
    #[cfg(target_vendor = "apple")]
    let platform = apple::Apple;
    #[cfg(target_os = "linux")]
    let platform = linux::Linux;
    #[cfg(target_os = "windows")]
    let platform = windows::Windows;
    Arc::new(crate::session::Session::new(platform))
}

#[cfg(not(any(
    target_vendor = "apple",
    target_os = "android",
    target_os = "linux",
    target_os = "windows",
    target_arch = "wasm32"
)))]
pub(crate) fn default_backend() -> Arc<dyn Backend> {
    Arc::new(unsupported::NativeBackend)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn default_backend() -> Arc<dyn Backend> {
    Arc::new(web::WebBackend)
}
