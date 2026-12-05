use crate::gguf::GgufMetadata;

/// Nominal K/V payload sizes derived from file-declared model shape fields.
/// These exclude quantization scales, padding, alignment, allocator overhead, and runtime buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KvCacheEstimate {
    pub context_tokens: u64,
    pub layers: u64,
    pub kv_heads: u64,
    pub head_dimension: u64,
    pub q4_payload_bytes: u64,
    pub fp16_payload_bytes: u64,
}

/// Estimate nominal K/V payload at the requested context length using GGUF metadata only.
/// Q4 assumes 4 packed bits per scalar; FP16 assumes 2 bytes per scalar.
/// Returns `None` for missing, inconsistent, zero, or overflowing shape values.
pub fn estimate_kv_cache(metadata: &GgufMetadata, context_tokens: u64) -> Option<KvCacheEstimate> {
    if context_tokens == 0 {
        return None;
    }

    let embedding_length = metadata.embedding_length?;
    let layers = metadata.block_count?;
    let attention_heads = metadata.attention_head_count?;
    let kv_heads = metadata.attention_head_count_kv?;
    if embedding_length == 0
        || layers == 0
        || attention_heads == 0
        || kv_heads == 0
        || kv_heads > attention_heads
        || embedding_length % attention_heads != 0
    {
        return None;
    }

    let head_dimension = embedding_length / attention_heads;
    if head_dimension == 0 {
        return None;
    }

    // One key and one value scalar for each layer, KV head, head dimension, and token.
    let scalar_count = layers
        .checked_mul(kv_heads)?
        .checked_mul(head_dimension)?
        .checked_mul(context_tokens)?
        .checked_mul(2)?;
    let q4_payload_bytes = scalar_count.checked_add(1)?.checked_div(2)?;
    let fp16_payload_bytes = scalar_count.checked_mul(2)?;

    Some(KvCacheEstimate {
        context_tokens,
        layers,
        kv_heads,
        head_dimension,
        q4_payload_bytes,
        fp16_payload_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata() -> GgufMetadata {
        GgufMetadata {
            name: None,
            architecture: Some("llama".to_string()),
            context_length: Some(8192),
            embedding_length: Some(4096),
            block_count: Some(32),
            attention_head_count: Some(32),
            attention_head_count_kv: Some(8),
            declared_file_type: None,
            quantization_version: None,
            alignment: None,
        }
    }

    #[test]
    fn estimates_nominal_q4_and_fp16_payloads_from_shape_metadata() {
        let estimate = estimate_kv_cache(&metadata(), 2048).unwrap();
        assert_eq!(estimate.head_dimension, 128);
        assert_eq!(estimate.q4_payload_bytes, 64 * 1024 * 1024);
        assert_eq!(estimate.fp16_payload_bytes, 256 * 1024 * 1024);
    }

    #[test]
    fn missing_or_inconsistent_shape_metadata_stays_unknown() {
        let mut missing = metadata();
        missing.attention_head_count_kv = None;
        assert!(estimate_kv_cache(&missing, 2048).is_none());

        let mut inconsistent = metadata();
        inconsistent.embedding_length = Some(4095);
        assert!(estimate_kv_cache(&inconsistent, 2048).is_none());

        let mut invalid_heads = metadata();
        invalid_heads.attention_head_count_kv = Some(33);
        assert!(estimate_kv_cache(&invalid_heads, 2048).is_none());
    }

    #[test]
    fn zero_context_and_overflow_are_not_reported_as_estimates() {
        assert!(estimate_kv_cache(&metadata(), 0).is_none());

        let mut huge = metadata();
        huge.block_count = Some(u64::MAX);
        assert!(estimate_kv_cache(&huge, 8192).is_none());
    }
}
