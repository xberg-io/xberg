use super::*;

#[tokio::test]
async fn region_tasks_use_the_operation_client() {
    use crate::llm::transport::scoped;
    use crate::llm::transport::test_client::{RecordingClient, provider};

    let client = RecordingClient::new("a figure");
    let (_server, llm) = provider("unused", 0).await;
    let requests = [0, 1].map(|region| {
        Ok(VlmRequest::region(
            b"png".to_vec(),
            (0, region),
            RegionKind::Figure,
            None,
        ))
    });

    let answers = scoped(
        client.slot(),
        ask_vlm_many(VlmBatchKind::Region, requests.into_iter(), &llm, 2),
    )
    .await;

    let answers: Vec<String> = answers
        .into_iter()
        .map(|(answer, _, _)| answer.expect("region answer"))
        .collect();
    assert_eq!(answers, ["a figure", "a figure"]);
    assert_eq!(client.sources(), ["vlm_ocr", "vlm_ocr"]);
}

#[tokio::test]
async fn a_table_answer_the_client_reports_as_cut_off_is_refused() {
    use crate::llm::transport::scoped;
    use crate::llm::transport::test_client::{RecordingClient, provider};

    let client = RecordingClient::stopping("| a |", "length", None);
    let (_server, llm) = provider("unused", 0).await;
    let request = VlmRequest::region(b"png".to_vec(), (0, 0), RegionKind::DenseTable, None);

    let (answer, _usage) = scoped(client.slot(), ask_vlm_one(&request, &llm)).await;
    let error = answer.expect_err("a cut-off table answer");

    assert_eq!(
        error.to_string(),
        "OCR error: VLM answer cut off at max_tokens=None (finish_reason=length); keeping the text layer"
    );
    assert_eq!(client.sources(), ["vlm_ocr"]);
}
