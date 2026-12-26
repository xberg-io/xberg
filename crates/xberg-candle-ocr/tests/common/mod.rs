//! A plain Hugging Face resolver for the network tests; `xberg` supplies the verifying one.

use std::path::PathBuf;

use xberg_candle_ocr::artifacts::{ArtifactRequest, ResolveError};

pub(crate) fn resolve(request: &ArtifactRequest<'_>) -> Result<PathBuf, ResolveError> {
    let api = hf_hub::HFClientBuilder::new().build_sync()?;
    let (owner, name) = hf_hub::split_id(request.repo_id);
    Ok(api
        .model(owner, name)
        .download_file()
        .filename(request.filename)
        .revision(request.revision)
        .send()?)
}
