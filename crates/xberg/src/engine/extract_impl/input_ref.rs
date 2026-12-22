use crate::core::config::{ExtractInput, ExtractInputWithOptions};

pub(in crate::engine) trait BatchInputRef: Send + 'static {
    fn input(&self) -> &ExtractInput;
    fn into_input(self) -> ExtractInput;
    fn pdf_page_limit(&self) -> Option<i64> {
        None
    }
    fn use_layout_for_markdown(&self) -> Option<bool>;
}

impl BatchInputRef for ExtractInput {
    fn input(&self) -> &ExtractInput {
        self
    }

    fn into_input(self) -> ExtractInput {
        self
    }

    fn use_layout_for_markdown(&self) -> Option<bool> {
        self.use_layout_for_markdown
    }
}

impl BatchInputRef for ExtractInputWithOptions {
    fn input(&self) -> &ExtractInput {
        &self.input
    }

    fn into_input(self) -> ExtractInput {
        self.input
    }

    fn pdf_page_limit(&self) -> Option<i64> {
        self.pdf_page_limit
    }

    fn use_layout_for_markdown(&self) -> Option<bool> {
        self.use_layout_for_markdown.or(self.input.use_layout_for_markdown)
    }
}
