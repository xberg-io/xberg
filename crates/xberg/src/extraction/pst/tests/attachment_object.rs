use super::*;
use crate::extraction::pst::attachments::attachment_row;
use outlook_pst::messaging::attachment::{Attachment as PstAttachment, AttachmentData, AttachmentProperties};

struct BinaryAttachmentObject {
    properties: AttachmentProperties,
    data: AttachmentData,
}

impl PstAttachment for BinaryAttachmentObject {
    fn message(&self) -> Rc<dyn PstMessage> {
        unimplemented!("not read by attachment extraction")
    }

    fn properties(&self) -> &AttachmentProperties {
        &self.properties
    }

    fn data(&self) -> Option<&AttachmentData> {
        Some(&self.data)
    }
}

#[test]
fn should_take_attachment_data_from_the_attachment_object() {
    let object = Rc::new(BinaryAttachmentObject {
        properties: AttachmentProperties::default(),
        data: AttachmentData::Binary(BinaryValue::new(b"%PDF-1.7".to_vec())),
    });
    let mut warnings = Vec::new();
    let row = attachment_row(object, Some("report.pdf".to_string()), 1024, "Inbox", &mut warnings);

    let mut budget = PstBudget::new(&SecurityLimits::default());
    let message = admit_message(&mut budget, plain_message(), [row]).expect("the message fits");

    let attachment = &message.attachments[0];
    assert_eq!(attachment.filename.as_deref(), Some("report.pdf"));
    assert_eq!(attachment.mime_type.as_deref(), Some("application/pdf"));
    assert_eq!(attachment.size, Some(8));
    assert_eq!(attachment.data.as_deref(), Some(&b"%PDF-1.7"[..]));
    assert!(warnings.is_empty(), "{warnings:?}");
}
