//! The parallel read route, for targets with OS threads.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;
use tokio::task::JoinSet;
impl PageOcrContext<'_> {
    /// Read every page of the batch on its own task.
    pub(super) async fn read_pages_in_parallel(
        &mut self,
        batch_start: usize,
        rendered: &RenderedBatch<'_>,
        reads: &mut BatchReads,
    ) -> OcrRunResult<()> {
        let batch_slice = rendered.slice.as_deref();
        let encoded = rendered.encoded.as_slice();
        let mut join_set = JoinSet::new();
        #[cfg(feature = "pdf")]
        let stop_token = document_page_loop_token(self.config, self.content, self.detached_page.is_some());
        for page in encoded {
            let task = self.prepare_page_read(batch_start, page, batch_slice)?;
            let task = crate::engine::seams::inherit_progress(read_page(task));
            // A read that fails once the deadline has passed was cut off by it, so the page
            // counts as unread. The task notes this as it ends: a later join could not. ~keep
            #[cfg(feature = "pdf")]
            let task = {
                let deadline_token = stop_token.cloned();
                async move {
                    let read = task.await;
                    let failed = matches!(&read.result, Err(error) if !matches!(error, crate::XbergError::Cancelled));
                    let cut_off = failed && deadline_token.is_some_and(|token| token.deadline_elapsed());
                    (read, cut_off)
                }
            };
            join_set.spawn(crate::core::extractor::cacheability::inherit(task));
        }
        #[cfg(feature = "pdf")]
        let mut abandon_at = None;
        loop {
            // A page without a result when this loop ends is unread. ~keep
            #[cfg(feature = "pdf")]
            let join_result = match next_page_task(&mut join_set, stop_token, &mut abandon_at).await {
                NextPageTask::Finished(join_result) => join_result,
                NextPageTask::Cancelled => return Err(crate::XbergError::Cancelled.into()),
                NextPageTask::Abandoned | NextPageTask::Drained => break,
            };
            #[cfg(not(feature = "pdf"))]
            let Some(join_result) = join_set.join_next().await else {
                break;
            };
            let joined = join_result.map_err(crate::core::runtime::join_error)?;
            #[cfg(feature = "pdf")]
            let (joined, cut_off) = joined;
            #[cfg(feature = "pdf")]
            if cut_off {
                continue;
            }
            self.record_page_read(batch_start, encoded, joined, reads).await?;
        }
        Ok(())
    }
}
