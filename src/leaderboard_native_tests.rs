//! Native boundary owner: application stand-ins cannot exercise C callback
//! registration, dispatch or extraction. The SDK alone is replaced by the
//! test executable's C symbols; these tests call the production async exports.
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use napi::bindgen_prelude::BigInt;
use steamworks::sys;

use crate::api::leaderboard::leaderboard::{
    download, find, persona_name, request_user_information, upload, Board, DownloadRequest,
};
use crate::leaderboard_test_ffi::{Download, Fixture, Row, ENTRIES, PERSON};

fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

// Poll only at observable native boundaries. There is no executor, timer,
// sleep, simulated Promise implementation or alternate dispatcher here.
fn completed<F: Future>(fixture: &Fixture, future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    assert!(
        poll_once(future.as_mut()).is_pending(),
        "native call must await its result"
    );
    fixture.pump();
    match poll_once(future.as_mut()) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("native callback did not settle the operation"),
    }
}

fn global_request() -> DownloadRequest {
    DownloadRequest {
        scope: "global".to_owned(),
        start: 1,
        end: 100,
    }
}

fn known_board(fixture: &Fixture) -> BigInt {
    completed(fixture, find("ultimate.real.e27.r1".to_owned()))
        .unwrap()
        .unwrap()
        .handle
}

fn started_find() -> Pin<Box<impl Future<Output = napi::Result<Option<Board>>>>> {
    let mut pending = Box::pin(find("ultimate.real.e27.r1".to_owned()));
    assert!(poll_once(pending.as_mut()).is_pending());
    pending
}

fn ready<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    match poll_once(future.as_mut()) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("rejected operation unexpectedly started a native call"),
    }
}

fn rejected<T: std::fmt::Debug>(result: napi::Result<T>, reason: &str) {
    let error = result.expect_err("native boundary accepted an invalid result");
    assert_eq!(error.status, napi::Status::GenericFailure);
    assert!(
        error.reason.contains(reason),
        "unexpected native rejection: {error:?}"
    );
}

#[test]
fn download_rejects_global_reply_larger_than_requested_page() {
    // Regression: accepting the Friends ceiling for Global admits 101 rows
    // despite the public request selecting exactly ranks 1 through 100.
    let fixture = Fixture::new();
    let board = completed(&fixture, find("ultimate.real.e27.r1".to_owned()))
        .unwrap()
        .unwrap();
    fixture.download(Download::global((1..=101).map(Row::ranked).collect()));

    let result = completed(&fixture, download(board.handle, global_request()));

    let error = result.expect_err("Global download accepted 101 rows for a 100-row request");
    assert!(
        error.reason.contains("oversized"),
        "unexpected native rejection: {error:?}"
    );
}

#[test]
fn download_preserves_complete_legal_global_page_and_releases_entries() {
    // Characterisation of the legal boundary before tightening rejection.
    let fixture = Fixture::new();
    let board = completed(&fixture, find("ultimate.real.e27.r1".to_owned()))
        .unwrap()
        .unwrap();
    fixture.download(Download::global((1..=100).map(Row::ranked).collect()));

    let rows = completed(&fixture, download(board.handle, global_request())).unwrap();

    assert_eq!(rows.len(), 100);
    assert_eq!((rows[0].global_rank, rows[99].global_rank), (1, 100));
    assert!(fixture.entries_released(ENTRIES));
}

#[test]
fn find_rejects_wrong_callback_id() {
    let fixture = Fixture::new();
    fixture.corrupt_next_callback(
        1105,
        std::mem::size_of::<sys::LeaderboardFindResult_t>() as u32,
    );

    let result = completed(&fixture, find("ultimate.real.e27.r1".to_owned()));

    rejected(result, "Checked native callback failed");
}

#[test]
fn find_rejects_wrong_callback_size() {
    let fixture = Fixture::new();
    fixture.corrupt_next_callback(
        1104,
        std::mem::size_of::<sys::LeaderboardFindResult_t>() as u32 + 1,
    );

    let result = completed(&fixture, find("ultimate.real.e27.r1".to_owned()));

    rejected(result, "Checked native callback failed");
}

#[test]
fn find_rejects_failed_native_callback_copy() {
    let fixture = Fixture::new();
    fixture.fail_next_copy();

    let result = completed(&fixture, find("ultimate.real.e27.r1".to_owned()));

    rejected(result, "Checked native callback failed");
}

#[test]
fn duplicate_completion_cannot_settle_or_corrupt_later_native_call() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    fixture.expect_upload(73, &[1]);
    let mut pending = Box::pin(upload(handle.clone(), 73, vec![1]));
    assert!(poll_once(pending.as_mut()).is_pending());

    fixture.duplicate_last_completion();
    fixture.pump();
    let result = poll_once(pending.as_mut());

    match result {
        Poll::Ready(result) => assert_eq!(result.unwrap().score, 73),
        Poll::Pending => {
            panic!("duplicate completion prevented delivery of the later native result")
        }
    }
    fixture.expect_upload(74, &[1]);
    assert_eq!(
        completed(&fixture, upload(handle, 74, vec![1]))
            .unwrap()
            .score,
        74
    );
}

#[test]
fn immediately_queued_completion_survives_concurrent_dispatch_and_session_reentry() {
    let fixture = Fixture::new();
    let pump_client = crate::client::get_client();
    let (entered, release) = fixture.pause_next_find();
    let registration = std::thread::spawn(started_find);
    entered
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let (pumping, started) = std::sync::mpsc::channel();

    let dispatcher = std::thread::spawn(move || {
        pumping.send(()).unwrap();
        pump_client.run_callbacks();
    });
    started
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    release.send(()).unwrap();
    let mut result = registration.join().unwrap();
    dispatcher.join().unwrap();

    match poll_once(result.as_mut()) {
        Poll::Ready(result) => assert_eq!(result.unwrap().unwrap().handle.get_u64().1, 41),
        Poll::Pending => panic!("immediate native completion was lost during registration"),
    }
}

#[test]
fn find_distinguishes_missing_board_from_callback_failure() {
    let fixture = Fixture::new();
    fixture.found(0);

    let board = completed(&fixture, find("ultimate.real.e27.r1".to_owned())).unwrap();

    assert!(board.is_none());
}

#[test]
fn find_rejects_invalid_native_boolean() {
    let fixture = Fixture::new();
    fixture.found(2);

    let result = completed(&fixture, find("ultimate.real.e27.r1".to_owned()));

    rejected(result, "Invalid native boolean");
}

#[test]
fn download_rejects_unreadable_entries_handle() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    // A non-empty callback must identify readable native entries. The SDK
    // does not promise a nonzero entries handle for a successful empty reply.
    fixture.download(Download {
        entries_handle: 0,
        reported_count: 1,
        ..Download::global(Vec::new())
    });

    let result = completed(&fixture, download(handle, global_request()));

    rejected(result, "entry extraction failed");
}

#[test]
fn download_rejects_negative_native_entry_count() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    fixture.download(Download {
        reported_count: -1,
        ..Download::global(Vec::new())
    });

    let result = completed(&fixture, download(handle, global_request()));

    rejected(result, "oversized");
}

#[test]
fn download_preserves_all_64_signed_details() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    let row = Row {
        details: vec![i32::MIN; 64],
        reported_details: 64,
        ..Row::ranked(1)
    };
    fixture.download(Download::global(vec![row]));

    let rows = completed(&fixture, download(handle, global_request())).unwrap();

    assert_eq!(rows[0].details, vec![i32::MIN; 64]);
    assert!(fixture.entries_released(ENTRIES));
}

#[test]
fn download_rejects_65_details_and_consumes_remaining_entries() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    let invalid = Row {
        reported_details: 65,
        ..Row::ranked(1)
    };
    fixture.download(Download::global(vec![invalid, Row::ranked(2)]));

    let result = completed(&fixture, download(handle, global_request()));

    rejected(result, "entry extraction failed");
    assert!(fixture.entries_released(ENTRIES));
}

#[test]
fn download_consumes_remaining_entries_after_native_extraction_failure() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    let failed = Row {
        success: false,
        ..Row::ranked(1)
    };
    fixture.download(Download::global(vec![failed, Row::ranked(2)]));

    let result = completed(&fixture, download(handle, global_request()));

    rejected(result, "entry extraction failed");
    assert!(fixture.entries_released(ENTRIES));
}

#[test]
fn download_accepts_4096_friends_without_renumbering_global_ranks() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    let range = (
        sys::ELeaderboardDataRequest::k_ELeaderboardDataRequestFriends,
        1,
        100,
    );
    fixture.download(Download {
        range,
        ..Download::global((1001..=5096).map(Row::ranked).collect())
    });
    let request = DownloadRequest {
        scope: "friends".to_owned(),
        start: 1,
        end: 100,
    };

    let rows = completed(&fixture, download(handle, request)).unwrap();

    assert_eq!(rows.len(), 4096);
    assert_eq!((rows[0].global_rank, rows[4095].global_rank), (1001, 5096));
    assert!(fixture.entries_released(ENTRIES));
}

#[test]
fn download_rejects_4097_friends() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    let range = (
        sys::ELeaderboardDataRequest::k_ELeaderboardDataRequestFriends,
        1,
        100,
    );
    fixture.download(Download {
        range,
        ..Download::global((1..=4097).map(Row::ranked).collect())
    });
    let request = DownloadRequest {
        scope: "friends".to_owned(),
        start: 1,
        end: 100,
    };

    let result = completed(&fixture, download(handle, request));

    rejected(result, "oversized");
}

#[test]
fn download_keeps_signed_around_user_offsets_at_native_boundary() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    let range = (
        sys::ELeaderboardDataRequest::k_ELeaderboardDataRequestGlobalAroundUser,
        -49,
        50,
    );
    fixture.download(Download {
        range,
        ..Download::global(vec![Row::ranked(137)])
    });
    let request = DownloadRequest {
        scope: "aroundUser".to_owned(),
        start: -49,
        end: 50,
    };

    let rows = completed(&fixture, download(handle, request)).unwrap();

    assert_eq!((rows.len(), rows[0].global_rank), (1, 137));
}

#[test]
fn download_preserves_exact_own_standing() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    let range = (
        sys::ELeaderboardDataRequest::k_ELeaderboardDataRequestGlobalAroundUser,
        0,
        0,
    );
    let own = Row {
        steam_id: PERSON,
        ..Row::ranked(137)
    };
    fixture.download(Download {
        range,
        ..Download::global(vec![own])
    });
    let request = DownloadRequest {
        scope: "aroundUser".to_owned(),
        start: 0,
        end: 0,
    };

    let rows = completed(&fixture, download(handle, request)).unwrap();

    assert_eq!(
        (
            rows.len(),
            rows[0].global_rank,
            rows[0].steam_id.get_u64().1
        ),
        (1, 137, PERSON)
    );
}

#[test]
fn download_rejects_multiple_entries_for_own_standing_request() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    let range = (
        sys::ELeaderboardDataRequest::k_ELeaderboardDataRequestGlobalAroundUser,
        0,
        0,
    );
    fixture.download(Download {
        range,
        ..Download::global(vec![Row::ranked(137), Row::ranked(138)])
    });
    let request = DownloadRequest {
        scope: "aroundUser".to_owned(),
        start: 0,
        end: 0,
    };

    let result = completed(&fixture, download(handle, request));

    rejected(result, "oversized");
}

#[test]
fn upload_uses_keep_best_and_preserves_64_details_and_native_ranks() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    fixture.expect_upload(73, &[i32::MAX; 64]);

    let result = completed(&fixture, upload(handle, 73, vec![i32::MAX; 64])).unwrap();

    assert!(result.changed);
    assert_eq!(
        (
            result.score,
            result.global_rank,
            result.previous_global_rank
        ),
        (73, 5, 8)
    );
}

#[test]
fn upload_rejects_65_details_before_starting_native_call() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);

    let result = ready(upload(handle, 73, vec![1; 65]));

    rejected(result, "Too many leaderboard details");
}

#[test]
fn upload_retains_single_flight_owner_after_consumer_is_dropped() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    fixture.expect_upload(73, &[1]);
    let mut abandoned = Box::pin(upload(handle.clone(), 73, vec![1]));
    assert!(poll_once(abandoned.as_mut()).is_pending());

    drop(abandoned);
    rejected(
        ready(upload(handle.clone(), 74, vec![1])),
        "still outstanding",
    );
    fixture.pump();
    fixture.expect_upload(74, &[1]);
    let result = completed(&fixture, upload(handle, 74, vec![1])).unwrap();

    assert_eq!(result.score, 74);
}

#[test]
fn upload_releases_owner_when_native_call_cannot_be_registered() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    fixture.expect_upload(73, &[1]);
    fixture.fail_next_start();

    rejected(
        ready(upload(handle.clone(), 73, vec![1])),
        "registration failed",
    );
    fixture.expect_upload(74, &[1]);
    let result = completed(&fixture, upload(handle, 74, vec![1])).unwrap();

    assert_eq!(result.score, 74);
}

#[test]
fn download_rejects_handle_from_retired_session() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    fixture.replace_session();

    let result = ready(download(handle, global_request()));

    rejected(result, "another session");
}

#[test]
fn retirement_settles_pending_result_without_native_completion() {
    let _fixture = Fixture::new();
    let mut pending = Box::pin(find("ultimate.real.e27.r1".to_owned()));
    assert!(poll_once(pending.as_mut()).is_pending());

    crate::client::drop_client().unwrap();
    let result = poll_once(pending.as_mut());

    match result {
        Poll::Ready(result) => rejected(result, "ended"),
        Poll::Pending => panic!("Retired session left a native result pending"),
    }
}

#[test]
fn reinitialisation_preserves_workshop_interface_while_progress_is_running() {
    let fixture = Fixture::new();
    let watch = fixture.workshop_watch();
    let (entered, release) = fixture.pause_next_progress();
    let running = std::thread::spawn(move || watch.progress());
    entered
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();

    let replacing = crate::init(None);
    release.send(()).unwrap();
    let progress = running.join().unwrap();

    assert!(
        replacing.is_err(),
        "Reinitialisation freed Steam while Workshop progress was in use"
    );
    assert_eq!(
        progress,
        (steamworks::UpdateStatus::UploadingContent, 7, 10)
    );
}

// A live SDK borrower prevents retirement. Cancelling it by force would free
// pointers used by Workshop/auth workers and prematurely release native uploads.
#[test]
fn rejected_retirement_keeps_pending_upload_owned_until_native_completion() {
    let fixture = Fixture::new();
    let handle = known_board(&fixture);
    let retained = crate::client::get_client();
    fixture.expect_upload(73, &[1]);
    let mut pending = Box::pin(upload(handle.clone(), 73, vec![1]));
    assert!(poll_once(pending.as_mut()).is_pending());

    let retirement = crate::client::drop_client();
    let competing = ready(upload(handle, 74, vec![1]));

    assert!(retirement.is_err());
    rejected(competing, "outstanding");
    assert!(poll_once(pending.as_mut()).is_pending());
    drop(retained);
    fixture.pump();
    assert_eq!(ready(pending).unwrap().score, 73);
}

#[test]
fn replacement_waits_for_retained_sdk_users_then_keeps_its_own_lifetime() {
    let fixture = Fixture::new();
    let retained = crate::client::get_client();

    let early = crate::init(None);
    assert!(early.is_err());
    assert!(completed(&fixture, find("ultimate.real.e27.r1".to_owned()))
        .unwrap()
        .is_some());
    drop(retained);
    fixture.replace_session();
    let current = completed(&fixture, find("ultimate.real.e27.r1".to_owned())).unwrap();

    assert!(current.is_some());
}

#[test]
fn persona_remains_unavailable_until_sdk_has_completed_name_only_request() {
    let fixture = Fixture::new();
    fixture.persona(PERSON, b"[pending]");
    fixture.information_request(PERSON, true);

    let before = persona_name(PERSON.into()).unwrap();
    let requested = request_user_information(PERSON.into()).unwrap();
    fixture.persona(PERSON, "François".as_bytes());
    let after = persona_name(PERSON.into()).unwrap();

    assert_eq!(
        (before, requested, after),
        (None, true, Some("François".to_owned()))
    );
}

#[test]
fn persona_missing_native_pointer_returns_unavailable() {
    let _fixture = Fixture::new();

    let name = persona_name(PERSON.into()).unwrap();

    assert_eq!(name, None);
}

#[test]
fn persona_preserves_false_request_result_for_already_cached_name() {
    let fixture = Fixture::new();
    fixture.persona(PERSON, b"Arno");
    fixture.information_request(PERSON, false);

    let requested = request_user_information(PERSON.into()).unwrap();
    let name = persona_name(PERSON.into()).unwrap();

    assert_eq!((requested, name), (false, Some("Arno".to_owned())));
}

#[test]
fn persona_rejects_invalid_utf8_without_guessing_name() {
    let fixture = Fixture::new();
    fixture.persona(PERSON, &[0xff]);

    let result = persona_name(PERSON.into());

    rejected(result, "Invalid Steam persona name");
}

#[test]
fn persona_rejects_oversized_native_name() {
    let fixture = Fixture::new();
    fixture.persona(PERSON, &[b'a'; 1025]);

    let result = persona_name(PERSON.into());

    rejected(result, "Oversized Steam persona name");
}

#[test]
fn persona_rejects_identifier_outside_lossless_uint64() {
    let _fixture = Fixture::new();
    let id = BigInt {
        sign_bit: false,
        words: vec![1, 1],
    };

    let result = persona_name(id);

    rejected(result, "positive lossless uint64");
}
