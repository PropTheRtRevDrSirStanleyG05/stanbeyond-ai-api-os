use serde_json::Value;
use std::process::Command;

const HUB_API: &str = "https://huggingface.co/api";
const MAX_API_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_SEARCH_RESULTS: usize = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubModel {
    pub id: String,
    pub author: String,
    pub downloads: u64,
    pub gated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubFile {
    pub path: String,
    pub size_bytes: Option<u64>,
    pub quantization: Option<String>,
    pub preference: QuantPreference,
    pub role: HubFileRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuantPreference {
    /// Unsloth-published Dynamic GGUF variant; preferred by the owner.
    UnslothUd,
    /// Explicit i1 importance-matrix build; preferred when a UD build is unavailable.
    I1ImportanceMatrix,
    /// Other quantization or non-Unsloth UD-labelled artifact.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubFileRole {
    ModelWeights,
    Auxiliary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubModelDetails {
    pub id: String,
    pub license: Option<String>,
    pub gated: bool,
    pub files: Vec<HubFile>,
}

/// Search public Hugging Face model metadata for repositories tagged as GGUF.
/// This performs a metadata API request only; it never downloads repository files.
pub fn search_public_gguf_models(query: &str) -> Result<Vec<HubModel>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Enter a model name or search term first.".to_string());
    }
    if query.len() > 128 {
        return Err("Search terms are limited to 128 UTF-8 bytes.".to_string());
    }

    let url = format!(
        "{HUB_API}/models?filter=gguf&search={}&limit={MAX_SEARCH_RESULTS}&full=true",
        encode_url_component(query)
    );
    let body = get_public_json(&url)?;
    parse_model_search(&body)
}

/// Fetch the public model card metadata and GGUF file sizes for one repository.
/// Gated/private repositories are not authenticated or accessed by this client.
pub fn fetch_public_gguf_files(model_id: &str) -> Result<HubModelDetails, String> {
    let (namespace, repository) = validate_model_id(model_id)?;
    let url = format!(
        "{HUB_API}/models/{}/{}/?blobs=true&files=true",
        encode_url_component(namespace),
        encode_url_component(repository)
    );
    let body = get_public_json(&url)?;
    parse_model_details(&body)
}

fn get_public_json(url: &str) -> Result<Value, String> {
    let output = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--max-time",
            "30",
            "--max-filesize",
            &MAX_API_RESPONSE_BYTES.to_string(),
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--user-agent",
            "STANBEYOND-AI-Appliance/0.1",
        ])
        .arg(url)
        .output()
        .map_err(|error| {
            format!("Could not start curl for the public Hugging Face API: {error}")
        })?;
    if !output.status.success() {
        let diagnostic = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if diagnostic.is_empty() {
            format!("Hugging Face API request exited with {}.", output.status)
        } else {
            format!("Hugging Face API request failed: {diagnostic}")
        });
    }
    if output.stdout.len() > MAX_API_RESPONSE_BYTES {
        return Err("Hugging Face API response exceeded the 4 MiB safety limit.".to_string());
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Hugging Face returned invalid JSON metadata: {error}"))
}

fn parse_model_search(value: &Value) -> Result<Vec<HubModel>, String> {
    let results = value
        .as_array()
        .ok_or_else(|| "Hugging Face returned an unexpected model-search response.".to_string())?;
    let mut models = Vec::new();
    for result in results {
        let Some(id) = result
            .get("modelId")
            .or_else(|| result.get("id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if validate_model_id(id).is_err() {
            continue;
        }
        let author = result
            .get("author")
            .and_then(Value::as_str)
            .unwrap_or_else(|| id.split('/').next().unwrap_or("Unknown"))
            .to_string();
        let gated = result
            .get("gated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let private = result
            .get("private")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if private {
            continue;
        }
        let downloads = result.get("downloads").and_then(Value::as_u64).unwrap_or(0);
        models.push(HubModel {
            id: id.to_string(),
            author,
            downloads,
            gated,
        });
    }
    Ok(models)
}

fn parse_model_details(value: &Value) -> Result<HubModelDetails, String> {
    let id = value
        .get("modelId")
        .or_else(|| value.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| "Hugging Face did not return a public model ID.".to_string())?;
    validate_model_id(id)?;
    if value.get("private").and_then(Value::as_bool) == Some(true) {
        return Err(
            "This Hugging Face repository is private and cannot be browsed without authentication."
                .to_string(),
        );
    }

    let card = value.get("cardData");
    let license = card.and_then(|card| {
        card.get("license_name")
            .or_else(|| card.get("license"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    let gated = value.get("gated").and_then(Value::as_bool).unwrap_or(false);

    let siblings = value
        .get("siblings")
        .and_then(Value::as_array)
        .ok_or_else(|| "Hugging Face did not return a file list for this model.".to_string())?;
    let mut files = Vec::new();
    for sibling in siblings {
        let Some(path) = sibling.get("rfilename").and_then(Value::as_str) else {
            continue;
        };
        if !is_gguf_path(path) || validate_repository_file_path(path).is_err() {
            continue;
        }
        let size_bytes = sibling.get("size").and_then(Value::as_u64).or_else(|| {
            sibling
                .get("lfs")
                .and_then(|lfs| lfs.get("size"))
                .and_then(Value::as_u64)
        });
        files.push(HubFile {
            path: path.to_string(),
            size_bytes,
            quantization: detect_quantization(path),
            preference: classify_preference(id, path),
            role: classify_file_role(path),
        });
    }
    files.sort_by(|left, right| {
        preference_rank(left.preference)
            .cmp(&preference_rank(right.preference))
            .then_with(|| {
                (left.role == HubFileRole::Auxiliary).cmp(&(right.role == HubFileRole::Auxiliary))
            })
            .then_with(|| left.path.to_lowercase().cmp(&right.path.to_lowercase()))
    });

    Ok(HubModelDetails {
        id: id.to_string(),
        license,
        gated,
        files,
    })
}

fn validate_model_id(model_id: &str) -> Result<(&str, &str), String> {
    let (namespace, repository) = model_id
        .split_once('/')
        .ok_or_else(|| "Model ID must be in namespace/repository form.".to_string())?;
    if namespace.is_empty()
        || repository.is_empty()
        || repository.contains('/')
        || !valid_repo_segment(namespace)
        || !valid_repo_segment(repository)
    {
        return Err("Hugging Face model ID contains unsupported path characters.".to_string());
    }
    Ok((namespace, repository))
}

fn valid_repo_segment(segment: &str) -> bool {
    segment != "."
        && segment != ".."
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn validate_repository_file_path(path: &str) -> Result<(), String> {
    let segments: Vec<&str> = path.split('/').collect();
    if segments.is_empty()
        || segments.iter().any(|segment| {
            segment.is_empty()
                || *segment == "."
                || *segment == ".."
                || segment.bytes().any(|byte| byte.is_ascii_control())
        })
    {
        return Err("Hugging Face file path is not a safe repository-relative path.".to_string());
    }
    Ok(())
}

fn is_gguf_path(path: &str) -> bool {
    path.rsplit_once('.')
        .map(|(_, extension)| extension.eq_ignore_ascii_case("gguf"))
        .unwrap_or(false)
}

fn detect_quantization(path: &str) -> Option<String> {
    const KNOWN: &[&str] = &[
        "IQ2_BN_R4",
        "IQ2_BN",
        "MXFP4_MOE",
        "PTQ1_0",
        "PQ2_0",
        "I2_S",
        "IQ1_S",
        "IQ1_M",
        "IQ2_XXS",
        "IQ2_XS",
        "IQ2_S",
        "IQ2_M",
        "IQ3_XXS",
        "IQ3_XS",
        "IQ3_S",
        "IQ3_M",
        "IQ4_XS",
        "IQ4_NL",
        "TQ1_0",
        "TQ2_0",
        "Q2_K_XL",
        "Q2_K_L",
        "Q2_K",
        "Q3_K_XL",
        "Q3_K_L",
        "Q3_K_M",
        "Q3_K_S",
        "Q3_K",
        "Q4_K_XL",
        "Q4_K_M",
        "Q4_K_S",
        "Q4_K",
        "Q4_0",
        "Q4_1",
        "Q5_K_XL",
        "Q5_K_L",
        "Q5_K_M",
        "Q5_K_S",
        "Q5_K",
        "Q5_0",
        "Q5_1",
        "Q6_K_XL",
        "Q6_K",
        "Q8_K_XL",
        "Q8_0",
        "Q8_K",
        "BF16",
        "F16",
        "F32",
    ];
    let upper = path.to_ascii_uppercase();
    KNOWN
        .iter()
        .find(|quant| upper.contains(**quant))
        .map(|quant| (*quant).to_string())
}

fn classify_preference(model_id: &str, path: &str) -> QuantPreference {
    let lower = path.to_ascii_lowercase();
    if model_id
        .split_once('/')
        .map(|(author, _)| author.eq_ignore_ascii_case("unsloth"))
        .unwrap_or(false)
        && lower.contains("ud-")
    {
        QuantPreference::UnslothUd
    } else if lower.contains(".i1-") || lower.contains("i1-") || lower.contains("-i1-") {
        QuantPreference::I1ImportanceMatrix
    } else {
        QuantPreference::Other
    }
}

fn preference_rank(preference: QuantPreference) -> u8 {
    match preference {
        QuantPreference::UnslothUd => 0,
        QuantPreference::I1ImportanceMatrix => 1,
        QuantPreference::Other => 2,
    }
}

fn classify_file_role(path: &str) -> HubFileRole {
    let lower = path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    if file_name.contains("imatrix")
        || file_name.starts_with("mmproj-")
        || file_name.contains("-mmproj-")
        || file_name.contains("projector")
        || file_name.starts_with("mtp-")
        || lower.contains("/mtp/")
        || file_name.contains("-mtp-")
    {
        HubFileRole::Auxiliary
    } else {
        HubFileRole::ModelWeights
    }
}

fn encode_url_component(component: &str) -> String {
    let mut encoded = String::with_capacity(component.len());
    for byte in component.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push_str(&format!("{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_public_gguf_model_search_results_and_skips_private_or_malformed_entries() {
        let json = serde_json::json!([
            {"modelId":"LiquidAI/LFM2.5-24B-A2B-GGUF","author":"LiquidAI","downloads":12,"gated":false,"private":false},
            {"id":"owner/private-model","private":true},
            {"id":"not-a-repository-id","private":false}
        ]);
        let models = parse_model_search(&json).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "LiquidAI/LFM2.5-24B-A2B-GGUF");
        assert_eq!(models[0].downloads, 12);
    }

    #[test]
    fn parses_public_model_license_and_gguf_files_without_non_gguf_entries() {
        let json = serde_json::json!({
            "modelId":"LiquidAI/LFM2.5-24B-A2B-GGUF",
            "private":false,
            "gated":false,
            "cardData":{"license":"other","license_name":"lfm1.0"},
            "siblings":[
                {"rfilename":"LFM2.5-24B-A2B-Q4_K_M.gguf","size":14526258464_u64},
                {"rfilename":"README.md","size":100}
            ]
        });
        let details = parse_model_details(&json).unwrap();
        assert_eq!(details.license.as_deref(), Some("lfm1.0"));
        assert_eq!(details.files.len(), 1);
        assert_eq!(details.files[0].quantization.as_deref(), Some("Q4_K_M"));
        assert_eq!(details.files[0].size_bytes, Some(14526258464));
    }

    #[test]
    fn ranks_unsloth_ud_before_i1_and_other_quants_and_marks_sidecars_auxiliary() {
        let json = serde_json::json!({
            "modelId":"unsloth/gemma-4-12b-it-GGUF",
            "private":false,
            "gated":false,
            "cardData":{"license":"apache-2.0"},
            "siblings":[
                {"rfilename":"gemma-4-12b-it-IQ4_XS.gguf","size":300},
                {"rfilename":"gemma-4-12b-it-UD-IQ3_XXS.gguf","size":200},
                {"rfilename":"gemma-4-12b-it.i1-IQ4_XS.gguf","size":250},
                {"rfilename":"gemma-4-12b-it.imatrix.gguf","size":20},
                {"rfilename":"mmproj-gemma-4-f16.gguf","size":30},
                {"rfilename":"mtp/gemma-4-mtp-Q4_K_M.gguf","size":40}
            ]
        });
        let details = parse_model_details(&json).unwrap();
        assert_eq!(details.files.len(), 6);
        assert_eq!(details.files[0].preference, QuantPreference::UnslothUd);
        assert_eq!(details.files[0].quantization.as_deref(), Some("IQ3_XXS"));
        assert_eq!(
            details.files[1].preference,
            QuantPreference::I1ImportanceMatrix
        );
        assert_eq!(details.files[2].preference, QuantPreference::Other);
        assert!(details
            .files
            .iter()
            .filter(|file| file.path.contains("imatrix")
                || file.path.contains("mmproj")
                || file.path.contains("mtp/"))
            .all(|file| file.role == HubFileRole::Auxiliary));
    }

    #[test]
    fn rejects_path_traversal_and_limits_file_matches_to_gguf() {
        assert!(validate_model_id("owner/../secret").is_err());
        assert!(validate_repository_file_path("../escape.gguf").is_err());
        assert!(validate_repository_file_path("models//weights.gguf").is_err());
        assert!(!is_gguf_path("config.json"));
        assert!(is_gguf_path("models/weights.GGUF"));
    }

    #[test]
    fn encodes_search_text_and_detects_native_ternary_quants() {
        assert_eq!(encode_url_component("Gemma 4+"), "Gemma%204%2B");
        assert_eq!(
            detect_quantization("model-TQ1_0.gguf").as_deref(),
            Some("TQ1_0")
        );
        assert_eq!(
            detect_quantization("model-UD-Q4_K_XL.gguf").as_deref(),
            Some("Q4_K_XL")
        );
        assert_eq!(
            detect_quantization("model-PTQ1_0.gguf").as_deref(),
            Some("PTQ1_0")
        );
        assert_eq!(detect_quantization("weights.gguf"), None);
    }
}
