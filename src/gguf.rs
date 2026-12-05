use crate::hardware::ProbeStatus;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const HEADER_LEN: usize = 24;
const GGUF_MAGIC: &[u8; 4] = b"GGUF";
const DIRECT_IO_PROBE_LEN: usize = 4096;
const MAX_METADATA_KV_COUNT: u64 = 1_000_000;
const MAX_METADATA_KEY_LEN: u64 = 65_535;
const MAX_CAPTURED_STRING_LEN: usize = 4096;
const MAX_TENSOR_COUNT: u64 = 1_000_000;
const MAX_TENSOR_NAME_LEN: u64 = 65_535;
const MAX_TENSOR_DIMS: u32 = 16;
const MAX_ARRAY_LEN: u64 = 1_000_000;
const MAX_VARIABLE_ARRAY_ITEMS: u64 = 2_000_000;
const MAX_ARRAY_NESTING: u32 = 16;
const MAX_ARCHITECTURE_FIELDS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GgufHeader {
    pub version: u32,
    pub tensor_count: u64,
    pub metadata_count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GgufMetadata {
    pub name: Option<String>,
    pub architecture: Option<String>,
    pub context_length: Option<u64>,
    pub embedding_length: Option<u64>,
    pub block_count: Option<u64>,
    pub attention_head_count: Option<u64>,
    pub attention_head_count_kv: Option<u64>,
    pub declared_file_type: Option<u32>,
    pub quantization_version: Option<u32>,
    /// `general.alignment` when declared (GGUF default is 32 when absent).
    pub alignment: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GgufError {
    Io(String),
    InvalidMagic,
    UnsupportedVersion(u32),
    InvalidMetadata(String),
}

impl std::fmt::Display for GgufError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(message) => write!(f, "Could not read GGUF file: {message}"),
            Self::InvalidMagic => write!(f, "File does not start with the GGUF magic bytes"),
            Self::UnsupportedVersion(version) => {
                write!(
                    f,
                    "GGUF version {version} is not supported by this inspector"
                )
            }
            Self::InvalidMetadata(message) => {
                write!(f, "Could not safely inspect GGUF metadata: {message}")
            }
        }
    }
}

impl std::error::Error for GgufError {}

/// Read and validate only the fixed-size 24-byte GGUF file header.
pub fn read_header<R: Read>(reader: &mut R) -> Result<GgufHeader, GgufError> {
    let mut bytes = [0_u8; HEADER_LEN];
    reader
        .read_exact(&mut bytes)
        .map_err(|error| GgufError::Io(error.to_string()))?;
    if &bytes[0..4] != GGUF_MAGIC {
        return Err(GgufError::InvalidMagic);
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().expect("fixed-size header slice"));
    if !(2..=3).contains(&version) {
        return Err(GgufError::UnsupportedVersion(version));
    }
    let tensor_count =
        u64::from_le_bytes(bytes[8..16].try_into().expect("fixed-size header slice"));
    let metadata_count =
        u64::from_le_bytes(bytes[16..24].try_into().expect("fixed-size header slice"));
    Ok(GgufHeader {
        version,
        tensor_count,
        metadata_count,
    })
}

/// Read the small header and selected standard metadata; tensor descriptors and weights are not read.
pub fn inspect_file(path: &Path) -> Result<(u64, GgufHeader, GgufMetadata), GgufError> {
    let file = std::fs::File::open(path).map_err(|error| GgufError::Io(error.to_string()))?;
    let size = file
        .metadata()
        .map_err(|error| GgufError::Io(error.to_string()))?
        .len();
    let mut reader = io::BufReader::new(file);
    let header = read_header(&mut reader)?;
    let metadata = read_metadata(&mut reader, &header, size)?;
    Ok((size, header, metadata))
}

/// Inspect selected GGUF metadata and the tensor descriptor type histogram.
/// The scan seeks over tensor names, dimensions, and offsets; it never reads tensor weights.
pub fn inspect_file_with_tensor_type_counts(
    path: &Path,
) -> Result<(u64, GgufHeader, GgufMetadata, Vec<(u32, u64)>), GgufError> {
    let file = std::fs::File::open(path).map_err(|error| GgufError::Io(error.to_string()))?;
    inspect_open_file_with_tensor_type_counts(file)
}

/// Tensor-data layout needed to judge O_DIRECT alignment, without reading
/// any tensor weights. `tensors` holds (name, offset relative to the data
/// section); the absolute file offset of a tensor is
/// `data_start_offset + relative_offset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TensorDataLayout {
    /// Effective alignment: `general.alignment` when declared, else the
    /// GGUF default of 32.
    pub alignment: u64,
    /// File offset where the tensor data section starts (first offset at
    /// or after the tensor descriptors, rounded up to `alignment`).
    pub data_start_offset: u64,
    pub tensors: Vec<(String, u64)>,
}

/// Inspect the GGUF header, selected metadata and tensor descriptors and
/// report each tensor's relative data offset plus the data-section start.
/// The scan seeks over names, dimensions and offsets; it never reads tensor
/// weights and never writes to the file.
pub fn inspect_tensor_layout(path: &Path) -> Result<TensorDataLayout, GgufError> {
    let file = std::fs::File::open(path).map_err(|error| GgufError::Io(error.to_string()))?;
    let size = file
        .metadata()
        .map_err(|error| GgufError::Io(error.to_string()))?
        .len();
    let mut reader = io::BufReader::new(file);
    let header = read_header(&mut reader)?;
    let metadata = read_metadata(&mut reader, &header, size)?;
    let alignment = metadata.alignment.filter(|value| *value > 0).unwrap_or(32);
    let tensors = read_tensor_offsets(&mut reader, &header, size)?;
    let after_descriptors = reader
        .stream_position()
        .map_err(|error| GgufError::Io(error.to_string()))?;
    let data_start_offset = after_descriptors
        .checked_add(alignment.saturating_sub(1))
        .and_then(|value| {
            value
                .checked_div(alignment)
                .map(|quotient| quotient * alignment)
        })
        .ok_or_else(|| {
            GgufError::InvalidMetadata("tensor data start offset arithmetic overflowed".into())
        })?;
    if data_start_offset > size {
        return Err(GgufError::InvalidMetadata(
            "tensor data section starts beyond the end of the file".to_string(),
        ));
    }
    Ok(TensorDataLayout {
        alignment,
        data_start_offset,
        tensors,
    })
}

fn read_tensor_offsets<R: Read + Seek>(
    reader: &mut R,
    header: &GgufHeader,
    file_len: u64,
) -> Result<Vec<(String, u64)>, GgufError> {
    Ok(read_tensor_descriptors(reader, header, file_len)?
        .into_iter()
        .map(|descriptor| (descriptor.name, descriptor.relative_offset))
        .collect())
}

/// One tensor descriptor: name, dimension sizes, GGML type id, and offset
/// relative to the tensor data section. Weights are never read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TensorDescriptor {
    pub name: String,
    pub dims: Vec<u64>,
    pub type_id: u32,
    pub relative_offset: u64,
}

fn read_tensor_descriptors<R: Read + Seek>(
    reader: &mut R,
    header: &GgufHeader,
    file_len: u64,
) -> Result<Vec<TensorDescriptor>, GgufError> {
    if header.tensor_count > MAX_TENSOR_COUNT {
        return Err(GgufError::InvalidMetadata(format!(
            "tensor descriptor count {} exceeds the safety limit of {MAX_TENSOR_COUNT}",
            header.tensor_count
        )));
    }
    let mut tensors = Vec::with_capacity(header.tensor_count.min(1024) as usize);
    for _ in 0..header.tensor_count {
        let name_length = read_u64(reader)?;
        if name_length > MAX_TENSOR_NAME_LEN {
            return Err(GgufError::InvalidMetadata(format!(
                "tensor name length {name_length} exceeds the GGUF safety limit of {MAX_TENSOR_NAME_LEN} bytes"
            )));
        }
        ensure_range(reader, name_length, file_len)?;
        let mut name_bytes = vec![0_u8; name_length as usize];
        reader
            .read_exact(&mut name_bytes)
            .map_err(|error| GgufError::Io(error.to_string()))?;
        let name = String::from_utf8_lossy(&name_bytes).into_owned();

        let dimensions = read_u32(reader)?;
        if dimensions == 0 || dimensions > MAX_TENSOR_DIMS {
            return Err(GgufError::InvalidMetadata(format!(
                "tensor dimension count {dimensions} is outside the supported inspection bound 1..={MAX_TENSOR_DIMS}"
            )));
        }
        let dimension_bytes = u64::from(dimensions).checked_mul(8).ok_or_else(|| {
            GgufError::InvalidMetadata("tensor dimension byte length overflowed".to_string())
        })?;
        ensure_range(reader, dimension_bytes, file_len)?;
        let mut dims = Vec::with_capacity(dimensions as usize);
        for _ in 0..dimensions {
            dims.push(read_u64(reader)?);
        }

        let type_id = read_u32(reader)?;
        let relative_offset = read_u64(reader)?;
        tensors.push(TensorDescriptor {
            name,
            dims,
            type_id,
            relative_offset,
        });
    }
    Ok(tensors)
}

/// Per-file topology report (P07): shape from the GGUF header/metadata
/// plus tensor-descriptor facts. Tensor weights are never read. The MoE
/// expert count is an estimate derived from `*_exps*` tensor names and
/// their third dimension; it is not a runtime guarantee.
#[derive(Debug, Clone)]
pub struct ModelTopology {
    pub file_size_bytes: u64,
    pub header: GgufHeader,
    pub metadata: GgufMetadata,
    pub tensor_type_counts: Vec<(u32, u64)>,
    /// File offset where the tensor data section starts.
    pub data_start_offset: u64,
    /// Whether the data section starts on a 4 KiB boundary (relevant to
    /// Direct I/O; not a guarantee the backend can use it).
    pub data_start_aligned_4096: bool,
    /// Result of the read-only 4 KiB O_DIRECT probe for this file.
    pub direct_io_probe: ProbeStatus,
    /// True when any tensor name marks a Mixture-of-Experts tensor
    /// (`*_exps*`); dense models report false.
    pub is_moe: bool,
    /// Expert count estimated from the third dimension of `*_exps*`
    /// tensors, when such a tensor carries three dimensions.
    pub expert_count: Option<u64>,
    /// How many `*_exps*` tensors were seen.
    pub expert_tensor_count: u64,
}

/// Build the per-file topology report in one bounded scan: header,
/// selected metadata, and tensor descriptors. Weights are never read.
pub fn profile_topology(path: &Path) -> Result<ModelTopology, GgufError> {
    let file = std::fs::File::open(path).map_err(|error| GgufError::Io(error.to_string()))?;
    let size = file
        .metadata()
        .map_err(|error| GgufError::Io(error.to_string()))?
        .len();
    let mut reader = io::BufReader::new(file);
    let header = read_header(&mut reader)?;
    let metadata = read_metadata(&mut reader, &header, size)?;
    let alignment = metadata.alignment.filter(|value| *value > 0).unwrap_or(32);
    let descriptors = read_tensor_descriptors(&mut reader, &header, size)?;
    let after_descriptors = reader
        .stream_position()
        .map_err(|error| GgufError::Io(error.to_string()))?;
    let data_start_offset = after_descriptors
        .checked_add(alignment.saturating_sub(1))
        .and_then(|value| {
            value
                .checked_div(alignment)
                .map(|quotient| quotient * alignment)
        })
        .ok_or_else(|| {
            GgufError::InvalidMetadata("tensor data start offset arithmetic overflowed".into())
        })?;
    if data_start_offset > size {
        return Err(GgufError::InvalidMetadata(
            "tensor data section starts beyond the end of the file".to_string(),
        ));
    }
    let mut tensor_type_counts = BTreeMap::<u32, u64>::new();
    let mut expert_tensor_count = 0_u64;
    let mut expert_count: Option<u64> = None;
    for descriptor in &descriptors {
        *tensor_type_counts.entry(descriptor.type_id).or_insert(0) += 1;
        if descriptor.name.contains("_exps.") {
            expert_tensor_count += 1;
            if let Some(&count) = descriptor.dims.get(2) {
                expert_count = Some(expert_count.map_or(count, |previous| previous.max(count)));
            }
        }
    }
    Ok(ModelTopology {
        file_size_bytes: size,
        header,
        metadata,
        tensor_type_counts: tensor_type_counts.into_iter().collect(),
        data_start_offset,
        data_start_aligned_4096: data_start_offset % DIRECT_IO_PROBE_LEN as u64 == 0,
        direct_io_probe: probe_direct_io(path),
        is_moe: expert_tensor_count > 0,
        expert_count,
        expert_tensor_count,
    })
}

/// Whether the read-only O_DIRECT probe succeeds for this file. This is
/// the gate for requesting `--load-mode dio`: the backend falls back to
/// buffered reads on its own when Direct I/O fails, and the app retries
/// without pillar flags if the backend rejects the flag outright.
pub fn dio_available_for(path: &Path) -> bool {
    probe_direct_io(path).available == Some(true)
}

/// Inspect an already-open GGUF file, allowing callers to validate and inspect the same file handle.
pub fn inspect_open_file_with_tensor_type_counts(
    file: std::fs::File,
) -> Result<(u64, GgufHeader, GgufMetadata, Vec<(u32, u64)>), GgufError> {
    let size = file
        .metadata()
        .map_err(|error| GgufError::Io(error.to_string()))?
        .len();
    let mut reader = io::BufReader::new(file);
    let header = read_header(&mut reader)?;
    let metadata = read_metadata(&mut reader, &header, size)?;
    let tensor_type_counts = read_tensor_type_counts(&mut reader, &header, size)?;
    Ok((size, header, metadata, tensor_type_counts))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ArchitectureField {
    ContextLength,
    EmbeddingLength,
    BlockCount,
    AttentionHeadCount,
    AttentionHeadCountKv,
}

#[derive(Debug, Clone)]
enum MetadataTarget {
    Name,
    Architecture,
    DeclaredFileType,
    QuantizationVersion,
    Alignment,
    ArchitectureField(String, ArchitectureField),
}

#[derive(Debug)]
enum CapturedValue {
    String { value: String, truncated: bool },
    Unsigned(u64),
    Ignored,
}

fn metadata_target(key: &str) -> Option<MetadataTarget> {
    match key {
        "general.name" => return Some(MetadataTarget::Name),
        "general.architecture" => return Some(MetadataTarget::Architecture),
        "general.file_type" => return Some(MetadataTarget::DeclaredFileType),
        "general.quantization_version" => return Some(MetadataTarget::QuantizationVersion),
        "general.alignment" => return Some(MetadataTarget::Alignment),
        _ => {}
    }

    let fields = [
        (".context_length", ArchitectureField::ContextLength),
        (".embedding_length", ArchitectureField::EmbeddingLength),
        (".block_count", ArchitectureField::BlockCount),
        (
            ".attention.head_count_kv",
            ArchitectureField::AttentionHeadCountKv,
        ),
        (
            ".attention.head_count",
            ArchitectureField::AttentionHeadCount,
        ),
    ];
    for (suffix, field) in fields {
        if let Some(architecture) = key.strip_suffix(suffix) {
            let valid_architecture = !architecture.is_empty()
                && architecture.len() <= 128
                && architecture
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
            if valid_architecture {
                return Some(MetadataTarget::ArchitectureField(
                    architecture.to_string(),
                    field,
                ));
            }
        }
    }
    None
}

fn read_metadata<R: Read + Seek>(
    reader: &mut R,
    header: &GgufHeader,
    file_len: u64,
) -> Result<GgufMetadata, GgufError> {
    if header.metadata_count > MAX_METADATA_KV_COUNT {
        return Err(GgufError::InvalidMetadata(format!(
            "metadata entry count {} exceeds the safety limit of {MAX_METADATA_KV_COUNT}",
            header.metadata_count
        )));
    }

    let mut name = None;
    let mut architecture = None;
    let mut declared_file_type = None;
    let mut quantization_version = None;
    let mut alignment = None;
    let mut architecture_fields = HashMap::new();
    let mut remaining_variable_items = MAX_VARIABLE_ARRAY_ITEMS;

    for _ in 0..header.metadata_count {
        let key = read_metadata_key(reader, file_len)?;
        let target = metadata_target(&key);
        let value_type = read_u32(reader)?;
        let captured = match &target {
            Some(MetadataTarget::Name | MetadataTarget::Architecture) if value_type == 8 => {
                read_captured_string(reader, file_len)?
            }
            Some(
                MetadataTarget::DeclaredFileType
                | MetadataTarget::QuantizationVersion
                | MetadataTarget::Alignment
                | MetadataTarget::ArchitectureField(_, _),
            ) if matches!(value_type, 0 | 2 | 4 | 10) => {
                CapturedValue::Unsigned(read_unsigned_integer(reader, value_type)?)
            }
            _ => {
                skip_value(
                    reader,
                    value_type,
                    file_len,
                    0,
                    &mut remaining_variable_items,
                )?;
                CapturedValue::Ignored
            }
        };

        match (target, captured) {
            (
                Some(MetadataTarget::Name),
                CapturedValue::String {
                    value,
                    truncated: false,
                },
            ) => name = Some(value),
            (
                Some(MetadataTarget::Architecture),
                CapturedValue::String {
                    value,
                    truncated: false,
                },
            ) => architecture = Some(value),
            (Some(MetadataTarget::DeclaredFileType), CapturedValue::Unsigned(value)) => {
                declared_file_type = u32::try_from(value).ok();
            }
            (Some(MetadataTarget::QuantizationVersion), CapturedValue::Unsigned(value)) => {
                quantization_version = u32::try_from(value).ok();
            }
            (Some(MetadataTarget::Alignment), CapturedValue::Unsigned(value)) => {
                alignment = Some(value);
            }
            (
                Some(MetadataTarget::ArchitectureField(architecture, field)),
                CapturedValue::Unsigned(value),
            ) => {
                if architecture_fields.len() >= MAX_ARCHITECTURE_FIELDS
                    && !architecture_fields.contains_key(&(architecture.clone(), field))
                {
                    return Err(GgufError::InvalidMetadata(format!(
                        "more than {MAX_ARCHITECTURE_FIELDS} architecture metadata candidates were found"
                    )));
                }
                architecture_fields.insert((architecture, field), value);
            }
            _ => {}
        }
    }

    let architecture_value = architecture.as_deref();
    let field = |field| {
        architecture_value.and_then(|architecture| {
            architecture_fields
                .get(&(architecture.to_string(), field))
                .copied()
        })
    };
    let context_length = field(ArchitectureField::ContextLength);
    let embedding_length = field(ArchitectureField::EmbeddingLength);
    let block_count = field(ArchitectureField::BlockCount);
    let attention_head_count = field(ArchitectureField::AttentionHeadCount);
    let attention_head_count_kv = field(ArchitectureField::AttentionHeadCountKv);

    Ok(GgufMetadata {
        name,
        architecture,
        context_length,
        embedding_length,
        block_count,
        attention_head_count,
        attention_head_count_kv,
        declared_file_type,
        quantization_version,
        alignment,
    })
}

fn read_tensor_type_counts<R: Read + Seek>(
    reader: &mut R,
    header: &GgufHeader,
    file_len: u64,
) -> Result<Vec<(u32, u64)>, GgufError> {
    if header.tensor_count > MAX_TENSOR_COUNT {
        return Err(GgufError::InvalidMetadata(format!(
            "tensor descriptor count {} exceeds the safety limit of {MAX_TENSOR_COUNT}",
            header.tensor_count
        )));
    }

    let mut counts = BTreeMap::<u32, u64>::new();
    for _ in 0..header.tensor_count {
        let name_length = read_u64(reader)?;
        if name_length > MAX_TENSOR_NAME_LEN {
            return Err(GgufError::InvalidMetadata(format!(
                "tensor name length {name_length} exceeds the GGUF safety limit of {MAX_TENSOR_NAME_LEN} bytes"
            )));
        }
        skip_forward(reader, name_length, file_len)?;

        let dimensions = read_u32(reader)?;
        if dimensions == 0 || dimensions > MAX_TENSOR_DIMS {
            return Err(GgufError::InvalidMetadata(format!(
                "tensor dimension count {dimensions} is outside the supported inspection bound 1..={MAX_TENSOR_DIMS}"
            )));
        }
        let dimension_bytes = u64::from(dimensions).checked_mul(8).ok_or_else(|| {
            GgufError::InvalidMetadata("tensor dimension byte length overflowed".to_string())
        })?;
        skip_forward(reader, dimension_bytes, file_len)?;

        let type_id = read_u32(reader)?;
        skip_forward(reader, 8, file_len)?;
        let count = counts.entry(type_id).or_insert(0);
        *count = count.checked_add(1).ok_or_else(|| {
            GgufError::InvalidMetadata("tensor type count overflowed".to_string())
        })?;
    }

    Ok(counts.into_iter().collect())
}

fn read_metadata_key<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<String, GgufError> {
    let length = read_u64(reader)?;
    if length > MAX_METADATA_KEY_LEN {
        return Err(GgufError::InvalidMetadata(format!(
            "metadata key length {length} exceeds the GGUF limit of {MAX_METADATA_KEY_LEN} bytes"
        )));
    }
    ensure_range(reader, length, file_len)?;
    let mut bytes = vec![0_u8; length as usize];
    reader
        .read_exact(&mut bytes)
        .map_err(|error| GgufError::Io(error.to_string()))?;
    if !bytes.is_ascii() || bytes.contains(&0) {
        return Err(GgufError::InvalidMetadata(
            "metadata key is not a valid non-NUL ASCII string".to_string(),
        ));
    }
    String::from_utf8(bytes)
        .map_err(|error| GgufError::InvalidMetadata(format!("invalid metadata key: {error}")))
}

fn read_captured_string<R: Read + Seek>(
    reader: &mut R,
    file_len: u64,
) -> Result<CapturedValue, GgufError> {
    let length = read_u64(reader)?;
    ensure_range(reader, length, file_len)?;
    let captured_len = length.min(MAX_CAPTURED_STRING_LEN as u64) as usize;
    let mut bytes = vec![0_u8; captured_len];
    reader
        .read_exact(&mut bytes)
        .map_err(|error| GgufError::Io(error.to_string()))?;
    skip_forward(reader, length - captured_len as u64, file_len)?;
    Ok(CapturedValue::String {
        value: String::from_utf8_lossy(&bytes).into_owned(),
        truncated: length > captured_len as u64,
    })
}

fn read_unsigned_integer<R: Read>(reader: &mut R, value_type: u32) -> Result<u64, GgufError> {
    match value_type {
        0 => {
            let mut bytes = [0_u8; 1];
            read_exact(reader, &mut bytes)?;
            Ok(bytes[0] as u64)
        }
        2 => {
            let mut bytes = [0_u8; 2];
            read_exact(reader, &mut bytes)?;
            Ok(u16::from_le_bytes(bytes) as u64)
        }
        4 => Ok(read_u32(reader)? as u64),
        10 => read_u64(reader),
        _ => Err(GgufError::InvalidMetadata(format!(
            "internal request to parse non-unsigned GGUF type {value_type}"
        ))),
    }
}

fn skip_value<R: Read + Seek>(
    reader: &mut R,
    value_type: u32,
    file_len: u64,
    depth: u32,
    remaining_variable_items: &mut u64,
) -> Result<(), GgufError> {
    match value_type {
        0 | 1 | 7 => {
            let mut byte = [0_u8; 1];
            read_exact(reader, &mut byte)?;
            if value_type == 7 && byte[0] > 1 {
                return Err(GgufError::InvalidMetadata(format!(
                    "boolean value {} is neither 0 nor 1",
                    byte[0]
                )));
            }
        }
        2 | 3 => skip_forward(reader, 2, file_len)?,
        4..=6 => skip_forward(reader, 4, file_len)?,
        10..=12 => skip_forward(reader, 8, file_len)?,
        8 => {
            let length = read_u64(reader)?;
            skip_forward(reader, length, file_len)?;
        }
        9 => {
            if depth >= MAX_ARRAY_NESTING {
                return Err(GgufError::InvalidMetadata(format!(
                    "array nesting exceeds the safety limit of {MAX_ARRAY_NESTING}"
                )));
            }
            let element_type = read_u32(reader)?;
            if element_type > 12 {
                return Err(GgufError::InvalidMetadata(format!(
                    "unknown array element type {element_type}"
                )));
            }
            let length = read_u64(reader)?;
            if length > MAX_ARRAY_LEN {
                return Err(GgufError::InvalidMetadata(format!(
                    "array length {length} exceeds the safety limit of {MAX_ARRAY_LEN} elements"
                )));
            }
            if let Some(width) = fixed_scalar_width(element_type) {
                let byte_count = length.checked_mul(width).ok_or_else(|| {
                    GgufError::InvalidMetadata("array byte length overflowed".to_string())
                })?;
                ensure_range(reader, byte_count, file_len)?;
                if element_type == 7 {
                    for _ in 0..length {
                        let mut value = [0_u8; 1];
                        read_exact(reader, &mut value)?;
                        if value[0] > 1 {
                            return Err(GgufError::InvalidMetadata(format!(
                                "boolean array element {} is neither 0 nor 1",
                                value[0]
                            )));
                        }
                    }
                } else {
                    skip_forward(reader, byte_count, file_len)?;
                }
            } else {
                if length > *remaining_variable_items {
                    return Err(GgufError::InvalidMetadata(
                        "variable-length metadata arrays exceed the safety work limit".to_string(),
                    ));
                }
                *remaining_variable_items -= length;
                for _ in 0..length {
                    skip_value(
                        reader,
                        element_type,
                        file_len,
                        depth + 1,
                        remaining_variable_items,
                    )?;
                }
            }
        }
        _ => {
            return Err(GgufError::InvalidMetadata(format!(
                "unknown GGUF metadata value type {value_type}"
            )))
        }
    }
    Ok(())
}

fn fixed_scalar_width(value_type: u32) -> Option<u64> {
    match value_type {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

fn ensure_range<R: Seek>(reader: &mut R, length: u64, file_len: u64) -> Result<(), GgufError> {
    let position = reader
        .stream_position()
        .map_err(|error| GgufError::Io(error.to_string()))?;
    let end = position.checked_add(length).ok_or_else(|| {
        GgufError::InvalidMetadata("metadata offset arithmetic overflowed".to_string())
    })?;
    if end > file_len {
        return Err(GgufError::InvalidMetadata(
            "metadata field extends beyond the end of the file".to_string(),
        ));
    }
    Ok(())
}

fn skip_forward<R: Seek>(reader: &mut R, length: u64, file_len: u64) -> Result<(), GgufError> {
    ensure_range(reader, length, file_len)?;
    let position = reader
        .stream_position()
        .map_err(|error| GgufError::Io(error.to_string()))?;
    let end = position + length;
    let actual = reader
        .seek(SeekFrom::Start(end))
        .map_err(|error| GgufError::Io(error.to_string()))?;
    if actual != end {
        return Err(GgufError::Io(
            "seeking to the end of a metadata field returned an unexpected offset".to_string(),
        ));
    }
    Ok(())
}

fn read_exact<R: Read>(reader: &mut R, bytes: &mut [u8]) -> Result<(), GgufError> {
    reader
        .read_exact(bytes)
        .map_err(|error| GgufError::Io(error.to_string()))
}

fn read_u32<R: Read>(reader: &mut R) -> Result<u32, GgufError> {
    let mut bytes = [0_u8; 4];
    read_exact(reader, &mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64<R: Read>(reader: &mut R) -> Result<u64, GgufError> {
    let mut bytes = [0_u8; 8];
    read_exact(reader, &mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

/// Attempt one read-only, 4 KiB-aligned direct-I/O read at offset zero.
/// This tests only the selected file/filesystem combination, not inference performance.
pub fn probe_direct_io(path: &Path) -> ProbeStatus {
    #[cfg(target_os = "linux")]
    {
        use std::alloc::{alloc, dealloc, Layout};
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        let layout = Layout::from_size_align(DIRECT_IO_PROBE_LEN, DIRECT_IO_PROBE_LEN)
            .expect("valid fixed-size direct-I/O probe layout");
        // A 4 KiB buffer, offset zero and length satisfy common alignment requirements.
        // Since exact requirements vary, EINVAL is reported as unproven, not unsupported.
        let buffer = unsafe { alloc(layout) };
        if buffer.is_null() {
            return ProbeStatus::unknown(
                "Could not allocate an aligned buffer for the read-only probe.",
            );
        }
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECT)
            .open(path)
        {
            Ok(file) => file,
            Err(error) => {
                unsafe { dealloc(buffer, layout) };
                return ProbeStatus::unavailable(format!(
                    "Read-only O_DIRECT open failed for this model file: {error}"
                ));
            }
        };
        let file_size = match file.metadata() {
            Ok(metadata) => metadata.len(),
            Err(error) => {
                unsafe { dealloc(buffer, layout) };
                return ProbeStatus::unknown(format!(
                    "Could not read model-file metadata for the O_DIRECT probe: {error}"
                ));
            }
        };
        if file_size < DIRECT_IO_PROBE_LEN as u64 {
            unsafe { dealloc(buffer, layout) };
            return ProbeStatus::unknown(
                "Selected file is shorter than the 4 KiB probe block; direct-I/O support is unproven.",
            );
        }
        // The descriptor is read-only; this submits no write and touches only the first 4 KiB.
        let bytes_read =
            unsafe { libc::pread(file.as_raw_fd(), buffer.cast(), DIRECT_IO_PROBE_LEN, 0) };
        let read_error = (bytes_read < 0).then(std::io::Error::last_os_error);
        drop(file);
        unsafe { dealloc(buffer, layout) };
        match (bytes_read, read_error) {
            (count, _) if count == DIRECT_IO_PROBE_LEN as isize => ProbeStatus::available(
                "A read-only 4 KiB O_DIRECT read succeeded for this model file; this is not a throughput test.",
            ),
            (_, Some(error)) if error.raw_os_error() == Some(libc::EINVAL) => {
                ProbeStatus::unknown(
                    "The 4 KiB O_DIRECT attempt returned EINVAL; the filesystem/device may require different alignment, so support remains unproven.",
                )
            }
            (_, Some(error)) => ProbeStatus::unavailable(format!(
                "Read-only O_DIRECT read failed for this file: {error}"
            )),
            _ => ProbeStatus::unknown(
                "The O_DIRECT probe returned a short read; support remains unproven.",
            ),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        ProbeStatus::unknown("O_DIRECT probing is currently implemented only on Linux.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn header_bytes(version: u32, tensors: u64, metadata: u64) -> [u8; HEADER_LEN] {
        let mut bytes = [0_u8; HEADER_LEN];
        bytes[0..4].copy_from_slice(GGUF_MAGIC);
        bytes[4..8].copy_from_slice(&version.to_le_bytes());
        bytes[8..16].copy_from_slice(&tensors.to_le_bytes());
        bytes[16..24].copy_from_slice(&metadata.to_le_bytes());
        bytes
    }

    fn push_key(bytes: &mut Vec<u8>, key: &str) {
        bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(key.as_bytes());
    }

    fn push_string(bytes: &mut Vec<u8>, value: &str) {
        bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
        bytes.extend_from_slice(value.as_bytes());
    }

    fn fixture(entries: &[(&str, u32, Vec<u8>)]) -> Vec<u8> {
        let mut bytes = header_bytes(3, 0, entries.len() as u64).to_vec();
        for (key, value_type, value) in entries {
            push_key(&mut bytes, key);
            bytes.extend_from_slice(&value_type.to_le_bytes());
            bytes.extend_from_slice(value);
        }
        bytes
    }

    fn string_value(value: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        push_string(&mut bytes, value);
        bytes
    }

    fn unsigned_value(value: u64, value_type: u32) -> Vec<u8> {
        match value_type {
            0 => vec![value as u8],
            2 => (value as u16).to_le_bytes().to_vec(),
            4 => (value as u32).to_le_bytes().to_vec(),
            10 => value.to_le_bytes().to_vec(),
            _ => panic!("test helper received non-unsigned type"),
        }
    }

    fn inspect_fixture(bytes: &[u8]) -> Result<GgufMetadata, GgufError> {
        let mut reader = Cursor::new(bytes);
        let header = read_header(&mut reader)?;
        read_metadata(&mut reader, &header, bytes.len() as u64)
    }

    #[test]
    fn reads_v3_header_little_endian() {
        let bytes = header_bytes(3, 42, 17);
        assert_eq!(
            read_header(&mut Cursor::new(bytes)).unwrap(),
            GgufHeader {
                version: 3,
                tensor_count: 42,
                metadata_count: 17
            }
        );
    }

    #[test]
    fn reads_v2_header() {
        let bytes = header_bytes(2, 1, 0);
        assert_eq!(read_header(&mut Cursor::new(bytes)).unwrap().version, 2);
    }

    #[test]
    fn rejects_bad_magic() {
        let mut bytes = header_bytes(3, 0, 0);
        bytes[0] = b'X';
        assert_eq!(
            read_header(&mut Cursor::new(bytes)),
            Err(GgufError::InvalidMagic)
        );
    }

    #[test]
    fn rejects_unknown_version() {
        let bytes = header_bytes(99, 0, 0);
        assert_eq!(
            read_header(&mut Cursor::new(bytes)),
            Err(GgufError::UnsupportedVersion(99))
        );
    }

    #[test]
    fn rejects_truncated_header() {
        let bytes = header_bytes(3, 0, 0);
        assert!(matches!(
            read_header(&mut Cursor::new(&bytes[..13])),
            Err(GgufError::Io(_))
        ));
    }

    #[test]
    fn parses_selected_metadata_independent_of_key_order() {
        let entries = [
            ("llama.context_length", 4, unsigned_value(8192, 4)),
            ("llama.embedding_length", 10, unsigned_value(4096, 10)),
            ("llama.block_count", 4, unsigned_value(32, 4)),
            ("llama.attention.head_count", 10, unsigned_value(32, 10)),
            ("llama.attention.head_count_kv", 4, unsigned_value(8, 4)),
            ("general.name", 8, string_value("Example model")),
            ("general.file_type", 4, unsigned_value(15, 4)),
            ("general.quantization_version", 4, unsigned_value(2, 4)),
            ("general.architecture", 8, string_value("llama")),
        ];
        let bytes = fixture(&entries);
        let metadata = inspect_fixture(&bytes).unwrap();
        assert_eq!(metadata.name.as_deref(), Some("Example model"));
        assert_eq!(metadata.architecture.as_deref(), Some("llama"));
        assert_eq!(metadata.context_length, Some(8192));
        assert_eq!(metadata.embedding_length, Some(4096));
        assert_eq!(metadata.block_count, Some(32));
        assert_eq!(metadata.attention_head_count, Some(32));
        assert_eq!(metadata.attention_head_count_kv, Some(8));
        assert_eq!(metadata.declared_file_type, Some(15));
        assert_eq!(metadata.quantization_version, Some(2));
    }

    #[test]
    fn skips_nested_arrays_and_keeps_unrelated_fields_unknown() {
        let mut nested_array = Vec::new();
        nested_array.extend_from_slice(&9_u32.to_le_bytes());
        nested_array.extend_from_slice(&1_u64.to_le_bytes());
        nested_array.extend_from_slice(&8_u32.to_le_bytes());
        nested_array.extend_from_slice(&2_u64.to_le_bytes());
        push_string(&mut nested_array, "token-a");
        push_string(&mut nested_array, "token-b");
        let entries = [
            ("tokenizer.ggml.tokens", 9, nested_array),
            ("mpt.context_length", 4, unsigned_value(2048, 4)),
            ("general.architecture", 8, string_value("llama")),
        ];
        let bytes = fixture(&entries);
        let metadata = inspect_fixture(&bytes).unwrap();
        assert_eq!(metadata.architecture.as_deref(), Some("llama"));
        assert_eq!(metadata.context_length, None);
    }

    #[test]
    fn rejects_truncated_metadata_field() {
        let mut bytes = header_bytes(3, 0, 1).to_vec();
        push_key(&mut bytes, "general.name");
        bytes.extend_from_slice(&8_u32.to_le_bytes());
        bytes.extend_from_slice(&100_u64.to_le_bytes());
        bytes.extend_from_slice(b"short");
        assert!(matches!(
            inspect_fixture(&bytes),
            Err(GgufError::InvalidMetadata(_))
        ));
    }

    #[test]
    fn rejects_unknown_metadata_type() {
        let bytes = fixture(&[("unknown.key", 99, Vec::new())]);
        assert!(matches!(
            inspect_fixture(&bytes),
            Err(GgufError::InvalidMetadata(_))
        ));
    }

    #[test]
    fn rejects_invalid_boolean_metadata() {
        let bytes = fixture(&[("unknown.flag", 7, vec![2])]);
        assert!(matches!(
            inspect_fixture(&bytes),
            Err(GgufError::InvalidMetadata(_))
        ));
    }

    #[test]
    fn rejects_excessive_metadata_count_before_scanning() {
        let bytes = header_bytes(3, 0, MAX_METADATA_KV_COUNT + 1);
        let mut reader = Cursor::new(bytes);
        let header = read_header(&mut reader).unwrap();
        assert!(matches!(
            read_metadata(&mut reader, &header, HEADER_LEN as u64),
            Err(GgufError::InvalidMetadata(_))
        ));
    }

    #[test]
    fn reads_sorted_tensor_type_counts_without_reading_payloads() {
        let mut bytes = header_bytes(3, 3, 1).to_vec();
        push_key(&mut bytes, "general.architecture");
        bytes.extend_from_slice(&8_u32.to_le_bytes());
        push_string(&mut bytes, "qwen35");
        for (name, type_id) in [("tensor-a", 12_u32), ("tensor-b", 0), ("tensor-c", 12)] {
            push_string(&mut bytes, name);
            bytes.extend_from_slice(&1_u32.to_le_bytes());
            bytes.extend_from_slice(&64_u64.to_le_bytes());
            bytes.extend_from_slice(&type_id.to_le_bytes());
            bytes.extend_from_slice(&0_u64.to_le_bytes());
        }

        let mut reader = Cursor::new(bytes);
        let header = read_header(&mut reader).unwrap();
        let file_len = reader.get_ref().len() as u64;
        let _metadata = read_metadata(&mut reader, &header, file_len).unwrap();
        let counts = read_tensor_type_counts(&mut reader, &header, file_len).unwrap();
        assert_eq!(counts, vec![(0, 1), (12, 2)]);
    }

    #[test]
    fn rejects_truncated_tensor_descriptor_and_excessive_tensor_count() {
        let mut bytes = header_bytes(3, 1, 0).to_vec();
        push_string(&mut bytes, "tensor-a");
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&64_u64.to_le_bytes());
        bytes.extend_from_slice(&12_u32.to_le_bytes());
        let mut reader = Cursor::new(bytes);
        let header = read_header(&mut reader).unwrap();
        let file_len = reader.get_ref().len() as u64;
        assert!(matches!(
            read_tensor_type_counts(&mut reader, &header, file_len),
            Err(GgufError::InvalidMetadata(_))
        ));

        let header = GgufHeader {
            version: 3,
            tensor_count: MAX_TENSOR_COUNT + 1,
            metadata_count: 0,
        };
        assert!(matches!(
            read_tensor_type_counts(&mut Cursor::new(Vec::<u8>::new()), &header, 0),
            Err(GgufError::InvalidMetadata(_))
        ));
    }

    fn push_tensor(bytes: &mut Vec<u8>, name: &str, dims: &[u64], type_id: u32, offset: u64) {
        push_string(bytes, name);
        bytes.extend_from_slice(&(dims.len() as u32).to_le_bytes());
        for dim in dims {
            bytes.extend_from_slice(&dim.to_le_bytes());
        }
        bytes.extend_from_slice(&type_id.to_le_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes());
    }

    fn topology_fixture_bytes(moe: bool) -> Vec<u8> {
        let entries: [(&str, u32, Vec<u8>); 6] = [
            ("general.architecture", 8, string_value("llama")),
            ("llama.context_length", 4, unsigned_value(1024, 4)),
            ("llama.embedding_length", 4, unsigned_value(64, 4)),
            ("llama.block_count", 4, unsigned_value(2, 4)),
            ("llama.attention.head_count", 4, unsigned_value(4, 4)),
            ("llama.attention.head_count_kv", 4, unsigned_value(2, 4)),
        ];
        let mut bytes = header_bytes(3, 2, entries.len() as u64).to_vec();
        for (key, value_type, value) in entries {
            push_key(&mut bytes, key);
            bytes.extend_from_slice(&value_type.to_le_bytes());
            bytes.extend_from_slice(&value);
        }
        push_tensor(&mut bytes, "token_embd.weight", &[64, 128], 0, 0);
        if moe {
            push_tensor(
                &mut bytes,
                "blk.0.ffn_gate_inp_exps.weight",
                &[32, 64, 8],
                12,
                4096,
            );
        } else {
            push_tensor(&mut bytes, "blk.0.ffn_gate_inp.weight", &[32, 64], 12, 4096);
        }
        // The O_DIRECT probe needs at least one 4 KiB block to read.
        bytes.resize(8192, 0);
        bytes
    }

    fn write_topology_fixture(moe: bool) -> (std::path::PathBuf, Vec<u8>) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "stanbeyond-topology-test-{}-{sequence}.gguf",
            std::process::id()
        ));
        let bytes = topology_fixture_bytes(moe);
        std::fs::write(&path, &bytes).unwrap();
        (path, bytes)
    }

    #[test]
    fn topology_profiler_reports_shape_counts_and_alignment_without_reading_weights() {
        let (path, bytes) = write_topology_fixture(false);
        let topology = profile_topology(&path).unwrap();
        assert!(dio_available_for(&path));
        let _ = std::fs::remove_file(&path);
        assert_eq!(topology.file_size_bytes, bytes.len() as u64);
        assert_eq!(topology.metadata.architecture.as_deref(), Some("llama"));
        assert_eq!(topology.metadata.block_count, Some(2));
        assert_eq!(topology.metadata.attention_head_count, Some(4));
        assert_eq!(topology.metadata.attention_head_count_kv, Some(2));
        assert_eq!(topology.metadata.embedding_length, Some(64));
        assert_eq!(topology.metadata.context_length, Some(1024));
        assert_eq!(topology.tensor_type_counts, vec![(0, 1), (12, 1)]);
        assert_eq!(
            topology.data_start_aligned_4096,
            topology.data_start_offset.is_multiple_of(4096)
        );
        assert!(!topology.is_moe);
        assert_eq!(topology.expert_count, None);
        assert_eq!(topology.expert_tensor_count, 0);
        assert_eq!(topology.direct_io_probe.available, Some(true));
    }

    #[test]
    fn topology_profiler_detects_moe_experts_from_tensor_names_and_dims() {
        let (path, _) = write_topology_fixture(true);
        let topology = profile_topology(&path).unwrap();
        assert!(dio_available_for(&path));
        let _ = std::fs::remove_file(&path);
        assert!(topology.is_moe);
        assert_eq!(topology.expert_count, Some(8));
        assert_eq!(topology.expert_tensor_count, 1);
        assert_eq!(topology.tensor_type_counts, vec![(0, 1), (12, 1)]);
    }

    #[test]
    fn dio_gate_is_closed_for_missing_files() {
        assert!(!dio_available_for(Path::new(
            "/definitely/not/a/model.gguf"
        )));
        assert!(matches!(
            profile_topology(Path::new("/definitely/not/a/model.gguf")),
            Err(GgufError::Io(_))
        ));
    }
}
