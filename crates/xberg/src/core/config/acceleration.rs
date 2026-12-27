//! Acceleration configuration for ONNX Runtime execution providers.

use serde::{Deserialize, Serialize};

/// Hardware acceleration configuration for ONNX Runtime models.
///
/// Controls which execution provider (CPU, CoreML, CUDA, TensorRT) is used
/// for inference in layout detection and embedding generation.
///
/// # Example
///
/// ```rust
/// use xberg::AccelerationConfig;
///
/// // Auto-select: CoreML on macOS, CUDA on Linux, CPU elsewhere
/// let config = AccelerationConfig::default();
///
/// // Force CPU only
/// let config = AccelerationConfig {
///     provider: xberg::ExecutionProviderType::Cpu,
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AccelerationConfig {
    /// Execution provider to use for ONNX inference.
    #[serde(default)]
    pub provider: ExecutionProviderType,

    /// GPU device ID (for CUDA/TensorRT). Ignored for CPU/CoreML/Auto.
    #[serde(default)]
    pub device_id: u32,
}

/// ONNX Runtime execution provider type.
///
/// Determines which hardware backend is used for model inference.
/// `Auto` (default) selects the best available provider per platform.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionProviderType {
    /// Auto-select: CoreML on macOS, CUDA on Linux, CPU elsewhere.
    #[default]
    Auto,
    /// CPU execution provider (always available).
    Cpu,
    /// Apple CoreML (macOS/iOS Neural Engine + GPU).
    CoreMl,
    /// NVIDIA CUDA GPU acceleration.
    Cuda,
    /// NVIDIA TensorRT (optimized CUDA inference).
    TensorRt,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_and_write_lowercase_provider_names() {
        for (name, provider) in [
            ("auto", ExecutionProviderType::Auto),
            ("cpu", ExecutionProviderType::Cpu),
            ("coreml", ExecutionProviderType::CoreMl),
            ("cuda", ExecutionProviderType::Cuda),
            ("tensorrt", ExecutionProviderType::TensorRt),
        ] {
            let json = serde_json::Value::String(name.to_string());
            let parsed: ExecutionProviderType = serde_json::from_value(json.clone()).expect("provider name parses");
            assert_eq!(parsed, provider);
            assert_eq!(serde_json::to_value(parsed).expect("provider serializes"), json);
        }
    }
}
