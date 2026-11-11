mod cus;
mod fields;
mod resolve;
mod variables;

use cus::collect_cus;
use fields::attr_to_string;

#[cfg(test)]
mod tests;

use super::types::*;
use anyhow::{Context, Result, bail};
use gimli::{
    AttributeValue, DebugInfoOffset, DebuggingInformationEntry, Dwarf, EndianSlice,
    EntriesTreeNode, Reader, RunTimeEndian, SectionId, Unit, UnitOffset, UnitSectionOffset,
};
use object::{Object, ObjectSection};
use std::collections::{BTreeSet, HashMap};
use std::fs;

pub fn load_elf(path: &str) -> Result<Vec<CuInfo>, String> {
    if path.is_empty() {
        return Err("请输入 ELF 文件路径".into());
    }
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return Err(format!("读取文件失败: {e}"));
        }
    };
    let object = match object::read::File::parse(data.as_slice()) {
        Ok(o) => o,
        Err(e) => {
            return Err(format!("解析 ELF 失败: {e}"));
        }
    };
    if object.format() != object::BinaryFormat::Elf {
        return Err("不是有效的 ELF 文件".into());
    }
    let endian = match object.endianness() {
        object::Endianness::Little => gimli::RunTimeEndian::Little,
        object::Endianness::Big => gimli::RunTimeEndian::Big,
    };
    let dwarf = match load_dwarf(&object, endian) {
        Ok(d) => d,
        Err(e) => {
            return Err(format!("加载 DWARF 失败: {e}"));
        }
    };
    match collect_cus(&dwarf) {
        Ok(c) => Ok(c),
        Err(e) => Err(format!("解析 DWARF 数据失败: {e}")),
    }
}

pub type SourceLineRecord = crate::model::ExecutableLineView;

#[derive(Debug, Clone, Default)]
pub struct DebugSourceIndex {
    pub files: Vec<String>,
    pub executable_lines: Vec<SourceLineRecord>,
}

/// Collect source files and executable source rows referenced by DWARF line programs. Paths are
/// the original compiler paths; the DebugPlugin may map their common root to a local directory.
pub fn load_source_index(path: &str) -> Result<DebugSourceIndex, String> {
    let data = fs::read(path).map_err(|error| format!("读取 ELF 失败: {error}"))?;
    let object = object::read::File::parse(data.as_slice())
        .map_err(|error| format!("解析 ELF 失败: {error}"))?;
    let endian = match object.endianness() {
        object::Endianness::Little => RunTimeEndian::Little,
        object::Endianness::Big => RunTimeEndian::Big,
    };
    let dwarf = load_dwarf(&object, endian).map_err(|error| format!("加载 DWARF 失败: {error}"))?;
    let mut paths = std::collections::BTreeSet::new();
    let mut executable_lines = std::collections::BTreeMap::new();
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
            let mut source = std::path::PathBuf::from(name);
            if source.is_relative()
                && let Some(compilation_dir) = compilation_dir.as_deref()
            {
                source = std::path::Path::new(compilation_dir).join(source);
            }
            paths.insert(source.to_string_lossy().into_owned());
        }
        if let Some(line_program) = unit.line_program.as_ref() {
            let line_header = line_program.header();
            for file in line_header.file_names() {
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
                let mut source = directory
                    .map(std::path::PathBuf::from)
                    .unwrap_or_default()
                    .join(name);
                if source.is_relative()
                    && let Some(compilation_dir) = compilation_dir.as_deref()
                {
                    source = std::path::Path::new(compilation_dir).join(source);
                }
                paths.insert(source.to_string_lossy().into_owned());
            }

            let mut rows = line_program.clone().rows();
            while let Some((header, row)) = rows
                .next_row()
                .map_err(|error| format!("解析 DWARF 行表失败: {error}"))?
            {
                if row.end_sequence() || !row.is_stmt() {
                    continue;
                }
                let Some(line) = row.line().map(std::num::NonZeroU64::get) else {
                    continue;
                };
                let Some(path) = source_path_for_index(
                    &dwarf,
                    &unit,
                    header,
                    row.file_index(),
                    compilation_dir.as_deref(),
                ) else {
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
    let mut source = directory
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
        .join(name);
    if source.is_relative()
        && let Some(compilation_dir) = compilation_dir
    {
        source = std::path::Path::new(compilation_dir).join(source);
    }
    Some(source.to_string_lossy().into_owned())
}

fn load_dwarf<'a>(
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
