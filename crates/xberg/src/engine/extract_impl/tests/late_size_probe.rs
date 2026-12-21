use super::*;

/// A task that holds the only blocking thread keeps the size probe from starting, so the budget
/// runs out on the real clock. The unprobed input keeps its slot and the others are sorted around it.
#[test]
fn batch_scheduler_keeps_the_slot_of_an_input_whose_size_probe_is_late() {
    let directory = tempdir().unwrap();
    let large_path = directory.path().join("large.pdf");
    File::create(&large_path).unwrap().write_all(&[0; 32]).unwrap();
    let pending = [
        (
            0,
            ExtractInput::from_bytes([0].to_vec(), "application/pdf", None),
            "small",
        ),
        (1, ExtractInput::from_uri(large_path.to_string_lossy()), "large"),
        (
            2,
            ExtractInput::from_bytes([0; 8].to_vec(), "application/pdf", None),
            "medium",
        ),
    ]
    .into_iter()
    .map(|(index, input, source)| (index, input, source.to_string()))
    .collect();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    // Dropped before the runtime, which waits for the blocking task, also when the test panics.
    let (release, held) = std::sync::mpsc::channel::<()>();
    runtime.spawn_blocking(move || held.recv());

    let scheduled = runtime.block_on(prioritize_pending_batch_items(pending, &ExtractionConfig::default()));
    drop(release);

    assert_eq!(
        scheduled.iter().map(|(index, _, _)| *index).collect::<Vec<_>>(),
        [2, 1, 0]
    );
}
