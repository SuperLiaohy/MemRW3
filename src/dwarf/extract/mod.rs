mod cus;
mod fields;
mod resolve;
mod variables;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;

use anyhow::{Context, Result, bail};
use gimli::{
    AttributeValue, DebugInfoOffset, Dwarf, EndianSlice, Reader, RunTimeEndian, SectionId, Unit,
    UnitOffset, UnitSectionOffset,
};
use object::{Object, ObjectSection};
use typed_path::{TypedPath, UnixPath, WindowsPath};

use super::model::{CompositeKind, DwarfModel, NodeId, NodeKind, NodeLocation};
use crate::model::ScalarType;
use cus::collect_model;
use fields::attr_to_string;

pub(super) type DieKey = (UnitSectionOffset, UnitOffset);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum TypeDefTag {
    Struct,
    Union,
    Class,
    Enum,
}

impl TypeDefTag {
    pub(super) fn from_dw_tag(tag: gimli::DwTag) -> Option<Self> {
        match tag {
            gimli::DW_TAG_structure_type => Some(Self::Struct),
            gimli::DW_TAG_union_type => Some(Self::Union),
            gimli::DW_TAG_class_type => Some(Self::Class),
            gimli::DW_TAG_enumeration_type => Some(Self::Enum),
            _ => None,
        }
    }

    pub(super) fn to_composite_kind(self) -> Option<CompositeKind> {
        match self {
            Self::Struct => Some(CompositeKind::Struct),
            Self::Union => Some(CompositeKind::Union),
            Self::Class => Some(CompositeKind::Class),
            Self::Enum => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TypeDefInfo {
    pub(super) unit_header_offset: UnitSectionOffset,
    pub(super) unit_offset: UnitOffset,
    pub(super) byte_size: u64,
}

#[derive(Default)]
pub(super) struct TypeDefIndex {
    /// Exact lookup by `(qualified_scope, tag, name)`.
    scoped: HashMap<(String, TypeDefTag, String), TypeDefInfo>,
    /// Fallback lookup when a forward declaration appears in another CU without matching scope:
    /// maps `(tag, name)` to `Some(def)` if unique, or `None` if ambiguous across scopes.
    unscoped: HashMap<(TypeDefTag, String), Option<TypeDefInfo>>,
}

impl TypeDefIndex {
    pub(super) fn insert(
        &mut self,
        scope: String,
        tag: TypeDefTag,
        name: String,
        def: TypeDefInfo,
    ) {
        self.scoped.insert((scope, tag, name.clone()), def);
        self.unscoped
            .entry((tag, name))
            .and_modify(|existing| {
                if let Some(prev) = existing
                    && (prev.unit_header_offset != def.unit_header_offset
                        || prev.unit_offset != def.unit_offset)
                {
                    *existing = None;
                }
            })
            .or_insert(Some(def));
    }

    pub(super) fn get(&self, scope: &str, tag: TypeDefTag, name: &str) -> Option<TypeDefInfo> {
        if let Some(&def) = self.scoped.get(&(scope.to_owned(), tag, name.to_owned())) {
            return Some(def);
        }
        self.unscoped
            .get(&(tag, name.to_owned()))
            .and_then(|entry| *entry)
    }
}

#[derive(Debug, Clone)]
pub(super) enum ResolvedKind {
    Scalar(ScalarType),
    Pointer {
        pointee_desc: String,
        scalar_type: ScalarType,
    },
    Composite {
        kind: CompositeKind,
        def_unit_header_offset: UnitSectionOffset,
        def_unit_offset: UnitOffset,
    },
    Array {
        element: Box<ResolvedType>,
        count: u64,
        stride: u64,
    },
    /// Flexible (`T[]`) or zero-length (`T[0]`) array; must never collapse into a scalar.
    UnsizedArray,
    Other,
}

#[derive(Debug, Clone)]
pub(super) struct ResolvedType {
    pub(super) name: Option<String>,
    pub(super) size: Option<u64>,
    pub(super) kind: ResolvedKind,
}

impl ResolvedType {
    pub(super) fn opaque(name: Option<String>, size: Option<u64>) -> Self {
        Self {
            name,
            size,
            kind: ResolvedKind::Other,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct FieldInfo {
    pub(super) name: Option<String>,
    pub(super) offset: u64,
    pub(super) bitfield: Option<(u64, u64)>, // (bit_offset, bit_size)
    pub(super) type_ref: ResolvedType,
}

pub(super) struct UnitRecord<'a> {
    pub(super) header_offset: UnitSectionOffset,
    pub(super) unit: Unit<EndianSlice<'a, RunTimeEndian>>,
}

pub(super) struct DwarfContext<'a> {
    pub(super) dwarf: &'a Dwarf<EndianSlice<'a, RunTimeEndian>>,
    pub(super) units: Vec<UnitRecord<'a>>,
    unit_index_by_offset: HashMap<UnitSectionOffset, usize>,
    /// Sorted by `start` for O(log U) `DebugInfoRef` lookup: `(start, end, unit_idx)`.
    debug_info_ranges: Vec<(usize, usize, usize)>,
    pub(super) type_defs: TypeDefIndex,
    /// Scope recorded in pass 1 for forward declarations (`DW_AT_declaration = true`)
    /// and specification/abstract-origin target DIEs.
    pub(super) die_scopes: HashMap<DieKey, String>,
    pub(super) resolved_type_cache: HashMap<DieKey, ResolvedType>,
    pub(super) fields_cache: HashMap<DieKey, Vec<FieldInfo>>,
}

impl<'a> DwarfContext<'a> {
    pub(super) fn new(dwarf: &'a Dwarf<EndianSlice<'a, RunTimeEndian>>) -> Result<Self> {
        let mut units = Vec::new();
        let mut unit_index_by_offset = HashMap::new();
        let mut debug_info_ranges = Vec::new();

        let mut iter = dwarf.units();
        while let Some(header) = iter.next()? {
            let header_offset = header.offset();
            let length = header.length_including_self();
            let unit = dwarf.unit(header)?;
            let idx = units.len();
            unit_index_by_offset.insert(header_offset, idx);
            if let UnitSectionOffset::DebugInfoOffset(di) = header_offset {
                debug_info_ranges.push((di.0, di.0.saturating_add(length), idx));
            }
            units.push(UnitRecord {
                header_offset,
                unit,
            });
        }
        debug_info_ranges.sort_by_key(|&(start, _, _)| start);

        let mut ctx = Self {
            dwarf,
            units,
            unit_index_by_offset,
            debug_info_ranges,
            type_defs: TypeDefIndex::default(),
            die_scopes: HashMap::new(),
            resolved_type_cache: HashMap::new(),
            fields_cache: HashMap::new(),
        };
        cus::index_types_and_scopes(&mut ctx)?;
        Ok(ctx)
    }

    pub(super) fn unit(
        &self,
        header_offset: UnitSectionOffset,
    ) -> Option<&Unit<EndianSlice<'a, RunTimeEndian>>> {
        self.unit_index_by_offset
            .get(&header_offset)
            .map(|&idx| &self.units[idx].unit)
    }

    pub(super) fn resolve_debug_info_ref(
        &self,
        di_offset: DebugInfoOffset<usize>,
    ) -> Option<DieKey> {
        let target = di_offset.0;
        let idx = self
            .debug_info_ranges
            .partition_point(|&(start, _, _)| start <= target)
            .checked_sub(1)?;
        let (start, end, unit_idx) = self.debug_info_ranges[idx];
        if target >= start && target < end {
            Some((
                self.units[unit_idx].header_offset,
                UnitOffset(target - start),
            ))
        } else {
            None
        }
    }

    pub(super) fn follow_die_ref(
        &self,
        current_uho: UnitSectionOffset,
        attr: AttributeValue<EndianSlice<'a, RunTimeEndian>>,
    ) -> Option<DieKey> {
        match attr {
            AttributeValue::UnitRef(uo) => Some((current_uho, uo)),
            AttributeValue::DebugInfoRef(di) => self.resolve_debug_info_ref(di),
            _ => None,
        }
    }

    pub(super) fn die_scope(&self, key: DieKey) -> &str {
        self.die_scopes.get(&key).map(String::as_str).unwrap_or("")
    }
}

pub fn load_elf_model(path: &str) -> Result<DwarfModel, String> {
    if path.is_empty() {
        return Err("请输入 ELF 文件路径".into());
    }
    let data = fs::read(path).map_err(|e| format!("读取文件失败: {e}"))?;
    load_elf_model_from_bytes(&data)
}

pub(crate) fn load_elf_model_from_bytes(data: &[u8]) -> Result<DwarfModel, String> {
    let object = object::read::File::parse(data).map_err(|e| format!("解析 ELF 失败: {e}"))?;
    if object.format() != object::BinaryFormat::Elf {
        return Err("不是有效的 ELF 文件".into());
    }
    let endian = match object.endianness() {
        object::Endianness::Little => RunTimeEndian::Little,
        object::Endianness::Big => RunTimeEndian::Big,
    };
    let dwarf = load_dwarf(&object, endian).map_err(|e| format!("加载 DWARF 失败: {e}"))?;
    collect_model(&dwarf).map_err(|e| format!("解析 DWARF 数据失败: {e}"))
}

/// Transitional adapter retained for Batch 3a so existing UI compiles unchanged until Batch 3b.
pub fn load_elf(path: &str) -> Result<Vec<super::types::CuInfo>, String> {
    let model = load_elf_model(path)?;
    Ok(model_to_legacy_cus(&model))
}

fn model_to_legacy_cus(model: &DwarfModel) -> Vec<super::types::CuInfo> {
    use super::types::{BasicType, CuInfo, TreeNode};

    fn scalar_to_basic(st: ScalarType) -> BasicType {
        match st {
            ScalarType::U8 => BasicType::U8,
            ScalarType::U16 => BasicType::U16,
            ScalarType::U32 => BasicType::U32,
            ScalarType::U64 => BasicType::U64,
            ScalarType::I8 => BasicType::I8,
            ScalarType::I16 => BasicType::I16,
            ScalarType::I32 => BasicType::I32,
            ScalarType::I64 => BasicType::I64,
            ScalarType::Float => BasicType::Float,
            ScalarType::Double => BasicType::Double,
            ScalarType::Other => BasicType::Other(String::new()),
        }
    }

    fn convert_node(
        model: &DwarfModel,
        id: NodeId,
        parent_legacy_id: Option<usize>,
        next_id: &mut usize,
    ) -> TreeNode {
        *next_id += 1;
        let my_id = *next_id;
        let node = model.node(id).expect("valid NodeId in DwarfModel");
        let children: Vec<TreeNode> = node
            .children
            .iter()
            .map(|&child_id| convert_node(model, child_id, Some(my_id), next_id))
            .collect();
        let basic_type = match &node.kind {
            NodeKind::Scalar { scalar_type } => scalar_to_basic(*scalar_type),
            NodeKind::Pointer { .. } => BasicType::Pointer(node.size.min(u32::from(u8::MAX)) as u8),
            NodeKind::Composite { .. } => BasicType::Struct(node.type_name.clone()),
            NodeKind::Array { count, .. } => {
                let elem_bt = children
                    .first()
                    .map(|c| c.basic_type.clone())
                    .unwrap_or_else(|| BasicType::Other(node.type_name.clone()));
                BasicType::ArrayElem(Box::new(elem_bt), *count)
            }
            NodeKind::Bitfield { .. } | NodeKind::Other => BasicType::Other(node.type_name.clone()),
        };
        let address = match node.location {
            NodeLocation::Absolute(a) | NodeLocation::FieldOffset(a) => a,
            NodeLocation::ArrayPrototype => 0,
        };
        TreeNode {
            id: my_id,
            parent_id: parent_legacy_id,
            name: node.name.clone(),
            type_name: node.type_name.clone(),
            basic_type,
            address,
            size: node.size,
            children,
        }
    }

    let mut next_id = 0usize;
    let mut cus = Vec::with_capacity(model.cus.len());
    for cu in &model.cus {
        next_id += 1;
        let dir_id = next_id;
        let variables = cu
            .variables
            .iter()
            .map(|&id| convert_node(model, id, None, &mut next_id))
            .collect();
        cus.push(CuInfo {
            cu_name: cu.cu_name.clone(),
            variables,
            dir_id,
        });
    }
    cus
}

pub type SourceLineRecord = crate::model::ExecutableLineView;

#[derive(Debug, Clone, Default)]
pub struct DebugSourceIndex {
    pub files: Vec<String>,
    pub executable_lines: Vec<SourceLineRecord>,
}

/// Join compiler paths from DWARF (`comp_dir`, `directory`, `name`) using `typed-path` so
/// POSIX DWARF paths are never corrupted when parsed on Windows (and vice versa).
pub(crate) fn join_dwarf_path(
    compilation_dir: Option<&str>,
    directory: Option<&str>,
    name: &str,
) -> String {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return String::new();
    }
    if is_any_absolute_path(trimmed_name) {
        return trimmed_name.to_owned();
    }

    let use_windows = directory.is_some_and(looks_like_windows_path)
        || compilation_dir.is_some_and(looks_like_windows_path)
        || looks_like_windows_path(trimmed_name);

    let combined_dir = match (
        compilation_dir.filter(|s| !s.is_empty()),
        directory.filter(|s| !s.is_empty()),
    ) {
        (_, Some(dir)) if is_any_absolute_path(dir) => Some(dir.to_owned()),
        (Some(comp), Some(dir)) => Some(join_two_paths(comp, dir, use_windows)),
        (None, Some(dir)) => Some(dir.to_owned()),
        (Some(comp), None) => Some(comp.to_owned()),
        (None, None) => None,
    };

    match combined_dir {
        Some(base) => join_two_paths(&base, trimmed_name, use_windows),
        None => trimmed_name.to_owned(),
    }
}

fn looks_like_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') || path.contains('\\')
}

fn is_any_absolute_path(path: &str) -> bool {
    match TypedPath::derive(path.as_bytes()) {
        TypedPath::Unix(p) => p.is_absolute(),
        TypedPath::Windows(p) => p.is_absolute(),
    }
}

fn join_two_paths(base: &str, child: &str, use_windows: bool) -> String {
    if use_windows {
        let joined = WindowsPath::new(base.as_bytes()).join(WindowsPath::new(child.as_bytes()));
        String::from_utf8_lossy(joined.as_bytes()).into_owned()
    } else {
        let joined = UnixPath::new(base.as_bytes()).join(UnixPath::new(child.as_bytes()));
        String::from_utf8_lossy(joined.as_bytes()).into_owned()
    }
}

/// Collect source files and executable source rows referenced by DWARF line programs. Paths are
/// the original compiler paths; the Worker `SourceIndex` / DebugPlugin canonicalize and map them.
pub fn load_source_index(path: &str) -> Result<DebugSourceIndex, String> {
    let data = fs::read(path).map_err(|error| format!("读取 ELF 失败: {error}"))?;
    let object = object::read::File::parse(data.as_slice())
        .map_err(|error| format!("解析 ELF 失败: {error}"))?;
    let endian = match object.endianness() {
        object::Endianness::Little => RunTimeEndian::Little,
        object::Endianness::Big => RunTimeEndian::Big,
    };
    let dwarf = load_dwarf(&object, endian).map_err(|error| format!("加载 DWARF 失败: {error}"))?;
    let mut paths = BTreeSet::new();
    let mut executable_lines = BTreeMap::new();
    let mut units = dwarf.units();
    while let Some(header) = units
        .next()
        .map_err(|error| format!("读取编译单元失败: {error}"))?
    {
        let unit = dwarf
            .unit(header)
            .map_err(|error| format!("读取编译单元失败: {error}"))?;
        let compilation_dir = unit.comp_dir.as_ref().and_then(reader_string);
        if let Ok(mut tree) = unit.entries_tree(None)
            && let Ok(root) = tree.root()
            && let Ok(Some(name_attr)) = root.entry().attr_value(gimli::DW_AT_name)
            && let Ok(Some(name)) = attr_to_string(&dwarf, &unit, name_attr)
        {
            let joined = join_dwarf_path(compilation_dir.as_deref(), None, &name);
            if !joined.is_empty() {
                paths.insert(joined);
            }
        }
        if let Some(line_program) = unit.line_program.as_ref() {
            let line_header = line_program.header();
            let mut file_cache: HashMap<u64, String> = HashMap::new();
            let first_index: u64 = if line_header.version() >= 5 { 0 } else { 1 };
            for (offset_idx, file) in line_header.file_names().iter().enumerate() {
                let Some(name) = dwarf
                    .attr_string(&unit, file.path_name())
                    .ok()
                    .and_then(|reader| reader_string(&reader))
                else {
                    continue;
                };
                let directory = file.directory(line_header).and_then(|directory| {
                    dwarf
                        .attr_string(&unit, directory)
                        .ok()
                        .and_then(|reader| reader_string(&reader))
                });
                let joined =
                    join_dwarf_path(compilation_dir.as_deref(), directory.as_deref(), &name);
                if !joined.is_empty() {
                    let file_index = first_index + offset_idx as u64;
                    file_cache.insert(file_index, joined.clone());
                    paths.insert(joined);
                }
            }

            let mut rows = line_program.clone().rows();
            while let Some((header, row)) = rows
                .next_row()
                .map_err(|error| format!("解析 DWARF 行表失败: {error}"))?
            {
                // Skip end-of-sequence markers, non-statement rows, and `--gc-sections` tombstones (address 0).
                if row.end_sequence() || !row.is_stmt() || row.address() == 0 {
                    continue;
                }
                let Some(line) = row.line().map(std::num::NonZeroU64::get) else {
                    continue;
                };
                let file_index = row.file_index();
                let path = if let Some(cached) = file_cache.get(&file_index) {
                    cached.clone()
                } else if let Some(resolved) = source_path_for_index(
                    &dwarf,
                    &unit,
                    header,
                    file_index,
                    compilation_dir.as_deref(),
                ) {
                    file_cache.insert(file_index, resolved.clone());
                    resolved
                } else {
                    continue;
                };
                paths.insert(path.clone());
                executable_lines
                    .entry((path, line))
                    .and_modify(|address: &mut u64| *address = (*address).min(row.address()))
                    .or_insert(row.address());
            }
        }
    }
    Ok(DebugSourceIndex {
        files: paths.into_iter().collect(),
        executable_lines: executable_lines
            .into_iter()
            .map(|((path, line), address)| SourceLineRecord {
                path,
                line,
                address,
            })
            .collect(),
    })
}

fn reader_string<R: Reader>(reader: &R) -> Option<String> {
    reader
        .to_slice()
        .ok()
        .map(|bytes| String::from_utf8_lossy(bytes.as_ref()).into_owned())
}

fn source_path_for_index<'a>(
    dwarf: &Dwarf<EndianSlice<'a, RunTimeEndian>>,
    unit: &Unit<EndianSlice<'a, RunTimeEndian>>,
    header: &gimli::LineProgramHeader<EndianSlice<'a, RunTimeEndian>>,
    file_index: u64,
    compilation_dir: Option<&str>,
) -> Option<String> {
    let file = header.file(file_index)?;
    let name = dwarf
        .attr_string(unit, file.path_name())
        .ok()
        .and_then(|reader| reader_string(&reader))?;
    let directory = file.directory(header).and_then(|directory| {
        dwarf
            .attr_string(unit, directory)
            .ok()
            .and_then(|reader| reader_string(&reader))
    });
    let joined = join_dwarf_path(compilation_dir, directory.as_deref(), &name);
    (!joined.is_empty()).then_some(joined)
}

pub(super) fn load_dwarf<'a>(
    object: &'a object::read::File<'a>,
    endian: RunTimeEndian,
) -> Result<Dwarf<EndianSlice<'a, RunTimeEndian>>> {
    let dwarf = Dwarf::load(|id: SectionId| -> Result<EndianSlice<'a, RunTimeEndian>> {
        let section = object.section_by_name(id.name());
        let data = if let Some(s) = section {
            s.data()
                .with_context(|| format!("Failed to read section {}", id.name()))?
        } else {
            &[][..]
        };
        Ok(EndianSlice::new(data, endian))
    })?;
    let has_sections = [
        SectionId::DebugInfo,
        SectionId::DebugAbbrev,
        SectionId::DebugStr,
        SectionId::DebugStrOffsets,
        SectionId::DebugAddr,
        SectionId::DebugRanges,
        SectionId::DebugRngLists,
        SectionId::DebugLoc,
        SectionId::DebugLocLists,
        SectionId::DebugLine,
        SectionId::DebugLineStr,
    ]
    .iter()
    .any(|id| object.section_by_name(id.name()).is_some());
    if !has_sections {
        bail!("ELF file has no DWARF sections");
    }

    Ok(dwarf)
}
