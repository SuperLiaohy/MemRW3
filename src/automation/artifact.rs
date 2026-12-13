use super::*;
use crate::dwarf::{
    extract::{self, DebugSourceIndex},
    model::{DwarfModel, NodeKind, ResolvedTarget, SymbolPath},
};
use crate::model::ScalarType;
use object::{Object, ObjectSection};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub path: String,
    pub sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub path: String,
    pub line: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    pub symbol: String,
    pub equals: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub session_id: String,
    pub state_token: String,
    pub operation_id: String,
    pub artifact: Artifact,
    pub checkpoint: Checkpoint,
    pub expect: Expect,
    pub run_timeout_ms: u64,
}
pub struct Image {
    pub bytes: Vec<u8>,
    pub model: DwarfModel,
    pub index: DebugSourceIndex,
    pub address: u64,
    pub signal: ResolvedTarget,
    pub request: Check,
}
impl Check {
    pub fn validate(&self) -> Result<()> {
        let a = &self.artifact;
        files::Kind::Firmware.validate(&a.path)?;
        if a.sha256.len() != 64
            || !a
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || self.checkpoint.path.trim().is_empty()
            || self.checkpoint.path.chars().any(char::is_control)
            || self.checkpoint.line == 0
            || !(1..=60000).contains(&self.run_timeout_ms)
            || self.expect.symbol.is_empty()
            || self.expect.symbol.len() > 512
            || self.expect.equals.parse::<i128>().map_or(true, |n| {
                n.to_string() != self.expect.equals
                    || !(i64::MIN as i128..=u64::MAX as i128).contains(&n)
            })
        {
            return Err("invalid_argument");
        }
        Ok(())
    }
}

pub fn signal(
    model: &DwarfModel,
    name: &str,
    ram: &[std::ops::Range<u64>],
) -> Result<ResolvedTarget> {
    let path = SymbolPath::parse(name).map_err(|_| "invalid_symbol")?;
    let found = model.trace_exact(&path);
    let v = match found.as_slice() {
        [] => return Err("symbol_not_found"),
        [v] => v,
        _ => return Err("symbol_not_unique"),
    };
    if !matches!(
        model.node(v.node_id).map(|n| &n.kind),
        Some(NodeKind::Scalar { .. })
    ) || v.scalar_type.byte_size() != Some(v.size)
    {
        return Err("unsupported_symbol");
    }
    let last = v
        .address
        .checked_add(u64::from(v.size) - 1)
        .ok_or("outside_ram")?;
    if !ram
        .iter()
        .any(|r| r.contains(&(v.address & !3)) && r.contains(&(last | 3)))
    {
        return Err("outside_ram");
    }
    Ok(v.clone())
}

pub fn integer(ty: ScalarType, data: [u8; 8]) -> Option<i128> {
    let bits = ty.byte_size()? * 8;
    let raw = u64::from_le_bytes(data);
    let n = match ty {
        ScalarType::Float | ScalarType::Double | ScalarType::Other => return None,
        ScalarType::I8 | ScalarType::I16 | ScalarType::I32 | ScalarType::I64 => {
            ((raw << (64 - bits)) as i64 >> (64 - bits)) as i128
        }
        _ => (raw & (u64::MAX >> (64 - bits))) as i128,
    };
    Some(n)
}

pub fn exact_line(index: &DebugSourceIndex, point: &Checkpoint) -> Result<u64> {
    // A source selector is a DWARF name. Never open it on the host.
    let path = crate::model::canonical_source_path(&point.path);
    let (root, _) = crate::model::split_canonical_root(&path);
    let suffix = format!("/{path}");
    // A compilation unit may spell the same file differently from its
    // line program. Only executable files can define a checkpoint.
    let mut candidates = index
        .executable_lines
        .iter()
        .map(|r| &r.path)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|s| crate::model::canonical_source_path(s))
        .filter(|p| *p == path || (root.is_empty() && p.ends_with(&suffix)))
        .collect::<std::collections::BTreeSet<_>>();
    let file = candidates.pop_first().ok_or("source_not_found")?;
    if !candidates.is_empty() {
        return Err("ambiguous_source");
    }
    let mut lines = index.executable_lines.iter().filter(|r| {
        r.line == u64::from(point.line) && crate::model::canonical_source_path(&r.path) == file
    });
    let addr = lines.next().ok_or("not_executable")?.address & !1;
    if lines.any(|l| l.address & !1 != addr) {
        return Err("ambiguous_line");
    }
    Ok(addr)
}
pub fn load(request: Check, target: &Target) -> Result<Image> {
    request.validate()?;
    let bytes = files::Kind::Firmware.read(&request.artifact.path)?;
    if format!("{:x}", Sha256::digest(&bytes)) != request.artifact.sha256 {
        return Err("digest_mismatch");
    }
    let file = object::File::parse(bytes.as_slice()).map_err(|_| "invalid_elf")?;
    if file.format() != object::BinaryFormat::Elf
        || file.architecture() != object::Architecture::Arm
        || !file.is_little_endian()
        || file.kind() != object::ObjectKind::Executable
    {
        return Err("unsupported_elf");
    }
    let index = extract::source_index_from_bytes(&bytes).map_err(|_| "invalid_lines")?;
    let address = exact_line(&index, &request.checkpoint)?;
    if !target.memory.flash.iter().any(|r| r.contains(&address))
        || !file.sections().any(|s| {
            s.kind() == object::SectionKind::Text
                && address >= s.address()
                && address - s.address() < s.size()
        })
    {
        return Err("invalid_checkpoint");
    }
    let model = extract::load_elf_model_from_bytes(&bytes).map_err(|_| "invalid_symbols")?;
    let signal = signal(&model, &request.expect.symbol, &target.memory.ram)?;
    let n = request
        .expect
        .equals
        .parse::<i128>()
        .map_err(|_| "invalid_expected")?;
    if integer(signal.scalar_type, (n as u64).to_le_bytes()) != Some(n) {
        return Err("invalid_expected");
    }
    Ok(Image {
        bytes,
        index,
        model,
        signal,
        address,
        request,
    })
}
