//! Resolve layout from type metadata before reading any array elements.
//! In particular, a subarray's byte stride is independent of its first value.
use super::*;
use crate::function_die::Die;

const MAX_TYPE_DEPTH: usize = 32;
const MAX_ARRAY_NODES: u64 = 4096;

fn unsupported() -> DebugError {
    DebugError::NotImplemented("Unknown, inconsistent or oversized array layout")
}

#[derive(Clone, Copy)]
struct Dimension {
    lower: u64,
    count: u64,
    stride: Option<u64>,
}

fn constant(die: &Die, name: gimli::DwAt) -> Result<Option<u64>, DebugError> {
    die.attr_value(name)?
        .map(|value| value.udata_value().ok_or_else(unsupported))
        .transpose()
}

fn stride(die: &Die) -> Result<Option<u64>, DebugError> {
    let bytes = constant(die, gimli::DW_AT_byte_stride)?;
    match constant(die, gimli::DW_AT_bit_stride)? {
        Some(bits) if bits % 8 == 0 && bytes.is_none() => Ok(Some(bits / 8)),
        Some(_) => Err(unsupported()),
        None => Ok(bytes),
    }
}

fn dimensions(unit: &UnitInfo, array: &Die) -> Result<Vec<Dimension>, DebugError> {
    if let Some(order) = array.attr_value(gimli::DW_AT_ordering)?
        && !matches!(order, AttributeValue::Ordering(gimli::DW_ORD_row_major))
    {
        return Err(unsupported());
    }
    let mut tree = unit.unit.entries_tree(Some(array.offset()))?;
    let mut children = tree.root()?.children();
    let mut dims = Vec::new();
    while let Some(child) = children.next()? {
        let die = child.entry();
        if matches!(
            die.tag(),
            gimli::DW_TAG_generic_subrange | gimli::DW_TAG_enumeration_type
        ) {
            return Err(unsupported());
        }
        if die.tag() != gimli::DW_TAG_subrange_type {
            continue;
        }
        if dims.len() >= MAX_TYPE_DEPTH {
            return Err(unsupported());
        }
        let lower = constant(die, gimli::DW_AT_lower_bound)?.unwrap_or(0);
        let count = if let Some(count) = constant(die, gimli::DW_AT_count)? {
            count
        } else {
            let upper = constant(die, gimli::DW_AT_upper_bound)?.ok_or_else(unsupported)?;
            upper
                .checked_sub(lower)
                .and_then(|n| n.checked_add(1))
                .ok_or_else(unsupported)?
        };
        lower.checked_add(count).ok_or_else(unsupported)?;
        dims.push(Dimension {
            lower,
            count,
            stride: stride(die)?,
        });
    }
    let last = dims.last_mut().ok_or_else(unsupported)?;
    if let Some(bytes) = stride(array)? {
        if last.stride.is_some_and(|n| n != bytes) {
            return Err(unsupported());
        }
        last.stride = Some(bytes);
    }
    Ok(dims)
}

#[derive(Clone, Copy)]
struct Size {
    bytes: u64,
    nodes: u64,
}

struct Layer {
    lower: u64,
    count: u64,
    stride: u64,
    item_bytes: u64,
}

fn layout(dims: Vec<Dimension>, mut size: Size) -> Result<(Vec<Layer>, Size), DebugError> {
    let mut layers = Vec::with_capacity(dims.len());
    for dim in dims.into_iter().rev() {
        let stride = dim.stride.unwrap_or(size.bytes);
        if size.bytes == 0 || stride < size.bytes {
            return Err(unsupported());
        }
        layers.push(Layer {
            lower: dim.lower,
            count: dim.count,
            stride,
            item_bytes: size.bytes,
        });
        size.bytes = stride.checked_mul(dim.count).ok_or_else(unsupported)?;
        size.nodes = size
            .nodes
            .checked_mul(dim.count)
            .and_then(|n| n.checked_add(1))
            .filter(|n| *n <= MAX_ARRAY_NODES + 1)
            .ok_or_else(unsupported)?;
    }
    layers.reverse();
    Ok((layers, size))
}

fn element_size(
    debug: &DebugInfo,
    unit: &UnitInfo,
    die: &Die,
    depth: usize,
) -> Result<Size, DebugError> {
    if depth >= MAX_TYPE_DEPTH {
        return Err(unsupported());
    }
    let bytes = match die.tag() {
        gimli::DW_TAG_pointer_type
        | gimli::DW_TAG_reference_type
        | gimli::DW_TAG_rvalue_reference_type => {
            extract_byte_size(die).unwrap_or(u64::from(unit.unit.encoding().address_size))
        }
        gimli::DW_TAG_array_type
        | gimli::DW_TAG_typedef
        | gimli::DW_TAG_const_type
        | gimli::DW_TAG_volatile_type
        | gimli::DW_TAG_restrict_type
        | gimli::DW_TAG_atomic_type => {
            let attr = die.attr(gimli::DW_AT_type)?.ok_or_else(unsupported)?;
            let (owner, child) = debug.resolve_die_reference_with_unit(&attr, unit)?;
            let inner = element_size(debug, owner, &child, depth + 1)?;
            let size = if die.tag() == gimli::DW_TAG_array_type {
                layout(dimensions(unit, die)?, inner)?.1
            } else {
                inner
            };
            if extract_byte_size(die).is_some_and(|declared| declared != size.bytes) {
                return Err(unsupported());
            }
            return Ok(size);
        }
        _ => extract_byte_size(die).ok_or_else(unsupported)?,
    };
    Ok(Size { bytes, nodes: 1 })
}

impl UnitInfo {
    pub(super) fn array_type_name(&self, array: &Die, nested: VariableType) -> VariableType {
        let Ok(dims) = dimensions(self, array) else {
            return VariableType::Unknown;
        };
        dims.into_iter()
            .rev()
            .fold(nested, |item, dim| VariableType::Array {
                item_type_name: Box::new(item),
                count: dim.count as usize,
            })
    }

    #[expect(clippy::too_many_arguments)]
    pub(super) fn extract_array_type(
        &self,
        node: &Die,
        debug: &DebugInfo,
        parent: &Variable,
        array: &mut Variable,
        memory: &mut dyn MemoryInterface,
        frame: StackFrameInfo,
        cache: &mut VariableCache,
    ) -> Result<(), DebugError> {
        self.process_memory_location(debug, node, parent, array, memory, frame)?;
        if !array.is_valid() {
            return Ok(());
        }
        let result = (|| {
            let attr = node.attr(gimli::DW_AT_type)?.ok_or_else(unsupported)?;
            let (owner, element) = debug.resolve_die_reference_with_unit(&attr, self)?;
            let dims = dimensions(self, node)?;
            let (layers, size) = layout(dims, element_size(debug, owner, &element, 0)?)?;
            if array
                .byte_size
                .is_some_and(|declared| declared != size.bytes)
            {
                return Err(unsupported());
            }
            owner.expand_checked(
                debug, &element, cache, array, memory, &layers, size.bytes, frame,
            )
        })();
        if let Err(error) = result {
            cache.remove_cache_entry_children(array.variable_key)?;
            array.set_value(VariableValue::from_read_error(error));
        }
        Ok(())
    }

    #[expect(clippy::too_many_arguments)]
    pub(crate) fn expand_slice_members(
        &self,
        debug: &DebugInfo,
        element: &Die,
        cache: &mut VariableCache,
        array: &mut Variable,
        memory: &mut dyn MemoryInterface,
        length: u64,
        frame: StackFrameInfo,
    ) -> Result<(), DebugError> {
        let dims = vec![Dimension {
            lower: 0,
            count: length,
            stride: None,
        }];
        let (layers, size) = layout(dims, element_size(debug, self, element, 0)?)?;
        self.expand_checked(
            debug, element, cache, array, memory, &layers, size.bytes, frame,
        )?;
        cache.update_variable(array)
    }

    #[allow(clippy::too_many_arguments)]
    fn expand_checked(
        &self,
        debug: &DebugInfo,
        element: &Die,
        cache: &mut VariableCache,
        array: &mut Variable,
        memory: &mut dyn MemoryInterface,
        layers: &[Layer],
        bytes: u64,
        frame: StackFrameInfo,
    ) -> Result<(), DebugError> {
        array.byte_size = Some(bytes);
        match &array.memory_location {
            VariableLocation::Address(base) => {
                let last = base
                    .checked_add(bytes.saturating_sub(1))
                    .ok_or_else(unsupported)?;
                let bits = u32::from(self.unit.encoding().address_size) * 8;
                if bits < 64 && last >= (1u64 << bits) {
                    return Err(unsupported());
                }
            }
            VariableLocation::Pieces {
                bytes: data,
                offset,
            } => {
                if bytes > data.len().saturating_sub(*offset) as u64 {
                    return Err(unsupported());
                }
                array.read_only = true;
            }
            VariableLocation::Unknown
            | VariableLocation::Unavailable
            | VariableLocation::Error(_) => return Ok(()),
            _ => return Err(unsupported()),
        }
        let (layer, tail) = layers.split_first().ok_or_else(unsupported)?;
        let mut item_type = None;
        for ordinal in 0..layer.count {
            let mut child = cache.create_variable(array.variable_key, Some(self))?;
            child.name = VariableName::Indexed(layer.lower + ordinal);
            child.source_location = array.source_location.clone();
            child.byte_size = Some(layer.item_bytes);
            child.endian = debug.endianness();
            child.read_only = array.read_only;
            // Layout validation bounds the product and the entire span above.
            child.memory_location = array.memory_location.offset_by(ordinal * layer.stride);
            if tail.is_empty() {
                self.extract_type(debug, element, array, &mut child, memory, cache, frame)?;
            } else {
                self.expand_checked(
                    debug,
                    element,
                    cache,
                    &mut child,
                    memory,
                    tail,
                    layer.item_bytes,
                    frame,
                )?;
            }
            if ordinal == 0 {
                item_type = Some(child.type_name.clone());
            }
            cache.update_variable(&child)?;
        }
        let item = match item_type {
            Some(ty) => ty,
            None => self.declared_type(debug, element, 0)?,
        };
        array.type_name = VariableType::Array {
            count: layer.count as usize,
            item_type_name: Box::new(item),
        };
        Ok(())
    }
}
