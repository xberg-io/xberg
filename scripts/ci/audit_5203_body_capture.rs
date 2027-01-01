// Scratch-only overlay appended to the MSG parser by the proof workflow.
std::thread_local! {
    static AUDIT_5203_ROOT_RTF: std::cell::RefCell<Option<std::result::Result<Option<String>, ()>>> =
        const { std::cell::RefCell::new(None) };
}

fn audit_5203_capture_rtf(message_root: &str, body: Option<&str>) {
    if !message_root.is_empty() {
        return;
    }
    let body = match body {
        Some(text) if text.len() > 16 * 1024 * 1024 => Err(()),
        body => Ok(body.map(str::to_owned)),
    };
    AUDIT_5203_ROOT_RTF.with(|slot| *slot.borrow_mut() = Some(body));
}

pub(crate) fn audit_5203_take_root_rtf() -> Option<Option<String>> {
    AUDIT_5203_ROOT_RTF.with(|slot| slot.borrow_mut().take()?.ok())
}
