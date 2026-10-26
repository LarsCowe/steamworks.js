// Candidate addition to the EXISTING pinned steamworks-rs source. Its normal
// dispatcher owns SteamAPICallCompleted callbacks, so raw result polling in a
// separate wrapper would race it. No second dispatcher or dependency is added.
use super::{sys, Client, Manager};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug)]
pub enum CheckedCallResultError {
    InvalidContract,
    InvalidCall,
    OwnerPoisoned,
    NativeFailure,
}

#[derive(Clone, Copy)]
struct Metadata {
    callback: i32,
    size: usize,
}
type Key = (usize, sys::SteamAPICall_t);
lazy_static! {
    static ref EXPECTED: Mutex<HashMap<Key, Metadata>> = Mutex::new(HashMap::new());
}
struct MetadataOwner(Key);
impl Drop for MetadataOwner {
    fn drop(&mut self) {
        if let Ok(mut expected) = EXPECTED.lock() { expected.remove(&self.0); }
    }
}

impl<M: Manager> Client<M> {
    /// Starts and registers one result while holding the existing callback
    /// owner's mutex, so the callback pump cannot consume it before registration.
    /// The callback is retained until native completion or client teardown.
    pub fn start_checked_call_result<S, F>(
        &self,
        callback: i32,
        size: usize,
        start: S,
        receive: F,
    ) -> Result<(), CheckedCallResultError>
    where S: FnOnce() -> sys::SteamAPICall_t,
          F: FnOnce(Result<Vec<u8>, CheckedCallResultError>) + Send + 'static {
        if callback < 1 || size == 0 || size > 4096 { return Err(CheckedCallResultError::InvalidContract); }
        let mut callbacks = self.inner.callbacks.lock().map_err(|_| CheckedCallResultError::OwnerPoisoned)?;
        let mut expected = EXPECTED.lock().map_err(|_| CheckedCallResultError::OwnerPoisoned)?;
        let owner_id = Arc::as_ptr(&self.inner) as usize;
        if expected.keys().filter(|(owner, _)| *owner == owner_id).count() >= 256 {
            return Err(CheckedCallResultError::InvalidContract);
        }
        let call = start();
        if call == 0 { return Err(CheckedCallResultError::InvalidCall); }
        let key = (owner_id, call);
        expected.insert(key, Metadata { callback, size });
        let owner = MetadataOwner(key);
        drop(expected);
        callbacks.call_results.insert(call, Box::new(move |pointer, failed| {
            let _owner = owner;
            if failed {
                receive(Err(CheckedCallResultError::NativeFailure));
            } else {
                // SAFETY: read_checked below has authenticated the callback ID
                // and exact length before the existing dispatcher invokes us.
                let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size).to_vec() };
                receive(Ok(bytes));
            }
        }));
        Ok(())
    }
}

// Called from the existing dispatcher BEFORE it allocates from native metadata.
// None means this is an existing unrelated API call, retaining its old path.
pub(crate) fn read_checked(
    owner_id: usize,
    pipe: sys::HSteamPipe,
    completed: &sys::SteamAPICallCompleted_t,
) -> Option<(Vec<u8>, bool)> {
    let call = completed.m_hAsyncCall;
    let metadata = match EXPECTED.lock() {
        Ok(expected) => expected.get(&(owner_id, call)).copied(),
        Err(_) => return Some((Vec::new(), true)),
    }?;
    if completed.m_iCallback != metadata.callback || completed.m_cubParam as usize != metadata.size {
        return Some((Vec::new(), true));
    }
    let mut bytes = vec![0_u8; metadata.size];
    let mut failed = false;
    // SAFETY: the caller owns the live SDK callback, exact ID and bounded buffer.
    let copied = unsafe { sys::SteamAPI_ManualDispatch_GetAPICallResult(
        pipe, call, bytes.as_mut_ptr().cast(), metadata.size as i32, metadata.callback, &mut failed,
    ) };
    Some((bytes, failed || !copied))
}
