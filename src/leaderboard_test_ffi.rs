//! Test-only replacement of the Steam C ABI. No leaderboard validation,
//! registration, ownership, extraction or ranking is implemented here.
//! The production Rust client and dispatcher run against scripted SDK replies.
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{c_char, c_void, CString};
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use steamworks::sys;

pub const BOARD: u64 = 41;
pub const ENTRIES: u64 = 81;
pub const PERSON: u64 = 76_561_198_000_000_001;

// Steam has one process-wide client. Each fixture installs fresh SDK state and
// owns this lease through teardown, including when an assertion unwinds.
static TEST_SESSION: Mutex<()> = Mutex::new(());
static SDK: Mutex<Option<Sdk>> = Mutex::new(None);

#[derive(Clone, Debug)]
pub struct Row {
    pub steam_id: u64,
    pub rank: i32,
    pub score: i32,
    pub details: Vec<i32>,
    pub reported_details: i32,
    pub success: bool,
}

impl Row {
    pub fn ranked(rank: i32) -> Self {
        Self {
            steam_id: PERSON + rank as u64,
            rank,
            score: 900 - rank,
            details: vec![1, 1, 7, 1],
            reported_details: 4,
            success: true,
        }
    }
}

#[derive(Debug)]
pub struct Download {
    pub range: (sys::ELeaderboardDataRequest, i32, i32),
    pub rows: Vec<Row>,
    pub entries_handle: u64,
    pub reported_count: i32,
}

impl Download {
    pub fn global(rows: Vec<Row>) -> Self {
        Self {
            reported_count: rows.len() as i32,
            range: (
                sys::ELeaderboardDataRequest::k_ELeaderboardDataRequestGlobal,
                1,
                100,
            ),
            rows,
            entries_handle: ENTRIES,
        }
    }
}

struct CallResult {
    callback: i32,
    bytes: Vec<u8>,
    copied: bool,
    failed: bool,
}

struct Downloaded {
    rows: Vec<Row>,
    read: HashSet<usize>,
}

#[derive(Default)]
struct Sdk {
    initialized: bool,
    generation: usize,
    next_call: u64,
    events: VecDeque<Box<sys::SteamAPICallCompleted_t>>,
    current: Option<Box<sys::SteamAPICallCompleted_t>>,
    last_completed: Option<(u64, i32, u32)>,
    results: HashMap<u64, CallResult>,
    downloaded: HashMap<u64, Downloaded>,
    download: Option<Download>,
    corrupt_callback: Option<(i32, u32)>,
    copy_failure: bool,
    start_failure: bool,
    found: Option<u8>,
    upload_expected: Option<(i32, Vec<i32>)>,
    personas: HashMap<u64, CString>,
    information_request: Option<(u64, bool)>,
    find_barrier: Option<(Sender<()>, Receiver<()>)>,
    progress_barrier: Option<(Sender<()>, Receiver<()>)>,
}

impl Sdk {
    fn complete(&mut self, callback: i32, bytes: Vec<u8>) -> u64 {
        if std::mem::take(&mut self.start_failure) {
            return 0;
        }
        self.next_call += 1;
        let call = self.next_call;
        let (reported_callback, reported_size) = self
            .corrupt_callback
            .take()
            .unwrap_or((callback, bytes.len() as u32));
        self.results.insert(
            call,
            CallResult {
                callback,
                bytes,
                copied: !self.copy_failure,
                failed: false,
            },
        );
        self.copy_failure = false;
        self.events
            .push_back(Box::new(sys::SteamAPICallCompleted_t {
                m_hAsyncCall: call,
                m_iCallback: reported_callback,
                m_cubParam: reported_size,
            }));
        call
    }
}

pub struct Fixture {
    _session: MutexGuard<'static, ()>,
}

impl Fixture {
    pub fn new() -> Self {
        // An assertion failure must not prevent the next fixture owning the
        // process-wide native boundary; no production mutex is unpoisoned here.
        let lease = TEST_SESSION
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *SDK.lock().unwrap() = Some(Sdk::default());
        crate::init(None).expect("test Steam ABI initialization");
        assert!(SDK.lock().unwrap().as_ref().unwrap().initialized);
        Self { _session: lease }
    }

    pub fn download(&self, download: Download) {
        SDK.lock().unwrap().as_mut().unwrap().download = Some(download);
    }

    pub fn corrupt_next_callback(&self, callback: i32, size: u32) {
        SDK.lock().unwrap().as_mut().unwrap().corrupt_callback = Some((callback, size));
    }

    pub fn fail_next_copy(&self) {
        SDK.lock().unwrap().as_mut().unwrap().copy_failure = true;
    }

    pub fn duplicate_last_completion(&self) {
        let mut sdk = SDK.lock().unwrap();
        let sdk = sdk.as_mut().unwrap();
        let (call, callback, size) = sdk.last_completed.expect("a completed native call");
        sdk.events
            .push_front(Box::new(sys::SteamAPICallCompleted_t {
                m_hAsyncCall: call,
                m_iCallback: callback,
                m_cubParam: size,
            }));
    }

    pub fn pause_next_find(&self) -> (Receiver<()>, Sender<()>) {
        let (entered, started) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        SDK.lock().unwrap().as_mut().unwrap().find_barrier = Some((entered, resume));
        (started, release)
    }

    pub fn workshop_watch(&self) -> steamworks::UpdateWatchHandle<steamworks::ClientManager> {
        crate::client::get_client()
            .ugc()
            .start_item_update(steamworks::AppId(4908560), steamworks::PublishedFileId(5))
            .submit(None, |_| {})
    }

    pub fn pause_next_progress(&self) -> (Receiver<()>, Sender<()>) {
        let (entered, started) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        SDK.lock().unwrap().as_mut().unwrap().progress_barrier = Some((entered, resume));
        (started, release)
    }

    pub fn fail_next_start(&self) {
        SDK.lock().unwrap().as_mut().unwrap().start_failure = true;
    }

    pub fn found(&self, found: u8) {
        SDK.lock().unwrap().as_mut().unwrap().found = Some(found);
    }

    pub fn persona(&self, id: u64, bytes: &[u8]) {
        SDK.lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .personas
            .insert(id, CString::new(bytes).unwrap());
    }

    pub fn information_request(&self, id: u64, pending: bool) {
        SDK.lock().unwrap().as_mut().unwrap().information_request = Some((id, pending));
    }

    pub fn expect_upload(&self, score: i32, details: &[i32]) {
        SDK.lock().unwrap().as_mut().unwrap().upload_expected = Some((score, details.to_vec()));
    }

    pub fn entries_released(&self, handle: u64) -> bool {
        !SDK.lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .downloaded
            .contains_key(&handle)
    }

    pub fn pump(&self) {
        crate::run_callbacks();
    }

    pub fn replace_session(&self) {
        crate::init(None).expect("replacement test Steam ABI initialization");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        crate::client::drop_client().expect("all fixture SDK users must be released");
        *SDK.lock().unwrap() = None;
    }
}

// Encode each native field into initialized bytes, including zeroed padding.
// Copying a Rust struct's padding into a Vec<u8> would read uninitialized bytes.
fn find_reply(found: u8) -> Vec<u8> {
    let mut bytes = vec![0; size_of::<sys::LeaderboardFindResult_t>()];
    let at = offset_of!(sys::LeaderboardFindResult_t, m_hSteamLeaderboard);
    bytes[at..at + 8].copy_from_slice(&BOARD.to_ne_bytes());
    bytes[offset_of!(sys::LeaderboardFindResult_t, m_bLeaderboardFound)] = found;
    bytes
}

fn downloaded_reply(handle: u64, count: i32) -> Vec<u8> {
    let mut bytes = vec![0; size_of::<sys::LeaderboardScoresDownloaded_t>()];
    let at = offset_of!(sys::LeaderboardScoresDownloaded_t, m_hSteamLeaderboard);
    bytes[at..at + 8].copy_from_slice(&BOARD.to_ne_bytes());
    let at = offset_of!(
        sys::LeaderboardScoresDownloaded_t,
        m_hSteamLeaderboardEntries
    );
    bytes[at..at + 8].copy_from_slice(&handle.to_ne_bytes());
    let at = offset_of!(sys::LeaderboardScoresDownloaded_t, m_cEntryCount);
    bytes[at..at + 4].copy_from_slice(&count.to_ne_bytes());
    bytes
}

fn uploaded_reply(score: i32) -> Vec<u8> {
    let mut bytes = vec![0; size_of::<sys::LeaderboardScoreUploaded_t>()];
    bytes[offset_of!(sys::LeaderboardScoreUploaded_t, m_bSuccess)] = 1;
    bytes[offset_of!(sys::LeaderboardScoreUploaded_t, m_bScoreChanged)] = 1;
    let at = offset_of!(sys::LeaderboardScoreUploaded_t, m_hSteamLeaderboard);
    bytes[at..at + 8].copy_from_slice(&BOARD.to_ne_bytes());
    let at = offset_of!(sys::LeaderboardScoreUploaded_t, m_nScore);
    bytes[at..at + 4].copy_from_slice(&score.to_ne_bytes());
    let at = offset_of!(sys::LeaderboardScoreUploaded_t, m_nGlobalRankNew);
    bytes[at..at + 4].copy_from_slice(&5_i32.to_ne_bytes());
    let at = offset_of!(sys::LeaderboardScoreUploaded_t, m_nGlobalRankPrevious);
    bytes[at..at + 4].copy_from_slice(&8_i32.to_ne_bytes());
    bytes
}

// SAFETY: these exact C symbols replace only the external Steam ABI in the
// cfg(test) executable. They are absent from every production addon build.
#[unsafe(no_mangle)]
extern "C" fn SteamAPI_InitFlat(_error: *mut sys::SteamErrMsg) -> sys::ESteamAPIInitResult {
    let mut sdk = SDK.lock().unwrap();
    match sdk.as_mut() {
        Some(sdk) => {
            sdk.initialized = true;
            sdk.generation += 1;
            sys::ESteamAPIInitResult::k_ESteamAPIInitResult_OK
        }
        None => sys::ESteamAPIInitResult::k_ESteamAPIInitResult_FailedGeneric,
    }
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ManualDispatch_Init() {}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ISteamUserStats_RequestCurrentStats(
    _stats: *mut sys::ISteamUserStats,
) -> bool {
    SDK.lock().unwrap().as_ref().unwrap().initialized
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_SteamUGC_v020() -> *mut sys::ISteamUGC {
    SDK.lock().unwrap().as_ref().unwrap().generation as *mut sys::ISteamUGC
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ISteamUGC_StartItemUpdate(
    _ugc: *mut sys::ISteamUGC,
    _app: u32,
    _file: u64,
) -> u64 {
    91
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ISteamUGC_SubmitItemUpdate(
    _ugc: *mut sys::ISteamUGC,
    _handle: u64,
    _note: *const c_char,
) -> u64 {
    91
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SteamAPI_ISteamUGC_GetItemUpdateProgress(
    ugc: *mut sys::ISteamUGC,
    _handle: u64,
    processed: *mut u64,
    total: *mut u64,
) -> sys::EItemUpdateStatus {
    let barrier = SDK
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .progress_barrier
        .take();
    if let Some((entered, resume)) = barrier {
        entered.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    let sdk = SDK.lock().unwrap();
    let sdk = sdk.as_ref().unwrap();
    if !sdk.initialized || ugc as usize != sdk.generation {
        return sys::EItemUpdateStatus::k_EItemUpdateStatusInvalid;
    }
    // SAFETY: the production accessor supplies two writable u64 outputs.
    unsafe {
        *processed = 7;
        *total = 10;
    }
    sys::EItemUpdateStatus::k_EItemUpdateStatusUploadingContent
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_Shutdown() {
    if let Some(sdk) = SDK.lock().unwrap().as_mut() {
        sdk.initialized = false;
        sdk.events.clear();
        sdk.current = None;
        sdk.results.clear();
        sdk.downloaded.clear();
    }
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_GetHSteamPipe() -> sys::HSteamPipe {
    1
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ManualDispatch_RunFrame(_pipe: sys::HSteamPipe) {}

#[unsafe(no_mangle)]
unsafe extern "C" fn SteamAPI_ManualDispatch_GetNextCallback(
    _pipe: sys::HSteamPipe,
    output: *mut sys::CallbackMsg_t,
) -> bool {
    let mut sdk = SDK.lock().unwrap();
    let Some(sdk) = sdk.as_mut() else {
        return false;
    };
    sdk.current = sdk.events.pop_front();
    let Some(event) = sdk.current.as_mut() else {
        return false;
    };
    // SAFETY: the production dispatcher supplies one writable CallbackMsg_t.
    unsafe {
        ptr::write_unaligned(
            output,
            sys::CallbackMsg_t {
                m_hSteamUser: 1,
                m_iCallback: sys::SteamAPICallCompleted_t_k_iCallback as i32,
                m_pubParam: (&mut **event as *mut sys::SteamAPICallCompleted_t).cast(),
                m_cubParam: size_of::<sys::SteamAPICallCompleted_t>() as i32,
            },
        );
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ManualDispatch_FreeLastCallback(_pipe: sys::HSteamPipe) {
    let mut sdk = SDK.lock().unwrap();
    let sdk = sdk.as_mut().unwrap();
    if let Some(completed) = sdk.current.take() {
        sdk.last_completed = Some((
            completed.m_hAsyncCall,
            completed.m_iCallback,
            completed.m_cubParam,
        ));
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SteamAPI_ManualDispatch_GetAPICallResult(
    _pipe: sys::HSteamPipe,
    call: sys::SteamAPICall_t,
    output: *mut c_void,
    size: i32,
    callback: i32,
    failed: *mut bool,
) -> bool {
    let mut sdk = SDK.lock().unwrap();
    let Some(reply) = sdk.as_mut().and_then(|sdk| sdk.results.remove(&call)) else {
        return false;
    };
    if !reply.copied || size < 0 || size as usize != reply.bytes.len() || callback != reply.callback
    {
        return false;
    }
    // SAFETY: the real dispatcher owns an output buffer of the checked size.
    unsafe {
        ptr::write(failed, reply.failed);
        ptr::copy_nonoverlapping(reply.bytes.as_ptr(), output.cast(), reply.bytes.len());
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_SteamUserStats_v012() -> *mut sys::ISteamUserStats {
    ptr::NonNull::<sys::ISteamUserStats>::dangling().as_ptr()
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ISteamUserStats_FindLeaderboard(
    _stats: *mut sys::ISteamUserStats,
    _name: *const c_char,
) -> sys::SteamAPICall_t {
    let (call, barrier) = {
        let mut sdk = SDK.lock().unwrap();
        let sdk = sdk.as_mut().unwrap();
        let found = sdk.found.take().unwrap_or(1);
        let call = sdk.complete(1104, find_reply(found));
        (call, sdk.find_barrier.take())
    };
    if let Some((entered, resume)) = barrier {
        // The native completion is already queued before the start returns.
        // A condition deadline bounds a broken fixture, never a fixed sleep.
        if entered.send(()).is_err() || resume.recv_timeout(Duration::from_secs(5)).is_err() {
            return 0;
        }
    }
    call
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ISteamUserStats_GetLeaderboardSortMethod(
    _stats: *mut sys::ISteamUserStats,
    _handle: u64,
) -> sys::ELeaderboardSortMethod {
    sys::ELeaderboardSortMethod::k_ELeaderboardSortMethodDescending
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ISteamUserStats_GetLeaderboardEntryCount(
    _stats: *mut sys::ISteamUserStats,
    _handle: u64,
) -> i32 {
    10_000
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ISteamUserStats_DownloadLeaderboardEntries(
    _stats: *mut sys::ISteamUserStats,
    handle: u64,
    scope: sys::ELeaderboardDataRequest,
    start: i32,
    end: i32,
) -> sys::SteamAPICall_t {
    let mut sdk = SDK.lock().unwrap();
    let sdk = sdk.as_mut().unwrap();
    let Some(download) = sdk.download.take() else {
        return 0;
    };
    if handle != BOARD || download.range != (scope, start, end) {
        return 0;
    }
    let bytes = downloaded_reply(download.entries_handle, download.reported_count);
    if !download.rows.is_empty() {
        sdk.downloaded.insert(
            download.entries_handle,
            Downloaded {
                rows: download.rows,
                read: HashSet::new(),
            },
        );
    }
    sdk.complete(1105, bytes)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SteamAPI_ISteamUserStats_GetDownloadedLeaderboardEntry(
    _stats: *mut sys::ISteamUserStats,
    handle: u64,
    index: i32,
    output: *mut sys::LeaderboardEntry_t,
    details: *mut i32,
    maximum: i32,
) -> bool {
    let mut sdk = SDK.lock().unwrap();
    let sdk = sdk.as_mut().unwrap();
    let Some(download) = sdk.downloaded.get_mut(&handle) else {
        return false;
    };
    let Some(row) = usize::try_from(index)
        .ok()
        .and_then(|index| download.rows.get(index))
        .cloned()
    else {
        return false;
    };
    download.read.insert(index as usize);
    let released = download.read.len() == download.rows.len();
    if released {
        sdk.downloaded.remove(&handle);
    }
    if !row.success || maximum < 0 {
        return false;
    }
    // SAFETY: the tested Rust code supplies initialized native output storage.
    let mut entry: sys::LeaderboardEntry_t = unsafe { std::mem::zeroed() };
    entry.m_steamIDUser.m_steamid.m_unAll64Bits = row.steam_id;
    entry.m_nGlobalRank = row.rank;
    entry.m_nScore = row.score;
    entry.m_cDetails = row.reported_details;
    let copied = row.details.len().min(maximum as usize);
    // SAFETY: the SDK writes no more than the caller's declared buffer capacity.
    unsafe {
        ptr::write_unaligned(output, entry);
        ptr::copy_nonoverlapping(row.details.as_ptr(), details, copied);
    }
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SteamAPI_ISteamUserStats_UploadLeaderboardScore(
    _stats: *mut sys::ISteamUserStats,
    handle: u64,
    method: sys::ELeaderboardUploadScoreMethod,
    score: i32,
    details: *const i32,
    count: i32,
) -> sys::SteamAPICall_t {
    if !(0..=64).contains(&count)
        || handle != BOARD
        || method != sys::ELeaderboardUploadScoreMethod::k_ELeaderboardUploadScoreMethodKeepBest
    {
        return 0;
    }
    // SAFETY: the caller declares count initialized int32 elements for this call.
    let details = unsafe { std::slice::from_raw_parts(details, count as usize) };
    let mut sdk = SDK.lock().unwrap();
    let sdk = sdk.as_mut().unwrap();
    if sdk.upload_expected.take().as_ref() != Some(&(score, details.to_vec())) {
        return 0;
    }
    sdk.complete(1106, uploaded_reply(score))
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_SteamFriends_v017() -> *mut sys::ISteamFriends {
    ptr::NonNull::<sys::ISteamFriends>::dangling().as_ptr()
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ISteamFriends_GetFriendPersonaName(
    _friends: *mut sys::ISteamFriends,
    id: u64,
) -> *const c_char {
    SDK.lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .personas
        .get(&id)
        .map_or(ptr::null(), |name| name.as_ptr())
}

#[unsafe(no_mangle)]
extern "C" fn SteamAPI_ISteamFriends_RequestUserInformation(
    _friends: *mut sys::ISteamFriends,
    id: u64,
    name_only: bool,
) -> bool {
    let mut sdk = SDK.lock().unwrap();
    let sdk = sdk.as_mut().unwrap();
    match sdk.information_request.take() {
        Some((expected_id, pending)) if name_only && id == expected_id => pending,
        _ => false,
    }
}
