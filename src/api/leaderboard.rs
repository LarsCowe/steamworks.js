// Candidate addition to LarsCowe/steamworks.js, based on v0.4.0-setter.2.
// Uses the already-enabled raw bindings to avoid the pinned wrapper's unsigned
// around-user ranges and unchecked downloaded-entry buffer length.
use napi::bindgen_prelude::{BigInt, Error};
use napi_derive::napi;

#[napi]
pub mod leaderboard {
    use super::{BigInt, Error};
    use std::collections::HashSet;
    use std::ffi::{CStr, CString};
    use std::mem::size_of;
    use std::sync::Mutex;
    use steamworks::sys;
    use tokio::sync::oneshot;

    const MAX_DETAILS: usize = 64;
    const MAX_ROWS: i32 = 4096;
    lazy_static! {
        static ref BOARDS: Mutex<HashSet<(u64, u64)>> = Mutex::new(HashSet::new());
        static ref UPLOAD: Mutex<Option<u64>> = Mutex::new(None);
    }

    #[derive(Debug)]
    #[napi(object)]
    pub struct Board {
        pub handle: BigInt,
        pub entry_count: i32,
    }
    #[derive(Debug)]
    #[napi(object)]
    pub struct Entry {
        pub steam_id: BigInt,
        pub global_rank: i32,
        pub score: i32,
        pub details: Vec<i32>,
    }
    #[derive(Debug)]
    #[napi(object)]
    pub struct DownloadRequest {
        #[napi(ts_type = "\"global\" | \"friends\" | \"aroundUser\"")]
        pub scope: String,
        pub start: i32,
        pub end: i32,
    }
    #[derive(Debug)]
    #[napi(object)]
    pub struct UploadResult {
        pub changed: bool,
        pub score: i32,
        pub global_rank: i32,
        pub previous_global_rank: i32,
    }

    fn error(message: &str) -> Error {
        Error::from_reason(message.to_owned())
    }
    fn positive_u64(value: &BigInt) -> Result<u64, Error> {
        let (negative, number, lossless) = value.get_u64();
        if negative || !lossless || number == 0 {
            return Err(error("Expected a positive lossless uint64"));
        }
        Ok(number)
    }
    fn checked_bool(value: u8) -> Result<bool, Error> {
        match value {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(error("Invalid native boolean")),
        }
    }
    fn session<T>(
        expected: Option<u64>,
        work: impl FnOnce(u64) -> Result<T, Error>,
    ) -> Result<T, Error> {
        crate::client::with_leaderboard_session(expected, |id, _client| work(id))
    }
    fn checked_board(session_id: u64, handle: u64) -> Result<(), Error> {
        let boards = BOARDS
            .lock()
            .map_err(|_| error("Leaderboard handle state poisoned"))?;
        if !boards.contains(&(session_id, handle)) {
            return Err(error("Leaderboard handle belongs to another session"));
        }
        Ok(())
    }

    // This private sealed set contains only the three plain C callback structs
    // below. Their SDK layouts and callback IDs are pinned with Cargo.lock.
    trait Reply: Send + 'static {
        const CALLBACK: i32;
    }
    impl Reply for sys::LeaderboardFindResult_t {
        const CALLBACK: i32 = 1104;
    }
    impl Reply for sys::LeaderboardScoresDownloaded_t {
        const CALLBACK: i32 = 1105;
    }
    impl Reply for sys::LeaderboardScoreUploaded_t {
        const CALLBACK: i32 = 1106;
    }

    struct UploadOwner(u64);
    impl Drop for UploadOwner {
        fn drop(&mut self) {
            if let Ok(mut owner) = UPLOAD.lock() {
                if *owner == Some(self.0) {
                    *owner = None;
                }
            }
        }
    }
    fn acquire_upload(session_id: u64) -> Result<UploadOwner, Error> {
        let mut owner = UPLOAD
            .lock()
            .map_err(|_| error("Upload owner state poisoned"))?;
        if *owner == Some(session_id) {
            return Err(error("A native upload is still outstanding"));
        }
        // A different session ID is proof that the previous native session was
        // torn down. A JS timeout alone never releases an in-flight upload.
        *owner = Some(session_id);
        Ok(UploadOwner(session_id))
    }

    async fn owned_result<T, U, P, S, F>(
        prepare: P,
        start: S,
        upload: bool,
        extract: F,
    ) -> Result<U, Error>
    where
        T: Reply,
        U: Send + 'static,
        P: FnOnce(u64) -> Result<(), Error> + Send,
        S: FnOnce() -> u64 + Send,
        F: FnOnce(u64, T) -> Result<U, Error> + Send + 'static,
    {
        let (sender, receiver) = oneshot::channel();
        crate::client::with_leaderboard_session(None, |session_id, client| {
            prepare(session_id)?;
            let owner = if upload {
                Some(acquire_upload(session_id)?)
            } else {
                None
            };
            // Register with the existing pinned dispatcher's checked hook.
            // Its callback retains owner/sender even if JS drops the receiver.
            client
                .start_checked_call_result(T::CALLBACK, size_of::<T>(), start, move |bytes| {
                    let result = bytes
                        .map_err(|_| error("Checked native callback failed"))
                        .and_then(|bytes| {
                            if bytes.len() != size_of::<T>() {
                                return Err(error("Invalid native callback size"));
                            }
                            // SAFETY: exact callback ID/length were checked before the
                            // dispatcher copied bytes. Reply is sealed to SDK PODs;
                            // read_unaligned makes no allocator alignment assumption.
                            let reply =
                                unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<T>()) };
                            session(Some(session_id), |_| extract(session_id, reply))
                        });
                    drop(owner);
                    // A dropped JS receiver needs no reply; native ownership has
                    // still completed. Sending once settles the Promise once.
                    let _ = sender.send(result);
                })
                .map_err(|_| error("Native callback registration failed"))?;
            Ok(())
        })?;
        receiver
            .await
            .map_err(|_| error("Native result owner ended unexpectedly"))?
    }

    #[napi]
    pub async fn find(name: String) -> Result<Option<Board>, Error> {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            return Err(error("Invalid leaderboard name"));
        }
        let name = CString::new(name).map_err(|_| error("Invalid leaderboard name"))?;
        owned_result::<sys::LeaderboardFindResult_t, _, _, _, _>(
            |_| Ok(()),
            move || {
                // SAFETY: session lock keeps the initialized SDK alive; the SDK
                // copies the supplied name during this synchronous call.
                unsafe {
                    sys::SteamAPI_ISteamUserStats_FindLeaderboard(
                        sys::SteamAPI_SteamUserStats_v012(),
                        name.as_ptr(),
                    )
                }
            },
            false,
            move |session_id, reply| {
                if !checked_bool(reply.m_bLeaderboardFound)? {
                    return Ok(None);
                }
                if reply.m_hSteamLeaderboard == 0 {
                    return Err(error("Invalid leaderboard handle"));
                }
                // SAFETY: extraction runs under this same owned session lock.
                let count = unsafe {
                    let stats = sys::SteamAPI_SteamUserStats_v012();
                    if sys::SteamAPI_ISteamUserStats_GetLeaderboardSortMethod(
                        stats,
                        reply.m_hSteamLeaderboard,
                    ) != sys::ELeaderboardSortMethod::k_ELeaderboardSortMethodDescending
                    {
                        return Err(error("Leaderboard must use descending order"));
                    }
                    sys::SteamAPI_ISteamUserStats_GetLeaderboardEntryCount(
                        stats,
                        reply.m_hSteamLeaderboard,
                    )
                };
                if count < 0 {
                    return Err(error("Invalid leaderboard count"));
                }
                let mut boards = BOARDS
                    .lock()
                    .map_err(|_| error("Leaderboard handle state poisoned"))?;
                boards.retain(|(id, _)| *id == session_id);
                boards.insert((session_id, reply.m_hSteamLeaderboard));
                Ok(Some(Board {
                    handle: reply.m_hSteamLeaderboard.into(),
                    entry_count: count,
                }))
            },
        )
        .await
    }

    fn request_range(request: &DownloadRequest) -> Result<sys::ELeaderboardDataRequest, Error> {
        match request.scope.as_str() {
            "friends" => Ok(sys::ELeaderboardDataRequest::k_ELeaderboardDataRequestFriends),
            "global"
                if request.start >= 1
                    && request.end >= request.start
                    && i64::from(request.end) - i64::from(request.start) < 100 =>
            {
                Ok(sys::ELeaderboardDataRequest::k_ELeaderboardDataRequestGlobal)
            }
            "aroundUser"
                if request.start >= -100
                    && request.start <= 0
                    && request.end >= 0
                    && request.end <= 100
                    && request.end - request.start < 100 =>
            {
                Ok(sys::ELeaderboardDataRequest::k_ELeaderboardDataRequestGlobalAroundUser)
            }
            _ => Err(error("Invalid signed leaderboard range")),
        }
    }

    #[napi]
    pub async fn download(handle: BigInt, request: DownloadRequest) -> Result<Vec<Entry>, Error> {
        let handle = positive_u64(&handle)?;
        let scope = request_range(&request)?;
        let max_rows = if request.scope == "friends" {
            MAX_ROWS
        } else {
            request.end - request.start + 1
        };
        owned_result::<sys::LeaderboardScoresDownloaded_t, _, _, _, _>(
            move |id| checked_board(id, handle),
            move || {
                // SAFETY: checked handle belongs to this locked native session.
                // The signed i32 offsets reach Steam unchanged, including negatives.
                unsafe {
                    sys::SteamAPI_ISteamUserStats_DownloadLeaderboardEntries(
                        sys::SteamAPI_SteamUserStats_v012(),
                        handle,
                        scope,
                        request.start,
                        request.end,
                    )
                }
            },
            false,
            move |_session_id, reply| {
                if reply.m_hSteamLeaderboard != handle
                    || reply.m_cEntryCount < 0
                    || reply.m_cEntryCount > max_rows
                {
                    return Err(error("Invalid or oversized native leaderboard result"));
                }
                let mut entries = Vec::with_capacity(reply.m_cEntryCount as usize);
                let mut invalid = false;
                for index in 0..reply.m_cEntryCount {
                    let mut details = [0_i32; MAX_DETAILS];
                    // SAFETY: LeaderboardEntry_t is an SDK POD. The initialized
                    // fixed buffer is exactly 64 int32s; the returned bool and
                    // count are checked before any details are copied to JS.
                    let mut entry: sys::LeaderboardEntry_t = unsafe { std::mem::zeroed() };
                    let ok = unsafe {
                        sys::SteamAPI_ISteamUserStats_GetDownloadedLeaderboardEntry(
                            sys::SteamAPI_SteamUserStats_v012(),
                            reply.m_hSteamLeaderboardEntries,
                            index,
                            &mut entry,
                            details.as_mut_ptr(),
                            MAX_DETAILS as i32,
                        )
                    };
                    if !ok
                        || entry.m_cDetails < 0
                        || entry.m_cDetails > MAX_DETAILS as i32
                        || entry.m_nGlobalRank < 1
                    {
                        invalid = true;
                        continue;
                    }
                    // SAFETY: this initialized SDK union is copied by value.
                    let steam_id = unsafe { entry.m_steamIDUser.m_steamid.m_unAll64Bits };
                    if steam_id == 0 {
                        invalid = true;
                        continue;
                    }
                    entries.push(Entry {
                        steam_id: steam_id.into(),
                        global_rank: entry.m_nGlobalRank,
                        score: entry.m_nScore,
                        details: details[..entry.m_cDetails as usize].to_vec(),
                    });
                }
                // Consume every bounded downloaded entry, including invalid or
                // undisplayed ones, before returning: Steam then frees the handle.
                if invalid {
                    return Err(error("Native leaderboard entry extraction failed"));
                }
                Ok(entries)
            },
        )
        .await
    }

    #[napi]
    pub async fn upload(
        handle: BigInt,
        score: i32,
        #[napi(ts_arg_type = "ReadonlyArray<number>")] details: Vec<i32>,
    ) -> Result<UploadResult, Error> {
        if details.len() > MAX_DETAILS {
            return Err(error("Too many leaderboard details"));
        }
        let handle = positive_u64(&handle)?;
        owned_result::<sys::LeaderboardScoreUploaded_t, _, _, _, _>(
            move |id| checked_board(id, handle),
            move || {
                // SAFETY: the SDK copies the details during the synchronous call;
                // count is bounded above and the buffer remains alive through it.
                unsafe {
                    sys::SteamAPI_ISteamUserStats_UploadLeaderboardScore(
                        sys::SteamAPI_SteamUserStats_v012(),
                        handle,
                        sys::ELeaderboardUploadScoreMethod::k_ELeaderboardUploadScoreMethodKeepBest,
                        score,
                        details.as_ptr(),
                        details.len() as i32,
                    )
                }
            },
            true,
            move |_session_id, reply| {
                if reply.m_hSteamLeaderboard != handle
                    || !checked_bool(reply.m_bSuccess)?
                    || reply.m_nGlobalRankNew < 1
                    || reply.m_nGlobalRankPrevious < 0
                {
                    return Err(error("Steam refused leaderboard upload"));
                }
                Ok(UploadResult {
                    changed: checked_bool(reply.m_bScoreChanged)?,
                    score: reply.m_nScore,
                    global_rank: reply.m_nGlobalRankNew,
                    previous_global_rank: reply.m_nGlobalRankPrevious,
                })
            },
        )
        .await
    }

    #[napi]
    pub fn persona_name(id: BigInt) -> Result<Option<String>, Error> {
        let id = positive_u64(&id)?;
        session(None, |_| {
            // SAFETY: the borrowed SDK string is copied while the session lock
            // is held. Pending/missing names remain unavailable, never invented.
            unsafe {
                let pointer = sys::SteamAPI_ISteamFriends_GetFriendPersonaName(
                    sys::SteamAPI_SteamFriends_v017(),
                    id,
                );
                if pointer.is_null() {
                    return Ok(None);
                }
                let bytes = CStr::from_ptr(pointer).to_bytes();
                if bytes.len() > 1024 {
                    return Err(error("Oversized Steam persona name"));
                }
                let name =
                    std::str::from_utf8(bytes).map_err(|_| error("Invalid Steam persona name"))?;
                if name.is_empty() || name == "[unknown]" || name == "[pending]" {
                    return Ok(None);
                }
                Ok(Some(name.to_owned()))
            }
        })
    }

    #[napi]
    pub fn request_user_information(id: BigInt) -> Result<bool, Error> {
        let id = positive_u64(&id)?;
        session(None, |_| {
            // SAFETY: name-only request in the current initialized session.
            Ok(unsafe {
                sys::SteamAPI_ISteamFriends_RequestUserInformation(
                    sys::SteamAPI_SteamFriends_v017(),
                    id,
                    true,
                )
            })
        })
    }
}
