#[cfg(any(target_os = "linux", windows))]
pub(super) use summoner_sys::images::try_loaded as loaded;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos::loaded;
