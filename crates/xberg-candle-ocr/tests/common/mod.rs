//! A plain Hugging Face resolver for the network tests; `xberg` supplies the verifying one.

use std::path::PathBuf;

use xberg_candle_ocr::artifacts::ArtifactRequest;

pub(crate) fn resolve(request: &ArtifactRequest<'_>) -> Result<PathBuf, String> {
    let api = hf_hub::HFClientBuilder::new()
        .build_sync()
        .map_err(|error| error.to_string())?;
    let (owner, name) = hf_hub::split_id(request.repo_id);
    api.model(owner, name)
        .download_file()
        .filename(request.filename)
        .revision(request.revision)
        .send()
        .map_err(|error| error.to_string())
}
