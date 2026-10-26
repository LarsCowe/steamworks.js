// One owner serializes SDK acquisition and borrow-safe session replacement.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use steamworks::Client;

lazy_static! {
    static ref STEAM_CLIENT: Mutex<Option<Client>> = Mutex::new(None);
}
static CLIENT_SESSION: AtomicU64 = AtomicU64::new(0);

pub fn get_client() -> Client {
    let option = STEAM_CLIENT.lock().unwrap().to_owned();
    option.unwrap()
}

fn replace_client(start: impl FnOnce() -> napi::Result<Option<Client>>) -> napi::Result<()> {
    let mut client_ref = STEAM_CLIENT
        .lock()
        .map_err(|_| napi::Error::from_reason("Steam client owner poisoned"))?;
    if let Some(current) = client_ref.take() {
        if let Err(live) = current.try_shutdown() {
            *client_ref = Some(live);
            return Err(napi::Error::from_reason(
                "Steam client has outstanding SDK users",
            ));
        }
    }
    CLIENT_SESSION.fetch_add(1, Ordering::SeqCst);
    // Hold the owner across retirement and initialization. Other threads must
    // never acquire a client while the SDK is between those two states.
    *client_ref = start()?;
    Ok(())
}

pub(crate) fn initialise_client(start: impl FnOnce() -> napi::Result<Client>) -> napi::Result<()> {
    replace_client(|| start().map(Some))
}

#[cfg(test)]
pub(crate) fn drop_client() -> napi::Result<()> {
    replace_client(|| Ok(None))
}

// The lock pins SDK lifetime only for a synchronous native call. No guard or
// native pointer is retained across await; a retired session fails closed.
pub(crate) fn with_leaderboard_session<T>(
    expected: Option<u64>,
    work: impl FnOnce(u64, &Client) -> napi::Result<T>,
) -> napi::Result<T> {
    let client = STEAM_CLIENT
        .lock()
        .map_err(|_| napi::Error::from_reason("Steam client owner poisoned"))?;
    let session = CLIENT_SESSION.load(Ordering::SeqCst);
    if client.is_none() || expected.is_some_and(|previous| previous != session) {
        return Err(napi::Error::from_reason("Steam client session ended"));
    }
    match client.as_ref() {
        Some(current) => work(session, current),
        None => Err(napi::Error::from_reason("Steam client session ended")),
    }
}
