//! Keep request configuration and large payloads in the configured object store.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use futures::{FutureExt, future::BoxFuture};
use prost::Message;
use serde_json::Value;
use temporalio_common::data_converters::{
    DataConverter, DefaultFailureConverter, PayloadCodec, PayloadConversionError, PayloadConverter,
    SerializationContextData,
};
use temporalio_common::protos::temporal::api::common::v1::Payload;
use uuid::Uuid;

use crate::storage::BlobStore;

const REFERENCE_ENCODING: &[u8] = b"binary/xberg-s3-reference-v1";
const MAX_INLINE_BYTES: usize = 64 * 1024;

pub(crate) fn data_converter(store: Arc<dyn BlobStore>) -> DataConverter {
    DataConverter::new(
        PayloadConverter::default(),
        DefaultFailureConverter::default(),
        S3PayloadCodec { store },
    )
}

struct S3PayloadCodec {
    store: Arc<dyn BlobStore>,
}

fn includes_request_config(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| {
            matches!(key.as_str(), "config" | "config_override")
                || key.ends_with("_config_json")
                || includes_request_config(value)
        }),
        Value::Array(items) => items.iter().any(includes_request_config),
        _ => false,
    }
}

fn needs_offloading(payload: &Payload) -> bool {
    payload.data.len() >= MAX_INLINE_BYTES
        || (payload
            .metadata
            .get("encoding")
            .is_some_and(|encoding| encoding == b"json/plain")
            && serde_json::from_slice::<Value>(&payload.data).is_ok_and(|value| includes_request_config(&value)))
}

fn is_reference(payload: &Payload) -> bool {
    payload
        .metadata
        .get("encoding")
        .is_some_and(|encoding| encoding == REFERENCE_ENCODING)
}

fn codec_error(error: impl std::error::Error + Send + Sync + 'static) -> PayloadConversionError {
    PayloadConversionError::EncodingError(Box::new(error))
}

impl PayloadCodec for S3PayloadCodec {
    fn encode(
        &self,
        _context: &SerializationContextData,
        mut payloads: Vec<Payload>,
    ) -> BoxFuture<'static, Result<Vec<Payload>, PayloadConversionError>> {
        let store = Arc::clone(&self.store);
        async move {
            for payload in &mut payloads {
                if is_reference(payload) || !needs_offloading(payload) {
                    continue;
                }
                let id = Uuid::new_v4();
                store
                    .put_bytes(&format!("payloads/v1/{id}"), Bytes::from(payload.encode_to_vec()))
                    .await
                    .map_err(codec_error)?;
                *payload = Payload {
                    metadata: HashMap::from([("encoding".to_owned(), REFERENCE_ENCODING.to_vec())]),
                    data: id.to_string().into_bytes(),
                    ..Default::default()
                };
            }
            Ok(payloads)
        }
        .boxed()
    }

    fn decode(
        &self,
        _context: &SerializationContextData,
        mut payloads: Vec<Payload>,
    ) -> BoxFuture<'static, Result<Vec<Payload>, PayloadConversionError>> {
        let store = Arc::clone(&self.store);
        async move {
            for payload in &mut payloads {
                if !is_reference(payload) {
                    continue;
                }
                let id =
                    Uuid::parse_str(std::str::from_utf8(&payload.data).map_err(codec_error)?).map_err(codec_error)?;
                let bytes = store
                    .get_bytes(&format!("payloads/v1/{id}"))
                    .await
                    .map_err(codec_error)?;
                *payload = Payload::decode(bytes).map_err(codec_error)?;
            }
            Ok(payloads)
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::ObjectStoreBlobStore;

    #[tokio::test]
    async fn offloads_request_config_and_decodes_legacy_payloads() {
        let store = Arc::new(ObjectStoreBlobStore::in_memory("test-bucket"));
        let codec = S3PayloadCodec { store: store.clone() };
        let context = SerializationContextData::None;
        let json = |data: &[u8]| Payload {
            metadata: HashMap::from([("encoding".to_owned(), b"json/plain".to_vec())]),
            data: data.to_vec(),
            ..Default::default()
        };
        let request = json(br#"{"document":{"config":{"api_key":"synthetic-secret"}}}"#);
        let legacy = json(br#"{"result_s3_uri":"s3://test-bucket/result"}"#);
        let encoded = codec
            .encode(&context, vec![request.clone(), legacy.clone()])
            .await
            .unwrap();
        assert!(is_reference(&encoded[0]));
        assert_eq!(encoded[1], legacy);
        assert_eq!(store.list_prefix("payloads/v1").await.unwrap().len(), 1);
        assert_eq!(codec.decode(&context, encoded).await.unwrap(), vec![request, legacy]);
    }
}
