use super::*;
use crate::cancellation::CancellationToken;
use std::time::Duration;
use tokio::task::JoinSet;

#[tokio::test]
async fn queued_ocr_error_keeps_pre_deadline_classification() {
    let token = CancellationToken::new();
    let worker_token = token.clone();
    let (completed, wait) = tokio::sync::oneshot::channel();
    let mut join_set = JoinSet::new();
    join_set.spawn(async move {
        let completion = capture_ocr_completion(
            Err::<(), _>(crate::XbergError::Ocr {
                message: "original OCR error".to_string(),
                source: None,
            }),
            Some(&worker_token),
        );
        completed.send(()).unwrap();
        completion
    });
    wait.await.unwrap();
    token.set_deadline(web_time::Instant::now());
    assert!(token.time_limit_reached());

    let (result, expired) = join_set.join_next().await.unwrap().unwrap();
    assert!(matches!(result, Err(crate::XbergError::Ocr { message, .. }) if message == "original OCR error"));
    assert!(expired.is_none());
}

/// A page task that takes `secs` of (paused, virtual) time.
fn slow_pages(secs: &[u64]) -> JoinSet<usize> {
    let mut join_set = JoinSet::new();
    for (page, &secs) in secs.iter().enumerate() {
        join_set.spawn(async move {
            tokio::time::sleep(Duration::from_secs(secs)).await;
            page
        });
    }
    join_set
}

#[tokio::test(start_paused = true)]
async fn cancellation_interrupts_the_wait_for_a_stuck_page_during_soft_stop() {
    let token = CancellationToken::new();
    token.request_stop();
    let mut join_set = JoinSet::new();
    join_set.spawn(std::future::pending::<()>());
    let started = tokio::time::Instant::now();
    let mut abandon_at = None;
    let caller = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(STOP_POLL_INTERVAL * 2).await;
        caller.cancel();
    });

    let outcome = next_page_task(&mut join_set, Some(&token), &mut abandon_at).await;

    assert!(token.is_cancelled());
    assert!(
        started.elapsed() <= STOP_POLL_INTERVAL * 3,
        "cancellation did not interrupt the page wait"
    );
    assert!(matches!(outcome, NextPageTask::Cancelled));
    assert!(join_set.join_next().await.unwrap().unwrap_err().is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn a_batch_without_a_stop_is_awaited_to_its_end() {
    let token = CancellationToken::new();
    let mut join_set = slow_pages(&[1, 60]);
    let mut abandon_at = None;

    let mut finished = Vec::new();
    loop {
        match next_page_task(&mut join_set, Some(&token), &mut abandon_at).await {
            NextPageTask::Finished(page) => finished.push(page.unwrap()),
            NextPageTask::Drained => break,
            NextPageTask::Cancelled => panic!("no cancellation was requested"),
            NextPageTask::Abandoned => panic!("no stop was requested"),
        }
    }
    assert_eq!(finished, [0, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_stop_abandons_the_pages_still_in_flight_after_the_grace_and_keeps_the_finished_ones() {
    let token = CancellationToken::new();
    let mut join_set = slow_pages(&[1, 600]);
    let mut abandon_at = None;
    let started = tokio::time::Instant::now();

    let first = next_page_task(&mut join_set, Some(&token), &mut abandon_at).await;
    assert!(
        matches!(first, NextPageTask::Finished(Ok(0))),
        "the quick page finishes first"
    );

    token.request_stop();
    let second = next_page_task(&mut join_set, Some(&token), &mut abandon_at).await;

    assert!(
        matches!(second, NextPageTask::Abandoned),
        "the slow page must be given up"
    );
    let waited = started.elapsed();
    assert!(
        waited < Duration::from_secs(1) + IN_FLIGHT_PAGE_GRACE + STOP_POLL_INTERVAL * 2,
        "the batch was awaited for {waited:?}, past the in-flight grace"
    );
    assert!(
        join_set.join_next().await.is_none() || join_set.is_empty(),
        "the slow task was aborted"
    );
}

#[tokio::test(start_paused = true)]
async fn a_page_that_finishes_inside_the_grace_after_a_stop_is_kept() {
    let token = CancellationToken::new();
    token.request_stop();
    let mut join_set = slow_pages(&[2]);
    let mut abandon_at = None;

    let outcome = next_page_task(&mut join_set, Some(&token), &mut abandon_at).await;

    assert!(matches!(outcome, NextPageTask::Finished(Ok(0))));
}

#[test]
fn unread_pages_are_recorded_as_failures_with_the_time_limit_error() {
    let token = CancellationToken::new();
    let mut failures = Vec::new();
    let mut errors = ahash::AHashMap::new();

    mark_pages_unread(
        Some(&token),
        [4usize, 2].into_iter(),
        &mut failures,
        &mut errors,
        |page| page == 2,
    );

    assert_eq!(token.first_unread_page(), Some(3));
    assert_eq!(failures.len(), 2);
    assert!(
        failures
            .iter()
            .all(|failure| failure.error == TIME_LIMIT_UNREAD_PAGE_ERROR)
    );
    assert!(matches!(errors.get(&4), Some(crate::XbergError::Timeout { .. })));
    let recovered: Vec<_> = failures
        .iter()
        .map(|failure| (failure.page, failure.recovered))
        .collect();
    assert!(recovered.contains(&(3, true)) && recovered.contains(&(5, false)));
}
