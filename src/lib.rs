use napi::bindgen_prelude::Error;
use napi_derive::napi;
use steamworks::AppId;
use steamworks::Client;
use steamworks::SteamAPIInitError;

pub mod client;

#[macro_use]
extern crate lazy_static;

#[napi]
pub fn init(app_id: Option<u32>) -> Result<(), Error> {
    client::initialise_client(|| {
        let steam_client = app_id
            .map(|app_id| Client::init_app(AppId(app_id)))
            .unwrap_or_else(Client::init)
            .map_err(|e| match e {
                SteamAPIInitError::FailedGeneric(msg)
                | SteamAPIInitError::NoSteamClient(msg)
                | SteamAPIInitError::VersionMismatch(msg) => Error::from_reason(msg),
            })?;

        steam_client.user_stats().request_current_stats();

        Ok(steam_client)
    })
}

#[napi]
pub fn restart_app_if_necessary(app_id: u32) -> bool {
    steamworks::restart_app_if_necessary(AppId(app_id))
}

#[napi]
pub fn run_callbacks() {
    client::get_client().run_callbacks();
}

pub mod api;

#[cfg(test)]
mod leaderboard_native_tests;
#[cfg(test)]
mod leaderboard_test_ffi;
