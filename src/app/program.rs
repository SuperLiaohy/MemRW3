//! Owns the committed symbol source. The UI only edits a candidate path.
use crate::dwarf::{
    extract::load_elf_model,
    model::{DwarfModel, ResolvedTarget, SymbolPath},
};
use crate::model::VariablePool;
use crate::probe::ProbeWorkerHandle;
use crate::tr;

pub(super) enum ProgramLoad<'a> {
    Symbols(&'a mut VariablePool),
    Trace(&'a mut VariablePool),
    Restore(&'a mut VariablePool),
}

#[derive(Default)]
pub(super) struct ProgramState {
    path: String,
    generation: u64,
}

impl ProgramState {
    pub(super) fn adopt(&mut self, path: String, generation: u64) {
        self.path = path;
        self.generation = generation;
    }
    pub(super) fn path(&self) -> &str {
        &self.path
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Resolve the whole pool before publishing a new generation. Debug info
    /// is loaded asynchronously by the worker and reported separately.
    pub(super) fn load(
        &mut self,
        worker: &ProbeWorkerHandle,
        path: &str,
        mode: ProgramLoad<'_>,
    ) -> Result<DwarfModel, String> {
        let restore = matches!(mode, ProgramLoad::Restore(_));
        let path = path.trim();
        let model = if path.is_empty()
            && matches!(&mode, ProgramLoad::Restore(pool) if pool.iter().next().is_none())
        {
            DwarfModel::default()
        } else {
            load_elf_model(path)?
        };
        let (pool, updates) = match mode {
            ProgramLoad::Symbols(pool) => (pool, None),
            ProgramLoad::Trace(pool) | ProgramLoad::Restore(pool) => {
                let targets = resolve_pool(&model, pool)?;
                (pool, Some(targets))
            }
        };
        let generation = self.generation.wrapping_add(1).max(1);
        worker.set_program((!path.is_empty()).then(|| path.into()), generation, restore)?;

        if let Some(updates) = updates {
            for (variable, target) in pool.iter_mut().zip(updates) {
                variable.rebind(Some((target.address, target.scalar_type)));
            }
        } else {
            revalidate_bindings(&model, pool);
        }
        self.path = path.to_owned();
        self.generation = generation;
        Ok(model)
    }
}

/// Loading symbols alone must never move an existing watch to another address.
fn revalidate_bindings(model: &DwarfModel, pool: &mut VariablePool) {
    for var in pool.iter_mut() {
        let matches = SymbolPath::parse(&var.name)
            .map(|path| model.trace_exact(&path))
            .unwrap_or_default();
        let keep = var.is_resolved()
            && matches!(matches.as_slice(), [target]
            if target.address == var.address && target.scalar_type == var.ext_type
            && target.size == var.size && target.scalar_type.byte_size() == Some(target.size));
        var.rebind(keep.then_some((var.address, var.ext_type)));
    }
}

fn resolve_pool(model: &DwarfModel, pool: &VariablePool) -> Result<Vec<ResolvedTarget>, String> {
    let mut updates = Vec::new();
    let mut errors = Vec::new();
    for variable in pool.iter() {
        let name = &variable.name;
        let path = match SymbolPath::parse(name) {
            Ok(path) => path,
            Err(_) => {
                errors.push(tr!(
                    "\"{}\": 符号路径格式无效",
                    "\"{}\": invalid symbol path syntax",
                    name
                ));
                continue;
            }
        };
        let matches = model.trace_exact(&path);
        match matches.as_slice() {
            [target] => {
                if target.scalar_type.byte_size() != Some(target.size) {
                    errors.push(tr!(
                        "\"{}\": 匹配节点不是可读取的标量类型（大小 {} 字节）",
                        "\"{}\": matched node is not a readable scalar type ({} bytes)",
                        name,
                        target.size
                    ));
                    continue;
                }
                updates.push(target.clone());
            }
            [] => errors.push(tr!("\"{}\": 未找到匹配", "\"{}\": no match found", name)),
            many => errors.push(tr!(
                "\"{}\": 匹配到多个 ({}) 节点",
                "\"{}\": matched multiple nodes ({})",
                name,
                many.len()
            )),
        }
    }
    if errors.is_empty() {
        Ok(updates)
    } else {
        Err(tr!(
            "追踪失败，未更新任何变量。\n{}",
            "Tracing failed. No variables updated.\n{}",
            errors.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dwarf::model::{
        CompositeKind, DwarfNode, ModelCuInfo, NodeId, NodeKind, NodeLocation,
    };
    use crate::model::{ScalarType, VariableSpec};

    #[test]
    fn failed_load_keeps_committed_path_and_generation() {
        let worker = ProbeWorkerHandle::spawn(Default::default(), Box::new(|| {}));
        let mut program = ProgramState {
            path: "previous.elf".into(),
            generation: 7,
        };
        assert!(
            program
                .load(
                    &worker,
                    "",
                    ProgramLoad::Symbols(&mut VariablePool::default())
                )
                .is_err()
        );
        assert_eq!(program.path(), "previous.elf");
        assert_eq!(program.generation(), 7);
    }

    #[test]
    fn only_config_restore_can_clear_the_current_image() {
        let worker = ProbeWorkerHandle::spawn(Default::default(), Box::new(|| {}));
        let mut program = ProgramState {
            path: "previous.elf".into(),
            generation: 2,
        };
        let mut pool = VariablePool::default();
        assert!(
            program
                .load(&worker, "", ProgramLoad::Trace(&mut pool))
                .is_err()
        );
        assert_eq!(program.generation(), 2);
        program
            .load(&worker, "", ProgramLoad::Restore(&mut pool))
            .unwrap();
        assert_eq!(program.generation(), 3);
        assert!(program.path().is_empty());
    }

    fn counter_model() -> DwarfModel {
        DwarfModel::new(
            vec![ModelCuInfo {
                cu_name: "main.c".into(),
                variables: vec![NodeId(0)],
            }],
            vec![DwarfNode {
                parent: None,
                name: "counter".into(),
                type_name: "uint32_t".into(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U32,
                },
                location: NodeLocation::Absolute(0x2000_0040),
                size: 4,
                children: Vec::new(),
            }],
        )
    }

    #[test]
    fn symbol_load_retires_old_deliveries_and_blocks_stale_sampling_and_writes() {
        use crate::model::SamplingRequest;

        let mut worker = ProbeWorkerHandle::spawn(Default::default(), Box::new(|| {}));
        let model = counter_model();
        for (name, address, scalar_type, valid) in [
            ("counter", 0x2000_0040, ScalarType::U32, true),
            ("counter", 0x2000_0000, ScalarType::U32, false),
            ("counter", 0x2000_0040, ScalarType::I32, false),
            ("missing", 0x2000_0040, ScalarType::U32, false),
        ] {
            let mut pool = VariablePool::default();
            let (id, _) = pool.intern_and_bind(
                &VariableSpec {
                    name: name.into(),
                    address,
                    scalar_type,
                    size: 4,
                },
                true,
                SamplingRequest::FULL_SPEED_STREAM,
            );
            let old = pool.get(id).unwrap().stream_buffer().unwrap().clone();
            revalidate_bindings(&model, &mut pool);
            let var = pool.get(id).unwrap();
            assert_eq!(var.address, address);
            assert_eq!(var.is_resolved(), valid);
            assert_eq!(var.effective_demand().is_some(), valid);
            if valid {
                assert!(!std::sync::Arc::ptr_eq(&old, var.stream_buffer().unwrap()));
            } else {
                assert!(var.stream_buffer().is_none());
                assert_eq!(
                    worker.write_variable(0, var, 42).unwrap_err(),
                    "Unresolved variable"
                );
            }
        }
    }

    #[test]
    fn partial_trace_does_not_publish_even_the_valid_addresses() {
        let model = counter_model();
        let mut pool = VariablePool::default();
        let spec = VariableSpec {
            name: "counter".into(),
            address: 0x2000_0000,
            size: 4,
            scalar_type: ScalarType::U32,
        };
        let id = pool.add(&spec);
        assert_eq!(resolve_pool(&model, &pool).unwrap()[0].address, 0x2000_0040);
        pool.add(&VariableSpec {
            name: "missing".into(),
            ..spec
        });
        assert!(resolve_pool(&model, &pool).unwrap_err().contains("missing"));
        assert_eq!(pool.get(id).unwrap().address, 0x2000_0000);
    }

    #[test]
    fn trace_pool_rejects_non_readable_types_without_corrupting_pool() {
        let nodes = vec![DwarfNode {
            parent: None,
            name: "state".to_owned(),
            type_name: "State".to_owned(),
            kind: NodeKind::Composite {
                kind: CompositeKind::Struct,
            },
            location: NodeLocation::Absolute(0x2000_0100),
            size: 16,
            children: Vec::new(),
        }];
        let model = DwarfModel::new(
            vec![ModelCuInfo {
                cu_name: "test.c".to_owned(),
                variables: vec![NodeId(0)],
            }],
            nodes,
        );
        let mut pool = VariablePool::default();
        let var_id = pool.add(&VariableSpec {
            name: "state".to_owned(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U32,
            size: 4,
        });

        assert!(resolve_pool(&model, &pool).is_err());
        let var = pool.get(var_id).unwrap();
        // Original variable entry remained intact.
        assert_eq!(var.address, 0x2000_0000);
        assert_eq!(var.ext_type, ScalarType::U32);
        assert_eq!(var.size, 4);
    }
}
