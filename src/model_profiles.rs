use crate::gguf::GgufMetadata;
use std::path::Path;

#[derive(Debug, Clone, Copy)]
pub struct SamplingPreset {
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: u32,
    pub min_p: f32,
    pub presence_penalty: Option<f32>,
    pub repetition_penalty: Option<f32>,
}

#[derive(Debug, Clone, Copy)]
pub struct ModelProfile {
    pub id: &'static str,
    pub display_name: &'static str,
    pub purpose: &'static str,
    pub expected_filename: &'static str,
    pub upstream_repository: &'static str,
    pub upstream_file_size: &'static str,
    pub architecture: &'static str,
    pub parameter_count: &'static str,
    pub license: &'static str,
    pub upstream_context_length: u32,
    pub default_context_length: u32,
    pub default_output_tokens: u32,
    pub default_cpu_threads: u32,
    pub sampling: SamplingPreset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeGate {
    /// The pinned source has an architecture path; this exact artifact and app behavior are untested.
    RuntimeCodePresentUnverified,
    /// Keep visible in the catalog, but do not imply generation support in this build.
    MetadataOnly,
    /// The name denotes several different candidates; it is not one selected checkpoint.
    AmbiguousTarget,
    /// A watch-list item that must be refreshed against current public releases.
    RollingDiscovery,
}

#[derive(Debug, Clone, Copy)]
pub struct TargetModelProfile {
    pub id: &'static str,
    pub display_name: &'static str,
    pub canonical_checkpoint: &'static str,
    /// Preferred repository for browsing, not a claim that its files run in this app.
    pub preferred_gguf_repository: Option<&'static str>,
    pub hub_search_query: &'static str,
    pub license: &'static str,
    pub runtime_gate: RuntimeGate,
    pub gate_note: &'static str,
    pub quantization_preference: &'static str,
}

/// Exact intended target families and the best currently verified public candidates.
/// The catalog never treats these entries as proof of fit, runtime support, or quality.
pub const TARGET_MODEL_PROFILES: &[TargetModelProfile] = &[
    TargetModelProfile {
        id: "gemma-4-26b-a4b",
        display_name: "Gemma 4 26B A4B",
        canonical_checkpoint: "google/gemma-4-26B-A4B-it",
        preferred_gguf_repository: Some("unsloth/gemma-4-26B-A4B-it-GGUF"),
        hub_search_query: "gemma-4-26B-A4B-it",
        license: "Apache-2.0",
        runtime_gate: RuntimeGate::RuntimeCodePresentUnverified,
        gate_note: "Pinned llama.cpp has Gemma 4 architecture code; this app's multimodal path and exact GGUF have not been validated.",
        quantization_preference: "Prefer Unsloth UD files; show i1/IQ importance-matrix and other quants as distinct alternatives when found.",
    },
    TargetModelProfile {
        id: "diffusiongemma-26b-a4b",
        display_name: "DiffusionGemma 26B A4B",
        canonical_checkpoint: "google/diffusiongemma-26B-A4B-it",
        preferred_gguf_repository: Some("unsloth/diffusiongemma-26B-A4B-it-GGUF"),
        hub_search_query: "diffusiongemma-26B-A4B-it",
        license: "Apache-2.0",
        runtime_gate: RuntimeGate::MetadataOnly,
        gate_note: "A public Unsloth GGUF repository exists, but the pinned runtime lacks the diffusion architecture and sampler; metadata-only.",
        quantization_preference: "No UD quant was listed in the reviewed repository; retain its standard quants as clearly labeled browsing alternatives only.",
    },
    TargetModelProfile {
        id: "lfm2-5-24b-a2b",
        display_name: "LFM2.5 24B A2B",
        canonical_checkpoint: "LiquidAI/LFM2.5-24B-A2B",
        preferred_gguf_repository: Some("unsloth/LFM2.5-24B-A2B-GGUF"),
        hub_search_query: "LFM2.5-24B-A2B",
        license: "Liquid AI license (check model card)",
        runtime_gate: RuntimeGate::RuntimeCodePresentUnverified,
        gate_note: "Pinned llama.cpp contains LFM2-MoE code; the 24B artifact, memory needs, and target-device behavior are untested.",
        quantization_preference: "Prefer Unsloth UD (including UD-IQ where listed); i1/IQ and publisher quants remain separately labeled alternatives.",
    },
    TargetModelProfile {
        id: "gemma-4-12b",
        display_name: "Gemma 4 12B",
        canonical_checkpoint: "google/gemma-4-12B-it",
        preferred_gguf_repository: Some("unsloth/gemma-4-12b-it-GGUF"),
        hub_search_query: "gemma-4-12B-it",
        license: "Apache-2.0",
        runtime_gate: RuntimeGate::RuntimeCodePresentUnverified,
        gate_note: "Pinned llama.cpp has Gemma 4 support; exact GGUF and app-level multimodal behavior are unvalidated.",
        quantization_preference: "Prefer Unsloth UD files; surface i1/IQ importance-matrix builds and other quants as distinct alternatives.",
    },
    TargetModelProfile {
        id: "mellum2-1-12b-a2-5b",
        display_name: "Mellum2.1 12B A2.5B Thinking",
        canonical_checkpoint: "JetBrains/Mellum2.1-12B-A2.5B-Thinking",
        preferred_gguf_repository: Some("JetBrains/Mellum2.1-12B-A2.5B-Thinking-GGUF"),
        hub_search_query: "Mellum2.1-12B-A2.5B-Thinking",
        license: "Apache-2.0",
        runtime_gate: RuntimeGate::RuntimeCodePresentUnverified,
        gate_note: "Pinned llama.cpp has Mellum support; MTP artifacts need a newer build, and the exact ordinary GGUF has not been loaded here.",
        quantization_preference: "No Unsloth UD build was confirmed in the reviewed listings; search for i1/IQ builds, then show JetBrains publisher quants as alternatives.",
    },
    TargetModelProfile {
        id: "qwen-9b-12b-latest",
        display_name: "Latest Qwen 9B–12B (candidate: Qwen3.5 9B)",
        canonical_checkpoint: "Qwen/Qwen3.5-9B",
        preferred_gguf_repository: Some("unsloth/Qwen3.5-9B-GGUF"),
        hub_search_query: "Qwen 9B 12B",
        license: "Apache-2.0",
        runtime_gate: RuntimeGate::RuntimeCodePresentUnverified,
        gate_note: "Qwen3.5-9B is the latest official Qwen 9B–12B candidate found in the checked publisher namespace; newer Qwen3.6 releases surfaced there are 27B or larger.",
        quantization_preference: "Prefer Unsloth UD files; expose i1/IQ importance-matrix builds and other quants separately.",
    },
    TargetModelProfile {
        id: "sensenova-loop-9b",
        display_name: "SenseNova Loop 9B",
        canonical_checkpoint: "sensenova/SenseNova-Loop-9B",
        preferred_gguf_repository: Some("sensenova/SenseNova-Loop-9B-GGUF"),
        hub_search_query: "SenseNova-Loop-9B",
        license: "Apache-2.0",
        runtime_gate: RuntimeGate::MetadataOnly,
        gate_note: "Publisher GGUFs exist, but the pinned llama.cpp revision predates the required SenseNova Loop/MTP support.",
        quantization_preference: "No Unsloth UD build was confirmed; show publisher quants and any i1/IQ alternatives without enabling generation.",
    },
    TargetModelProfile {
        id: "spark-x2-6-4b",
        display_name: "Spark X2.6 4B",
        canonical_checkpoint: "XHToken/Spark-X2.6-4B",
        preferred_gguf_repository: Some("XHToken/Spark-X2.6-4B-GGUF"),
        hub_search_query: "Spark-X2.6-4B",
        license: "Apache-2.0",
        runtime_gate: RuntimeGate::RuntimeCodePresentUnverified,
        gate_note: "Pinned runtime source includes Spark X2.6 architecture support; this exact GGUF has not been tested and the 1M config is not an app or hardware guarantee.",
        quantization_preference: "No Unsloth UD build was confirmed; a matching third-party i1 repository exists, followed by publisher GGUFs as separately labeled alternatives.",
    },
    TargetModelProfile {
        id: "muse-glimmer-30b-optional",
        display_name: "Muse Glimmer 30B (optional target)",
        canonical_checkpoint: "meta-models/Muse-Glimmer-30B",
        preferred_gguf_repository: Some("unsloth/Muse-Glimmer-30B-GGUF"),
        hub_search_query: "Muse-Glimmer-30B",
        license: "Apache-2.0",
        runtime_gate: RuntimeGate::RuntimeCodePresentUnverified,
        gate_note: "Pinned source has architecture/projector code, but app integration and target behavior are untested; remains optional.",
        quantization_preference: "Prefer Unsloth UD; i1/IQ importance-matrix and publisher alternatives are shown separately if available.",
    },
    TargetModelProfile {
        id: "bitnet-b1-58-family",
        display_name: "BitNet / native binary–ternary models (example: BitNet b1.58 2B)",
        canonical_checkpoint: "microsoft/bitnet-b1.58-2B-4T",
        preferred_gguf_repository: Some("microsoft/bitnet-b1.58-2B-4T-gguf"),
        hub_search_query: "BitNet GGUF",
        license: "MIT for this example; check each model",
        runtime_gate: RuntimeGate::MetadataOnly,
        gate_note: "The pinned runtime has a BitNet registry entry, but exact b1.58/I2_S operator and file compatibility is unresolved; broader BitNet variants need per-model review.",
        quantization_preference: "Preserve publisher-native binary/ternary formats; do not substitute ordinary quants for a native-format target.",
    },
    TargetModelProfile {
        id: "bonsai-binary-example",
        display_name: "Bonsai binary example (PrismML Bonsai 27B)",
        canonical_checkpoint: "prism-ml/Bonsai-27B-gguf",
        preferred_gguf_repository: Some("prism-ml/Bonsai-27B-gguf"),
        hub_search_query: "Bonsai binary GGUF",
        license: "Check the selected repository card",
        runtime_gate: RuntimeGate::AmbiguousTarget,
        gate_note: "A public binary Bonsai example exists, but the bare project target does not identify this checkpoint or validate its native format in the pinned runtime.",
        quantization_preference: "Keep native binary format candidates distinct from IQ/IQ-imatrix and ordinary quants; no preferred build is asserted.",
    },
    TargetModelProfile {
        id: "bonsai-ternary-example",
        display_name: "Bonsai ternary example (PrismML Ternary Bonsai 2.5 27B)",
        canonical_checkpoint: "prism-ml/Ternary-Bonsai-2.5-27B-GGUF",
        preferred_gguf_repository: Some("prism-ml/Ternary-Bonsai-2.5-27B-GGUF"),
        hub_search_query: "Ternary-Bonsai GGUF",
        license: "Apache-2.0 in the reviewed repository; check current card",
        runtime_gate: RuntimeGate::AmbiguousTarget,
        gate_note: "A public ternary Bonsai example exists, but the name is not a unique target and its native formats/MTP support are unresolved in the pinned runtime.",
        quantization_preference: "Keep publisher-native PTQ1_0/PQ2_0 and other native formats distinct; do not replace with a standard quant by assumption.",
    },
    TargetModelProfile {
        id: "maple-preview",
        display_name: "Maple (candidate: DeepGrove maple-preview)",
        canonical_checkpoint: "deepgrove/maple-preview",
        preferred_gguf_repository: Some("deepgrove/maple-preview-GGUF"),
        hub_search_query: "maple-preview",
        license: "MIT in the reviewed repository; check current card",
        runtime_gate: RuntimeGate::MetadataOnly,
        gate_note: "Pinned source registers Maple, but graph/template/sampler compatibility for this preview and its TQ artifacts is unresolved.",
        quantization_preference: "Preserve the publisher's native TQ formats as distinct alternatives; no fit, quality, or runtime claim is made.",
    },
    TargetModelProfile {
        id: "rolling-coding-leaderboard",
        display_name: "Rolling local-coding leaders (recheck before choosing)",
        canonical_checkpoint: "No fixed checkpoint — refresh public releases",
        preferred_gguf_repository: None,
        hub_search_query: "local coding model GGUF",
        license: "Varies by checkpoint",
        runtime_gate: RuntimeGate::RollingDiscovery,
        gate_note: "A watch-list for new models that may beat the current local-coding lineup; no winner is assumed from this snapshot.",
        quantization_preference: "For each newly verified model, prefer Unsloth UD first, then i1/IQ importance-matrix builds, and label other formats as alternatives.",
    },
];

/// Backend-plumbing smoke-test preset only; not representative of intended target models.
pub const QWEN3_06B_Q8_0_SMOKE_TEST: ModelProfile = ModelProfile {
    id: "qwen3-0.6b-q8_0-smoke-test",
    display_name: "Qwen3 0.6B (Q8_0) — smoke-test only",
    purpose: "Backend-plumbing smoke test only. This 0.6B model is not representative of the intended larger targets.",
    expected_filename: "Qwen3-0.6B-Q8_0.gguf",
    upstream_repository: "Qwen/Qwen3-0.6B-GGUF",
    upstream_file_size: "639 MB (upstream listing)",
    architecture: "qwen3",
    parameter_count: "0.6B",
    license: "Apache-2.0",
    upstream_context_length: 40_960,
    default_context_length: 2_048,
    default_output_tokens: 128,
    default_cpu_threads: 2,
    sampling: SamplingPreset {
        temperature: 0.6,
        top_p: 0.95,
        top_k: 20,
        min_p: 0.0,
        presence_penalty: Some(1.5),
        repetition_penalty: None,
    },
};

/// Match the plumbing-only checkpoint by exact filename plus selected model-shape metadata.
/// This is not proof of provenance, quantization, runtime compatibility, or target fit.
pub fn identify(path: &Path, metadata: &GgufMetadata) -> Option<&'static ModelProfile> {
    let filename = path.file_name()?.to_str()?;
    let smoke = &QWEN3_06B_Q8_0_SMOKE_TEST;
    (filename == smoke.expected_filename
        && metadata.architecture.as_deref() == Some(smoke.architecture)
        && metadata.context_length == Some(smoke.upstream_context_length as u64)
        && metadata.block_count == Some(28)
        && metadata.attention_head_count == Some(16)
        && metadata.attention_head_count_kv == Some(8))
    .then_some(smoke)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn qwen3_metadata() -> GgufMetadata {
        GgufMetadata {
            name: Some("Qwen3-0.6B".to_string()),
            architecture: Some("qwen3".to_string()),
            // Real file Qwen3-0.6B-Q8_0.gguf (SHA-256 9465e63a…,
            // downloaded 2026-12-05 from Qwen/Qwen3-0.6B-GGUF) declares
            // qwen3.context_length = 40960, not the 32768 the model card
            // lists. The profile must match the file, not the card.
            context_length: Some(40_960),
            embedding_length: None,
            block_count: Some(28),
            attention_head_count: Some(16),
            attention_head_count_kv: Some(8),
            declared_file_type: None,
            quantization_version: None,
            alignment: None,
        }
    }

    #[test]
    fn identifies_only_qwen_smoke_test_and_labels_it_non_representative() {
        let profile = identify(
            Path::new(QWEN3_06B_Q8_0_SMOKE_TEST.expected_filename),
            &qwen3_metadata(),
        )
        .unwrap();
        assert_eq!(profile.id, "qwen3-0.6b-q8_0-smoke-test");
        assert!(profile.purpose.contains("not representative"));
        assert_eq!(profile.default_context_length, 2_048);
        assert_eq!(profile.default_cpu_threads, 2);
    }

    #[test]
    fn target_catalog_contains_the_exact_requested_families_without_promoting_smoke_model() {
        let names: Vec<&str> = TARGET_MODEL_PROFILES
            .iter()
            .map(|profile| profile.display_name)
            .collect();
        for expected in [
            "Gemma 4 26B A4B",
            "DiffusionGemma 26B A4B",
            "LFM2.5 24B A2B",
            "Gemma 4 12B",
            "Mellum2.1 12B A2.5B Thinking",
            "SenseNova Loop 9B",
            "Spark X2.6 4B",
            "Muse Glimmer 30B (optional target)",
            "BitNet / native binary–ternary models (example: BitNet b1.58 2B)",
            "Bonsai binary example (PrismML Bonsai 27B)",
            "Bonsai ternary example (PrismML Ternary Bonsai 2.5 27B)",
            "Maple (candidate: DeepGrove maple-preview)",
        ] {
            assert!(names.contains(&expected), "missing target: {expected}");
        }
        assert!(TARGET_MODEL_PROFILES
            .iter()
            .any(|profile| profile.id == "qwen-9b-12b-latest"));
        assert!(TARGET_MODEL_PROFILES
            .iter()
            .any(|profile| profile.runtime_gate == RuntimeGate::RollingDiscovery));
        assert!(!TARGET_MODEL_PROFILES
            .iter()
            .any(|profile| profile.canonical_checkpoint.contains("1.2B")));
    }

    #[test]
    fn capability_gates_distinguish_metadata_only_from_source_presence() {
        let diffusion = TARGET_MODEL_PROFILES
            .iter()
            .find(|profile| profile.id == "diffusiongemma-26b-a4b")
            .unwrap();
        assert_eq!(diffusion.runtime_gate, RuntimeGate::MetadataOnly);
        let lfm = TARGET_MODEL_PROFILES
            .iter()
            .find(|profile| profile.id == "lfm2-5-24b-a2b")
            .unwrap();
        assert_eq!(lfm.runtime_gate, RuntimeGate::RuntimeCodePresentUnverified);
    }

    #[test]
    fn does_not_identify_renamed_or_mismatched_smoke_model() {
        assert!(identify(Path::new("renamed.gguf"), &qwen3_metadata()).is_none());
        let mut other_architecture = qwen3_metadata();
        other_architecture.architecture = Some("llama".to_string());
        assert!(identify(
            Path::new(QWEN3_06B_Q8_0_SMOKE_TEST.expected_filename),
            &other_architecture
        )
        .is_none());
        let mut incompatible_shape = qwen3_metadata();
        incompatible_shape.block_count = Some(32);
        assert!(identify(
            Path::new(QWEN3_06B_Q8_0_SMOKE_TEST.expected_filename),
            &incompatible_shape
        )
        .is_none());
    }
}
